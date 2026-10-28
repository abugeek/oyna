import Foundation
import Dispatch
import Darwin
import CoreMedia
import CoreGraphics
import CoreVideo
import ScreenCaptureKit
import OrchardStreamCore

let hostVersion = "0.1.0"

/// Serializes whole log lines. `log` is called from the capture, encode,
/// network and main threads at once, and `print` alone does not keep a line
/// intact when several threads write.
private let logLock = NSLock()

/// `[HH:mm:ss.SSS]` for a `gettimeofday` timestamp.
///
/// A shared `DateFormatter` is not thread-safe (SWIFT-03). `strftime` into a
/// stack buffer with reentrant `localtime_r` has no shared state, and keeps the
/// host's existing log format.
private func logTimestamp(_ now: timeval) -> String {
    var local = tm()
    var seconds = now.tv_sec
    localtime_r(&seconds, &local)
    var buffer = [CChar](repeating: 0, count: 16)
    strftime(&buffer, buffer.count, "%H:%M:%S", &local)
    return "\(String(cString: buffer)).\(String(format: "%03d", Int(now.tv_usec / 1000)))"
}

func log(_ message: String) {
    var now = timeval()
    gettimeofday(&now, nil)
    let line = "[\(logTimestamp(now))] \(message)"
    logLock.lock()
    print(line)
    fflush(stdout)
    logLock.unlock()
}

struct HostOptions {
    var port: UInt16 = 5901
    /// Maximum negotiated rate. The client's request is capped by this; a
    /// desktop session still asks for 60 by default.
    var fps: Int = 144
    var bitrateKbps: Int = 20_000
    /// 0 means "native display size"; the client's request is clamped to it.
    var maxWidth: Int = 0
    var maxHeight: Int = 0
    /// nil lets each client negotiate (HEVC when it can decode it, H.264 otherwise).
    var codec: VideoCodec?
    var rateControl: RateControl = .quality
    /// Constant-quality target used by `.quality`; 0.5 is efficient, 0.95 is
    /// visually lossless for most desktop content.
    var qualityFactor: Double = 0.72
    /// Allow a client that sets hello flag bit 0 to switch the main display to
    /// the requested refresh rate. The switch is persistent, like the display
    /// resolution, and is skipped when the current rate already matches.
    var matchRefresh: Bool = true
    /// Pace <=60 fps capture on a dedicated queue with copied duplicate
    /// buffers. Experimental until it passes a live encoded-FPS check.
    var steadyCadence: Bool = false
    var showCursor: Bool = false
    /// Opus target bitrate in kbps for clients that negotiate Opus.
    var audioBitrateKbps: Int = 192
    /// Previous Opus frames repeated in each UDP audio datagram (0-3).
    var audioRedundancy: Int = 0
    /// Offer only PCM audio, even to clients that can decode Opus.
    var disableOpus: Bool = false
    var selftest: Bool = false
    var encodeTest: Bool = false
    var seconds: Double = 5
    var outPath: String = "orchardpane-selftest.h264"
    var listDisplays: Bool = false
    var pairingKeyFile: String?
    var pairingPin: String?
    /// Accept the legacy OPA1 `SHA-256(pin)` credential on the paired listener.
    /// On by default until every platform port ships pairing v2 (design 2.8).
    var allowLegacyPairing: Bool = true
    /// Simultaneous viewers. Each runs its own capture and encoder.
    var maxViewers: Int = 4
    /// Ask the person at this Mac before serving each viewer.
    var requireConsent: Bool = false
    /// Every viewer can watch but not control, whatever the prompt says.
    var viewOnly: Bool = false
    var mockStream: String?
    var serviceName: String?
    /// One traced/logged frame in N (default 60). The histogram still records
    /// every frame; this only controls the per-frame log line.
    var latencySample: UInt32 = 60
    var help: Bool = false

