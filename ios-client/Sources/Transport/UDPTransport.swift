import Foundation
import Network
import OrchardStreamCore
import Synchronization

/// Counts datagrams discarded because a bounded receive queue was full.
final class DatagramDropCounter: Sendable {
    private let count = Atomic<Int>(0)
    func add() { count.add(1, ordering: .relaxed) }
    var value: Int { count.load(ordering: .relaxed) }
}

actor UDPTransport {
    private let listener: NWListener
    private var connections: [NWConnection] = []
    private let continuation: AsyncStream<Data>.Continuation
    let datagrams: AsyncStream<Data>
    /// Datagrams dropped before StreamEngine read them.
    let drops = DatagramDropCounter()

    init() throws {
        listener = try NWListener(using: .udp, on: .any)
        let stream = AsyncStream<Data>.makeStream(bufferingPolicy: .bufferingNewest(ReceiveQueue.datagramCapacity))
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
        Self.receive(connection, continuation: continuation, drops: drops)
    }

    nonisolated private static func receive(_ connection: NWConnection, continuation: AsyncStream<Data>.Continuation,
                                            drops: DatagramDropCounter) {
        connection.receiveMessage { data, _, _, error in
            if let data, data.count <= ReceiveQueue.maxDatagramBytes, case .dropped = continuation.yield(data) { drops.add() }
            if error == nil { receive(connection, continuation: continuation, drops: drops) }
        }
    }

    func close() {
        listener.cancel()
        for connection in connections { connection.cancel() }
        connections.removeAll()
        continuation.finish()
    }
}
