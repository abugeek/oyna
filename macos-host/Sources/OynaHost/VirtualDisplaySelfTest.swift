import Foundation
import CoreGraphics
import CoreVideo
import Dispatch
import ScreenCaptureKit
import OynaHostKit

/// S1 (plan 05): can a private `CGVirtualDisplay` give this Mac a screen the
/// size of a viewer window, and can ScreenCaptureKit see and capture it?
///
/// Everything here is measurement, not product code. Steps that need a person
/// or a second machine (menu bar/Dock placement, sleep/wake, the login window,
/// a resize from the real Windows viewer) are not attempted and are recorded as
/// owed in `docs/verification/phase-1-spike-virtual-display.md`.
func runVirtualDisplaySelfTest(_ options: HostOptions) throws {
    guard VirtualDisplay.isAvailable else {
        throw HostError.capture("CGVirtualDisplay SPI unavailable: \(VirtualDisplay.unavailableReason ?? "unknown")")
    }

    let logical = options.virtualDisplay ?? VirtualDisplaySize(width: 2560, height: 1440)
    let scale = options.virtualDisplayScale
    let pointsPerPixel = 1.0 / Double(scale)
    let seconds = max(1, options.seconds)

    print("selftest: S1 virtual display, \(logical) pt @\(scale)x, 60 Hz, capture \(String(format: "%.0f", seconds))s")
    let baseline = VirtualDisplay.displaysOnline()
    print("selftest: online displays before: \(list(baseline))")
    printOnlineDisplays(prefix: "selftest: before")

    let display = try VirtualDisplay.create(width: logical.width,
                                            height: logical.height,
                                            pointsPerPixel: pointsPerPixel)
    defer { display.destroy() }

    print("selftest: created id=\(display.displayID) \(display.size) pt, \(display.backingSize) px backing")
    printOnlineDisplays(prefix: "selftest: after create")
    let modeObject = CGDisplayCopyDisplayMode(display.displayID) == nil
        ? "unavailable (per-process mode cache)"
        : "available"
    print("selftest: display \(display.displayID) active=\(CGDisplayIsActive(display.displayID)) bounds=\(CGDisplayBounds(display.displayID)) modeObject=\(modeObject)")

    // 1. CGGetOnlineDisplayList sees it.
    let online = VirtualDisplay.displaysOnline()
    let appeared = online.contains(display.displayID)
    print("selftest: CGGetOnlineDisplayList after create: \(list(online)) — \(appeared ? "PASS" : "FAIL")")
    guard appeared else { throw HostError.capture("virtual display did not appear in CGGetOnlineDisplayList") }

    // 2. SCShareableContent sees it.
    let shareable = try syncShareableDisplays()
    let shareableIDs = shareable.map(\.displayID)
    let inShareable = shareableIDs.contains(display.displayID)
    print("selftest: SCShareableContent displays: \(list(shareableIDs)) — \(inShareable ? "PASS" : "FAIL")")
    guard inShareable, let scDisplay = shareable.first(where: { $0.displayID == display.displayID }) else {
        throw HostError.capture("virtual display missing from SCShareableContent")
    }

    // 3. Capture non-black frames for N seconds at the backing resolution.
    let capturer = ScreenCapturer()
    capturer.configure(display: scDisplay)
    let sink = FrameSink()
    capturer.onFrame = { buffer, _ in sink.record(buffer) }

    let backing = display.backingSize
    try startCaptureSync(capturer, width: backing.width, height: backing.height, fps: 60, showCursor: false)
    let started = Date()
    RunLoop.main.run(until: started.addingTimeInterval(seconds))

    let capture = sink.snapshot()
    let black = capture.frames - capture.nonBlackFrames
    print(String(format: "selftest: capture %dx%d for %.0fs: frames=%d nonBlack=%d black=%d meanY=%.1f meanLuma=%.1f firstBuffer=%dx%d",
                 backing.width, backing.height, seconds,
                 capture.frames, capture.nonBlackFrames, black,
                 capture.meanY, capture.meanLuma,
                 capture.firstWidth, capture.firstHeight))
    let capturePass = capture.frames > 0 && capture.nonBlackFrames > 0
    print("selftest: SCStream non-black frames — \(capturePass ? "PASS" : "FAIL")")
    guard capturePass else {
        throw HostError.capture("SCStream captured \(capture.frames) frames, \(capture.nonBlackFrames) non-black")
    }

    // 4. Resize timings: apply -> first captured frame at the new size.
    let sizes = resizePlan()
    var samples: [Double] = []
    var timeouts = 0
    for (index, size) in sizes.enumerated() {
        let expectedBacking = VirtualDisplaySize(
            width: Int((Double(size.width) / pointsPerPixel).rounded()),
            height: Int((Double(size.height) / pointsPerPixel).rounded()))
        let wait = sink.expect(expectedBacking)
        let start = DispatchTime.now().uptimeNanoseconds
        do {
            try display.apply(size: size)
            let actual = display.backingSize
            try syncUpdateCaptureSize(capturer, width: actual.width, height: actual.height)
            if wait.wait(timeout: .now() + 5) == .success {
                let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000
                samples.append(elapsed)
                print(String(format: "selftest: resize %2d %@ pt (%dx%d px) %.1f ms, firstFrameMeanY=%.1f",
                             index + 1, size.description, actual.width, actual.height, elapsed,
                             sink.lastMatchedMeanY()))
            } else {
                timeouts += 1
                print("selftest: resize \(index + 1) \(size) pt — TIMEOUT after 5000 ms")
            }
        } catch {
            timeouts += 1
            print("selftest: resize \(index + 1) \(size) pt — FAILED: \(error)")
        }
    }
    let p95 = percentile(samples, 0.95)
    print(String(format: "selftest: resize switches=%d timeouts=%d min=%.1fms median=%.1fms p95=%.1fms max=%.1fms",
                 samples.count, timeouts,
                 samples.min() ?? 0, percentile(samples, 0.5), p95, samples.max() ?? 0))
    print("selftest: resize apply-to-first-frame p95 <= 1000 ms — \(p95 > 0 && p95 <= 1000 ? "PASS" : "FAIL")")

    // The plan's upper clamp is 3840x2160. macOS 27.2 does not activate a
    // 3840-wide display (created or resized) while 3832/3841 do; probe it last
    // because a failed probe leaves the display inactive.
    for size in limitProbePlan() {
        let expectedBacking = VirtualDisplaySize(
            width: Int((Double(size.width) / pointsPerPixel).rounded()),
            height: Int((Double(size.height) / pointsPerPixel).rounded()))
        let wait = sink.expect(expectedBacking)
        let start = DispatchTime.now().uptimeNanoseconds
        do {
            try display.apply(size: size)
            if wait.wait(timeout: .now() + 3) == .success {
                let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000
                print(String(format: "selftest: limit %@ pt (%dx%d px) ACTIVE %.1f ms firstFrameMeanY=%.1f",
                             size.description, expectedBacking.width, expectedBacking.height,
                             elapsed, sink.lastMatchedMeanY()))
            } else {
                print("selftest: limit \(size) pt — display accepted the mode but no frame arrived in 3000 ms (FAIL)")
            }
        } catch {
            print("selftest: limit \(size) pt — FAILED: \(error)")
        }
    }

    stopCaptureSync(capturer)

    // 5. No leaked displays after repeated create/destroy.
    let createdID = display.displayID
    display.destroy()
    Thread.sleep(forTimeInterval: 0.5)
    let afterDestroy = VirtualDisplay.displaysOnline()
    print("selftest: online displays after destroy: \(list(afterDestroy)) — \(afterDestroy.contains(createdID) ? "FAIL (still online)" : "PASS")")

    var leaked: [CGDirectDisplayID] = []
    let cycles = 10
    for index in 0..<cycles {
        let reused = try VirtualDisplay.create(width: logical.width,
                                               height: logical.height,
                                               pointsPerPixel: pointsPerPixel)
        let id = reused.displayID
        reused.destroy()
        Thread.sleep(forTimeInterval: 0.26)
        let current = VirtualDisplay.displaysOnline()
        if current.contains(id) || !Set(current).isSubset(of: Set(baseline)) {
            leaked.append(id)
            print("selftest: cycle \(index + 1) left \(list(current)) (expected \(list(baseline)))")
        }
    }
    print("selftest: create/destroy \(cycles) cycles: leaked=\(list(leaked)) — \(leaked.isEmpty ? "PASS" : "FAIL")")

    let final = VirtualDisplay.displaysOnline()
    print("selftest: online displays at end: \(list(final))")

    print("selftest: OWED (needs a person or a second machine): main-display placement / menu bar and Dock, sleep/wake, screen lock, login window, resize from the Windows viewer")
    print("selftest: done")
}

