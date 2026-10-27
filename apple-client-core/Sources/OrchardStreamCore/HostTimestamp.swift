import Foundation

/// The host clock shared by video and audio timestamps.
public enum HostTimestamp {
    /// Host PTS values are microseconds on the host's monotonic clock and are
    /// scheduled as `CMTime(value: pts, timescale: 1_000_000)`. `CMTimeValue` is
    /// `Int64`, and Swift traps on an overflowing `Int64(...)`, so a frame whose
    /// timestamp is above this bound cannot be played. Decode boundaries reject
    /// such a packet instead of converting it.
    public static let maximumMicroseconds = UInt64(Int64.max)

    /// Whether a wire timestamp can be scheduled.
    public static func isSchedulable(_ microseconds: UInt64) -> Bool {
        microseconds <= maximumMicroseconds
    }
}
