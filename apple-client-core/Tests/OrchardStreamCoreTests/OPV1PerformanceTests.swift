import Foundation
import XCTest

@testable import OrchardStreamCore

/// WS-13 step 5: only the two Swift hot paths that WS-13a's profile made
/// interesting. The numbers are reported in the WS-13b report; XCTest prints
/// the average per iteration.
final class OPV1PerformanceTests: XCTestCase {
    func testOPV1DecodePerformance() throws {
        let payload = Data(repeating: 0x55, count: 1_200)
        let encoded = try OPV1Frame(type: .video, flags: 1, sequence: 1, payload: payload).encoded()
        measure {
            for _ in 0..<1_000 {
                _ = try? OPV1Frame.decode(encoded)
            }
        }
    }

    func testHistogramRecordPerformance() {
        let histogram = LatencyHistogram()
        measure {
            for index in 0..<100_000 {
                histogram.record(microseconds: UInt32(index % 5_000 + 1))
            }
        }
    }
}