/// The list ScreenCaptureKit offers, from sync code.
private func syncShareableDisplays() throws -> [SCDisplay] {
    let semaphore = DispatchSemaphore(value: 0)
    let box = Box<[SCDisplay]>()
    Task {
        do {
            box.set(.success(try await ScreenCapturer.availableDisplays()))
        } catch {
            box.set(.failure(error))
        }
        semaphore.signal()
    }
    semaphore.wait()
    guard let finished = box.get() else {
        throw HostError.capture("SCShareableContent did not complete")
    }
    return try finished.get()
}

/// Minimal lock-box for one async-to-sync hop in this file (the kit's version
/// is internal to OynaHostKit).
private final class Box<Value>: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Result<Value, Error>?

    func set(_ result: Result<Value, Error>) {
        lock.lock()
        value = result
        lock.unlock()
    }

    func get() -> Result<Value, Error>? {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}

/// 13 deterministic sizes between 1024x640 and 2560x1600. Not random: a run
/// has to be repeatable and comparable with the next one. 3840-wide modes are
/// not in the timing set because macOS 27.2 deactivates the display on them;
/// they are probed separately at the end.
private func resizePlan() -> [VirtualDisplaySize] {
    [
        VirtualDisplaySize(width: 1024, height: 640),
        VirtualDisplaySize(width: 1280, height: 720),
        VirtualDisplaySize(width: 1440, height: 900),
        VirtualDisplaySize(width: 1536, height: 864),
        VirtualDisplaySize(width: 1600, height: 900),
        VirtualDisplaySize(width: 1728, height: 1080),
        VirtualDisplaySize(width: 1920, height: 1080),
        VirtualDisplaySize(width: 1920, height: 1200),
        VirtualDisplaySize(width: 2048, height: 1152),
        VirtualDisplaySize(width: 2304, height: 1296),
        VirtualDisplaySize(width: 2560, height: 1440),
        VirtualDisplaySize(width: 2560, height: 1600),
        VirtualDisplaySize(width: 3072, height: 1728),
        VirtualDisplaySize(width: 3200, height: 1800),
        VirtualDisplaySize(width: 3328, height: 1872),
        VirtualDisplaySize(width: 3584, height: 2016),
    ]
}

