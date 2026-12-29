import Foundation
import Dispatch
import Darwin
import CoreMedia
import CoreGraphics
import CoreVideo
import ScreenCaptureKit
import OynaStreamCore
import OynaHostKit

// OynaStreamCore also declares VideoCodec; the CLI means the host one.
typealias VideoCodec = OynaHostKit.VideoCodec




func printDisplays() {
    let semaphore = DispatchSemaphore(value: 0)
    Task {
        do {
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
        } catch {
            print("error: \(error)")
        }
        semaphore.signal()
    }
    semaphore.wait()
}

/// The display in the terms the S1 record needs: points and backing pixels.
func printOnlineDisplays(prefix: String) {
    for id in VirtualDisplay.displaysOnline() {
        let bounds = CGDisplayBounds(id)
        let mode = CGDisplayCopyDisplayMode(id)
        let main = CGDisplayIsMain(id) != 0 ? " (main)" : ""
        let backing = mode.map { "\($0.pixelWidth)x\($0.pixelHeight) px" } ?? "backing unknown"
        print("\(prefix) display id=\(id)\(main) \(Int(bounds.width))x\(Int(bounds.height)) pt, \(backing)")
    }
}

/// The S1 virtual display, when this process created one. A global because
/// `atexit` cannot capture context; the signal sources are held so they are
/// not deallocated before the process ends.
var processVirtualDisplay: VirtualDisplay?
var virtualDisplaySignalSources: [DispatchSourceSignal] = []

