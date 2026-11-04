import AVFoundation
import AppKit
import CoreMedia
import CoreVideo
import OynaHostKit
import OynaStreamCore
import VideoToolbox

/// Decodes encoded access units with VideoToolbox and presents each picture as
/// a `CGImage` in the view's layer.
///
/// The first version used `AVSampleBufferDisplayLayer`; on macOS 27 that layer
/// reports `.rendering` and `isReadyForDisplay`, but the window captures (and
/// so the person sees) black. Decoding explicitly keeps the picture in this
/// process and makes it both visible and testable from a screenshot.
final class ViewerRenderer: @unchecked Sendable {
    let contentLayer = CALayer()
    private let queue = DispatchQueue(label: "dev.oyna.viewer.video")
    private var session: VTDecompressionSession?
    private var format: CMVideoFormatDescription?
    private var codec: OynaStreamCore.VideoCodec = .hevc
    private var fps = 60
    private var frames: UInt64 = 0
    private var keyframes: UInt64 = 0
    private var lastLog = Date()
    private var lastFailure = Date.distantPast
    /// AV1: the sequence-header OBU the current format was built from, so a
    /// mid-session change reconfigures instead of feeding stale OBUs.
    private var av1SequenceHeader: Data?

    init() {
        contentLayer.backgroundColor = NSColor.black.cgColor
        contentLayer.contentsGravity = .resizeAspect
        contentLayer.magnificationFilter = .linear
        contentLayer.minificationFilter = .linear
    }

    func attach(to view: NSView) {
        view.wantsLayer = true
        contentLayer.frame = view.bounds
        view.layer = contentLayer
    }

    func layout(in view: NSView) {
        contentLayer.frame = view.bounds
    }

    func configure(codec: OynaStreamCore.VideoCodec, fps: Int) {
        queue.async { [weak self] in
            guard let self else { return }
            if self.codec != codec {
                self.resetDecoder()
                self.codec = codec
            }
            self.fps = max(1, fps)
            log("viewer: renderer configured \(codec.name) @\(fps)")
        }
    }

    /// The stream width/height, needed for the AV1 format description.
    /// `CMVideoFormatDescriptionCreate` takes them explicitly; H.264/HEVC
    /// read them from the parameter sets instead.
    func configure(codec: OynaStreamCore.VideoCodec, fps: Int, width: Int, height: Int) {
        queue.async { [weak self] in
            guard let self else { return }
            if self.codec != codec {
                self.resetDecoder()
                self.codec = codec
            }
            self.fps = max(1, fps)
            self.streamWidth = width
            self.streamHeight = height
            log("viewer: renderer configured \(codec.name) @\(fps) \(width)x\(height)")
        }
    }

    private var streamWidth = 0
    private var streamHeight = 0

    func push(_ data: Data, ptsUs: UInt64, keyframe: Bool) {
        queue.async { [weak self] in
            guard let self else { return }
            if self.codec == .av1 {
                self.pushAv1(data, ptsUs: ptsUs, keyframe: keyframe)
                return
            }
            let nals = AnnexB.split(data)
            if self.format == nil {
                guard keyframe || self.frames == 0, !nals.isEmpty else { return }
                guard let format = self.buildFormat(from: nals, codec: self.codec) else {
                    return
                }
                self.format = format
                self.makeSession(format)
                log("viewer: \(self.codec.name) decoder ready")
            }
            guard let format = self.format, let session = self.session else { return }
            guard let (blockBuffer, encodedSize) = try? AnnexB.makeAVCCBlockBuffer(data, codec: self.codec) else {
                self.noteFailure("AVCC block buffer conversion failed")
                return
            }
            var timing = CMSampleTimingInfo(
                duration: CMTime(value: 1, timescale: CMTimeScale(self.fps)),
                presentationTimeStamp: CMTime(value: Int64(ptsUs), timescale: 1_000_000),
                decodeTimeStamp: .invalid
            )
            var sampleSize = encodedSize
            var sampleBuffer: CMSampleBuffer?
            let status = CMSampleBufferCreateReady(
                allocator: kCFAllocatorDefault,
                dataBuffer: blockBuffer,
                formatDescription: format,
                sampleCount: 1,
                sampleTimingEntryCount: 1,
                sampleTimingArray: &timing,
                sampleSizeEntryCount: 1,
                sampleSizeArray: &sampleSize,
                sampleBufferOut: &sampleBuffer
            )
            guard status == noErr, let sampleBuffer else {
                self.noteFailure("CMSampleBufferCreateReady failed: \(status)")
                return
            }
            let output = CVImageBox()
            let decodeStatus = VTDecompressionSessionDecodeFrame(
                session,
                sampleBuffer: sampleBuffer,
                flags: [],
                infoFlagsOut: nil
            ) { status, _, imageBuffer, _, _ in
                output.status = status
                output.image = imageBuffer
            }
            if decodeStatus != noErr {
                self.noteFailure("VTDecompressionSessionDecodeFrame failed: \(decodeStatus)")
                return
            }
            VTDecompressionSessionWaitForAsynchronousFrames(session)
            guard output.status == noErr, let imageBuffer = output.image else {
                self.noteFailure("decode produced no picture (\(output.status))")
                return
            }
            var image: CGImage?
            let imageStatus = VTCreateCGImageFromCVPixelBuffer(
                imageBuffer,
                options: nil,
                imageOut: &image
            )
            guard imageStatus == noErr, let image else {
                self.noteFailure("VTCreateCGImageFromCVPixelBuffer failed: \(imageStatus)")
                return
            }
            if self.frames == 0 {
                log("viewer: first picture \(image.width)x\(image.height) pts=\(ptsUs) key=\(keyframe)")
            }
            self.frames += 1
            if keyframe { self.keyframes += 1 }
            DispatchQueue.main.async { [weak self] in
                self?.contentLayer.contents = image
            }
            let now = Date()
            if now.timeIntervalSince(self.lastLog) >= 2 {
                log("viewer: frames=\(self.frames) keyframes=\(self.keyframes)")
                self.lastLog = now
            }
        }
    }