    static let usage = """
    orchardpane-host \(hostVersion) — low-latency macOS screen streaming host

    Usage:
      orchardpane-host [options]

    Options:
      --port N            TCP port to listen on (default 5901)
      --name NAME         host name shown in nearby-host discovery
      --fps N             maximum capture/encode frame rate (default 144)
      --bitrate N         bitrate ceiling in kbps (default 20000)
      --codec NAME        auto (default), h264, or hevc
      --rc NAME           quality (default) or vbr
      --quality N         constant-quality target 0.5...0.95 (default 0.72)
      --max-width N       clamp the streamed width (default: native display)
      --max-height N      clamp the streamed height (default: native display)
      --match-refresh     let clients switch the display refresh rate (default)
      --no-match-refresh  never change the display refresh rate
      --steady-cadence    pace <=60 fps capture on a dedicated encode queue
      --show-cursor       draw the pointer into the captured frames
      --audio-bitrate N   Opus bitrate in kbps for clients that negotiate it (default 192)
      --audio-redundancy N  repeat the previous N Opus frames in each UDP audio datagram, 0-3 (default 0)
      --no-opus           offer only PCM audio
      --hide-cursor       do not capture the pointer (default)
      --list-displays     print available displays and exit
      --pairing-key-file PATH  enable TLS 1.3 pairing; create a private key file if absent
      --pairing-pin PIN        enable TLS 1.3 pairing with a 6-digit numeric PIN
      --no-legacy-pairing      reject the legacy OPA1 PIN handshake (OPA2 only)
      --max-viewers N     simultaneous viewers, one capture+encoder each (default 4, max 8)
      --require-consent   ask at this Mac before serving each viewer
      --view-only         viewers can watch but not control
      --mock-stream PATH  replay an encodetest clip, synthetic stereo audio, and mock displays
      --latency-sample N  log one frame in N with its capture/encode/send stages (default 60, 1-600)
      --selftest          capture and encode for --seconds, write an Annex-B file
      --encodetest        encode a synthetic pattern (no capture permission)
      --seconds N         selftest duration in seconds (default 5)
      --out PATH          output file (default orchardpane-{selftest,encodetest}.{h264,h265})
      --help              show this help

    Permissions:
      Screen Recording is required for capture, Accessibility for remote input.
      Grant both to the terminal you launch this from (or to the binary).

    The client connects with the OrchardStream Video v1 protocol and receives
    H.264 or HEVC Annex-B access units plus a 12-byte pts/keyframe prefix.
    The host advertises _orchardpane._tcp on Bonjour so the Windows app can
    find it without typing an IP address.
    """

