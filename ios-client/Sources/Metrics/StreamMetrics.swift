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
    var receivedBytes: UInt64 = 0
    var transport = "TCP"
    var reconnectCount = 0
    var displayID: UInt32 = 0
}