    /// AV1 samples are OBU temporal units, not Annex-B. VideoToolbox wants the
    /// OBUs as-is: no start codes, no length prefixes. The keyframe's sequence
    /// header builds the `av1C` record the format description carries.
    private func pushAv1(_ data: Data, ptsUs: UInt64, keyframe: Bool) {
        if keyframe {
            let header = Av1.sequenceHeader(data)
            if format == nil || (header != nil && header != av1SequenceHeader) {
                guard let header,
                      let record = Av1.codecConfigurationRecord(sequenceHeaderObu: header)
                else {
                    noteFailure("AV1 keyframe has no usable sequence header")
                    return
                }
                guard let newFormat = makeAv1Format(record: record) else { return }
                format = newFormat
                av1SequenceHeader = header
                makeSession(newFormat)
                log("viewer: AV1 decoder ready")
            }
        }
        guard let format, let session else { return }
        let encoded = Av1.sampleData(data)
        guard let blockBuffer = Self.makeRawBlockBuffer(encoded) else {
            noteFailure("AV1 block buffer creation failed")
            return
        }
        var timing = CMSampleTimingInfo(
            duration: CMTime(value: 1, timescale: CMTimeScale(fps)),
            presentationTimeStamp: CMTime(value: Int64(ptsUs), timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )
        var sampleSize = encoded.count
        var sampleBuffer: CMSampleBuffer?
        let status = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: blockBuffer,
            formatDescription: format,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )
        guard status == noErr, let sampleBuffer else {
            noteFailure("CMSampleBufferCreateReady failed: \(status)")
            return
        }
        decode(sampleBuffer, ptsUs: ptsUs, keyframe: keyframe)
    }

    private func makeAv1Format(record: Data) -> CMVideoFormatDescription? {
        let atoms: [CFString: Any] = ["av1C" as CFString: record]
        let extensions: [CFString: Any] = [
            kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: atoms,
        ]
        var description: CMVideoFormatDescription?
        let status = CMVideoFormatDescriptionCreate(
            allocator: kCFAllocatorDefault,
            codecType: codec.codecType,
            width: Int32(streamWidth),
            height: Int32(streamHeight),
            extensions: extensions as CFDictionary,
            formatDescriptionOut: &description
        )
        guard status == noErr, let description else {
            noteFailure("AV1 format description failed: \(status)")
            return nil
        }
        return description
    }