    static func parse(_ arguments: [String]) throws -> HostOptions {
        var options = HostOptions()
        var index = 1

        func nextValue(_ flag: String) throws -> String {
            index += 1
            guard index < arguments.count else {
                throw HostError.unsupported("missing value for \(flag)")
            }
            return arguments[index]
        }

        while index < arguments.count {
            let argument = arguments[index]
            switch argument {
            case "--name":
                let value = try nextValue(argument)
                guard !value.isEmpty, value.utf8.count <= 63 else { throw HostError.unsupported("host name must be 1...63 UTF-8 bytes") }
                options.serviceName = value
            case "--port":
                let value = try nextValue(argument)
                guard let port = UInt16(value), port > 0 else {
                    throw HostError.unsupported("invalid port: \(value)")
                }
                options.port = port
            case "--fps":
                let value = try nextValue(argument)
                guard let fps = Int(value), fps > 0, fps <= 240 else {
                    throw HostError.unsupported("invalid fps: \(value)")
                }
                options.fps = fps
            case "--bitrate":
                let value = try nextValue(argument)
                guard let bitrate = Int(value), bitrate >= 500 else {
                    throw HostError.unsupported("invalid bitrate: \(value)")
                }
                options.bitrateKbps = bitrate
            case "--max-width":
                let value = try nextValue(argument)
                guard let width = Int(value), width >= 2 else {
                    throw HostError.unsupported("invalid width: \(value)")
                }
                options.maxWidth = width
            case "--max-height":
                let value = try nextValue(argument)
                guard let height = Int(value), height >= 2 else {
                    throw HostError.unsupported("invalid height: \(value)")
                }
                options.maxHeight = height
            case "--codec":
                let value = try nextValue(argument).lowercased()
                switch value {
                case "auto":
                    options.codec = nil
                case "h264", "h.264", "avc":
                    options.codec = .h264
                case "hevc", "h265", "h.265":
                    options.codec = .hevc
                default:
                    throw HostError.unsupported("invalid codec: \(value)")
                }
            case "--rc":
                let value = try nextValue(argument).lowercased()
                guard let mode = RateControl(rawValue: value) else {
                    throw HostError.unsupported("invalid rate control: \(value) (use vbr or quality)")
                }
                options.rateControl = mode
            case "--quality":
                let value = try nextValue(argument)
                guard let quality = Double(value), quality >= 0.5, quality <= 0.95 else {
                    throw HostError.unsupported("invalid quality: \(value) (use 0.5...0.95)")
                }
                options.qualityFactor = quality
            case "--match-refresh":
                options.matchRefresh = true
            case "--no-match-refresh":
                options.matchRefresh = false
            case "--steady-cadence":
                options.steadyCadence = true
            case "--audio-bitrate":
                let value = try nextValue(argument)
                guard let kbps = Int(value), (16...256).contains(kbps) else {
                    throw HostError.unsupported("invalid audio bitrate: \(value)")
                }
                options.audioBitrateKbps = kbps
            case "--audio-redundancy":
                let value = try nextValue(argument)
                guard let frames = Int(value), (0...3).contains(frames) else {
                    throw HostError.unsupported("invalid audio redundancy: \(value)")
                }
                options.audioRedundancy = frames
            case "--no-opus":
                options.disableOpus = true
            case "--show-cursor":
                options.showCursor = true
            case "--hide-cursor":
                options.showCursor = false
            case "--selftest":
                options.selftest = true
            case "--encodetest":
                options.encodeTest = true
            case "--seconds":
                let value = try nextValue(argument)
                guard let seconds = Double(value), seconds > 0, seconds <= 300 else {
                    throw HostError.unsupported("invalid duration: \(value)")
                }
                options.seconds = seconds
            case "--out":
                options.outPath = try nextValue(argument)
            case "--list-displays":
                options.listDisplays = true
            case "--pairing-key-file":
                options.pairingKeyFile = try nextValue(argument)
            case "--pairing-pin":
                options.pairingPin = try nextValue(argument)
            case "--no-legacy-pairing":
                options.allowLegacyPairing = false
            case "--max-viewers":
                let value = try nextValue(argument)
                guard let count = Int(value), (1...8).contains(count) else {
                    throw HostError.unsupported("invalid viewer limit: \(value)")
                }
                options.maxViewers = count
            case "--require-consent":
                options.requireConsent = true
            case "--view-only":
                options.viewOnly = true
            case "--mock-stream":
                options.mockStream = try nextValue(argument)
            case "--latency-sample":
                let value = try nextValue(argument)
                guard let sample = UInt32(value) else {
                    throw HostError.unsupported("invalid latency sample: \(value)")
                }
                // The documented range is 1...600; zero behaves as one.
                options.latencySample = min(max(sample, 1), 600)
            case "--help", "-h":
                options.help = true
            default:
                throw HostError.unsupported("unknown argument: \(argument)")
            }
            index += 1
        }
        return options
    }
}

/// Carries a `ScreenCaptureKit` display out of an async lookup.
///
/// `SCDisplay` is an immutable value object (display id, size, frame) but the
/// SDK does not mark it `Sendable`. The lookup task creates it and hands it
/// over once, before the bridge returns, and nothing touches it concurrently;
/// this wrapper is the narrowest way to say that. (The only `@unchecked
/// Sendable` left in the host.)
final class DisplayResult: @unchecked Sendable {
    let display: SCDisplay