/// Sizes at the top of the plan's clamp, probed after the timing loop because
/// the wider ones can take the display down for the rest of the run.
private func limitProbePlan() -> [VirtualDisplaySize] {
    [
        VirtualDisplaySize(width: 3832, height: 2152),
        VirtualDisplaySize(width: 3840, height: 2160),
    ]
}

private func percentile(_ values: [Double], _ fraction: Double) -> Double {
    guard !values.isEmpty else { return 0 }
    let sorted = values.sorted()
    let index = min(sorted.count - 1, Int((Double(sorted.count) * fraction).rounded(.up)) - 1)
    return sorted[max(0, index)]
}

private func list(_ ids: [CGDirectDisplayID]) -> String {
    "[" + ids.map(String.init).joined(separator: ", ") + "]"
}

/// Counts frames and samples the luma plane sparsely. ScreenCaptureKit hands
/// back 420v, so plane 0 is Y in 16...235 video range.
private final class FrameSink {
    private struct Expected {
        let size: VirtualDisplaySize
        let semaphore: DispatchSemaphore
    }

    private let lock = NSLock()
    private var expected: Expected?
    private var frames = 0
    private var nonBlackFrames = 0
    private var totalMeanY = 0.0
    private var totalMeanLuma = 0.0
    private var firstWidth = 0
    private var firstHeight = 0
    private var matchedMeanY = 0.0