    private static func makeRawBlockBuffer(_ data: Data) -> CMBlockBuffer? {
        guard !data.isEmpty else { return nil }
        var block: CMBlockBuffer?
        let status = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: data.count,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: data.count,
            flags: kCMBlockBufferAssureMemoryNowFlag,
            blockBufferOut: &block
        )
        guard status == kCMBlockBufferNoErr, let block else { return nil }
        var lengthAtOffset = 0
        var totalLength = 0
        var pointer: UnsafeMutablePointer<Int8>?
        let pointerStatus = CMBlockBufferGetDataPointer(
            block,
            atOffset: 0,
            lengthAtOffsetOut: &lengthAtOffset,
            totalLengthOut: &totalLength,
            dataPointerOut: &pointer
        )
        guard pointerStatus == kCMBlockBufferNoErr, let pointer else { return nil }
        data.copyBytes(
            to: UnsafeMutableRawPointer(pointer).assumingMemoryBound(to: UInt8.self),
            count: data.count
        )
        return block
    }

    /// Decodes one sample buffer and presents the picture. Shared by the
    /// Annex-B and AV1 paths; both hand VideoToolbox a ready sample.
    private func decode(_ sampleBuffer: CMSampleBuffer, ptsUs: UInt64, keyframe: Bool) {
        guard let session else { return }
        let output = CVImageBox()
        let decodeStatus = VTDecompressionSessionDecodeFrame(
            session,
            sampleBuffer: sampleBuffer,
            flags: [],
            infoFlagsOut: nil
        ) { status, _, imageBuffer, _, _ in
            output.status = status
            output.image = imageBuffer
        }
        if decodeStatus != noErr {
            noteFailure("VTDecompressionSessionDecodeFrame failed: \(decodeStatus)")
            return
        }
        VTDecompressionSessionWaitForAsynchronousFrames(session)
        guard output.status == noErr, let imageBuffer = output.image else {
            noteFailure("decode produced no picture (\(output.status))")
            return
        }
        var image: CGImage?
        let imageStatus = VTCreateCGImageFromCVPixelBuffer(
            imageBuffer,
            options: nil,
            imageOut: &image
        )
        guard imageStatus == noErr, let image else {
            noteFailure("VTCreateCGImageFromCVPixelBuffer failed: \(imageStatus)")
            return
        }
        if frames == 0 {
            log("viewer: first picture \(image.width)x\(image.height) pts=\(ptsUs) key=\(keyframe)")
        }
        frames += 1
        if keyframe { keyframes += 1 }
        DispatchQueue.main.async { [weak self] in
            self?.contentLayer.contents = image
        }
        let now = Date()
        if now.timeIntervalSince(lastLog) >= 2 {
            log("viewer: frames=\(frames) keyframes=\(keyframes)")
            lastLog = now
        }
    }

    private func makeSession(_ format: CMVideoFormatDescription) {
        if let session {
            VTDecompressionSessionInvalidate(session)
        }
        session = nil
        var created: VTDecompressionSession?
        let status = VTDecompressionSessionCreate(
            allocator: kCFAllocatorDefault,
            formatDescription: format,
            decoderSpecification: nil,
            imageBufferAttributes: nil,
            outputCallback: nil,
            decompressionSessionOut: &created
        )
        if status != noErr {
            noteFailure("VTDecompressionSessionCreate failed: \(status)")
            return
        }
        session = created
    }

    private func resetDecoder() {
        if let session {
            VTDecompressionSessionInvalidate(session)
        }
        session = nil
        format = nil
        av1SequenceHeader = nil
        frames = 0
    }

    private func buildFormat(from nals: [Data], codec: OynaStreamCore.VideoCodec) -> CMVideoFormatDescription? {
        let parameterSets = codec.parameterSetTypes.compactMap { type in
            nals.first { $0.first.map(codec.nalType) == type }
        }
        guard parameterSets.count == codec.parameterSetTypes.count else {
            noteFailure("keyframe has no complete \(codec.name) parameter sets")
            return nil
        }
        var allocations: [UnsafeMutablePointer<UInt8>] = []
        defer { for pointer in allocations { pointer.deallocate() } }
        var pointers: [UnsafePointer<UInt8>] = []
        var sizes: [Int] = []
        for set in parameterSets {
            let pointer = UnsafeMutablePointer<UInt8>.allocate(capacity: set.count)
            set.copyBytes(to: pointer, count: set.count)
            allocations.append(pointer)
            pointers.append(UnsafePointer(pointer))
            sizes.append(set.count)
        }
        var description: CMVideoFormatDescription?
        let status = pointers.withUnsafeBufferPointer { pointerBuffer in
            sizes.withUnsafeBufferPointer { sizeBuffer in
                switch codec {
                case .hevc:
                    return CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                        allocator: kCFAllocatorDefault,
                        parameterSetCount: parameterSets.count,
                        parameterSetPointers: pointerBuffer.baseAddress!,
                        parameterSetSizes: sizeBuffer.baseAddress!,
                        nalUnitHeaderLength: 4,
                        extensions: nil,
                        formatDescriptionOut: &description
                    )
                case .h264:
                    return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                        allocator: kCFAllocatorDefault,
                        parameterSetCount: parameterSets.count,
                        parameterSetPointers: pointerBuffer.baseAddress!,
                        parameterSetSizes: sizeBuffer.baseAddress!,
                        nalUnitHeaderLength: 4,
                        formatDescriptionOut: &description
                    )
                case .av1:
                    return -1 // AV1 builds its format in makeAv1Format, never here.
                }
            }
        }
        guard status == noErr, let description else {
            noteFailure("format description failed: \(status)")
            return nil
        }
        return description
    }

    private func noteFailure(_ message: String) {
        let now = Date()
        guard now.timeIntervalSince(lastFailure) >= 2 else { return }
        lastFailure = now
        log("viewer: \(message)")
    }
}