    init(_ display: SCDisplay) {
        self.display = display
    }
}

func syncMainDisplay() throws -> SCDisplay {
    try SyncBridge.await(timeout: 10) {
        guard let display = try await ScreenCapturer.mainDisplay() else {
            throw HostError.capture("no displays found")
        }
        return DisplayResult(display)
    }.display
}

func printDisplays() {
    do {
        try SyncBridge.await(timeout: 10) {
            let displays = try await ScreenCapturer.availableDisplays()
            if displays.isEmpty {
                print("no displays found")
            }
            for (index, display) in displays.enumerated() {
                let bounds = CGDisplayBounds(display.displayID)
                let main = CGDisplayIsMain(display.displayID) != 0 ? " (main)" : ""
                let pointWidth = Int(bounds.width)
                let pointHeight = Int(bounds.height)
                let pixelWidth = CGDisplayPixelsWide(display.displayID)
                let pixelHeight = CGDisplayPixelsHigh(display.displayID)
                print("display \(index): id=\(display.displayID)\(main) \(pointWidth)x\(pointHeight) pt, \(pixelWidth)x\(pixelHeight) px")
            }
        }
    } catch {
        print("error: \(error)")
    }
}

final class SelfTestStats {
    private let lock = NSLock()
    private var captured = 0
    private var frames = 0
    private var keyframes = 0
    private var bytes = 0

    func recordCapture() {
        lock.lock()
        captured += 1
        lock.unlock()
    }

    func record(bytes count: Int, keyframe: Bool) {
        lock.lock()
        frames += 1
        bytes += count
        if keyframe { keyframes += 1 }
        lock.unlock()
    }

    func snapshot() -> Snapshot {
        lock.lock()
        defer { lock.unlock() }
        return Snapshot(captured: captured, frames: frames, keyframes: keyframes, bytes: bytes)
    }

    struct Snapshot {
        let captured: Int
        let frames: Int
        let keyframes: Int
        let bytes: Int
    }
}

func runSelfTest(_ options: HostOptions) throws {
    let display = try syncMainDisplay()
    let (width, height) = fitSize(display: display, maxWidth: options.maxWidth, maxHeight: options.maxHeight)
    let codec = options.codec ?? .h264
    let defaultPath = "orchardpane-selftest.h264"
    let outputPath = options.outPath == defaultPath
        ? "orchardpane-selftest.\(codec.fileExtension)"
        : options.outPath
    log("selftest: \(width)x\(height) \(codec.label) @ \(options.fps) fps, \(options.bitrateKbps) kbps, \(options.rateControl.rawValue)")

    let encoder = try VideoEncoder.create(codec: codec,
                                         width: width,
                                         height: height,
                                         fps: options.fps,
                                         bitrateKbps: options.bitrateKbps,
                                         rateControl: options.rateControl,
                                         qualityFactor: options.qualityFactor)
    let capturer = ScreenCapturer()
    capturer.configure(display: display)

    _ = FileManager.default.createFile(atPath: outputPath, contents: nil)
    guard let handle = FileHandle(forWritingAtPath: outputPath) else {
        throw HostError.capture("cannot write \(outputPath)")
    }

    let stats = SelfTestStats()
    encoder.onFrame = { frame in
        handle.write(frame.data)
        stats.record(bytes: frame.count, keyframe: frame.keyframe)
    }
    capturer.onFrame = { buffer, time, acquisitionStartUs in
        let seconds = CMTimeGetSeconds(time)
        let micros: UInt64 = seconds.isFinite && seconds >= 0 ? UInt64(seconds * 1_000_000) : 0
        let nowUs = hostMonotonicMicros()
        let captureUs: UInt64 = nowUs >= acquisitionStartUs ? nowUs - acquisitionStartUs : 0
        encoder.encode(pixelBuffer: buffer,
                       ptsMicros: micros,
                       captureHostUs: hostMonotonicMicros(),
                       captureUs: UInt32(clamping: captureUs))
        stats.recordCapture()
    }

    try startCaptureSync(capturer, width: width, height: height, fps: options.fps, showCursor: options.showCursor)
    log("selftest: recording \(options.seconds)s to \(outputPath)")
    RunLoop.main.run(until: Date().addingTimeInterval(options.seconds))

    stopCaptureSync(capturer)
    capturer.onFrame = nil
    // Invalidate after stopping capture but before dropping the callback:
    // VideoToolbox may still hold buffered frames, and flushing them is the
    // whole point of the selftest.
    encoder.invalidate()
    Thread.sleep(forTimeInterval: 0.2)
    encoder.onFrame = nil
    try? handle.close()

    let snapshot = stats.snapshot()
    let fps = Double(snapshot.frames) / options.seconds
    let kbps = Double(snapshot.bytes * 8) / options.seconds / 1000
    print(String(format: "selftest: captured=%ld encoded=%ld keyframes=%ld bytes=%ld fps=%.1f kbps=%.0f",
                 snapshot.captured, snapshot.frames, snapshot.keyframes, snapshot.bytes, fps, kbps))
    print("selftest: wrote \(outputPath) — open it with VLC or QuickTime")
}

