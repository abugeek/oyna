import Foundation
import XCTest
@testable import OrchardStreamCore

// Temporary WS-12b probe. These assertions describe behaviour required by
// `docs/design/opv1-wire.md` (D-02, D-03, D-17). They are expected to fail
// against the pre-WS-12b Swift framing and are replaced by the conformance
// suite in the next commit.
final class OPV1LegacyProbeTests: XCTestCase {
    private func bytes(_ hex: String) -> Data {
        precondition(hex.count.isMultiple(of: 2))
        var output = Data(capacity: hex.count / 2)
        var index = hex.startIndex
        while index < hex.endIndex {
            let next = hex.index(index, offsetBy: 2)
            guard let byte = UInt8(hex[index..<next], radix: 16) else {
                preconditionFailure("invalid probe hex")
            }
            output.append(byte)
            index = next
        }
        return output
    }

    func testD02ReservedBytesAreIgnored() throws {
        // header_reserved_nonzero: video frame, reserved = 0xbeef.
        let frame = bytes("4f5056310300beef000000000000000d00000000000000010000000000")
        var framer = OPV1Framer()
        XCTAssertNoThrow(try framer.append(frame))
    }

    func testD03UnknownTypeIsFramedNotRejected() throws {
        // unknown_type_17: type 17, three payload bytes.
        let frame = bytes("4f505631110000000000000000000003aabbcc")
        var framer = OPV1Framer()
        let packets = try framer.append(frame)
        XCTAssertEqual(packets.count, 1)
        XCTAssertEqual(packets.first?.kind, 17)
    }

    func testD17TwoPacketsInOneBufferAreBothReported() throws {
        // two_packets_one_buffer: two 8-byte pings.
        let frame = bytes(
            "4f5056310700000000000000000000080000000000000007"
                + "4f5056310800000000000000000000180000000000000007"
                + "00000000000000080000000000000009"
        )
        var framer = OPV1Framer()
        XCTAssertEqual(try framer.append(frame).count, 2)
    }
}