/// Carries one decode result out of VideoToolbox's output block.
private final class CVImageBox: @unchecked Sendable {
    var status: OSStatus = noErr
    var image: CVImageBuffer?
}

/// The session window's content: decoded video plus pointer and key input.
final class ViewerVideoView: NSView {
    let renderer = ViewerRenderer()
    var inputWidth: CGFloat = 2560
    var inputHeight: CGFloat = 1440
    var onPointer: ((UInt16, UInt16, UInt8, UInt8, Int16, Int16) -> Void)?
    var onKey: ((Bool, UInt32) -> Void)?
    /// Files dropped on the picture are offered to the remote computer.
    var onFiles: (([URL]) -> Void)?
    private var buttons: UInt8 = 0
    private var trackingArea: NSTrackingArea?

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        renderer.attach(to: self)
        registerForDraggedTypes([.fileURL])
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override var acceptsFirstResponder: Bool { true }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea { removeTrackingArea(trackingArea) }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.activeInKeyWindow, .mouseMoved, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    override func layout() {
        super.layout()
        renderer.layout(in: self)
    }

    // MARK: - File drop

    private func fileURLs(_ info: NSDraggingInfo) -> [URL] {
        let options: [NSPasteboard.ReadingOptionKey: Any] = [.urlReadingFileURLsOnly: true]
        let items = info.draggingPasteboard.readObjects(
            forClasses: [NSURL.self],
            options: options
        )
        return (items as? [URL]) ?? []
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        let urls = fileURLs(sender)
        return urls.isEmpty ? [] : .copy
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        fileURLs(sender).isEmpty ? [] : .copy
    }

