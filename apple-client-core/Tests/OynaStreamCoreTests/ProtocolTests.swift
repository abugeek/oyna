import Foundation
import CoreGraphics
import CoreMedia
import Testing
@testable import OynaStreamCore

@Test func fragmentedAndCoalescedPackets() throws {
    let first = OYN1Packet.hello(codec: .h264, width: 1280, height: 720, fps: 60, bitrate: 20_000)
    let second = OYN1Packet.key(down: true, keysym: KeySym.enter)
    let bytes = first.encoded + second.encoded
    for split in 0...bytes.count {
        var framer = OYN1Framer()
        let received = try framer.append(Data(bytes.prefix(split))) + framer.append(Data(bytes.dropFirst(split)))
        #expect(received == [first, second])
    }
    var framer = OYN1Framer()
    var received: [OYN1Packet] = []
    for byte in bytes { received += try framer.append(Data([byte])) }
    #expect(received == [first, second])
}

@Test func rejectsInvalidHeadersAndExcessiveLength() throws {
    let packet = OYN1Packet.key(down: true, keysym: 97).encoded
    for offset in [0, 6, 7, 12] {
        var malformed = packet
        malformed[offset] = 255
        var framer = OYN1Framer()
        #expect(throws: WireError.self) { try framer.append(malformed) }
    }
}

@Test func slicedDataUsesRelativeOffsets() throws {
    let data = Data([255, 1, 2, 3, 4, 5]).dropFirst()
    #expect(data.unsignedBE(0, as: UInt32.self) == 0x01020304)
    #expect(data.unsignedBE(-1, as: UInt16.self) == nil)
    #expect(data.unsignedBE(4, as: UInt16.self) == nil)
}

@Test func annexBExcludesFollowingDelimiterAndHandlesBothSizes() {
    let bytes = Data([0,0,0,1,0x67,0x12,0x34,0,0,1,0x68,0x56,0,0,0,1,0x65,0x78,0,0])
    let units = AnnexB.split(bytes)
    #expect(units == [Data([0x67,0x12,0x34]), Data([0x68,0x56]), Data([0x65,0x78])])
    #expect(AnnexB.lengthPrefixed(units, codec: .h264) == Data([0,0,0,2,0x65,0x78]))
    #expect(AnnexB.split(Data([0,0,1,0,0,0,1])).isEmpty)
    #expect(AnnexB.split(Data([1,2,3])).isEmpty)
}

@Test func hevcParameterSetsAreNotSentAsSlices() {
    let units = [Data([64,1,5]), Data([66,1,6]), Data([68,1,7]), Data([38,1,8])]
    #expect(AnnexB.lengthPrefixed(units, codec: .hevc) == Data([0,0,0,3,38,1,8]))
}

@Test func avccBlockBufferSkipsParameterSetsAndWritesLengths() throws {
    let bytes = Data([0,0,0,1,0x67,0x12,0,0,1,0x68,0x56,0,0,0,1,0x65,0x78,0])
    let (block, size) = try AnnexB.makeAVCCBlockBuffer(bytes, codec: .h264)
    #expect(size == 6)
    var pointer: UnsafeMutablePointer<Int8>?
    var lengthAtOffset = 0
    var totalLength = 0
    #expect(CMBlockBufferGetDataPointer(block, atOffset: 0,
        lengthAtOffsetOut: &lengthAtOffset, totalLengthOut: &totalLength,
        dataPointerOut: &pointer) == kCMBlockBufferNoErr)
    let output = UnsafeRawBufferPointer(start: pointer, count: size)
    #expect(Array(output) == [0,0,0,2,0x65,0x78])
}