    func expect(_ size: VirtualDisplaySize) -> DispatchSemaphore {
        let semaphore = DispatchSemaphore(value: 0)
        lock.lock()
        expected = Expected(size: size, semaphore: semaphore)
        lock.unlock()
        return semaphore
    }

    func record(_ buffer: CVPixelBuffer) {
        let width = CVPixelBufferGetWidth(buffer)
        let height = CVPixelBufferGetHeight(buffer)
        let mean = Self.meanY(buffer)
        let luma = Self.videoRangeLuma(mean)

        lock.lock()
        if frames == 0 {
            firstWidth = width
            firstHeight = height
        }
        frames += 1
        // Video-range black is Y=16; anything clearly above that is a drawn
        // desktop rather than an empty framebuffer.
        if mean > 32 { nonBlackFrames += 1 }
        totalMeanY += mean
        totalMeanLuma += luma
        var fired: DispatchSemaphore?
        // A frame that arrives while WindowServer is still re-flowing the
        // desktop can be exactly video black. "New size on screen" means a
        // frame at the new size that is not black; otherwise a fast black
        // transitional frame would make the resize look quicker than it is.
        if let waiting = expected,
           waiting.size.width == width, waiting.size.height == height,
           mean > 32 {
            expected = nil
            matchedMeanY = mean
            fired = waiting.semaphore
        }
        lock.unlock()
        fired?.signal()
    }

    struct Snapshot {
        let frames: Int
        let nonBlackFrames: Int
        let meanY: Double
        let meanLuma: Double
        let firstWidth: Int
        let firstHeight: Int
    }

    func lastMatchedMeanY() -> Double {
        lock.lock()
        defer { lock.unlock() }
        return matchedMeanY
    }

    func snapshot() -> Snapshot {
        lock.lock()
        defer { lock.unlock() }
        let count = max(1, frames)
        return Snapshot(frames: frames,
                        nonBlackFrames: nonBlackFrames,
                        meanY: totalMeanY / Double(count),
                        meanLuma: totalMeanLuma / Double(count),
                        firstWidth: firstWidth,
                        firstHeight: firstHeight)
    }

    /// Mean of plane 0, sampled every 16th pixel in both directions (a 5120
    /// x 2880 frame is ~57k samples instead of 14.7M).
    private static func meanY(_ buffer: CVPixelBuffer) -> Double {
        CVPixelBufferLockBaseAddress(buffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
        guard CVPixelBufferGetPlaneCount(buffer) > 0,
              let base = CVPixelBufferGetBaseAddressOfPlane(buffer, 0)
        else { return 0 }
        let width = CVPixelBufferGetWidthOfPlane(buffer, 0)
        let height = CVPixelBufferGetHeightOfPlane(buffer, 0)
        let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, 0)
        let rowStep = max(1, height / 72)
        let columnStep = max(1, width / 128)
        var sum = 0
        var count = 0
        let bytes = base.assumingMemoryBound(to: UInt8.self)
        var row = 0
        while row < height {
            let rowBytes = bytes.advanced(by: row * stride)
            var column = 0
            while column < width {
                sum += Int(rowBytes[column])
                count += 1
                column += columnStep
            }
            row += rowStep
        }
        return count > 0 ? Double(sum) / Double(count) : 0
    }

    /// Converts a 16...235 video-range Y to 0...255 display luma.
    private static func videoRangeLuma(_ y: Double) -> Double {
        let value = (y - 16) * 255 / 219
        return min(255, max(0, value))
    }
}
