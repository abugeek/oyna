import CoreVideo
import Foundation

/// Host-side cadence pacer with a dedicated encode queue.
///
/// ScreenCaptureKit can deliver fewer complete frames than the negotiated rate
/// on a static or lightly animated desktop. This pacer keeps only the newest
/// captured frame and emits at the negotiated cadence. Repeated frames are
/// copied into a CVPixelBuffer pool; VideoToolbox must never receive the same
/// buffer twice concurrently. A bounded `emitted - encoded` count prevents a
/// slow encoder from accumulating an unbounded queue.
final class FramePacer {
    private let lock = NSLock()
    private let queue = DispatchQueue(label: "orchardpane.frame-pacer", qos: .userInteractive)
    private let encodeQueue = DispatchQueue(label: "orchardpane.frame-encode", qos: .userInteractive)
    private let emit: (CVPixelBuffer, UInt64, UInt32) -> Void
    private let maxInFlight: Int
    private var fps: Int
    private var timer: DispatchSourceTimer?
    private var pending: CVPixelBuffer?
    private var pendingCaptureUs: UInt32 = 0
    private var last: CVPixelBuffer?
    private var lastRealNs: UInt64 = 0
    private var emitted: UInt64 = 0
    private var encoded: UInt64 = 0
    /// Written on `queue` and read on the capture queue (`submit`), so every
    /// access holds `lock`.
    private var running = false
    /// Owned by `encodeQueue` (`copyBuffer`); reset on `encodeQueue` in `stop`.
    private var pool: CVPixelBufferPool?
    private var poolWidth = 0
    private var poolHeight = 0
    private var poolFormat: OSType = 0
    private var ticks: UInt64 = 0
    private var lastLogNs: UInt64 = 0
    private var activity: NSObjectProtocol?

    init(fps: Int, maxInFlight: Int = 4, emit: @escaping (CVPixelBuffer, UInt64, UInt32) -> Void) {
        self.fps = max(1, fps)
        self.maxInFlight = max(1, maxInFlight)
        self.emit = emit
    }

    func start() {
        activity = ProcessInfo.processInfo.beginActivity(
            options: [.userInitiated, .latencyCritical],
            reason: "low-latency OrchardPane capture pacing"
        )
        queue.async { [weak self] in
            guard let self else { return }
            self.setRunning(true)
            self.restartTimer()
        }
    }

    /// Called from ScreenCaptureKit's serial capture queue.
    func submit(_ buffer: CVPixelBuffer, captureUs: UInt32) {
        let now = DispatchTime.now().uptimeNanoseconds
        lock.lock()
        guard running else {
            lock.unlock()
            return
        }
        pending = buffer
        pendingCaptureUs = captureUs
        lastRealNs = now
        lock.unlock()
    }

    /// Called when VideoToolbox delivers an encoded frame.
    func noteEncoded() {
        lock.lock()
        encoded &+= 1
        lock.unlock()
    }

    func setFrameRate(_ fps: Int) {
        queue.async { [weak self] in
            guard let self else { return }
            self.fps = max(1, fps)
            guard self.isRunning else { return }
            self.restartTimer()
        }
    }

    func stop() {
        queue.sync {
            setRunning(false)
            timer?.cancel()
            timer = nil
            lock.lock()
            pending = nil
            last = nil
            lastRealNs = 0
            lock.unlock()
        }
        // The pool is only read and written on the encode queue. Reset it
        // there, after the queued encodes have drained, instead of from this
        // thread while `copyBuffer` may still read it (SWIFT-03).
        encodeQueue.sync {
            pool = nil
            poolWidth = 0
            poolHeight = 0
            poolFormat = 0
        }
        if let activity {
            ProcessInfo.processInfo.endActivity(activity)
            self.activity = nil
        }
    }

    private func setRunning(_ value: Bool) {
        lock.lock()
        running = value
        lock.unlock()
    }

    private var isRunning: Bool {
        lock.lock()
        defer { lock.unlock() }
        return running
    }

    private func restartTimer() {
        timer?.cancel()
        timer = nil
        // Deliberate second guard, not a bug: Server.startStream only creates a
        // pacer for `steadyCadence && fps <= 60`, and above 60 fps the capture
        // callbacks drive the encoder directly. This also stops a pacer that
        // was running at 60 Hz before a rate change, so one frame is never
        // emitted twice. Do not remove it.
        guard isRunning, fps <= 60 else { return }
        let intervalNs = 1_000_000_000 / max(1, fps)
        let timer = DispatchSource.makeTimerSource(flags: .strict, queue: queue)
        timer.schedule(
            deadline: .now() + .nanoseconds(intervalNs),
            repeating: .nanoseconds(intervalNs),
            leeway: .nanoseconds(0)
        )
        timer.setEventHandler { [weak self] in self?.tick() }
        self.timer = timer
        timer.resume()
    }