@Test func helloAckUsesNegotiatedCodecAndRejectsInvalidTransport() throws {
    var ack = Data([0,1,5,0,2,208,0,30])
    ack.append(Data(repeating: 0, count: 13))
    let stream = try StreamDescription(ack: ack)
    #expect(stream.codec == .h264 && stream.width == 1280 && stream.height == 720 && stream.fps == 30)
    ack[20] = 2
    #expect(throws: WireError.self) { try StreamDescription(ack: ack) }
    ack[0] = 2
    #expect(throws: WireError.self) { try StreamDescription(ack: ack) }
    #expect(throws: WireError.self) { try StreamDescription(ack: Data()) }
}

@Test func helloAckSeparatesVideoAndInputSpaces() throws {
    var ack = Data([0,1,5,0,2,208,0,30])
    ack.appendBE(UInt32(7))
    ack.appendBE(Float(3840).bitPattern)
    ack.appendBE(Float(2160).bitPattern)
    ack.append(contentsOf: [0, 1]) // TCP video, desktop-point input
    ack.appendBE(UInt16(42000))
    let stream = try StreamDescription(ack: ack)
    #expect(stream.width == 1280 && stream.height == 720)
    #expect(stream.inputSpace == 1)
    #expect(stream.udpSourcePort == 42000)
    #expect(stream.inputWidth == 3840 && stream.inputHeight == 2160)
    let point = VideoGeometry.remotePoint(CGPoint(x: 200, y: 300), in: CGSize(width: 400, height: 600),
        width: 1280, height: 720, inputWidth: stream.inputWidth, inputHeight: stream.inputHeight)
    #expect(point?.0 == 1920 && point?.1 == 1080)

    // macOS reports desktop points but asks for video-pixel input.
    ack[20] = 0
    ack[21] = 0
    let videoPixels = try StreamDescription(ack: ack)
    #expect(videoPixels.inputWidth == 1280 && videoPixels.inputHeight == 720)
}

@Test func helloAckParsesTheUplinkNackFlag() throws {
    var ack = Data([0,1,5,0,2,208,0,30])
    ack.appendBE(UInt32(1))
    ack.appendBE(Float(1280).bitPattern)
    ack.appendBE(Float(720).bitPattern)
    ack.append(contentsOf: [1, 0]) // UDP video
    ack.appendBE(UInt16(42000))
    // Older hosts send 24 bytes: NACKs stay on TCP.
    #expect(try StreamDescription(ack: ack).supportsUplinkNack == false)
    #expect(StreamDescription.uplinkFlagsOffset == ack.count)
    ack.append(StreamDescription.uplinkNack)
    #expect(try StreamDescription(ack: ack).supportsUplinkNack)
    // Other flag bits alone do not enable it.
    ack[24] = 0xFE
    #expect(try StreamDescription(ack: ack).supportsUplinkNack == false)
    // TCP video, or no sender port, never uses the uplink.
    ack[24] = 0x01
    ack[20] = 0
    #expect(try StreamDescription(ack: ack).supportsUplinkNack == false)
    ack[20] = 1
    ack[22] = 0
    ack[23] = 0
    #expect(try StreamDescription(ack: ack).supportsUplinkNack == false)
}

@Test func inputCoalescerKeepsLatestMoveAndOrderedActions() {
    var queue = InputCoalescer()
    queue.append(contentsOf: [
        .mouse(x: 10, y: 10, buttons: 0, action: 0),
        .mouse(x: 20, y: 20, buttons: 0, action: 0),
        .mouse(x: 30, y: 30, buttons: 1, action: 1),
        .mouse(x: 40, y: 40, buttons: 1, action: 0),
        .key(down: true, keysym: 97),
    ])
    #expect(queue.count == 3)
    let batch = queue.takeBatch()
    #expect(batch.count == 3)
    #expect(batch[0].mouseAction == 1)
    #expect(batch[1].mouseAction == 0)
    #expect(Data(batch[1].payload[0..<4]) == Data([0, 40, 0, 40]))
    #expect(batch[2].kind == 5)
}

