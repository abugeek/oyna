import Foundation

struct StreamMetrics: Sendable, Equatable, Codable {
    var fps: Double = 0
    var megabits: Double = 0
    var rttMilliseconds: Double = 0
    var decodeMilliseconds: Double = 0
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
    var receivedBytes: UInt64 = 0
    /// UDP datagrams discarded by the app's bounded receive queues.
    var udpQueueDrops = 0
    /// Delta frames skipped while waiting for an IDR after a loss.
    var skippedFrames = 0
    /// VideoToolbox sessions rebuilt after a decode error.
    var decoderResets = 0
    var transport = "TCP"
    var reconnectCount = 0
    var displayID: UInt32 = 0
}
