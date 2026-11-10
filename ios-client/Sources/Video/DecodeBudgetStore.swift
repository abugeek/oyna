import Foundation
import OynaStreamCore
import os

/// Where the decoder's measured rates are kept (plan 08 M6).
///
/// A decoder's advertised frame rate is a capability range, not a measurement:
/// a device that says it does 120 fps at 1080p may do 90 with a game's bitrate
/// and its own thermal budget. The measurement is a property of the hardware, so
/// it is cached per device rather than re-measured every session.
///
/// The schema and the clamping are Rust; this only stores the JSON the shared
/// budget writes and hands it back. A stored budget this build cannot read falls
/// back to an empty one, which allows everything until the next warm-up.
enum DecodeBudgetStore {
    private static let key = "decodeBudget"
    private static let logger = Logger(subsystem: "oyna.abugeek.mobile", category: "decode")

    /// The stored budget, or an empty one when there is none.
    static func load() -> DecodeBudgetHandle {
        if let stored = UserDefaults.standard.string(forKey: key) {
            do {
                return try DecodeBudgetHandle.fromJson(text: stored)
            } catch {
                logger.warning("stored decode budget refused; measuring again: \(error.localizedDescription)")
            }
        }
        return DecodeBudgetHandle()
    }

    /// Stores a budget, so a measurement survives the session.
    static func save(_ budget: DecodeBudgetHandle) {
        UserDefaults.standard.set(budget.toJson(), forKey: key)
    }

    /// The codec's name in the shared budget.
    static func codec(of codec: VideoCodec) -> DecodeCodecFfi {
        switch codec {
        case .h264: .h264
        case .hevc: .hevc
        case .av1: .av1
        }
    }
}
