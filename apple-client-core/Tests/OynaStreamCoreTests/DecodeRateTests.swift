import XCTest

@testable import OynaStreamCore

/// Which frame rates a measured decoder can be asked for, which is the plan's
/// check for 08-M6.
///
/// The measurement itself is Rust and is tested there; this is the rule the
/// picker follows, and the rule that an unmeasured decoder is not a limit.
final class DecodeRateTests: XCTestCase {
    func testAnUnmeasuredDecoderIsOfferedEverything() {
        let rates = [30, 60, 90, 120]
        XCTAssertEqual(DecodeRate.offered(rates, ceiling: nil), rates)
        XCTAssertEqual(DecodeRate.best(rates, ceiling: nil), 120)
    }

    func testAMeasuredDecoderIsOfferedOnlyWhatItCanDo() {
        let rates = [30, 60, 90, 120]
        // Measured at 120, so the ceiling is 108: 120 is not offered.
        XCTAssertEqual(DecodeRate.offered(rates, ceiling: 108), [30, 60, 90])
        XCTAssertEqual(DecodeRate.best(rates, ceiling: 108), 90)
    }

    func testACeilingAboveEveryRateOffersThemAll() {
        let rates = [30, 60, 90, 120]
        XCTAssertEqual(DecodeRate.offered(rates, ceiling: 240), rates)
        XCTAssertEqual(DecodeRate.best(rates, ceiling: 240), 120)
    }

    func testACeilingBelowEveryRateStillOffersTheLowest() {
        let rates = [30, 60, 90, 120]
        // A decoder that measured below every rung still has to stream, at the
        // lowest rung.
        XCTAssertEqual(DecodeRate.offered(rates, ceiling: 20), [30])
        XCTAssertEqual(DecodeRate.best(rates, ceiling: 20), 30)
    }

    func testNoRatesIsNoChoice() {
        XCTAssertNil(DecodeRate.best([], ceiling: 108))
        XCTAssertEqual(DecodeRate.offered([], ceiling: 108), [])
    }
}
