import AppKit
import AVFoundation
import CoreMedia
import Darwin
import VideoToolbox
import OynaStreamCore

private let logQueue = DispatchQueue(label: "oyna.native.log")
private let logPath = "/tmp/oyna-native.log"
func log(_ text: String) {
    let line = Data(("[native] " + text + "\n").utf8)
    logQueue.async {
        FileHandle.standardError.write(line)
        let manager = FileManager.default
        if !manager.fileExists(atPath: logPath) {
            manager.createFile(atPath: logPath, contents: nil)
        }
        if let handle = FileHandle(forWritingAtPath: logPath) {
            defer { try? handle.close() }
            try? handle.seekToEnd()
            try? handle.write(contentsOf: line)
        }
    }
}

private extension Data {
    func u16(_ offset: Int) -> UInt16? {
        guard offset + 2 <= count else { return nil }
        let base = startIndex + offset
        return (UInt16(self[base]) << 8) | UInt16(self[base + 1])
    }

    func u32(_ offset: Int) -> UInt32? {
        guard offset + 4 <= count else { return nil }
        let base = startIndex + offset
        return (UInt32(self[base]) << 24)
            | (UInt32(self[base + 1]) << 16)
            | (UInt32(self[base + 2]) << 8)
            | UInt32(self[base + 3])
    }

    func u64(_ offset: Int) -> UInt64? {
        guard offset + 8 <= count else { return nil }
        var value: UInt64 = 0
        let base = startIndex + offset
        for index in 0..<8 {
            value = (value << 8) | UInt64(self[base + index])
        }
        return value
    }
}

private struct NalUnit {
    let type: UInt8
    let data: Data
}

private func splitAnnexB(_ data: Data) -> [NalUnit] {
    AnnexB.split(data).compactMap { data in
        guard let first = data.first else { return nil }
        return NalUnit(type: VideoCodec.hevc.nalType(first), data: data)
    }
}

private final class HostConnection {
    private let host: String
    private let port: UInt16
    private let width: UInt16
    private let height: UInt16
    private let fps: UInt16
    private let bitrate: UInt32
    private let renderer: NativeRenderer
    private let pairOnStart: Bool
    private let oneOff: Bool
    private var framer = OYN1Framer()
    private var sentHello = false
    private var fd: Int32 = -1
    private var channel: CoreTlsChannel?
    var onVideoSize: ((Int, Int) -> Void)?

    init(host: String, port: UInt16, width: UInt16, height: UInt16, fps: UInt16,
         bitrate: UInt32, pairOnStart: Bool, oneOff: Bool, renderer: NativeRenderer) {
        self.host = host
        self.port = port
        self.width = width
        self.height = height
        self.fps = fps
        self.bitrate = bitrate
        self.pairOnStart = pairOnStart
        self.oneOff = oneOff
        self.renderer = renderer
    }

    func start() {
        Thread.detachNewThread { [weak self] in self?.run() }
    }

    private func run() {
        do {
            var socket = try connectTCP()
            let session: TlsSession
            if oneOff {
                log("requesting one-off access (view only, not remembered)")
                session = try CoreTls.connectOnce(fd: socket, core: CoreDevice.shared)
            } else {
                do {
                    session = try CoreTls.connectClient(fd: socket, core: CoreDevice.shared, pairing: false)
                } catch {
                    closeSocket(socket)
                    guard pairOnStart else {
                        log("device session failed: \(error)")
                        return
                    }
                    log("host is not paired; starting the comparison")
                    let pairSocket = try connectTCP()
                    do {
                        try CoreTls.pairClient(fd: pairSocket, core: CoreDevice.shared) { [weak self] shown in
                            self?.askPairing(shown) ?? .reject
                        }
                    } catch {
                        log("pairing failed: \(error)")
                        closeSocket(pairSocket)
                        return
                    }
                    closeSocket(pairSocket)
                    socket = try connectTCP()
                    session = try CoreTls.connectClient(fd: socket, core: CoreDevice.shared, pairing: false)
                }
            }
            fd = socket
            CoreTls.setTimeouts(fd: socket, seconds: 600)
            let active = CoreTlsChannel(session: session, fd: socket)
            channel = active
            log("device TLS connected")
            sendHello()
            if !oneOff {
                sendTrustRecords(session.peerPublicKey())
            }
            readLoop(active)
        } catch {
            log("connection failed: \(error)")
        }
        closeSocket(fd)
        fd = -1
        channel = nil
    }

