import Foundation

/// Runs the core's TLS session over any asynchronous byte stream.
///
/// Apple's Network.framework cannot expose the TLS exporter, so the iOS app
/// carries the records itself and gets the exporter keys from the core. This is
/// the async equivalent of `CoreTlsChannel`, which works on a socket fd.
public final class AsyncCoreTls: @unchecked Sendable {
    public let session: TlsSession
    /// The pairing token for an old long-code connection, or nil for a device
    /// session that uses exporter keys.
    public let legacyToken: Data?
    public private(set) var resolvedPairingTier: PairingChoice?
    public private(set) var localPairingTier: PairingChoice?
    public private(set) var peerPairingTier: PairingChoice?
    /// The name the other device gave when a pairing finished, if it sent one.
    public private(set) var pairedPeerName: String?
    public var pairingDowngradedFromMine: Bool {
        localPairingTier == .mine && resolvedPairingTier != nil && resolvedPairingTier != .mine
    }
    private let readRecord: () async throws -> Data
    private let writer: AsyncTlsWriter

    public init(
        session: TlsSession,
        legacyToken: Data? = nil,
        readRecord: @escaping @Sendable () async throws -> Data,
        writeRecord: @escaping @Sendable (Data) async throws -> Void
    ) {
        self.session = session
        self.legacyToken = legacyToken
        self.readRecord = readRecord
        self.writer = AsyncTlsWriter(writeRecord: writeRecord)
    }

    /// Starts the viewer side and completes the handshake.
    public static func connect(
        core: CoreDevice,
        readRecord: @escaping @Sendable () async throws -> Data,
        writeRecord: @escaping @Sendable (Data) async throws -> Void
    ) async throws -> AsyncCoreTls {
        let session = try core.startClient(pairing: false)
        let link = AsyncCoreTls(
            session: session,
            readRecord: readRecord,
            writeRecord: writeRecord
        )
        try await link.handshake()
        return link
    }

    /// Starts a one-off request to a host outside the trusted group.
    public static func connectOnce(
        core: CoreDevice,
        readRecord: @escaping @Sendable () async throws -> Data,
        writeRecord: @escaping @Sendable (Data) async throws -> Void
    ) async throws -> AsyncCoreTls {
        let session = try core.startOneOff()
        let link = AsyncCoreTls(
            session: session,
            readRecord: readRecord,
            writeRecord: writeRecord
        )
        try await link.handshake()
        return link
    }

    /// Connects with an old long pairing code and upgrades the connection to
    /// device identities. The app has checked the long code; the token is the
    /// last 32 bytes of the decoded 64-byte code.
    public static func connectLegacy(
        code: String,
        core: CoreDevice,
        readRecord: @escaping @Sendable () async throws -> Data,
        writeRecord: @escaping @Sendable (Data) async throws -> Void
    ) async throws -> AsyncCoreTls {
        guard let credential = PairingCode.key(from: code), credential.count == 64 else {
            throw CoreDeviceError.pairing("the long code is not valid")
        }
        let token = credential.suffix(32)
        let session = try core.startLegacy(code: code)
        let link = AsyncCoreTls(
            session: session,
            legacyToken: token,
            readRecord: readRecord,
            writeRecord: writeRecord
        )
        try await link.handshake()
        var message = Data("OPA2".utf8)
        message.append(token)
        try await link.send(message)
        let reply = try await link.readExactly(5)
        guard reply.prefix(4) == Data("OPA2".utf8), reply[4] == 1 else {
            throw CoreDeviceError.pairing("the host refused the pairing token")
        }
        let binding = try session.upgradeBinding()
        let fingerprint = try core.legacyFingerprint(code: code)
        let hello = try core.core.createUpgradeHello(
            role: .viewer,
            pinnedFingerprint: fingerprint,
            binding: binding
        )
        try await link.writeFrame(hello)
        let hostHello = try await link.readFrame()
        _ = try core.core.completeUpgrade(
            sender: .host,
            pinnedFingerprint: fingerprint,
            binding: binding,
            hello: hostHello
        )
        return link
    }