/// Encodes a synthetic moving pattern through the real VideoToolbox path. This
/// needs no Screen Recording permission, so it isolates "is the encoder working
/// on this Mac?" from "is capture permitted?".
func runEncodeTest(_ options: HostOptions) throws {
    let width = max(2, (options.maxWidth > 0 ? options.maxWidth : 1280) & ~1)
    let height = max(2, (options.maxHeight > 0 ? options.maxHeight : 720) & ~1)
    let codec = options.codec ?? .h264
    let path = options.outPath == "orchardpane-selftest.h264"
        ? "orchardpane-encodetest.\(codec.fileExtension)"
        : options.outPath
    log("encodetest: \(width)x\(height) \(codec.label) @ \(options.fps) fps for \(options.seconds)s, \(options.bitrateKbps) kbps, \(options.rateControl.rawValue)")

    let encoder = try VideoEncoder.create(codec: codec,
                                         width: width,
                                         height: height,
                                         fps: options.fps,
                                         bitrateKbps: options.bitrateKbps,
                                         rateControl: options.rateControl,
                                         qualityFactor: options.qualityFactor)
    _ = FileManager.default.createFile(atPath: path, contents: nil)
    guard let handle = FileHandle(forWritingAtPath: path) else {
        throw HostError.capture("cannot write \(path)")
    }

    let stats = SelfTestStats()
    let writeLock = NSLock()
    encoder.onFrame = { frame in
        // [u32 length][u8 keyframe][annex-b] — enough for a mock host to replay
        // the stream as real access units.
        var record = Data()
        var length = UInt32(frame.count + 1).bigEndian
        let lengthBytes = withUnsafeBytes(of: &length) { Array($0) }
        record.append(contentsOf: lengthBytes)
        record.append(frame.keyframe ? 1 : 0)
        record.append(frame.data)
        writeLock.lock()
        handle.write(record)
        writeLock.unlock()
        stats.record(bytes: frame.count, keyframe: frame.keyframe)
    }

    let total = max(1, Int(options.seconds * Double(options.fps)))
    let frameDuration = 1_000_000 / UInt64(max(1, options.fps))
    for index in 0..<total {
        guard let buffer = makeTestFrame(width: width, height: height, index: index) else {
            throw HostError.capture("cannot allocate a test pixel buffer")
        }
        encoder.encode(pixelBuffer: buffer,
                       ptsMicros: UInt64(index) * frameDuration,
                       captureHostUs: hostMonotonicMicros())
    }

    encoder.invalidate()
    Thread.sleep(forTimeInterval: 0.3)
    try? handle.close()

    let snapshot = stats.snapshot()
    print(String(format: "encodetest: encoded=%ld keyframes=%ld bytes=%ld",
                 snapshot.frames, snapshot.keyframes, snapshot.bytes))
    print("encodetest: wrote \(path)")
}