    override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
        !fileURLs(sender).isEmpty
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let urls = fileURLs(sender)
        guard !urls.isEmpty, let onFiles else { return false }
        onFiles(urls)
        return true
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        needsLayout = true
        layoutSubtreeIfNeeded()
        renderer.layout(in: self)
    }

    private func remotePoint(for event: NSEvent) -> (UInt16, UInt16)? {
        guard inputWidth > 0, inputHeight > 0, bounds.width > 0, bounds.height > 0 else {
            return nil
        }
        let scale = min(bounds.width / inputWidth, bounds.height / inputHeight)
        let shownWidth = inputWidth * scale
        let shownHeight = inputHeight * scale
        let originX = (bounds.width - shownWidth) / 2
        let originY = (bounds.height - shownHeight) / 2
        let point = convert(event.locationInWindow, from: nil)
        let nx = (point.x - originX) / max(1, shownWidth)
        let ny = (point.y - originY) / max(1, shownHeight)
        guard nx >= 0, nx <= 1, ny >= 0, ny <= 1 else { return nil }
        let x = UInt16((nx * inputWidth).rounded().clamped(to: 0...inputWidth))
        let y = UInt16(((1 - ny) * inputHeight).rounded().clamped(to: 0...inputHeight))
        return (x, y)
    }

    private func send(_ event: NSEvent, action: UInt8) {
        guard let (x, y) = remotePoint(for: event) else {
            Self.noteInput("pointer outside the picture (\(event.type.rawValue))")
            return
        }
        Self.noteInput("pointer x=\(x) y=\(y) buttons=\(buttons) action=\(action)")
        onPointer?(x, y, buttons, action, 0, 0)
    }

    /// Rate-limited input logging, enabled with `OYNA_VIEWER_INPUT_LOG=1`
    /// when a session's pointer or keyboard needs diagnosing. Off by default:
    /// a normal session would otherwise write a line every couple of seconds.
    private static var inputCount = 0
    private static var lastInput = Date.distantPast
    static func noteInput(_ text: String) {
        guard ProcessInfo.processInfo.environment["OYNA_VIEWER_INPUT_LOG"] != nil else {
            return
        }
        inputCount += 1
        let now = Date()
        guard inputCount <= 5 || now.timeIntervalSince(lastInput) >= 2 else { return }
        lastInput = now
        log("viewer: \(text)")
    }

    private func buttonBit(for event: NSEvent) -> UInt8 {
        switch event.buttonNumber {
        case 0: return 1
        case 1: return 2
        default: return 4
        }
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        buttons |= buttonBit(for: event)
        send(event, action: 1)
    }

    override func mouseUp(with event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event, action: 2)
    }

    override func rightMouseDown(with event: NSEvent) {
        buttons |= buttonBit(for: event)
        send(event, action: 1)
    }

    override func rightMouseUp(with event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event, action: 2)
    }

    override func otherMouseDown(with event: NSEvent) {
        buttons |= buttonBit(for: event)
        send(event, action: 1)
    }

    override func otherMouseUp(with event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event, action: 2)
    }

    override func mouseMoved(with event: NSEvent) { send(event, action: 0) }
    override func mouseDragged(with event: NSEvent) { send(event, action: 0) }
    override func rightMouseDragged(with event: NSEvent) { send(event, action: 0) }
    override func otherMouseDragged(with event: NSEvent) { send(event, action: 0) }

    override func scrollWheel(with event: NSEvent) {
        guard let (x, y) = remotePoint(for: event) else { return }
        let scrollX = Int16(event.scrollingDeltaX.rounded().clamped(to: -32768...32767))
        let scrollY = Int16(event.scrollingDeltaY.rounded().clamped(to: -32768...32767))
        onPointer?(x, y, buttons, 3, scrollX, scrollY)
    }

    override func keyDown(with event: NSEvent) {
        guard let keysym = event.keysym else {
            Self.noteInput("key \(event.keyCode) has no keysym")
            return
        }
        Self.noteInput("key down \(event.keyCode) keysym=\(keysym)")
        onKey?(true, keysym)
    }

    override func keyUp(with event: NSEvent) {
        guard let keysym = event.keysym else { return }
        Self.noteInput("key up \(event.keyCode) keysym=\(keysym)")
        onKey?(false, keysym)
    }

    override func flagsChanged(with event: NSEvent) {
        let down: Bool
        switch event.keyCode {
        case 56, 60: down = event.modifierFlags.contains(.shift)
        case 59, 62: down = event.modifierFlags.contains(.control)
        case 58, 61: down = event.modifierFlags.contains(.option)
        case 55, 54: down = event.modifierFlags.contains(.command)
        default: return
        }
        guard let keysym = event.keysym else { return }
        onKey?(down, keysym)
    }
}

private extension NSEvent {
    /// X11 keysym for this event, the vocabulary both hosts inject.
    var keysym: UInt32? {
        switch keyCode {
        case 36: return 0xff0d // Return
        case 48: return 0xff09 // Tab
        case 51: return 0xff08 // Backspace
        case 53: return 0xff1b // Escape
        case 76: return 0xff8d // Keypad Enter
        case 117: return 0xffff // Forward Delete
        case 114: return 0xff63 // Insert / Help
        case 115: return 0xff50 // Home
        case 119: return 0xff57 // End
        case 116: return 0xff55 // Page Up
        case 121: return 0xff56 // Page Down
        case 123: return 0xff51 // Left
        case 124: return 0xff53 // Right
        case 125: return 0xff54 // Down
        case 126: return 0xff52 // Up
        case 122: return 0xffbe // F1
        case 120: return 0xffbf // F2
        case 99: return 0xffc0 // F3
        case 118: return 0xffc1 // F4
        case 96: return 0xffc2 // F5
        case 97: return 0xffc3 // F6
        case 98: return 0xffc4 // F7
        case 100: return 0xffc5 // F8
        case 101: return 0xffc6 // F9
        case 109: return 0xffc7 // F10
        case 103: return 0xffc8 // F11
        case 111: return 0xffc9 // F12
        case 56, 60: return 0xffe1 // Shift
        case 59, 62: return 0xffe3 // Control
        case 58, 61: return 0xffe9 // Option
        case 55, 54: return 0xffe7 // Command -> Meta
        default:
            guard let scalar = charactersIgnoringModifiers?.unicodeScalars.first else {
                return nil
            }
            return scalar.value
        }
    }
}

extension Comparable {
    func clamped(to range: ClosedRange<Self>) -> Self {
        min(max(self, range.lowerBound), range.upperBound)
    }
}