    private func tick() {
        let now = DispatchTime.now().uptimeNanoseconds
        let intervalNs = UInt64(1_000_000_000 / max(1, fps))
        ticks &+= 1
        if lastLogNs == 0 { lastLogNs = now }
        if now &- lastLogNs >= 1_000_000_000 {
            lock.lock()
            let sent = emitted
            let done = encoded
            lock.unlock()
            log("pacer ticks=\(ticks) emitted=\(sent) encoded=\(done) fps=\(fps)")
            ticks = 0
            lastLogNs = now
        }
        lock.lock()
        guard emitted &- encoded < UInt64(maxInFlight) else {
            lock.unlock()
            return
        }
        let pendingFrame = pending
        pending = nil
        let pendingCaptureUs = self.pendingCaptureUs
        self.pendingCaptureUs = 0
        let lastFrame = last
        let withinWindow = lastFrame != nil && lastRealNs != 0 && now &- lastRealNs <= 4 * intervalNs
        lock.unlock()

        if let pendingFrame {
            lock.lock()
            last = pendingFrame
            lastRealNs = now
            emitted &+= 1
            lock.unlock()
            let pts = now / 1_000
            encodeQueue.async { [weak self] in
                self?.emit(pendingFrame, pts, pendingCaptureUs)
            }
            return
        }
        guard withinWindow, let lastFrame else { return }
        lock.lock()
        guard emitted &- encoded < UInt64(maxInFlight) else {
            lock.unlock()
            return
        }
        emitted &+= 1
        lock.unlock()
        let pts = now / 1_000
        encodeQueue.async { [weak self] in
            guard let self else { return }
            let copyStartUs = hostMonotonicMicros()
            guard let copied = self.copyBuffer(lastFrame) else {
                self.lock.lock()
                self.emitted &-= 1
                self.lock.unlock()
                return
            }
            // A repeated frame pays the pool copy in the capture stage.
            let copyEndUs = hostMonotonicMicros()
            let copyUs = copyEndUs >= copyStartUs ? copyEndUs - copyStartUs : 0
            self.emit(copied, pts, UInt32(clamping: copyUs))
        }
    }

    private func copyBuffer(_ source: CVPixelBuffer) -> CVPixelBuffer? {
        let width = CVPixelBufferGetWidth(source)
        let height = CVPixelBufferGetHeight(source)
        let format = CVPixelBufferGetPixelFormatType(source)
        if pool == nil || poolWidth != width || poolHeight != height || poolFormat != format {
            let attributes: [CFString: Any] = [
                kCVPixelBufferPixelFormatTypeKey: format,
                kCVPixelBufferWidthKey: width,
                kCVPixelBufferHeightKey: height,
                kCVPixelBufferIOSurfacePropertiesKey: [:] as [String: Any],
            ]
            var newPool: CVPixelBufferPool?
            let status = CVPixelBufferPoolCreate(
                kCFAllocatorDefault,
                nil,
                attributes as CFDictionary,
                &newPool
            )
            guard status == kCVReturnSuccess, let newPool else { return nil }
            pool = newPool
            poolWidth = width
            poolHeight = height
            poolFormat = format
        }
        guard let pool else { return nil }
        var destination: CVPixelBuffer?
        guard CVPixelBufferPoolCreatePixelBuffer(kCFAllocatorDefault, pool, &destination) == kCVReturnSuccess,
            let destination
        else {
            return nil
        }
        guard CVPixelBufferLockBaseAddress(source, .readOnly) == kCVReturnSuccess else {
            return nil
        }
        guard CVPixelBufferLockBaseAddress(destination, []) == kCVReturnSuccess else {
            CVPixelBufferUnlockBaseAddress(source, .readOnly)
            return nil
        }
        defer {
            CVPixelBufferUnlockBaseAddress(destination, [])
            CVPixelBufferUnlockBaseAddress(source, .readOnly)
        }

        let planes = CVPixelBufferGetPlaneCount(source)
        if planes == 0 {
            guard let src = CVPixelBufferGetBaseAddress(source),
                let dst = CVPixelBufferGetBaseAddress(destination)
            else { return nil }
            let bytes = CVPixelBufferGetDataSize(source)
            guard bytes <= CVPixelBufferGetDataSize(destination) else { return nil }
            memcpy(dst, src, bytes)
        } else {
            for plane in 0..<planes {
                guard let src = CVPixelBufferGetBaseAddressOfPlane(source, plane),
                    let dst = CVPixelBufferGetBaseAddressOfPlane(destination, plane)
                else { return nil }
                let srcStride = CVPixelBufferGetBytesPerRowOfPlane(source, plane)
                let dstStride = CVPixelBufferGetBytesPerRowOfPlane(destination, plane)
                let planeHeight = CVPixelBufferGetHeightOfPlane(source, plane)
                let copyBytes = min(srcStride, dstStride)
                for row in 0..<planeHeight {
                    memcpy(
                        dst.advanced(by: row * dstStride),
                        src.advanced(by: row * srcStride),
                        copyBytes)
                }
            }
        }
        return destination
    }
}
