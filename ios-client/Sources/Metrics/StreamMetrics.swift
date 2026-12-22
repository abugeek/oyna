import Foundation

struct StreamMetrics: Sendable, Equatable, Codable {
    var fps: Double = 0
    /// Total transport ingress: video payload, headers, FEC parity, audio,
    /// and control.
    var megabits: Double = 0
    /// Decoded video payload only. This is the number Android's HUD shows, so
    /// the two platforms are directly comparable.
    var videoMegabits: Double = 0
    var rttMilliseconds: Double = 0
    var decodeMilliseconds: Double = 0
    var decodeP50Milliseconds: Double = 0
    var decodeP95Milliseconds: Double = 0
    var presentedFPS: Double = 0
    var decodeQueue = 0
    var frameCount = 0
    var droppedFrames = 0
    var audioBuffers = 0
    var audioPlayedBuffers = 0
    var audioDroppedBuffers = 0
    /// "pcm", "opus/tcp" or "opus/udp" once audio arrives.
    var audioCodec = ""
    var audioLostFrames = 0
    var audioRecoveredFrames = 0
    var audioNacks = 0
    var audioDecodeErrors = 0
    /// iOS drop reasons: late slot, too far ahead, queue ahead, restarts.
    var audioDropLate = 0
    var audioDropEarly = 0
    var audioDropQueueAhead = 0
    var audioSilenceInserts = 0
    var audioTimelineRestarts = 0
    /// Host PTS audible at the hardware output when the A/V sample was taken.
    var audioPtsUs: UInt64 = 0
    /// Host PTS of the frame the display timeline says is on screen then.
    var videoPtsUs: UInt64 = 0
    /// Audio minus video in milliseconds. Negative means audio is behind.
    var avOffsetMilliseconds: Double = 0
    /// Hardware output latency used for the audible-position mapping.
    var audioOutputLatencyMilliseconds: Double = 0
    /// Audio rendered but not yet played.
    var audioQueuedMilliseconds: Double = 0
    var receivedBytes: UInt64 = 0
    /// UDP datagrams discarded by the app's bounded receive queues.
    var udpQueueDrops = 0
    /// Delta frames skipped while waiting for an IDR after a loss.
    var skippedFrames = 0
    /// Frames lost or skipped in the last second; with `presentedFPS`, how much
    /// of what the host sent was shown.
    var missedFPS: Double = 0
    /// Age of a ping the host has not answered, else 0.
    var unansweredPingMilliseconds: Double = 0
    /// VideoToolbox sessions rebuilt after a decode error.
    var decoderResets = 0
    var transport = "TCP"
    var reconnectCount = 0
    var displayID: UInt32 = 0
    /// Shadow-mode decision. Empty unless `--policy-shadow` is enabled.
    var policyMode = ""
    var policyReason = ""
}
