import AVFoundation
import AppKit
import CoreMedia
import CoreVideo
import OynaRender
import OynaStreamCore
import VideoToolbox

/// Decodes encoded access units and presents them.
///
/// H.264 and HEVC go through `OynaRender`: the decoder's own IOSurface is drawn
/// by one Metal pass, with no CPU copy per frame (plan 09-M2). AV1 still takes
/// the older route — decode, `VTCreateCGImageFromCVPixelBuffer`, set the layer's
/// `contents` — because `OynaRender` builds its format from Annex-B parameter
/// sets and AV1 carries a sequence header instead.
///
/// The first version used `AVSampleBufferDisplayLayer`; on macOS 27 that layer
/// reports `.rendering` and `isReadyForDisplay`, but the window captures (and
/// so the person sees) black. Decoding explicitly keeps the picture in this
/// process and makes it both visible and testable from a screenshot.
final class ViewerRenderer: @unchecked Sendable {
    private let diagnose: @Sendable (String) -> Void
    let contentLayer = CALayer()
    /// The Metal surface the H.264/HEVC path draws into. A sublayer rather than
    /// the view's own layer so the AV1 path can still set `contents` on the
    /// parent.
    let metalLayer = CAMetalLayer()
    private let av1Snapshot = PictureSnapshot()
    func pictureForText() -> CGImage? {
        queue.sync { codec == .av1 ? av1Snapshot.image() : renderer?.snapshot.image() }
    }
    private let renderer: OynaRenderer?
    /// Asks the panel for the stream's rate. Without it a ProMotion display
    /// sits at 60 Hz (plan 08-M4).
    private let cadence: DisplayCadence?
    private let queue = DispatchQueue(label: "dev.oyna.viewer.video", qos: .userInteractive)
    private var session: VTDecompressionSession?
    private var format: CMVideoFormatDescription?
    private var codec: OynaStreamCore.VideoCodec = .hevc
    private var fps = 60
    private var startup: FirstFrameTrace?
    func beginStartup(_ trace: FirstFrameTrace) {
        queue.async { [weak self] in self?.startup = trace }
    }

    private var frames: UInt64 = 0
    private var keyframes: UInt64 = 0
    private var lastLog = Date()
    private var lastFailure = Date.distantPast
    private var needsKeyframe: (() -> Void)?
    /// AV1: the sequence-header OBU the current format was built from, so a
    /// mid-session change reconfigures instead of feeding stale OBUs.
    private var av1SequenceHeader: Data?

    init(diagnose: @escaping @Sendable (String) -> Void) {
        self.diagnose = diagnose
        contentLayer.backgroundColor = NSColor.black.cgColor
        contentLayer.contentsGravity = .resizeAspect
        contentLayer.magnificationFilter = .linear
        contentLayer.minificationFilter = .linear
        // The drawable is the stream's own size; the layer scales it to fit, so
        // a 1440p stream on a 1080p window is not stretched.
        metalLayer.contentsGravity = .resizeAspect
        metalLayer.isHidden = false
        renderer = try? OynaRenderer()
        if let renderer {
            renderer.attach(to: metalLayer)
        } else {
            diagnose("viewer: no Metal device; H.264 and HEVC will not draw")
        }
        cadence = DisplayCadence(layer: metalLayer)
        renderer?.onUndecodable = { [weak self] error in
            // On `queue`, like every push.
            guard let self, Date().timeIntervalSince(self.lastFailure) >= 0.5 else { return }
            self.lastFailure = Date()
            self.diagnose("viewer: a picture could not be decoded (\(error)); asking for a new key picture")
            self.needsKeyframe?()
        }
    }

    /// How to ask the other device for a picture that stands on its own.
    func askForKeyframes(_ ask: @escaping () -> Void) {
        queue.async { [weak self] in
            guard let self else { return }
            self.needsKeyframe = ask
            // The first picture can fail before the session is handed over, and
            // a still screen sends no second one.
            if self.lastFailure != .distantPast { ask() }
        }
    }

    func attach(to view: NSView) {
        view.wantsLayer = true
        contentLayer.frame = view.bounds
        metalLayer.frame = contentLayer.bounds
        contentLayer.addSublayer(metalLayer)
        view.layer = contentLayer
    }

    func layout(in view: NSView) {
        contentLayer.frame = view.bounds
        // Implicit animations would make the picture lag the window during a
        // resize.
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        metalLayer.frame = contentLayer.bounds
        CATransaction.commit()
    }

    func configure(codec: OynaStreamCore.VideoCodec, fps: Int) {
        queue.async { [weak self] in
            guard let self else { return }
            if self.codec != codec {
                self.resetDecoder()
                self.codec = codec
            }
            self.fps = max(1, fps)
            self.renderer?.configure(
                codec: codec,
                width: self.streamWidth,
                height: self.streamHeight
            )
            self.applyFrameRate(fps)
            self.diagnose("viewer: renderer configured \(codec.name) @\(fps)")
        }
    }

    /// The stream width/height, needed for the AV1 format description.
    /// `CMVideoFormatDescriptionCreate` takes them explicitly; H.264/HEVC
    /// read them from the parameter sets instead.
    func configure(codec: OynaStreamCore.VideoCodec, fps: Int, width: Int, height: Int) {
        queue.async { [weak self] in
            guard let self else { return }
            self.startup?.mark(.stream)
            if self.codec != codec {
                self.resetDecoder()
                self.codec = codec
            }
            self.fps = max(1, fps)
            self.streamWidth = width
            self.streamHeight = height
            self.renderer?.configure(codec: codec, width: width, height: height)
            self.applyFrameRate(fps)
            self.diagnose("viewer: renderer configured \(codec.name) @\(fps) \(width)x\(height)")
        }
    }

