import Darwin
import Foundation

/// A TLS channel over a blocking POSIX socket, moved by the shared core.
public final class CoreTlsChannel: @unchecked Sendable {
    public let session: TlsSession
    public let fd: Int32
    private let writeLock = NSLock()

    public init(session: TlsSession, fd: Int32) {
        self.session = session
        self.fd = fd
    }

    /// Blocks until at least one decrypted byte is available.
    public func readPlaintext(max: Int = 64 * 1024) throws -> Data {
        while true {
            let plain = session.read(maxBytes: UInt32(max))
            if !plain.isEmpty { return plain }
            let record = try CoreTls.readSome(fd, max: 16 * 1024)
            let outgoing = try session.receive(bytes: record)
            try writeEncrypted(outgoing)
        }
    }

    public func writePlaintext(_ data: Data) throws {
        writeLock.lock()
        defer { writeLock.unlock() }
        let records = try session.send(plaintext: data)
        guard !records.isEmpty else { return }
        try CoreTls.writeAll(fd, records)
    }

    public func writeEncrypted(_ data: Data) throws {
        guard !data.isEmpty else { return }
        writeLock.lock()
        defer { writeLock.unlock() }
        try CoreTls.writeAll(fd, data)
    }
}

/// What the person chose after comparing the code.
public enum CorePairingChoice: Sendable {
    /// The codes match: trust the device from now on (asks for the unlock).
    case accept
    /// The codes match, for this visit only: nothing is stored, no unlock.
    case acceptOnce
    case reject
    case showOnly
    case enterCode(String)
}

/// One pairing confirmation, for the host or viewer dialog.
public struct CoreConfirmation: Sendable {
    public let digits: String
    public let shapes: [UInt8]
    public let colors: [UInt8]
    public let peerName: String?

    public init(digits: String, shapes: [UInt8], colors: [UInt8], peerName: String? = nil) {
        self.digits = digits
        self.shapes = shapes
        self.colors = colors
        self.peerName = peerName
    }

    public var groupedDigits: String {
        guard digits.count == 6 else { return digits }
        let split = digits.index(digits.startIndex, offsetBy: 3)
        return "\(digits[..<split]) \(digits[split...])"
    }

    public var emblemGlyphs: String {
        let glyphs = ["●", "■", "▲", "◆", "⬟", "⬢", "★", "✚"]
        return shapes.prefix(4).map { glyphs[Int($0) & 7] }.joined(separator: " ")
    }
}

