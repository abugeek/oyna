import Foundation
import Testing
@testable import OynaStreamCore

private final class RecordOrder: @unchecked Sendable {
    private let lock = NSLock()
    private var created: [UInt8] = []
    private var delivered: [UInt8] = []

    func make(_ value: UInt8) -> Data {
        lock.withLock { created.append(value) }
        return Data([value])
    }

    func receive(_ data: Data) {
        lock.withLock { delivered.append(contentsOf: data) }
    }

    var matched: Bool {
        lock.withLock { created.count == 64 && created == delivered }
    }
}

@Test func concurrentRecordWritesKeepProductionOrder() async throws {
    let order = RecordOrder()
    let writer = AsyncTlsWriter { data in
        if data.first?.isMultiple(of: 2) == true {
            try await Task.sleep(for: .milliseconds(1))
        }
        order.receive(data)
    }
    try await withThrowingTaskGroup(of: Void.self) { group in
        for byte in UInt8(0)..<64 {
            group.addTask { try await writer.write { order.make(byte) } }
        }
        try await group.waitForAll()
    }
    #expect(order.matched)
}

@Test func failedRecordStopsLaterWrites() async {
    enum Failure: Error { case disconnected }
    let writer = AsyncTlsWriter { data in
        #expect(data == Data([1]))
        throw Failure.disconnected
    }
    for byte in [UInt8(1), 2] {
        await #expect(throws: Failure.self) {
            try await writer.write { Data([byte]) }
        }
    }
}
