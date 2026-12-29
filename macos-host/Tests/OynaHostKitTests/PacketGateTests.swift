import Foundation
import XCTest
@testable import OynaHostKit

/// The Mac proxy may have an approval request ready before the backend has
/// answered the viewer's hello. The ack must stay the first OYN1 frame.
final class PacketGateTests: XCTestCase {
    private func frame(type: UInt8, payload: Data) -> Data {
        var data = Data("OYN1".utf8)
        data.append(type)
        data.append(0)
        data.append(contentsOf: [0, 0])
        data.append(contentsOf: [0, 0, 0, 1])
        let length = UInt32(payload.count)
        data.append(contentsOf: [
            UInt8((length >> 24) & 0xff), UInt8((length >> 16) & 0xff),
            UInt8((length >> 8) & 0xff), UInt8(length & 0xff),
        ])
        data.append(payload)
        return data
    }

    func testRelayPacketWaitsForTheFirstCompleteFrame() throws {
        var written: [Data] = []
        let gate = PacketGate { written.append($0) }
        let ack = frame(type: 2, payload: Data(repeating: 7, count: 25))
        let approval = frame(type: 18, payload: Data("pending".utf8))

        gate.send(approval)
        XCTAssertTrue(written.isEmpty, "nothing may precede the ack")

        try gate.writeBackend(ack.prefix(9))
        XCTAssertTrue(written.isEmpty, "a partial ack is not a frame boundary")

        try gate.writeBackend(ack.dropFirst(9))
        XCTAssertEqual(written, [ack, approval])
    }

    func testRelayPacketAfterTheAckGoesStraightOut() throws {
        var written: [Data] = []
        let gate = PacketGate { written.append($0) }
        let ack = frame(type: 2, payload: Data([1]))
        try gate.writeBackend(ack)
        let approval = frame(type: 18, payload: Data("pending".utf8))
        gate.send(approval)
        XCTAssertEqual(written, [ack, approval])
    }

    func testBackendBytesAfterTheFirstFrameAreNotDelayed() throws {
        var written: [Data] = []
        let gate = PacketGate { written.append($0) }
        let ack = frame(type: 2, payload: Data([1]))
        let record = frame(type: 17, payload: Data([2]))
        let approval = frame(type: 18, payload: Data([3]))
        gate.send(approval)
        try gate.writeBackend(ack + record)
        try gate.writeBackend(frame(type: 3, payload: Data([4])))
        XCTAssertEqual(written.count, 4)
        XCTAssertEqual(written[0], ack)
        XCTAssertEqual(written[1], record)
        XCTAssertEqual(written[2], approval)
    }

    func testFrameLengthNeedsTheWholeFirstFrame() {
        let ack = frame(type: 2, payload: Data(repeating: 0, count: 25))
        XCTAssertNil(PacketGate.firstFrameLength(ack.prefix(15)))
        XCTAssertNil(PacketGate.firstFrameLength(ack.dropLast()))
        XCTAssertEqual(PacketGate.firstFrameLength(ack), ack.count)
        XCTAssertNil(PacketGate.firstFrameLength(Data("HTTP/1.1 200 OK\r\n".utf8)))
    }
}

final class CaptureAdmissionTests: XCTestCase {
    func testImageAndStartCompletionWriteOneAcknowledgement() {
        let gate = CaptureAdmission()
        XCTAssertTrue(gate.open {})
        XCTAssertFalse(gate.open { XCTFail("duplicate hello ACK") })
        XCTAssertFalse(gate.cancel(), "a late failure must close the stream")
    }

    func testFailedCaptureCannotPublishALateImage() {
        let gate = CaptureAdmission()
        XCTAssertTrue(gate.cancel())
        XCTAssertFalse(gate.open { XCTFail("success after a failed start") })
    }

    func testNeitherCallerCanOvertakeAnInProgressWrite() {
        let gate = CaptureAdmission()
        let writing = DispatchSemaphore(value: 0)
        let release = DispatchSemaphore(value: 0)
        let done = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            gate.open {
                writing.signal()
                release.wait()
            }
        }
        XCTAssertEqual(writing.wait(timeout: .now() + 2), .success)
        DispatchQueue.global().async {
            gate.open { XCTFail("duplicate hello ACK") }
            done.signal()
        }
        XCTAssertEqual(done.wait(timeout: .now() + 0.03), .timedOut)
        release.signal()
        XCTAssertEqual(done.wait(timeout: .now() + 2), .success)
    }
}