    private func connectTCP() throws -> Int32 {
        try CoreTls.connectTCP(host: host, port: port)
    }

    private func closeSocket(_ socket: Int32) {
        guard socket >= 0 else { return }
        shutdown(socket, SHUT_RDWR)
        close(socket)
    }

    private func send(_ data: Data) {
        guard let channel else { return }
        do {
            try channel.writePlaintext(data)
        } catch {
            log("send failed: \(error)")
        }
    }

    private func sendHello() {
        guard !sentHello else { return }
        sentHello = true
        send(OYN1Packet.hello(codec: .hevc, width: width, height: height,
                              fps: fps, bitrate: bitrate).encoded)
        log("hello sent \(width)x\(height)@\(fps) \(bitrate) kbps")
    }

    private func sendTrustRecords(_ peerKey: Data?) {
        guard let peerKey, peerKey.count == 32 else { return }
        guard let records = try? CoreDevice.shared.core.recordsFor(peerKey: peerKey),
              !records.isEmpty else { return }
        log("sending \(records.count) signed trust record(s)")
        for record in records {
            send(OYN1Packet(kind: 17, payload: record).encoded)
        }
    }

    func sendKey(down: Bool, keysym: UInt32) {
        send(OYN1Packet.key(down: down, keysym: keysym).encoded)
    }

    func sendMouse(
        x: UInt16,
        y: UInt16,
        buttons: UInt8,
        action: UInt8,
        scrollX: Int16 = 0,
        scrollY: Int16 = 0
    ) {
        send(OYN1Packet.mouse(x: x, y: y, buttons: buttons, action: action,
                              scrollX: scrollX, scrollY: scrollY).encoded)
    }

    private func readLoop(_ channel: CoreTlsChannel) {
        while true {
            do {
                let data = try channel.readPlaintext()
                if data.isEmpty { return }
                for packet in try framer.append(data) {
                    handlePacket(kind: packet.kind, payload: packet.payload)
                }
            } catch {
                log("receive failed: \(error)")
                return
            }
        }
    }

    private func askPairing(_ shown: CoreConfirmation) -> CorePairingChoice {
        var choice = CorePairingChoice.reject
        DispatchQueue.main.sync {
            let alert = NSAlert()
            alert.messageText = "Compare the codes"
            alert.informativeText = """
            Check that this code and emblem match the host.

            \(shown.groupedDigits)
            \(shown.emblemGlyphs)

            Only pair if they are identical.
            """
            alert.addButton(withTitle: "They match")
            alert.addButton(withTitle: "They do not match")
            alert.addButton(withTitle: "Type the code")
            let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 240, height: 24))
            field.placeholderString = "six digits shown on the host"
            field.font = NSFont.monospacedDigitSystemFont(ofSize: 18, weight: .medium)
            alert.accessoryView = field
            switch alert.runModal() {
            case .alertFirstButtonReturn: choice = .accept
            case .alertThirdButtonReturn:
                let digits = field.stringValue.trimmingCharacters(in: .whitespacesAndNewlines)
                choice = .enterCode(digits)
            default: choice = .reject
            }
        }
        return choice
    }

    private func handlePacket(kind: UInt8, payload: Data) {
        switch kind {
        case 2: // hello ack
            guard payload.count >= 21, payload[0] == 0 else {
                let status = payload.first ?? 255
                log("hello ack rejected: status \(status)")
                return
            }
            let codec = payload[1]
            let width = payload.u16(2) ?? 0
            let height = payload.u16(4) ?? 0
            let fps = payload.u16(6) ?? 0
            let transport = payload[20]
            log("hello ack codec=\(codec) \(width)x\(height)@\(fps) transport=\(transport)")
            renderer.configure(width: Int(width), height: Int(height), fps: Int(fps))
            onVideoSize?(Int(width), Int(height))
        case 3: // video
            guard payload.count >= 12 else { return }
            guard let pts = payload.u64(0) else { return }
            let keyframe = (payload[8] & 1) != 0
            let accessUnit = payload.subdata(in: (payload.startIndex + 12)..<(payload.startIndex + payload.count))
            renderer.push(accessUnit: accessUnit, ptsUs: pts, keyframe: keyframe)
        case 11: // timing
            break
        case 18: // a headless host asks this device to approve one-off access
            do {
                let approval = try CoreDevice.shared.core.approve(
                    request: payload,
                    permissions: Permissions(
                        view: true, control: true, clipboard: true, files: true,
                        cast: false, touchBack: false
                    )
                )
                log("approved a one-off access request")
                send(OYN1Packet(kind: 19, payload: approval).encoded)
            } catch {
                log("could not approve the request: \(error)")
            }
        case 17: // signed introduction or revocation
            do {
                if let event = try CoreDevice.shared.core.applyRecord(record: payload) {
                    log("applied signed trust record: \(event)")
                }
            } catch {
                log("refused signed trust record: \(error)")
            }
        default:
            break
        }
    }
}