func makeTestFrame(width: Int, height: Int, index: Int) -> CVPixelBuffer? {
    var buffer: CVPixelBuffer?
    let format = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
    let attributes: [CFString: Any] = [
        kCVPixelBufferIOSurfacePropertiesKey: [String: Any]() as CFDictionary,
    ]
    var status = CVPixelBufferCreate(kCFAllocatorDefault, width, height, format,
                                     attributes as CFDictionary, &buffer)
    if status != kCVReturnSuccess {
        status = CVPixelBufferCreate(kCFAllocatorDefault, width, height, format, nil, &buffer)
    }
    guard status == kCVReturnSuccess, let pixelBuffer = buffer else { return nil }

    CVPixelBufferLockBaseAddress(pixelBuffer, [])
    defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, []) }

    guard let yBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 0) else { return nil }
    let yStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 0)
    let y = yBase.assumingMemoryBound(to: UInt8.self)
    let shift = (index * 12) % max(1, width)

    for row in 0..<height {
        let rowPointer = y.advanced(by: row * yStride)
        let vertical = UInt8((row * 255) / max(1, height))
        for column in 0..<width {
            let band = ((column + shift) / 64).isMultiple(of: 2) ? 32 : 224
            rowPointer[column] = UInt8((band + Int(vertical)) / 2)
        }
    }

    if let uvBase = CVPixelBufferGetBaseAddressOfPlane(pixelBuffer, 1) {
        let uvStride = CVPixelBufferGetBytesPerRowOfPlane(pixelBuffer, 1)
        let uv = uvBase.assumingMemoryBound(to: UInt8.self)
        let colour = (index * 3) % 256
        for row in 0..<(height / 2) {
            let rowPointer = uv.advanced(by: row * uvStride)
            for column in stride(from: 0, to: width - 1, by: 2) {
                rowPointer[column] = UInt8(128 + (colour - 128) / 8)
                rowPointer[column + 1] = UInt8(128 - (colour - 128) / 8)
            }
        }
    }

    return pixelBuffer
}

let arguments = CommandLine.arguments
func parseOptionsOrExit() -> HostOptions {
    do {
        return try HostOptions.parse(arguments)
    } catch {
        fputs("orchardpane-host: \(error)\n\n\(HostOptions.usage)\n", stderr)
        exit(2)
    }
}

let options = parseOptionsOrExit()

if options.help {
    print(HostOptions.usage)
    exit(0)
}

if options.listDisplays {
    printDisplays()
    exit(0)
}

if options.selftest {
    do {
        try runSelfTest(options)
        exit(0)
    } catch {
        fputs("orchardpane-host: selftest failed: \(error)\n", stderr)
        exit(1)
    }
}

if options.encodeTest {
    do {
        try runEncodeTest(options)
        exit(0)
    } catch {
        fputs("orchardpane-host: encodetest failed: \(error)\n", stderr)
        exit(1)
    }
}

if options.mockStream == nil, !CGPreflightScreenCaptureAccess() {
    log("warning: Screen Recording permission not granted yet — macOS will prompt on first capture")
}
if options.mockStream == nil, !InputInjector.ensureAccessibility() {
    log("warning: Accessibility permission not granted — remote keyboard/mouse will be dropped until you enable it in System Settings > Privacy & Security > Accessibility")
}

let advertiser = HostAdvertiser(port: options.port, paired: options.pairingKeyFile != nil || options.pairingPin != nil, name: options.serviceName)
advertiser.start()

let server = StreamServer(options: options)
DispatchQueue.global(qos: .userInitiated).async {
    do {
        try server.run()
    } catch {
        fputs("orchardpane-host: \(error)\n", stderr)
        exit(1)
    }
}
// Keep the main run loop alive so AppKit/TCC callbacks and ScreenCaptureKit
// completions can be serviced while the accept loop runs on a worker queue.
RunLoop.main.run()
