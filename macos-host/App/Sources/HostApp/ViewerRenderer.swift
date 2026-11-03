import AVFoundation
import AppKit
import CoreMedia
import OynaHostKit
import OynaStreamCore

/// Presents encoded access units through VideoToolbox and forwards local input.
///
/// The Rust side owns the session and hands over Annex-B access units; this
/// file owns the only decoder. It is deliberately the same shape the Windows
/// presenter has (encoded in, decoded by the platform), so a decode bug is
/// never mistaken for a protocol bug.
final class ViewerRenderer: @unchecked Sendable {
    let displayLayer = AVSampleBufferDisplayLayer()
    private let queue = DispatchQueue(label: "dev.oyna.viewer.video")
    private var format: CMVideoFormatDescription?
    private var codec: OynaStreamCore.VideoCodec = .hevc
    private var fps = 60
    private var frames: UInt64 = 0
    private var keyframes: UInt64 = 0
    private var lastLog = Date()

    init() {
        displayLayer.videoGravity = .resizeAspect
        displayLayer.backgroundColor = NSColor.black.cgColor
        displayLayer.isOpaque = true
    }

    func attach(to view: NSView) {
        view.wantsLayer = true
        view.layer = CALayer()
        view.layer?.backgroundColor = NSColor.black.cgColor
        displayLayer.frame = view.bounds
        view.layer?.addSublayer(displayLayer)
    }

    func layout(in view: NSView) {
        displayLayer.frame = view.bounds
        log("viewer: video layer frame=\(view.bounds) display=\(displayLayer.bounds)")
    }

    func configure(codec: OynaStreamCore.VideoCodec, fps: Int) {
        queue.async { [weak self] in
            guard let self else { return }
            if self.codec != codec {
                self.format = nil
                self.frames = 0
            }
            self.codec = codec
            self.fps = max(1, fps)
            log("viewer: renderer configured \(codec.name) @\(fps)")
        }
    }

    func push(_ data: Data, ptsUs: UInt64, keyframe: Bool) {
        queue.async { [weak self] in
            guard let self else { return }
            let nals = AnnexB.split(data)
            if keyframe || self.format == nil {
                guard !nals.isEmpty else { return }
                if self.format == nil {
                    self.format = self.buildFormat(from: nals, codec: self.codec)
                }
                if keyframe { self.keyframes += 1 }
            }
            guard let format = self.format else { return }
            guard let (blockBuffer, encodedSize) = try? AnnexB.makeAVCCBlockBuffer(data, codec: self.codec) else {
                self.logFailure("AVCC block buffer conversion failed")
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
                self.logFailure("CMSampleBufferCreateReady failed: \(status)")
                return
            }
            CMSetAttachment(
                sampleBuffer,
                key: kCMSampleAttachmentKey_DisplayImmediately as CFString,
                value: kCFBooleanTrue,
                attachmentMode: 1
            )
            if self.frames == 0 {
                log("viewer: first frame encoded=\(encodedSize) pts=\(ptsUs) key=\(keyframe)")
            }
            self.displayLayer.enqueue(sampleBuffer)
            self.frames += 1
            if self.displayLayer.status == .failed {
                self.logFailure("display layer failed: \(String(describing: self.displayLayer.error))")
                self.displayLayer.flushAndRemoveImage()
            }
            let now = Date()
            if now.timeIntervalSince(self.lastLog) >= 2 {
                log("viewer: frames=\(self.frames) keyframes=\(self.keyframes) layer=\(self.displayLayer.status.rawValue)")
                self.lastLog = now
            }
        }
    }

    private func buildFormat(from nals: [Data], codec: OynaStreamCore.VideoCodec) -> CMVideoFormatDescription? {
        guard codec != .av1 else {
            logFailure("AV1 is not wired into the Mac viewer yet")
            return nil
        }
        let parameterSets = codec.parameterSetTypes.compactMap { type in
            nals.first { $0.first.map(codec.nalType) == type }
        }
        guard parameterSets.count == codec.parameterSetTypes.count else {
            logFailure("keyframe has no complete \(codec.name) parameter sets")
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
                    return -1
                }
            }
        }
        guard status == noErr, let description else {
            logFailure("format description failed: \(status)")
            return nil
        }
        log("viewer: \(codec.name) format description created")
        return description
    }

    private func logFailure(_ message: String) {
        let now = Date()
        if now.timeIntervalSince(lastLog) >= 2 {
            log("viewer: \(message)")
            lastLog = now
        }
    }
}

/// The session window's content: decoded video plus pointer and key input.
///
/// Coordinates are mapped from the letterboxed video rect to the host's input
/// space, the same calculation the Windows presenter does with its scale.
final class ViewerVideoView: NSView {
    let renderer = ViewerRenderer()
    var inputWidth: CGFloat = 2560
    var inputHeight: CGFloat = 1440
    var onPointer: ((UInt16, UInt16, UInt8, UInt8, Int16, Int16) -> Void)?
    var onKey: ((Bool, UInt32) -> Void)?
    private var buttons: UInt8 = 0
    private var trackingArea: NSTrackingArea?

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        renderer.attach(to: self)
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
        guard let (x, y) = remotePoint(for: event) else { return }
        onPointer?(x, y, buttons, action, 0, 0)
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
        guard let keysym = event.keysym else { return }
        onKey?(true, keysym)
    }

    override func keyUp(with event: NSEvent) {
        guard let keysym = event.keysym else { return }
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