@Test func videoTimestampAndKeyframeFlags() throws {
    var payload = Data()
    payload.appendBE(UInt64(123456))
    payload.append(contentsOf: [0,0,0,0,0,0,1,0x65])
    let frame = try VideoAccessUnit(payload: payload, flags: 1)
    #expect(frame.isKeyframe && frame.ptsMicroseconds == 123456)
    #expect(frame.data == Data([0,0,1,0x65]))
    #expect(throws: WireError.self) { try VideoAccessUnit(payload: Data(repeating: 0, count: 12), flags: 0) }
}

@Test func inputMatchesWireContract() {
    let mouse = OYN1Packet.mouse(x: 640, y: 360, buttons: 1, action: 1, scrollX: -2, scrollY: 120)
    #expect(mouse.payload == Data([2,128,1,104,1,1,0,0,255,254,0,120]))
    #expect(OYN1Packet.key(down: false, keysym: KeySym.control).payload == Data([0,0,0,0,255,227]))
    #expect(KeySym.text("aé🙂\t\n\u{7f}") == [0x61,0xe9,0x0101f642,KeySym.tab,KeySym.enter,KeySym.backspace])
}

@Test func letterboxMappingRejectsBarsAndClampsActiveDrag() {
    let bounds = CGSize(width: 400, height: 600)
    let point = VideoGeometry.remotePoint(CGPoint(x: 200, y: 300), in: bounds, width: 1280, height: 720)
    #expect(point?.0 == 640 && point?.1 == 360)
    #expect(VideoGeometry.remotePoint(CGPoint(x: 200, y: 20), in: bounds, width: 1280, height: 720) == nil)
    let clamped = VideoGeometry.remotePoint(CGPoint(x: 500, y: -100), in: bounds, width: 1280, height: 720, clamp: true)
    #expect(clamped?.0 == 1279 && clamped?.1 == 0)
}

@Test func hardwareKeyUpReleasesOriginalKeysymAndModifiers() {
    var keyboard = KeyboardState()
    #expect(keyboard.event(identity: "a", keysym: 65, down: true, modifiers: [KeySym.shift]) == [
        .key(down: true, keysym: KeySym.shift), .key(down: true, keysym: 65)
    ])
    #expect(keyboard.event(identity: "a", keysym: 97, down: false, modifiers: []) == [
        .key(down: false, keysym: KeySym.shift), .key(down: false, keysym: 65)
    ])
    #expect(keyboard.releaseAll().isEmpty)
    _ = keyboard.event(identity: "a", keysym: 97, down: true, modifiers: [KeySym.control])
    #expect(keyboard.event(identity: "a", keysym: 97, down: false, modifiers: [KeySym.control]) == [
        .key(down: false, keysym: 97), .key(down: false, keysym: KeySym.control)
    ])
    _ = keyboard.event(identity: "a", keysym: 97, down: true, modifiers: [KeySym.command])
    #expect(keyboard.releaseAll() == [.key(down: false, keysym: 97), .key(down: false, keysym: KeySym.command)])
}

@Test func parameterSetsIgnoreSlicesPaddingAndRepeatedHeaders() {
    let h264 = Data([0,0,1,0x68,8,0,0,0,1,0x68,9,0,0,1,0x67,7,0,0,0,0,1,0x65,1])
    #expect(AnnexB.parameterSets(in: h264, codec: .h264) == [Data([0x67,7]), Data([0x68,8])])
    let hevc = Data([0,0,1,64,1,0,0,1,38,2,0,0,1,68,3,0,0,1,66,4])
    #expect(AnnexB.parameterSets(in: hevc, codec: .hevc) == [Data([64,1]), Data([66,4]), Data([68,3])])
    #expect(AnnexB.parameterSets(in: hevc.dropFirst(5), codec: .hevc).count == 2)
    #expect(AnnexB.parameterSets(in: Data([0,0,1]), codec: .h264).isEmpty)
    #expect(AnnexB.parameterSets(in: hevc, codec: .av1).isEmpty)
}