/// Destroy on every exit path that runs code. `kill -9` cannot run any of
/// this; the S1 record says what actually happens in that case.
func installVirtualDisplayCleanup() {
    atexit {
        processVirtualDisplay?.destroy()
        processVirtualDisplay = nil
    }
    for signalNumber in [SIGTERM, SIGINT] {
        signal(signalNumber, SIG_IGN)
        let source = DispatchSource.makeSignalSource(signal: signalNumber, queue: .main)
        source.setEventHandler {
            log("signal \(signalNumber): destroying the virtual display")
            processVirtualDisplay?.destroy()
            processVirtualDisplay = nil
            exit(0)
        }
        source.resume()
        virtualDisplaySignalSources.append(source)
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

    func snapshot() -> (captured: Int, frames: Int, keyframes: Int, bytes: Int) {
        lock.lock()
        defer { lock.unlock() }
        return (captured, frames, keyframes, bytes)
    }
}

func runSelfTest(_ options: HostOptions) throws {
    let display: SCDisplay
    let captureSize: (Int, Int)
    if let virtual = processVirtualDisplay {
        // The virtual display's CGDisplayPixelsWide is its point size; the
        // backing store is what has to be captured for a sharp 2x stream.
        display = try syncDisplay(id: virtual.displayID)
        captureSize = (virtual.backingSize.width, virtual.backingSize.height)
    } else {
        display = try syncMainDisplay()
        captureSize = fitSize(display: display, maxWidth: options.maxWidth, maxHeight: options.maxHeight)
    }
    let (width, height) = captureSize
    let codec = options.codec ?? .h264
    let defaultPath = "oyna-selftest.h264"
    let outputPath = options.outPath == defaultPath
        ? "oyna-selftest.\(codec.fileExtension)"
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
    capturer.onFrame = { buffer, time in
        let seconds = CMTimeGetSeconds(time)
        let micros: UInt64 = seconds.isFinite && seconds >= 0 ? UInt64(seconds * 1_000_000) : 0
        encoder.encode(pixelBuffer: buffer,
                       ptsMicros: micros,
                       captureHostUs: hostMonotonicMicros())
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
    let path = options.outPath == "oyna-selftest.h264"
        ? "oyna-encodetest.\(codec.fileExtension)"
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
            let band = ((column + shift) / 64) % 2 == 0 ? 32 : 224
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
        fputs("oyna-host: \(error)\n\n\(HostOptions.usage)\n", stderr)
        exit(2)
    }
}

let options = parseOptionsOrExit()

if options.help {
    print(HostOptions.usage)
    exit(0)
}

if options.virtualDisplaySelfTest {
    do {
        try runVirtualDisplaySelfTest(options)
        exit(0)
    } catch {
        fputs("oyna-host: virtual display selftest failed: \(error)\n", stderr)
        exit(1)
    }
}

// Plan 05 S1: the flag-gated private SPI. Created before any mode that captures
// or lists displays, held for the process lifetime, destroyed by `atexit` and
// by SIGTERM/SIGINT.
if let requested = options.virtualDisplay {
    do {
        let display = try VirtualDisplay.create(width: requested.width,
                                                height: requested.height,
                                                pointsPerPixel: 1.0 / Double(options.virtualDisplayScale))
        processVirtualDisplay = display
        installVirtualDisplayCleanup()
        log("virtual display: \(requested) pt @\(options.virtualDisplayScale)x, \(display.backingSize) px backing, id \(display.displayID)")
        printOnlineDisplays(prefix: "virtual display")
    } catch {
        fputs("oyna-host: virtual display: \(error)\n", stderr)
        exit(1)
    }
}

if options.listDisplays {
    printDisplays()
    exit(0)
}

if options.listDevices || options.revokeDevice != nil {
    do {
        let directory = options.deviceDir.map { URL(fileURLWithPath: $0) }
        let device = try CoreDevice(dataDir: directory, forceFileKeyStore: options.fileKeystore)
        if let name = options.revokeDevice {
            guard let target = try device.core.trustedDevices().first(where: {
                $0.name == name || $0.nickname == name
            }) else {
                fputs("oyna-host: no device named \(name)\n", stderr)
                exit(1)
            }
            if target.kind == .saved {
                try device.core.removeSavedDevice(publicKey: target.publicKey)
            } else {
                _ = try device.core.revoke(publicKey: target.publicKey)
            }
            print("removed \(name)")
        } else {
            for trusted in try device.core.trustedDevices() {
                let tier = trusted.kind == .personal ? "mine" : "saved"
                let display = trusted.nickname ?? trusted.name
                let origin = trusted.introducedBy == nil ? "paired" : "introduced"
                print("\(display)\t\(tier)\t\(trusted.platform)\t\(origin)\t\(trusted.permissions)")
            }
        }
        exit(0)
    } catch {
        fputs("oyna-host: device store: \(error)\n", stderr)
        exit(1)
    }
}

/// Parses 64 hex characters into the 32-byte advertising key.
func advertisingKeyFromHex(_ text: String) -> Data? {
    let digits = text.trimmingCharacters(in: .whitespacesAndNewlines)
    guard digits.count == 64 else { return nil }
    var bytes = [UInt8]()
    bytes.reserveCapacity(32)
    var index = digits.startIndex
    while index < digits.endIndex {
        let next = digits.index(index, offsetBy: 2)
        guard let byte = UInt8(digits[index..<next], radix: 16) else { return nil }
        bytes.append(byte)
        index = next
    }
    return Data(bytes)
}

if let hex = options.importAdvertisingKey {
    guard let directory = options.deviceDir else {
        fputs("oyna-host: --import-advertising-key needs --device-dir\n", stderr)
        exit(2)
    }
    guard let key = advertisingKeyFromHex(hex) else {
        fputs("oyna-host: --import-advertising-key needs 64 hex characters\n", stderr)
        exit(2)
    }
    do {
        try CoreDevice.installAdvertisingKey(key, dataDir: URL(fileURLWithPath: directory))
        log("imported the advertising key into \(directory)")
        exit(0)
    } catch {
        fputs("oyna-host: import advertising key: \(error)\n", stderr)
        exit(1)
    }
}

if options.printPublicKey {
    guard options.deviceDir != nil else {
        fputs("oyna-host: --print-public-key needs --device-dir\n", stderr)
        exit(2)
    }
    do {
        let device = try CoreDevice(
            dataDir: URL(fileURLWithPath: options.deviceDir!),
            forceFileKeyStore: options.fileKeystore
        )
        print(device.core.publicKey().map { String(format: "%02x", $0) }.joined())
        exit(0)
    } catch {
        fputs("oyna-host: device store: \(error)\n", stderr)
        exit(1)
    }
}

if options.loginWindow {
    // Plan 02. Say what mode this is in the log first, because a login-window
    // helper that cannot capture looks exactly like a user-session host from
    // the outside, and the difference matters when reading the rig record.
    log("login-window mode: port \(options.port), identity \(options.deviceDir ?? "?"), no local prompts")
    if geteuid() != 0 {
        log("warning: not root; the LaunchAgent runs this as root in the LoginWindow session")
    }
    if !CGPreflightScreenCaptureAccess() {
        log("warning: Screen Recording not granted for the login-window helper; macOS will not prompt at the login window, so grant it during setup")
    }
    // Plan 02 M2: the privileged installer left this Mac's public key beside
    // the helper identity. Trusting it here means the app (and, through its
    // introductions, the whole group) accepts the helper without a comparison
    // a person cannot perform at the login window.
    trustLocalSiblingIfPresent(options)
}

/// Trusts the user-session app recorded by the privileged installer.
///
/// Safe to run on every start: adding the same key twice is idempotent, and a
/// revoked key stays revoked (the store refuses it), so a stolen helper
/// identity cannot re-add itself.
func trustLocalSiblingIfPresent(_ options: HostOptions) {
    guard let directory = options.deviceDir else { return }
    let file = URL(fileURLWithPath: directory).appendingPathComponent("sibling-host.key")
    guard let key = try? Data(contentsOf: file), key.count == 32 else {
        log("login-window helper: no sibling key to trust (install from the app)")
        return
    }
    do {
        let device = try CoreDevice(
            dataDir: URL(fileURLWithPath: directory),
            forceFileKeyStore: true
        )
        let event = try device.addLocalSibling(peerKey: key, name: "Oyna (this Mac)")
        log("login-window helper: trusted the user-session app (\(event))")
    } catch {
        log("login-window helper: could not trust the user-session app: \(error)")
    }
}

if options.selftest {
    do {
        try runSelfTest(options)
        exit(0)
    } catch {
        fputs("oyna-host: selftest failed: \(error)\n", stderr)
        exit(1)
    }
}

if options.encodeTest {
    do {
        try runEncodeTest(options)
        exit(0)
    } catch {
        fputs("oyna-host: encodetest failed: \(error)\n", stderr)
        exit(1)
    }
}

if options.mockStream == nil, !CGPreflightScreenCaptureAccess() {
    log("warning: Screen Recording permission not granted yet — macOS will prompt on first capture")
}
if options.mockStream == nil, !options.viewOnly, !InputInjector.ensureAccessibility() {
    log("warning: Accessibility permission not granted — remote keyboard/mouse will be dropped until you enable it in System Settings > Privacy & Security > Accessibility")
}
if options.loginWindow || options.logInput {
    log("input: tcc postEvent=\(CGPreflightPostEventAccess()) trusted=\(AXIsProcessTrusted()) secure=\(InputInjector.secureEventInputEnabled())")
}

let advertiser = HostAdvertiser(
    port: options.port,
    role: options.loginWindow ? "loginwindow" : "host",
    deviceDirectory: options.deviceDir.map { URL(fileURLWithPath: $0) },
    forceFileKeyStore: options.fileKeystore || options.loginWindow
)
advertiser.start()

let server = StreamServer(options: options)
DispatchQueue.global(qos: .userInitiated).async {
    do {
        try server.run()
    } catch {
        fputs("oyna-host: \(error)\n", stderr)
        exit(1)
    }
}
// Keep the main run loop alive so AppKit/TCC callbacks and ScreenCaptureKit
// completions can be serviced while the accept loop runs on a worker queue.
RunLoop.main.run()