    /// Runs the pairing exchange from the viewer side.
    public static func pair(
        core: CoreDevice,
        readRecord: @escaping @Sendable () async throws -> Data,
        writeRecord: @escaping @Sendable (Data) async throws -> Void,
        prompt: @escaping @Sendable (CoreConfirmation) async -> CorePairingChoice
    ) async throws -> AsyncCoreTls {
        let session = try core.startClient(pairing: true)
        let link = AsyncCoreTls(
            session: session,
            readRecord: readRecord,
            writeRecord: writeRecord
        )
        try await link.handshake()
        try await link.pairAsViewer(core: core, prompt: prompt)
        return link
    }

    /// Runs the scan-to-pair exchange from the viewer side using the scanned QR payload URL (Phase 2 N8).
    ///
    /// The last read waits for the host's person, so the caller must make
    /// `readRecord` fail once it has waited long enough.
    public static func pairScan(
        qrUrl: String,
        core: CoreDevice,
        readRecord: @escaping @Sendable () async throws -> Data,
        writeRecord: @escaping @Sendable (Data) async throws -> Void
    ) async throws -> AsyncCoreTls {
        let session = try core.startClient(pairing: true)
        let link = AsyncCoreTls(
            session: session,
            readRecord: readRecord,
            writeRecord: writeRecord
        )
        try await link.handshake()
        try await link.pairScanAsViewer(qrUrl: qrUrl, core: core)
        return link
    }

    public func handshake() async throws {
        try await writer.write { try self.session.takeOutgoing() }
        while session.isHandshaking() {
            let record = try await readRecord()
            try await writer.write { try self.session.receive(bytes: record) }
        }
    }

    public func send(_ plaintext: Data) async throws {
        try await writer.write { try self.session.send(plaintext: plaintext) }
    }

    public func readExactly(_ count: Int) async throws -> Data {
        var data = Data()
        while data.count < count {
            data.append(try await read(max: count - data.count))
        }
        return data
    }

    public func read(max: Int = 64 * 1024) async throws -> Data {
        while true {
            let plain = session.read(maxBytes: UInt32(max))
            if !plain.isEmpty { return plain }
            let record = try await readRecord()
            try await writer.write { try self.session.receive(bytes: record) }
        }
    }

    public func sessionKeys() throws -> SessionSecrets {
        try session.sessionKeys()
    }

    public func writeFrame(_ message: Data) async throws {
        guard message.count <= 0xFFFF else {
            throw CoreDeviceError.pairing("message too large")
        }
        var frame = Data([UInt8(message.count >> 8), UInt8(message.count & 0xFF)])
        frame.append(message)
        try await send(frame)
    }

    public func readFrame() async throws -> Data {
        var header = Data()
        while header.count < 2 {
            header.append(try await read(max: 2 - header.count))
        }
        let size = (Int(header[0]) << 8) | Int(header[1])
        guard size > 0, size <= 512 else {
            throw CoreDeviceError.pairing("bad frame length \(size)")
        }
        var message = Data()
        while message.count < size {
            message.append(try await read(max: size - message.count))
        }
        return message
    }

