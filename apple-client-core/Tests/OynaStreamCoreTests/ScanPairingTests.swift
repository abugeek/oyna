import Foundation
import Testing
@testable import OynaStreamCore

/// One direction of an in-memory connection.
private struct Wire: Sendable {
    private let stream: AsyncStream<Data>
    private let end: AsyncStream<Data>.Continuation

    init() { (stream, end) = AsyncStream.makeStream() }

    func write(_ data: Data) { end.yield(data) }
    func close() { end.finish() }
    func read() async throws -> Data {
        // Its own task: like NWConnection, a pending read outlives a cancel.
        let next = Task { [stream] in
            var iterator = stream.makeAsyncIterator()
            return await iterator.next()
        }
        guard let data = await next.value else { throw CoreDeviceError.closed }
        return data
    }
}

private enum HostAnswer: CaseIterable {
    /// The host's person taps Add.
    case add
    /// The host's person taps Not now.
    case reject
    /// The host goes away while its person is deciding.
    case hangUp
    /// The host answers with a confirm that its key did not sign.
    case forgedConfirm
    /// The code on screen belongs to another device than the one that answers.
    case otherDevice
    /// Another device holds the connection and passes the shown device's messages on.
    case relay
}

/// Scan to pair, viewer side, against a host that follows the `is_scan` branch
/// of `crates/device/src/host.rs`.
struct ScanPairingTests {
    @Test func theHostGetsTheProofBeforeItAsksAndBothSidesSaveTrust() async throws {
        let run = try await exchange(.add)
        #expect(run.error == nil)
        #expect(run.tier == .save)
        #expect(run.hostAsked)
        #expect(run.viewerTrusts == [run.hostKey])
        #expect(run.hostTrusts == [run.viewerKey])
    }

    @Test(arguments: HostAnswer.allCases.filter { $0 != .add })
    fileprivate func anythingButAYesSavesNoTrust(_ answer: HostAnswer) async throws {
        let run = try await exchange(answer)
        #expect(run.error != nil)
        #expect(run.hostAsked == (answer != .otherDevice && answer != .relay))
        #expect(run.viewerTrusts.isEmpty)
        #expect(run.hostTrusts.isEmpty)
    }

    /// Cancel on the phone wins over an Add that arrives afterwards.
    @Test func aCancelledScanIgnoresALateYes() async throws {
        let run = try await exchange(.add, cancelWhileAsking: true)
        #expect(run.hostAsked)
        #expect(run.error is CancellationError)
        #expect(run.viewerTrusts.isEmpty)
        #expect(run.hostTrusts.isEmpty)
    }

    private struct Run {
        var error: (any Error)?
        var tier: PairingChoice?
        var hostAsked = false
        let hostKey: Data
        let viewerKey: Data
        var viewerTrusts: [Data] = []
        var hostTrusts: [Data] = []
    }

    private func exchange(_ answer: HostAnswer, cancelWhileAsking: Bool = false) async throws -> Run {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("oyna-scan-\(UUID().uuidString)", isDirectory: true)
        defer { try? FileManager.default.removeItem(at: root) }
        func device(_ name: String) throws -> CoreDevice {
            try CoreDevice(dataDir: root.appendingPathComponent(name), deviceName: name, forceFileKeyStore: true)
        }
        let host = try device("Mac"), viewer = try device("Phone")
        let shown = answer == .otherDevice ? try device("Other") : host
        let connected = answer == .relay ? try device("Relay") : host
        let offer = try shown.createScanOffer(addresses: ["192.0.2.1:5901"], baseUrl: nil)
        let code = try offer.currentQrText()
        let secret = try offer.currentSecret()
        let toHost = Wire(), toViewer = Wire()

        let phone = Task {
            // Whatever happens here, the host must not wait for more.
            defer { toHost.close() }
            return try await AsyncCoreTls.pairScan(
                qrUrl: code, core: viewer,
                readRecord: { try await toViewer.read() },
                writeRecord: { toHost.write($0) }
            ).resolvedPairingTier
        }
        let computer = Task { () -> Bool in
            defer { toViewer.close() }
            return try await Self.answerScan(core: host, tlsCore: connected, secret: secret, answer: answer, input: toHost, output: toViewer) {
                if cancelWhileAsking { phone.cancel() }
            }
        }

        var run = Run(hostKey: host.info.publicKey, viewerKey: viewer.info.publicKey)
        do { run.tier = try await phone.value } catch { run.error = error }
        run.hostAsked = (try? await computer.value) ?? false
        run.viewerTrusts = try viewer.core.trustedDevices().map(\.publicKey)
        run.hostTrusts = try host.core.trustedDevices().map(\.publicKey)
        return run
    }

    /// Returns whether the host got as far as asking its person.
    private static func answerScan(
        core: CoreDevice, tlsCore: CoreDevice, secret: Data, answer: HostAnswer,
        input: Wire, output: Wire, asking: () -> Void
    ) async throws -> Bool {
        var hello = Data()
        var accepted: TlsSession?
        while accepted == nil {
            hello.append(try await input.read())
            accepted = try tlsCore.acceptServer(clientHello: hello)
        }
        let tls = AsyncCoreTls(
            session: try #require(accepted),
            readRecord: { try await input.read() },
            writeRecord: { output.write($0) }
        )
        try await tls.handshake()
        _ = try core.openPairingOffer()
        let start = try core.beginPairingResponder(
            channelBinding: tls.session.pairingBinding(), commit: try await tls.readFrame())
        try await tls.writeFrame(start.message)
        _ = try start.session.handleMessage(message: try await tls.readFrame()) // reveal
        _ = try start.session.handleMessage(message: try await tls.readFrame()) // proof
        try start.session.verifyScanProof(secret: secret)

        asking()
        switch answer {
        case .hangUp: return true
        case .reject:
            try await tls.writeFrame(try start.session.reject())
            return true
        case .forgedConfirm:
            var confirm = try start.session.accept(choice: .save)
            confirm[confirm.startIndex + 2] ^= 1
            try await tls.writeFrame(confirm)
        case .add, .otherDevice, .relay:
            try await tls.writeFrame(try start.session.accept(choice: .save))
        }
        guard let reply = try? await tls.readFrame() else { return true }
        _ = try start.session.handleMessage(message: reply)
        _ = try core.finishPairing(start.session)
        return true
    }
}
