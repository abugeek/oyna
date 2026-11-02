import CoreVideo
import Dispatch
import Foundation

/// Runs the encoder off ScreenCaptureKit's delivery queue.
///
/// `VTCompressionSessionEncodeFrame` is not free: on this Mac a 1440p HEVC
/// frame spends about 11 ms inside the call, out of a 16.7 ms budget at 60 fps.
/// Calling it inline from `SCStreamOutput` leaves almost no slack, and any extra
/// delay makes ScreenCaptureKit skip frames — which the viewer sees as a frozen
/// picture while the Mac's own screen stays smooth.
///
/// The gate keeps at most one waiting frame and encodes on its own serial queue.
/// A frame that arrives while the encoder is busy replaces the waiting one, so
/// the queue never grows and latency never accumulates: the session degrades to
/// the encoder's real throughput and recovers the moment motion stops.
final class EncodeGate {
    private let queue = DispatchQueue(label: "oyna.encode", qos: .userInteractive)
    private let lock = NSLock()
    private let encode: (CVPixelBuffer, UInt64, UInt64) -> Void

    private var pending: (buffer: CVPixelBuffer, ptsMicros: UInt64, hostMicros: UInt64)?
    private var running = false
    private var dropped: UInt64 = 0
    private var submitted: UInt64 = 0
    private var lastReport = Date()

    /// `encode` receives the frame, its presentation time and the host clock at
    /// submission, so latency figures stay honest after the hand-off.
    init(encode: @escaping (CVPixelBuffer, UInt64, UInt64) -> Void) {
        self.encode = encode
    }

    func submit(_ buffer: CVPixelBuffer, ptsMicros: UInt64, hostMicros: UInt64) {
        lock.lock()
        if pending != nil {
            dropped &+= 1
        }
        submitted &+= 1
        pending = (buffer, ptsMicros, hostMicros)
        let now = Date()
        let report = now.timeIntervalSince(lastReport) >= 5.0
        if report {
            lastReport = now
        }
        let droppedNow = dropped
        let submittedNow = submitted
        if report {
            dropped = 0
            submitted = 0
        }
        if running {
            lock.unlock()
            return
        }
        running = true
        lock.unlock()

        if report {
            log("encode gate: \(submittedNow) frames, \(droppedNow) replaced while the encoder was busy")
        }
        queue.async { [weak self] in self?.drain() }
    }

    /// Stops accepting frames and waits for the in-flight encode to finish so a
    /// session teardown cannot free the encoder under a running frame.
    func stop() {
        lock.lock()
        pending = nil
        lock.unlock()
        queue.sync {}
    }

    private func drain() {
        while true {
            lock.lock()
            guard let next = pending else {
                running = false
                lock.unlock()
                return
            }
            pending = nil
            lock.unlock()
            encode(next.buffer, next.ptsMicros, next.hostMicros)
        }
    }
}