    private func pairAsViewer(
        core: CoreDevice,
        prompt: @escaping @Sendable (CoreConfirmation) async -> CorePairingChoice
    ) async throws {
        let start = try core.beginPairingInitiator(channelBinding: session.pairingBinding())
        try await writeFrame(start.message)
        let response = try await readFrame()
        guard let reveal = try start.session.handleMessage(message: response) else {
            throw CoreDeviceError.pairing("the host sent no reveal")
        }
        try await writeFrame(reveal)
        guard let confirmation = try start.session.confirmation() else {
            throw CoreDeviceError.pairing("no confirmation yet")
        }
        let shown = CoreConfirmation(
            digits: confirmation.digits,
            shapes: [UInt8](confirmation.emblemShapes),
            colors: [UInt8](confirmation.emblemColors),
            peerName: try? start.session.peerName()
        )
        let choice = await prompt(shown)
        switch choice {
        case .reject:
            try await writeFrame(try start.session.reject())
            return
        case .acceptSaved, .acceptMine, .acceptOnce:
            guard let ffiChoice = choice.ffiChoice else { return }
            try await writeFrame(try start.session.accept(choice: ffiChoice))
            let peerConfirm = try await readFrame()
            _ = try start.session.handleMessage(message: peerConfirm)
        case .enterCode(let digits):
            let local: Data
            do {
                local = try start.session.enterCode(digits: digits)
            } catch {
                try? await writeFrame(try start.session.reject())
                throw CoreDeviceError.pairing("the typed code did not match")
            }
            try await writeFrame(local)
            let peerConfirm = try await readFrame()
            _ = try start.session.handleMessage(message: peerConfirm)
        case .showOnly:
            if let local = try start.session.showOnly() {
                try await writeFrame(local)
            }
            while try start.session.pairedPeer() == nil {
                let reply = try await readFrame()
                if let out = try start.session.handleMessage(message: reply) {
                    try await writeFrame(out)
                }
            }
        }
        localPairingTier = try? start.session.localTier()
        peerPairingTier = try? start.session.peerTier()
        pairedPeerName = (try? start.session.pairedPeer())?.name
        resolvedPairingTier = try core.finishPairing(start.session)
    }

    private func pairScanAsViewer(
        qrUrl: String,
        core: CoreDevice
    ) async throws {
        let start = try core.core.beginPairingScanInitiator(
            channelBinding: session.pairingBinding(),
            payloadUrl: qrUrl
        )
        try await writeFrame(start.message)
        let response = try await readFrame()
        guard let reveal = try start.session.handleMessage(message: response) else {
            throw CoreDeviceError.pairing("the host sent no response")
        }
        // The core accepted this as a Response: version, tag, then the
        // sender's 32-byte identity key. It must be the key TLS proved.
        let hostKey = session.peerPublicKey()
        guard hostKey != nil, response.dropFirst(2).prefix(32) == hostKey else {
            throw CoreDeviceError.pairing("the response came from another device")
        }
        try await writeFrame(reveal)
        guard let proof = try start.session.scanProofMessage() else {
            throw CoreDeviceError.pairing("no scan proof")
        }
        try await writeFrame(proof)
        // The host asks its person now; its confirm is their yes.
        let answer = try await readFrame()
        guard let confirm = try start.session.handleMessage(message: answer) else {
            throw CoreDeviceError.pairing("the host did not add this device")
        }
        // A person who cancelled while waiting must not be paired by a late yes.
        try Task.checkCancellation()
        try await writeFrame(confirm)
        guard try start.session.pairedPeer()?.publicKey == hostKey else {
            throw CoreDeviceError.pairing("the scanned code belongs to another device")
        }
        localPairingTier = try? start.session.localTier()
        peerPairingTier = try? start.session.peerTier()
        pairedPeerName = (try? start.session.pairedPeer())?.name
        resolvedPairingTier = try core.finishPairing(start.session)
    }

}

/// Serializes record writes from the handshake, media and control paths.
actor AsyncTlsWriter {
    private var tail: Task<Void, Error>?
    private let writeRecord: @Sendable (Data) async throws -> Void

    init(writeRecord: @escaping @Sendable (Data) async throws -> Void) {
        self.writeRecord = writeRecord
    }

    func write(_ produce: @Sendable () throws -> Data) async throws {
        // Producing a record advances the core's send sequence. Enqueue it
        // before any suspension, including a hop to a different actor.
        let data = try produce()
        guard !data.isEmpty else { return }
        // Actor isolation alone does not keep writes ordered across an await.
        // Propagate a failed write to its successors rather than skipping a
        // record. Reads that generate no output can still make progress.
        let previous = tail
        let next = Task { [writeRecord] in
            try await previous?.value
            try await writeRecord(data)
        }
        tail = next
        try await next.value
    }
}
