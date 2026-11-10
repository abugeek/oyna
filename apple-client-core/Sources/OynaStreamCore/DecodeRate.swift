import Foundation

/// Which frame rates a measured decoder can be asked for (plan 08 M6).
///
/// A decoder's advertised frame rate is a capability range, not a measurement:
/// a device that says it does 120 fps at 1080p may do 90 with a game's bitrate
/// and its own thermal budget. The measurement itself is Rust
/// (`DecodeBudgetHandle`); this is the rule the picker follows.
///
/// An unmeasured decoder is offered everything: a device we have not measured
/// must not be blocked from streaming at all, and the first session is how it
/// gets measured.
public enum DecodeRate {
    /// The rates a decoder can be asked for.
    public static func offered(_ rates: [Int], ceiling: Int?) -> [Int] {
        guard let ceiling else { return rates }
        let allowed = rates.filter { $0 <= ceiling }
        // Never offer nothing: a decoder that measured below every rung still
        // has to stream, at the lowest rung.
        if allowed.isEmpty {
            return rates.min().map { [$0] } ?? []
        }
        return allowed
    }

    /// The highest rate at or below the ceiling, or `nil` when there are none.
    public static func best(_ rates: [Int], ceiling: Int?) -> Int? {
        offered(rates, ceiling: ceiling).max()
    }
}
