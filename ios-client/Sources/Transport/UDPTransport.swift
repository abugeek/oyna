import Foundation
import Network
import os

actor UDPTransport {
    private let listener: NWListener
    private var connections: [NWConnection] = []
    private let continuation: AsyncStream<Data>.Continuation
    let datagrams: AsyncStream<Data>

    init() throws {
        listener = try NWListener(using: .udp, on: .any)
        let stream = AsyncStream<Data>.makeStream(bufferingPolicy: .bufferingNewest(128))
        datagrams = stream.stream
        continuation = stream.continuation
    }

    func open() async throws -> UInt16 {
        let (ready, readyContinuation) = AsyncThrowingStream<UInt16, Error>.makeStream()
        let continuation = continuation
        listener.stateUpdateHandler = { [listener] state in
            if case .ready = state, let port = listener.port { readyContinuation.yield(port.rawValue); readyContinuation.finish() }
            else if case .failed(let error) = state { readyContinuation.finish(throwing: error) }
            else if case .cancelled = state { readyContinuation.finish(throwing: CancellationError()) }
        }
        listener.newConnectionHandler = { [weak self] connection in
            Task { await self?.accept(connection, continuation: continuation) }
        }
        listener.start(queue: DispatchQueue(label: "dev.orchardpane.udp.listener"))
        for try await port in ready { return port }
        throw CancellationError()
    }

    private func accept(_ connection: NWConnection, continuation: AsyncStream<Data>.Continuation) {
        guard connections.count < 8 else { connection.cancel(); return }
        connections.append(connection)
        connection.start(queue: DispatchQueue(label: "dev.orchardpane.udp.receive"))
        Self.receive(connection, continuation: continuation)
    }

    nonisolated private static func receive(_ connection: NWConnection, continuation: AsyncStream<Data>.Continuation) {
        connection.receiveMessage { data, _, _, error in
            if let data, data.count <= 1200 { continuation.yield(data) }
            if error == nil { receive(connection, continuation: continuation) }
        }
    }

    /// Sends a datagram from the media port to the host's UDP sender port,
    /// over the inbound connection the host's media opened. Returns false
    /// when there is no such connection yet or the send failed.
    @discardableResult
    func send(_ datagram: Data, toPort port: UInt16) async -> Bool {
        let connection = connections.first { connection in
            if case .hostPort(_, let remote) = connection.endpoint { return remote.rawValue == port }
            return false
        }
        guard let connection else { return false }
        return await withCheckedContinuation { result in
            connection.send(content: datagram, completion: .contentProcessed { error in
                if let error { Self.logger.warning("OPV2 UDP NACK send failed: \(error.localizedDescription, privacy: .public)") }
                result.resume(returning: error == nil)
            })
        }
    }

    private static let logger = Logger(subsystem: "dev.orchardpane.mobile", category: "udp")

    func close() {
        listener.cancel()
        for connection in connections { connection.cancel() }
        connections.removeAll()
        continuation.finish()
    }
}