    private var streamWidth = 0
    private var streamHeight = 0

    /// Asks the display for the stream's rate and starts the cadence probe.
    ///
    /// The panel's own maximum comes from the screen the window is on, so a
    /// session moved to a 60 Hz monitor asks for 60 rather than silently
    /// showing judder.
    private func applyFrameRate(_ fps: Int) {
        guard let cadence else { return }
        let screenMax = NSScreen.screens.compactMap { $0.maximumFramesPerSecond }.max() ?? 60
        let maximum = Float(max(NSScreen.main?.maximumFramesPerSecond ?? 60, screenMax))
        let reachable = cadence.setFrameRate(fps, displayMaximum: maximum)
        cadence.start()
        if !reachable {
            self.diagnose("viewer: limited to \(Int(maximum)) fps by this display")
        }
    }

    func push(_ data: Data, ptsUs: UInt64, keyframe: Bool) {
        queue.async { [weak self] in
            guard let self else { return }
            if let trace = self.startup {
                if trace.pending { trace.mark(.video) } else { self.startup = nil }
            }
            if self.codec == .av1 {
                self.pushAv1(data, ptsUs: ptsUs, keyframe: keyframe)
                return
            }
            guard let renderer = self.renderer else { return }
            let unit = VideoAccessUnit(ptsMicroseconds: ptsUs, isKeyframe: keyframe, data: data)
            if let trace = self.startup {
                if self.frames == 0 {
                    renderer.push(unit, startup: trace, onFirstSkipped: { [weak self] in
                        self?.retryFirstPicture()
                    }, report: self.diagnose)
                } else {
                    renderer.push(unit, startup: trace, report: self.diagnose)
                }
            } else {
                renderer.push(unit)
            }
            self.frames += 1
            if keyframe { self.keyframes += 1 }
            if self.frames == 1 {
                self.diagnose("viewer: first picture pts=\(ptsUs) key=\(keyframe)")
                DispatchQueue.main.async { [weak self] in
                    self?.metalLayer.isHidden = false
                }
            }
            let now = Date()
            if now.timeIntervalSince(self.lastLog) >= 2 {
                let counters = renderer.counters
                let cadence = self.cadence?.report
                self.diagnose(
                    "viewer: frames=\(counters.frames) keyframes=\(counters.keyframes) "
                        + "dropped=\(counters.dropped) "
                        + "decode p95=\(Self.millis(counters.decodeP95Milliseconds)) "
                        + "present p95=\(Self.millis(counters.presentP95Milliseconds)) "
                        + "display=\(cadence.map { String(format: "%.0fHz", $0.measuredRefreshRate) } ?? "n/a") "
                        + "gap p99=\(cadence.map { Self.millis($0.gapP99Milliseconds) } ?? "n/a")"
                )
                self.lastLog = now
            }
        }
    }

    private func retryFirstPicture() {
        queue.asyncAfter(deadline: .now() + .milliseconds(16)) { [weak self] in
            guard let self, self.codec != .av1, let trace = self.startup else { return }
            self.renderer?.redrawFirstPicture(trace, onFirstSkipped: { [weak self] in
                self?.retryFirstPicture()
            }, report: self.diagnose)
        }
    }

    private static func millis(_ value: Double) -> String {
        String(format: "%.1fms", value)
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
                self.diagnose("viewer: AV1 decoder ready")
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
        guard output.status == noErr, let imageBuffer = output.image else {
            noteFailure("decode produced no picture (\(output.status))")
            return
        }
        let trace = startup
        trace?.mark(.decoded)
        av1Snapshot.update(imageBuffer)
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
            self.diagnose("viewer: first picture \(image.width)x\(image.height) pts=\(ptsUs) key=\(keyframe)")
        }
        frames += 1
        if keyframe { keyframes += 1 }
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            // AV1 draws through the parent layer; the Metal sublayer would
            // cover it.
            self.metalLayer.isHidden = true
            self.contentLayer.contents = image
            if let line = trace?.finish(.layer, at: CACurrentMediaTime()) { self.diagnose(line) }
        }
        let now = Date()
        if now.timeIntervalSince(lastLog) >= 2 {
            self.diagnose("viewer: frames=\(frames) keyframes=\(keyframes)")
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
            decoderSpecification: [
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder: true
            ] as CFDictionary,
            imageBufferAttributes: nil,
            outputCallback: nil,
            decompressionSessionOut: &created
        )
        if status != noErr {
            noteFailure("VTDecompressionSessionCreate failed: \(status)")
            return
        }
        if let created {
            VTSessionSetProperty(created, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        }
        session = created
    }

    private func resetDecoder() {
        av1Snapshot.update(nil)
        renderer?.snapshot.update(nil)
        if let session {
            VTDecompressionSessionInvalidate(session)
        }
        session = nil
        format = nil
        av1SequenceHeader = nil
        frames = 0
    }

    private func noteFailure(_ message: String) {
        let now = Date()
        guard now.timeIntervalSince(lastFailure) >= 2 else { return }
        lastFailure = now
        self.diagnose("viewer: \(message)")
    }
}

/// Carries one decode result out of VideoToolbox's output block.
private final class CVImageBox: @unchecked Sendable {
    var status: OSStatus = noErr
    var image: CVImageBuffer?
}