private final class NativeRenderer {
    private let displayLayer = AVSampleBufferDisplayLayer()
    private let queue = DispatchQueue(label: "oyna.native.video")
    private var formatDescription: CMVideoFormatDescription?
    private var fps: Int = 120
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
    }

    func configure(width: Int, height: Int, fps: Int) {
        self.fps = max(1, fps)
        log("renderer configured \(width)x\(height)@\(fps)")
    }

    func push(accessUnit: Data, ptsUs: UInt64, keyframe: Bool) {
        queue.async { [weak self] in
            guard let self else { return }
            let nals = (keyframe || self.frames == 0) ? splitAnnexB(accessUnit) : []
            if self.frames == 0 {
                log("first video frame bytes=\(accessUnit.count) nals=\(nals.count) key=\(keyframe)")
            }
            if keyframe || self.frames == 0 {
                guard !nals.isEmpty else { return }
            }

            if keyframe {
                self.keyframes += 1
                if self.formatDescription == nil {
                    self.buildFormatDescription(from: nals)
                }
            }
            guard let format = self.formatDescription else {
                return
            }

            guard let avcc = try? AnnexB.makeAVCCBlockBuffer(accessUnit, codec: .hevc) else {
                log("AVCC block buffer conversion failed")
                return
            }
            let (blockBuffer, encodedSize) = avcc

            var timing = CMSampleTimingInfo(
                duration: CMTime(value: 1, timescale: CMTimeScale(self.fps)),
                presentationTimeStamp: CMTime(value: Int64(ptsUs), timescale: 1_000_000),
                decodeTimeStamp: .invalid
            )
            var sampleSize = encodedSize
            var sampleBuffer: CMSampleBuffer?
            let sampleStatus = CMSampleBufferCreateReady(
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
            guard sampleStatus == noErr, let sampleBuffer else {
                log("CMSampleBufferCreateReady failed: \(sampleStatus)")
                return
            }
            CMSetAttachment(
                sampleBuffer,
                key: kCMSampleAttachmentKey_DisplayImmediately as CFString,
                value: kCFBooleanTrue,
                attachmentMode: 1
            )
            if self.frames < 3 {
                log("enqueue frame \(self.frames) encoded=\(encodedSize) pts=\(ptsUs)")
            }
            self.displayLayer.enqueue(sampleBuffer)
            self.frames += 1

            if self.displayLayer.status == .failed {
                log("AVSampleBufferDisplayLayer failed: \(String(describing: self.displayLayer.error))")
                self.displayLayer.flushAndRemoveImage()
            }
            let now = Date()
            if now.timeIntervalSince(self.lastLog) >= 1.0 {
                log("frames=\(self.frames) keyframes=\(self.keyframes) layerStatus=\(self.displayLayer.status.rawValue)")
                self.lastLog = now
            }
        }
    }

    private func buildFormatDescription(from nals: [NalUnit]) {
        let selected = nals.filter { $0.type == 32 || $0.type == 33 || $0.type == 34 }
        guard selected.contains(where: { $0.type == 32 }),
              selected.contains(where: { $0.type == 33 }),
              selected.contains(where: { $0.type == 34 }) else {
            log("keyframe has no VPS/SPS/PPS")
            return
        }
        var allocations: [UnsafeMutablePointer<UInt8>] = []
        defer { for pointer in allocations { pointer.deallocate() } }
        var pointers: [UnsafePointer<UInt8>] = []
        var sizes: [Int] = []
        for nal in selected {
            let pointer = UnsafeMutablePointer<UInt8>.allocate(capacity: nal.data.count)
            nal.data.copyBytes(to: pointer, count: nal.data.count)
            allocations.append(pointer)
            pointers.append(UnsafePointer(pointer))
            sizes.append(nal.data.count)
        }
        var format: CMVideoFormatDescription?
        let status = pointers.withUnsafeBufferPointer { pointerBuffer in
            sizes.withUnsafeBufferPointer { sizeBuffer in
                CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    allocator: kCFAllocatorDefault,
                    parameterSetCount: selected.count,
                    parameterSetPointers: pointerBuffer.baseAddress!,
                    parameterSetSizes: sizeBuffer.baseAddress!,
                    nalUnitHeaderLength: 4,
                    extensions: nil,
                    formatDescriptionOut: &format
                )
            }
        }
        if status == noErr, let format {
            self.formatDescription = format
            log("HEVC format description created")
        } else {
            log("CMVideoFormatDescriptionCreateFromHEVCParameterSets failed: \(status)")
        }
    }
}

