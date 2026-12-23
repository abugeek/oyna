import Testing
@testable import OynaStreamCore

@Test func lateViewerTickAllowsBufferedVideoToRecover() {
    var watch = StreamWatchdog()
    #expect(watch.check(snapshot: 1, lastPacket: 1, lastVideo: 17, paused: false) == .none)
    #expect(watch.check(snapshot: 30, lastPacket: 30, lastVideo: 17, paused: false) == .requestKeyframe)
    #expect(watch.check(snapshot: 31, lastPacket: 31, lastVideo: 31, paused: false) == .none)
}

@Test func silentTransportAndStalledDecoderStillReconnect() {
    var watch = StreamWatchdog()
    #expect(watch.check(snapshot: 2, lastPacket: 2, lastVideo: 0, paused: false) == .requestKeyframe)
    #expect(watch.check(snapshot: 11, lastPacket: 11, lastVideo: 0, paused: false) == .reconnect)
    #expect(watch.check(snapshot: 20, lastPacket: 20, lastVideo: 0, paused: true) == .none)
    #expect(watch.check(snapshot: 26, lastPacket: 20, lastVideo: 0, paused: true) == .reconnect)
}