public enum CoreTls {
    /// Resolves and connects a blocking TCP socket.
    public static func connectTCP(host: String, port: UInt16, timeout: Int = 15) throws -> Int32 {
        var hints = addrinfo()
        hints.ai_family = AF_UNSPEC
        hints.ai_socktype = SOCK_STREAM
        hints.ai_protocol = 0
        var result: UnsafeMutablePointer<addrinfo>?
        let status = getaddrinfo(host, String(port), &hints, &result)
        guard status == 0, let first = result else {
            throw CoreDeviceError.tls("cannot resolve \(host): \(String(cString: gai_strerror(status)))")
        }
        defer { freeaddrinfo(result) }
        var current: UnsafeMutablePointer<addrinfo>? = first
        while let info = current {
            let socket = Darwin.socket(info.pointee.ai_family, info.pointee.ai_socktype, info.pointee.ai_protocol)
            if socket >= 0 {
                var one: Int32 = 1
                setsockopt(socket, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
                setTimeouts(fd: socket, seconds: timeout)
                if connect(socket, info.pointee.ai_addr, info.pointee.ai_addrlen) == 0 {
                    return socket
                }
                close(socket)
            }
            current = info.pointee.ai_next
        }
        throw CoreDeviceError.tls("cannot connect to \(host):\(port)")
    }

    public static func setTimeouts(fd: Int32, seconds: Int) {
        var timeout = timeval(tv_sec: seconds, tv_usec: 0)
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
    }

    public static func readSome(_ fd: Int32, max: Int) throws -> Data {
        var buffer = [UInt8](repeating: 0, count: max)
        while true {
            let count = buffer.withUnsafeMutableBytes { raw in
                recv(fd, raw.baseAddress, max, 0)
            }
            if count > 0 {
                return Data(buffer.prefix(count))
            }
            if count == 0 {
                throw CoreDeviceError.closed
            }
            if errno == EINTR { continue }
            throw CoreDeviceError.tls("recv: \(String(cString: strerror(errno)))")
        }
    }

    public static func readExactly(_ fd: Int32, _ count: Int) throws -> Data {
        var data = Data()
        while data.count < count {
            let chunk = try readSome(fd, max: count - data.count)
            data.append(chunk)
        }
        return data
    }

    public static func writeAll(_ fd: Int32, _ data: Data) throws {
        var offset = 0
        while offset < data.count {
            let written = data.withUnsafeBytes { raw -> Int in
                guard let base = raw.baseAddress else { return 0 }
                return send(fd, base.advanced(by: offset), data.count - offset, 0)
            }
            if written > 0 {
                offset += written
                continue
            }
            if written < 0 && errno == EINTR { continue }
            throw CoreDeviceError.tls("send: \(String(cString: strerror(errno)))")
        }
    }

    /// Client handshake. `pairing` selects the pairing server name and accepts
    /// any well-formed host key for the pairing exchange.
    public static func connectClient(fd: Int32, core: CoreDevice, pairing: Bool) throws -> TlsSession {
        let session = try core.startClient(pairing: pairing)
        var outgoing = try session.takeOutgoing()
        while true {
            if !outgoing.isEmpty {
                try writeAll(fd, outgoing)
                outgoing = Data()
            }
            if !session.isHandshaking() {
                return session
            }
            let record = try readSome(fd, max: 16 * 1024)
            outgoing = try session.receive(bytes: record)
        }
    }

    /// Opens a one-off session with a host outside the trusted group.
    public static func connectOnce(fd: Int32, core: CoreDevice) throws -> TlsSession {
        let session = try core.startOneOff()
        var outgoing = try session.takeOutgoing()
        while true {
            if !outgoing.isEmpty {
                try writeAll(fd, outgoing)
                outgoing = Data()
            }
            if !session.isHandshaking() {
                return session
            }
            let record = try readSome(fd, max: 16 * 1024)
            outgoing = try session.receive(bytes: record)
        }
    }

    /// Host handshake. Reads until the ClientHello is complete, then answers.
    public static func acceptServer(fd: Int32, core: CoreDevice) throws -> TlsSession {
        var hello = Data()
        while true {
            hello.append(try readSome(fd, max: 16 * 1024))
            guard let session = try core.acceptServer(clientHello: hello) else {
                if hello.count > 64 * 1024 {
                    throw CoreDeviceError.tls("ClientHello is too large")
                }
                continue
            }
            var outgoing = try session.takeOutgoing()
            while true {
                if !outgoing.isEmpty {
                    try writeAll(fd, outgoing)
                    outgoing = Data()
                }
                if !session.isHandshaking() {
                    return session
                }
                let record = try readSome(fd, max: 16 * 1024)
                outgoing = try session.receive(bytes: record)
            }
        }
    }

    // Pairing messages are length-prefixed inside the TLS channel.
    public static func writeFrame(_ channel: CoreTlsChannel, _ message: Data) throws {
        guard message.count <= 0xFFFF else { throw CoreDeviceError.pairing("message too large") }
        var frame = Data([UInt8(message.count >> 8), UInt8(message.count & 0xFF)])
        frame.append(message)
        try channel.writePlaintext(frame)
    }

    public static func readFrame(_ channel: CoreTlsChannel) throws -> Data {
        var header = Data()
        while header.count < 2 {
            header.append(try channel.readPlaintext(max: 2 - header.count))
        }
        let size = (Int(header[0]) << 8) | Int(header[1])
        guard size > 0, size <= 512 else {
            throw CoreDeviceError.pairing("bad frame length \(size)")
        }
        var message = Data()
        while message.count < size {
            message.append(try channel.readPlaintext(max: size - message.count))
        }
        return message
    }

    /// Pairs as the viewer. The host must have an offer open.
    public static func pairClient(
        fd: Int32,
        core: CoreDevice,
        prompt: (CoreConfirmation) -> CorePairingChoice
    ) throws {
        let session = try connectClient(fd: fd, core: core, pairing: true)
        let channel = CoreTlsChannel(session: session, fd: fd)
        let start = try core.beginPairingInitiator(channelBinding: session.pairingBinding())
        try writeFrame(channel, start.message)
        let response = try readFrame(channel)
        guard let reveal = try start.session.handleMessage(message: response) else {
            throw CoreDeviceError.pairing("the host sent no reveal")
        }
        try writeFrame(channel, reveal)
        guard let confirmation = try start.session.confirmation() else {
            throw CoreDeviceError.pairing("no confirmation yet")
        }
        let shown = CoreConfirmation(
            digits: confirmation.digits,
            shapes: [UInt8](confirmation.emblemShapes),
            colors: [UInt8](confirmation.emblemColors),
            peerName: try? start.session.peerName()
        )
        let choice = prompt(shown)
        switch choice {
        case .reject:
            try writeFrame(channel, try start.session.reject())
            return
        case .accept, .acceptOnce:
            let local: Data
            if case .acceptOnce = choice {
                local = try start.session.acceptOnce()
            } else {
                local = try start.session.accept()
            }
            try writeFrame(channel, local)
            let peerConfirm = try readFrame(channel)
            _ = try start.session.handleMessage(message: peerConfirm)
        case .enterCode(let digits):
            let local: Data
            do {
                local = try start.session.enterCode(digits: digits)
            } catch {
                try? writeFrame(channel, try start.session.reject())
                throw CoreDeviceError.pairing("the typed code did not match")
            }
            try writeFrame(channel, local)
            let peerConfirm = try readFrame(channel)
            _ = try start.session.handleMessage(message: peerConfirm)
        case .showOnly:
            if let local = try start.session.showOnly() {
                try writeFrame(channel, local)
            }
            while try start.session.pairedPeer() == nil {
                let reply = try readFrame(channel)
                if let out = try start.session.handleMessage(message: reply) {
                    try writeFrame(channel, out)
                }
            }
        }
        try core.finishPairing(start.session)
    }

    /// Pairs as the host. The core offer must be open.
    public static func pairServer(
        session: TlsSession,
        fd: Int32,
        core: CoreDevice,
        prompt: (CoreConfirmation) -> CorePairingChoice
    ) throws {
        let channel = CoreTlsChannel(session: session, fd: fd)
        let commit = try readFrame(channel)
        let start = try core.beginPairingResponder(
            channelBinding: session.pairingBinding(),
            commit: commit
        )
        try writeFrame(channel, start.message)
        let reveal = try readFrame(channel)
        _ = try start.session.handleMessage(message: reveal)
        guard let confirmation = try start.session.confirmation() else {
            throw CoreDeviceError.pairing("no confirmation yet")
        }
        let shown = CoreConfirmation(
            digits: confirmation.digits,
            shapes: [UInt8](confirmation.emblemShapes),
            colors: [UInt8](confirmation.emblemColors),
            peerName: try? start.session.peerName()
        )
        let choice = prompt(shown)
        switch choice {
        case .reject:
            try writeFrame(channel, try start.session.reject())
            return
        case .accept, .acceptOnce:
            let local: Data
            if case .acceptOnce = choice {
                local = try start.session.acceptOnce()
            } else {
                local = try start.session.accept()
            }
            try writeFrame(channel, local)
            let peerConfirm = try readFrame(channel)
            _ = try start.session.handleMessage(message: peerConfirm)
        case .enterCode(let digits):
            let local: Data
            do {
                local = try start.session.enterCode(digits: digits)
            } catch {
                try? writeFrame(channel, try start.session.reject())
                throw CoreDeviceError.pairing("the typed code did not match")
            }
            try writeFrame(channel, local)
            let peerConfirm = try readFrame(channel)
            _ = try start.session.handleMessage(message: peerConfirm)
        case .showOnly:
            if let local = try start.session.showOnly() {
                try writeFrame(channel, local)
            }
            while try start.session.pairedPeer() == nil {
                let reply = try readFrame(channel)
                if let out = try start.session.handleMessage(message: reply) {
                    try writeFrame(channel, out)
                }
            }
        }
        try core.finishPairing(start.session)
    }
}