private final class VideoView: NSView {
    let renderer = NativeRenderer()
    var streamWidth = 2560
    var streamHeight = 1440
    var mouseHandler: ((UInt16, UInt16, UInt8, UInt8, Int16, Int16) -> Void)?
    var keyHandler: ((Bool, UInt32) -> Void)?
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

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        true
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea {
            removeTrackingArea(trackingArea)
        }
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

    private func remotePoint(for event: NSEvent) -> (UInt16, UInt16)? {
        guard streamWidth > 0, streamHeight > 0, bounds.width > 0, bounds.height > 0 else {
            return nil
        }
        let scale = min(bounds.width / CGFloat(streamWidth), bounds.height / CGFloat(streamHeight))
        let shownWidth = CGFloat(streamWidth) * scale
        let shownHeight = CGFloat(streamHeight) * scale
        let originX = (bounds.width - shownWidth) / 2
        let originY = (bounds.height - shownHeight) / 2
        let point = convert(event.locationInWindow, from: nil)
        let nx = (point.x - originX) / max(1, shownWidth)
        let ny = (point.y - originY) / max(1, shownHeight)
        guard nx >= 0, nx <= 1, ny >= 0, ny <= 1 else {
            return nil
        }
        let x = UInt16((nx * CGFloat(streamWidth)).rounded().clamped(to: 0...CGFloat(streamWidth)))
        let y = UInt16(((1 - ny) * CGFloat(streamHeight)).rounded().clamped(to: 0...CGFloat(streamHeight)))
        return (x, y)
    }

    private var mouseLogCount = 0

    private func send(event: NSEvent, action: UInt8) {
        guard let (x, y) = remotePoint(for: event) else { return }
        if mouseLogCount < 8 {
            log("mouse action=\(action) \(x),\(y) buttons=\(buttons)")
            mouseLogCount += 1
        }
        mouseHandler?(x, y, buttons, action, 0, 0)
    }

    private func buttonBit(for event: NSEvent) -> UInt8 {
        switch event.buttonNumber {
        case 0: return 1
        case 1: return 2
        default: return 4
        }
    }

    override func mouseDown(with event: NSEvent) {
        buttons |= buttonBit(for: event)
        send(event: event, action: 1)
    }

