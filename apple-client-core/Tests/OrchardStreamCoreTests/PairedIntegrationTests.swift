import Foundation
import Network
import Testing

@testable import OrchardStreamCore

@Suite(.enabled(if: ProcessInfo.processInfo.environment["ORCHARD_PAIRED_TEST"] == "1"))
struct PairedIntegrationTests: Sendable {
    @Test func validKeyDecryptsVideoAndWrongKeyIsRejected() async throws {
        let path = ProcessInfo.processInfo.environment["ORCHARD_PAIRING_FILE"] ?? "/tmp/orchard-pairing.key"
        let code = try String(contentsOfFile: path, encoding: .utf8)
        let key = try #require(PairingCode.key(from: code))
        let data = try await probe(key: key)
        #expect(data.starts(with: Data("OPV1".utf8)))
        await #expect(throws: (any Error).self) { try await probe(key: Data(repeating: 0xf0, count: 64)) }
        var badToken = key
        badToken[63] ^= 0xff
        await #expect(throws: (any Error).self) { try await probe(key: badToken) }
    }

    private func probe(key: Data) async throws -> Data {
        let connection = NWConnection(host: "127.0.0.1", port: 15903, using: TLSParameters.paired(key: key))
        let (responses, continuation) = AsyncThrowingStream<Data, Error>.makeStream()
        connection.stateUpdateHandler = { state in
            switch state {
            case .ready:
                connection.send(
                    content: Data("OPA1".utf8) + key.suffix(32),
                    completion: .contentProcessed { error in
                        if let error {
                            continuation.finish(throwing: error)
                            return
                        }
                        connection.receive(minimumIncompleteLength: 5, maximumLength: 5) { data, _, _, error in
                            if let error {
                                continuation.finish(throwing: error)
                            } else if data == Data([0x4f, 0x50, 0x41, 0x31, 1]) {
                                let hello = OPV1Packet.hello(codec: .h264, width: 1280, height: 720, fps: 30, bitrate: 20_000).encoded
                                connection.send(
                                    content: hello,
                                    completion: .contentProcessed { error in
                                        if let error {
                                            continuation.finish(throwing: error)
                                            return
                                        }
                                        connection.receive(minimumIncompleteLength: 16, maximumLength: 128) { data, _, _, error in
                                            if let error {
                                                continuation.finish(throwing: error)
                                            } else if let data {
                                                continuation.yield(data)
                                                continuation.finish()
                                            } else {
                                                continuation.finish(throwing: CocoaError(.fileReadUnknown))
                                            }
                                        }
                                    })
                            } else {
                                continuation.finish(throwing: CocoaError(.fileReadNoPermission))
                            }
                        }
                    })
            case .failed(let error): continuation.finish(throwing: error)
            case .cancelled: continuation.finish(throwing: CocoaError(.userCancelled))
            case .waiting(let error): continuation.finish(throwing: error)
            default: break
            }
        }
        let timer = Task {
            do {
                try await Task.sleep(for: .seconds(5))
                connection.cancel()
            } catch { return }
        }
        defer {
            timer.cancel()
            connection.cancel()
        }
        connection.start(queue: DispatchQueue(label: "orchard.paired.integration"))
        for try await response in responses { return response }
        throw CocoaError(.fileReadUnknown)
    }
}
