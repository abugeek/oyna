import Foundation
import Testing
@testable import OynaStreamCore

struct LinkSamplingTests {
    private func grade(rtt: Double = 12, shown: Double, missed: Double = 0, unansweredPing: Double = 0) -> LinkGradeFfi {
        let health = LinkHealthHandle()
        for _ in 0..<10 {
            _ = health.sample(sample: LinkSampleFfi(rttMs: rtt, shownFps: shown, missedFps: missed,
                                                    unansweredPingMs: unansweredPing))
        }
        return health.grade()
    }

    @Test func aStillScreenIsNotASlowLink() {
        #expect(grade(shown: 0) == .good)
        #expect(grade(shown: 1) == .good)
        #expect(grade(rtt: 0, shown: 1) == .good)
    }

    @Test func aSlowLinkIsStillCalledSlow() {
        #expect(grade(rtt: 250, shown: 1) == .poor)
        #expect(grade(shown: 20, missed: 40) == .poor)
        #expect(grade(shown: 0, unansweredPing: 1_000) == .poor)
    }

    @Test func hostFeaturesSayWatchOnly() throws {
        let json = #"{"version":1,"audio":false,"clipboard":true,"displays":[]"#
        let decode = { (text: String) in try JSONDecoder().decode(HostFeatures.self, from: Data(text.utf8)) }
        #expect(try decode(json + "}").viewOnly == nil)
        #expect(try decode(json + #","viewOnly":true}"#).viewOnly == true)
    }
}