    override func mouseUp(with event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event: event, action: 2)
    }

    override func rightMouseDown(with event: NSEvent) {
        buttons |= buttonBit(for: event)
        send(event: event, action: 1)
    }

    override func rightMouseUp(with event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event: event, action: 2)
    }

    override func otherMouseDown(with event: NSEvent) {
        buttons |= buttonBit(for: event)
        send(event: event, action: 1)
    }

    override func otherMouseUp(with event: NSEvent) {
        buttons &= ~buttonBit(for: event)
        send(event: event, action: 2)
    }

    override func mouseMoved(with event: NSEvent) {
        send(event: event, action: 0)
    }

    override func mouseDragged(with event: NSEvent) {
        send(event: event, action: 0)
    }

    override func rightMouseDragged(with event: NSEvent) {
        send(event: event, action: 0)
    }

    override func otherMouseDragged(with event: NSEvent) {
        send(event: event, action: 0)
    }

    override func scrollWheel(with event: NSEvent) {
        guard let (x, y) = remotePoint(for: event) else { return }
        let scrollX = Int16(event.scrollingDeltaX.rounded().clamped(to: -32768...32767))
        let scrollY = Int16(event.scrollingDeltaY.rounded().clamped(to: -32768...32767))
        mouseHandler?(x, y, buttons, 3, scrollX, scrollY)
    }

    private func keysym(for event: NSEvent) -> UInt32? {
        switch event.keyCode {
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
            guard let scalar = event.charactersIgnoringModifiers?.unicodeScalars.first else {
                return nil
            }
            return scalar.value
        }
    }

    private var keyLogCount = 0

    override func keyDown(with event: NSEvent) {
        guard let keysym = keysym(for: event) else { return }
        if keyLogCount < 8 {
            log("key down keysym=\(String(format: "0x%04x", keysym))")
            keyLogCount += 1
        }
        keyHandler?(true, keysym)
    }

    override func keyUp(with event: NSEvent) {
        guard let keysym = keysym(for: event) else { return }
        keyHandler?(false, keysym)
    }

    override func flagsChanged(with event: NSEvent) {
        let down: Bool
        switch event.keyCode {
        case 56, 60:
            down = event.modifierFlags.contains(.shift)
        case 59, 62:
            down = event.modifierFlags.contains(.control)
        case 58, 61:
            down = event.modifierFlags.contains(.option)
        case 55, 54:
            down = event.modifierFlags.contains(.command)
        default:
            return
        }
        guard let keysym = keysym(for: event) else { return }
        keyHandler?(down, keysym)
    }
}

private extension Comparable {
    func clamped(to range: ClosedRange<Self>) -> Self {
        min(max(self, range.lowerBound), range.upperBound)
    }
}

private final class AppDelegate: NSObject, NSApplicationDelegate {
    private var window: NSWindow!
    private var connection: HostConnection!
    private var view: VideoView!

    func applicationDidFinishLaunching(_ notification: Notification) {
        let args = CommandLine.arguments
        let host = args.count > 1 ? args[1] : "192.168.1.5"
        let port = UInt16(args.count > 2 ? args[2] : "5901") ?? 5901
        let width = UInt16(args.count > 3 ? args[3] : "2560") ?? 2560
        let height = UInt16(args.count > 4 ? args[4] : "1440") ?? 1440
        let fps = UInt16(args.count > 5 ? args[5] : "120") ?? 120
        let bitrate = UInt32(args.count > 6 ? args[6] : "80000") ?? 80000

        let content = NSRect(x: 0, y: 0, width: 1280, height: 800)
        window = NSWindow(
            contentRect: content,
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "Oyna Native Video — \(host):\(port)"
        view = VideoView(frame: content)
        window.contentView = view
        window.isRestorable = false
        window.acceptsMouseMovedEvents = true
        window.center()
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(view)
        NSApp.activate(ignoringOtherApps: true)
        log("window visible=\(window.isVisible) frame=\(window.frame)")

        connection = HostConnection(
            host: host,
            port: port,
            width: width,
            height: height,
            fps: fps,
            bitrate: bitrate,
            pairOnStart: args.contains("--pair"),
            oneOff: args.contains("--one-off"),
            renderer: view.renderer
        )
        view.mouseHandler = { [weak self] x, y, buttons, action, scrollX, scrollY in
            self?.connection.sendMouse(
                x: x,
                y: y,
                buttons: buttons,
                action: action,
                scrollX: scrollX,
                scrollY: scrollY
            )
        }
        view.keyHandler = { [weak self] down, keysym in
            self?.connection.sendKey(down: down, keysym: keysym)
        }
        connection.onVideoSize = { [weak self] width, height in
            self?.view.streamWidth = width
            self?.view.streamHeight = height
        }
        connection.start()
        log("native client starting \(host):\(port)")
    }

    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
        true
    }

    func applicationShouldSaveApplicationState(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldRestoreApplicationState(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        log("last window closed")
        return true
    }

    func applicationWillTerminate(_ notification: Notification) {
        log("application terminating")
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        log("application should terminate")
        return .terminateNow
    }
}

private func runSelfTest() -> Int32 {
    let args = CommandLine.arguments
    let positional = args.dropFirst().filter { !$0.hasPrefix("--") }
    let host = positional.count > 0 ? positional[0] : "127.0.0.1"
    let port = UInt16(positional.count > 1 ? positional[1] : "5901") ?? 5901
    let pair = args.contains("--pair")
    let accept = args.contains("--accept-pairing")
    do {
        var fd = try CoreTls.connectTCP(host: host, port: port)
        let session: TlsSession
        do {
            session = try CoreTls.connectClient(fd: fd, core: CoreDevice.shared, pairing: false)
        } catch {
            guard pair else {
                print("selftest: session failed: \(error)")
                return 1
            }
            print("selftest: not paired (\(error)); starting comparison")
            close(fd)
            fd = try CoreTls.connectTCP(host: host, port: port)
            try CoreTls.pairClient(fd: fd, core: CoreDevice.shared) { shown in
                print("code \(shown.groupedDigits) emblem \(shown.emblemGlyphs)")
                if accept { return .accept }
                print("match? [y/N] ", terminator: "")
                fflush(stdout)
                return (readLine() ?? "").lowercased().hasPrefix("y") ? .accept : .reject
            }
            close(fd)
            fd = try CoreTls.connectTCP(host: host, port: port)
            session = try CoreTls.connectClient(fd: fd, core: CoreDevice.shared, pairing: false)
        }
        let channel = CoreTlsChannel(session: session, fd: fd)
        try channel.writePlaintext(
            OYN1Packet.hello(codec: .hevc, width: 1280, height: 720, fps: 30, bitrate: 8_000).encoded
        )
        if let key = session.peerPublicKey(),
           let records = try? CoreDevice.shared.core.recordsFor(peerKey: key) {
            for record in records {
                try channel.writePlaintext(OYN1Packet(kind: 17, payload: record).encoded)
            }
        }
        var framer = OYN1Framer()
        var video = 0
        var bytes = 0
        let deadline = Date().addingTimeInterval(10)
        while Date() < deadline && video < 10 {
            let data = try channel.readPlaintext()
            for packet in try framer.append(data) {
                if packet.kind == 3 {
                    video += 1
                    bytes += packet.payload.count
                } else if packet.kind == 17 {
                    print("selftest: trust packet \(packet.payload.count) bytes")
                    if let event = try? CoreDevice.shared.core.applyRecord(record: packet.payload) {
                        print("selftest: applied trust record \(String(describing: event))")
                    }
                } else {
                    print("selftest: packet kind \(packet.kind) len \(packet.payload.count)")
                }
            }
        }
        print("selftest: \(video) video packets, \(bytes) bytes")
        return video > 0 ? 0 : 1
    } catch {
        print("selftest: failed: \(error)")
        return 1
    }
}

if CommandLine.arguments.contains("--selftest") {
    exit(runSelfTest())
}

if CommandLine.arguments.contains("--devices") {
    do {
        for device in try CoreDevice.shared.core.trustedDevices() {
            print("\(device.name) \(device.platform) \(device.permissions)")
        }
    } catch {
        print("devices: \(error)")
        exit(1)
    }
    exit(0)
}

private let app = NSApplication.shared
private let delegate = AppDelegate()
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()
