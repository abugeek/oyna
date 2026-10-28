import Foundation

// Typed OPV1 payloads. Every parser here accepts a longer payload and ignores
// the tail where the specification says so, and returns nil for a payload
// whose *contents* are invalid. Framing errors are separate (``OPV1Error``), so
// a caller can drop one packet and keep the connection.

/// `hello` (type 1) payload.
public struct HelloRequest: Equatable, Sendable {
    public static let minimumLength = 14

    public let version: UInt16
    /// Desired codec: 1 H.264, 2 HEVC, 3 AV1.
    public let codec: UInt8
    /// Bit 0 match display refresh, bit 1 request OPV2 UDP, bit 2 session keys.
    public let flags: UInt8
    public let desiredWidth: UInt16
    public let desiredHeight: UInt16
    public let fps: UInt16
    public let bitrateKbps: UInt32
    /// Optional constant-quality target; nil means the host default.
    public let qualityPercent: UInt8?
    /// Present when flag bit 1 is set.
    public let udpPort: UInt16?
    public let udpSession: UInt32?
    /// Codecs the client can decode: byte 15 without OPV2 fields, 21 with them.
    public let codecMask: UInt8?

    public var matchDisplayRefresh: Bool { flags & 0x01 != 0 }
    public var useUdp: Bool { flags & 0x02 != 0 }
    public var wantsSessionKeys: Bool { flags & 0x04 != 0 }

    /// The best codec in the client mask that this host also encodes.
    ///
    /// Preference is AV1, HEVC, H.264. Returns nil for a legacy hello without a
    /// mask, so the caller keeps honouring the desired-codec byte (D-06).
    public func preferredCodec(hostMask: UInt8) -> UInt8? {
        guard let codecMask, codecMask != 0 else { return nil }
        let candidates = [VideoCodec.av1, VideoCodec.hevc, VideoCodec.h264]
        for codec in candidates where codecMask & codec.mask != 0 && hostMask & codec.mask != 0 {
            return codec.rawValue
        }
        return nil
    }

    public static func parse(_ payload: Data) -> HelloRequest? {
        guard payload.count >= minimumLength,
              let version: UInt16 = payload.unsignedBE(0),
              let width: UInt16 = payload.unsignedBE(4),
              let height: UInt16 = payload.unsignedBE(6),
              let fps: UInt16 = payload.unsignedBE(8),
              let bitrate: UInt32 = payload.unsignedBE(10)
        else { return nil }
        let base = payload.startIndex
        let flags = payload[base + 3]
        let quality = payload.count > 14 ? payload[base + 14] : 0
        var udpPort: UInt16?
        var udpSession: UInt32?
        if flags & 0x02 != 0 {
            // Flag bit 1 with fewer than 21 bytes is malformed.
            guard payload.count >= 21,
                  let port: UInt16 = payload.unsignedBE(15),
                  let session: UInt32 = payload.unsignedBE(17)
            else { return nil }
            udpPort = port
            udpSession = session
        }
        let maskOffset = flags & 0x02 != 0 ? 21 : 15
        let codecMask = payload.count > maskOffset ? payload[base + maskOffset] : nil
        return HelloRequest(
            version: version,
            codec: payload[base + 2],
            flags: flags,
            desiredWidth: width,
            desiredHeight: height,
            fps: fps,
            bitrateKbps: bitrate,
            qualityPercent: quality > 0 ? quality : nil,
            udpPort: udpPort,
            udpSession: udpSession,
            codecMask: codecMask)
    }
}

/// `mouse` (type 4) payload.
public struct MouseEvent: Equatable, Sendable {
    public let x: UInt16
    public let y: UInt16
    public let buttons: UInt8
    /// nil for an action this version does not know; the app ignores it (D-08).
    public let action: MouseAction?
    public let actionRaw: UInt8
    public let scrollX: Int16
    public let scrollY: Int16

    public static func parse(_ payload: Data) -> MouseEvent? {
        guard payload.count >= 12,
              let x: UInt16 = payload.unsignedBE(0),
              let y: UInt16 = payload.unsignedBE(2),
              let scrollXBits: UInt16 = payload.unsignedBE(8),
              let scrollYBits: UInt16 = payload.unsignedBE(10)
        else { return nil }
        let base = payload.startIndex
        let raw = payload[base + 5]
        return MouseEvent(
            x: x,
            y: y,
            buttons: payload[base + 4],
            action: MouseAction(rawValue: raw),
            actionRaw: raw,
            scrollX: Int16(bitPattern: scrollXBits),
            scrollY: Int16(bitPattern: scrollYBits))
    }
}

/// `key` (type 5) payload.
public struct KeyEvent: Equatable, Sendable {
    public let down: Bool
    public let keysym: UInt32

    public static func parse(_ payload: Data) -> KeyEvent? {
        guard payload.count >= 6,
              let keysym: UInt32 = payload.unsignedBE(2)
        else { return nil }
        return KeyEvent(down: payload[payload.startIndex] != 0, keysym: keysym)
    }
}

/// `control` (type 6) payload.
public struct ControlEvent: Equatable, Sendable {
    /// nil for a command this version does not know; the app ignores it (D-09).
    public let command: ControlCommand?
    public let commandRaw: UInt8
    public let value: UInt32

    public static func parse(_ payload: Data) -> ControlEvent? {
        guard let raw = payload.first else { return nil }
        let value: UInt32 = payload.unsignedBE(1) ?? 0
        return ControlEvent(
            command: ControlCommand(rawValue: raw),
            commandRaw: raw,
            value: value)
    }
}

/// `nack` (type 9) payload. Exactly `7 + count` bytes (D-10).
public struct NackEvent: Equatable, Sendable {
    public let frameID: UInt32
    public let fecGroupID: UInt16
    public let indices: [UInt8]

    public static func parse(_ payload: Data) -> NackEvent? {
        guard payload.count >= 8,
              let frameID: UInt32 = payload.unsignedBE(0),
              let group: UInt16 = payload.unsignedBE(4)
        else { return nil }
        let count = Int(payload[payload.startIndex + 6])
        guard count > 0, payload.count == 7 + count else { return nil }
        let start = payload.startIndex + 7
        return NackEvent(
            frameID: frameID,
            fecGroupID: group,
            indices: Array(payload[start..<(start + count)]))
    }
}

/// `feedback` (type 10) payload. The first 28 bytes; the tail is ignored.
public struct FeedbackEvent: Equatable, Sendable {
    public let receivedPackets: UInt32
    public let lostPackets: UInt32
    public let nackRequests: UInt32
    public let fecRecoveredPackets: UInt32
    public let rttMs: UInt32
    public let arrivalGapP95Ms: UInt32
    public let decodeQueue: UInt16
    public let playoutQueue: UInt16

    public static func parse(_ payload: Data) -> FeedbackEvent? {
        guard payload.count >= 28,
              let received: UInt32 = payload.unsignedBE(0),
              let lost: UInt32 = payload.unsignedBE(4),
              let nacks: UInt32 = payload.unsignedBE(8),
              let recovered: UInt32 = payload.unsignedBE(12),
              let rtt: UInt32 = payload.unsignedBE(16),
              let gap: UInt32 = payload.unsignedBE(20),
              let decodeQueue: UInt16 = payload.unsignedBE(24),
              let playoutQueue: UInt16 = payload.unsignedBE(26)
        else { return nil }
        return FeedbackEvent(
            receivedPackets: received,
            lostPackets: lost,
            nackRequests: nacks,
            fecRecoveredPackets: recovered,
            rttMs: rtt,
            arrivalGapP95Ms: gap,
            decodeQueue: decodeQueue,
            playoutQueue: playoutQueue)
    }
}

/// `gamepad` (type 16) payload. Unsupported hosts ignore it (D-11).
public struct GamepadEvent: Equatable, Sendable {
    public let controllerID: UInt8
    public let buttons: UInt16
    public let leftTrigger: UInt8
    public let rightTrigger: UInt8
    public let leftX: Int16
    public let leftY: Int16
    public let rightX: Int16
    public let rightY: Int16

    public static func parse(_ payload: Data) -> GamepadEvent? {
        guard payload.count >= 13,
              let buttons: UInt16 = payload.unsignedBE(1),
              let leftXBits: UInt16 = payload.unsignedBE(5),
              let leftYBits: UInt16 = payload.unsignedBE(7),
              let rightXBits: UInt16 = payload.unsignedBE(9),
              let rightYBits: UInt16 = payload.unsignedBE(11)
        else { return nil }
        let base = payload.startIndex
        return GamepadEvent(
            controllerID: payload[base],
            buttons: buttons,
            leftTrigger: payload[base + 3],
            rightTrigger: payload[base + 4],
            leftX: Int16(bitPattern: leftXBits),
            leftY: Int16(bitPattern: leftYBits),
            rightX: Int16(bitPattern: rightXBits),
            rightY: Int16(bitPattern: rightYBits))
    }
}

/// `ping` (type 7) payload.
public struct PingEvent: Equatable, Sendable {
    public let clientSendMicroseconds: UInt64

    /// An empty or short ping is valid; the missing timestamp is zero (D-12).
    public static func parse(_ payload: Data) -> PingEvent {
        let value: UInt64 = payload.unsignedBE(0) ?? 0
        return PingEvent(clientSendMicroseconds: value)
    }
}

/// `pong` (type 8) payload. A short pong is ignored, not fatal (D-13).
public struct PongEvent: Equatable, Sendable {
    public let clientSendMicroseconds: UInt64
    public let hostReceiveMicroseconds: UInt64
    public let hostSendMicroseconds: UInt64

    public init?(payload: Data) {
        guard payload.count >= 24,
              let clientSend: UInt64 = payload.unsignedBE(0),
              let hostReceive: UInt64 = payload.unsignedBE(8),
              let hostSend: UInt64 = payload.unsignedBE(16)
        else { return nil }
        clientSendMicroseconds = clientSend
        hostReceiveMicroseconds = hostReceive
        hostSendMicroseconds = hostSend
    }
}

/// `pong` payload encoder: always 24 bytes.
public struct PongPayload: Sendable {
    public let clientSendMicroseconds: UInt64
    public let hostReceiveMicroseconds: UInt64
    public let hostSendMicroseconds: UInt64

    public init(
        clientSendMicroseconds: UInt64,
        hostReceiveMicroseconds: UInt64,
        hostSendMicroseconds: UInt64
    ) {
        self.clientSendMicroseconds = clientSendMicroseconds
        self.hostReceiveMicroseconds = hostReceiveMicroseconds
        self.hostSendMicroseconds = hostSendMicroseconds
    }

    public var encoded: Data {
        var data = Data()
        data.appendBE(clientSendMicroseconds)
        data.appendBE(hostReceiveMicroseconds)
        data.appendBE(hostSendMicroseconds)
        return data
    }
}

/// `timing` (type 11) payload.
public struct TimingPayload: Sendable {
    public let framePTSMicroseconds: UInt32
    public let captureHostMicroseconds: UInt64
    public let sendHostMicroseconds: UInt64
    public let captureToSendMicroseconds: UInt32

    public init(
        framePTSMicroseconds: UInt32,
        captureHostMicroseconds: UInt64,
        sendHostMicroseconds: UInt64,
        captureToSendMicroseconds: UInt32
    ) {
        self.framePTSMicroseconds = framePTSMicroseconds
        self.captureHostMicroseconds = captureHostMicroseconds
        self.sendHostMicroseconds = sendHostMicroseconds
        self.captureToSendMicroseconds = captureToSendMicroseconds
    }

    public var encoded: Data {
        var data = Data()
        data.appendBE(framePTSMicroseconds)
        data.appendBE(captureHostMicroseconds)
        data.appendBE(sendHostMicroseconds)
        data.appendBE(captureToSendMicroseconds)
        return data
    }
}

/// `helloAck` (type 2) payload encoder.
///
/// A successful ack is at least 21 bytes, normally 25, and 41 with the
/// per-session nonce. Older senders emitted 21 or 24 bytes (D-07).
public struct HelloAckPayload: Sendable {
    public let status: AckStatus
    public let codec: UInt8
    public let width: UInt16
    public let height: UInt16
    public let fps: UInt16
    public let displayID: UInt32
    public let pointWidth: Float
    public let pointHeight: Float
    public let transport: UInt8
    public let inputSpace: UInt8
    public let udpSourcePort: UInt16
    public let uplinkFlags: UInt8
    public let nonce: Data?

    public init(
        status: AckStatus,
        codec: UInt8,
        width: UInt16,
        height: UInt16,
        fps: UInt16,
        displayID: UInt32,
        pointWidth: Float,
        pointHeight: Float,
        transport: UInt8 = 0,
        inputSpace: UInt8 = 0,
        udpSourcePort: UInt16 = 0,
        uplinkFlags: UInt8 = 0,
        nonce: Data? = nil
    ) {
        self.status = status
        self.codec = codec
        self.width = width
        self.height = height
        self.fps = fps
        self.displayID = displayID
        self.pointWidth = pointWidth
        self.pointHeight = pointHeight
        self.transport = transport
        self.inputSpace = inputSpace
        self.udpSourcePort = udpSourcePort
        self.uplinkFlags = uplinkFlags
        self.nonce = nonce?.count == 16 ? nonce : nil
    }

    public var encoded: Data {
        var data = Data()
        data.append(status.rawValue)
        data.append(codec)
        data.appendBE(width)
        data.appendBE(height)
        data.appendBE(fps)
        data.appendBE(displayID)
        data.appendBE(pointWidth.bitPattern)
        data.appendBE(pointHeight.bitPattern)
        data.append(transport)
        data.append(inputSpace)
        data.appendBE(udpSourcePort)
        data.append(uplinkFlags)
        if let nonce { data.append(nonce) }
        return data
    }
}

/// `notice` (type 15) text policy.
public enum OPV1Notice {
    /// Interoperable maximum (`docs/design/opv1-wire.md` section 3.14).
    public static let maximumBytes = 2_048

    /// Truncate to the limit on a UTF-8 scalar boundary (D-15).
    public static func payload(_ text: String) -> Data {
        truncatedUTF8(text, to: maximumBytes)
    }

    /// Decode a received notice. A longer payload is ignored, not fatal.
    public static func text(from payload: Data) -> String? {
        guard payload.count <= maximumBytes else { return nil }
        return String(data: payload, encoding: .utf8)
    }
}

/// `clipboard` (type 14) text policy.
public enum OPV1Clipboard {
    /// Maximum clipboard payload (`docs/design/opv1-wire.md` section 3.13).
    public static let maximumBytes = 65_536

    public static func payload(_ text: String) -> Data {
        truncatedUTF8(text, to: maximumBytes)
    }

    /// Invalid UTF-8 or an oversized payload is dropped.
    public static func text(from payload: Data) -> String? {
        guard payload.count <= maximumBytes else { return nil }
        return String(data: payload, encoding: .utf8)
    }
}

/// `audio` (type 13) PCM encoder.
public enum OPV1Audio {
    /// Encode interleaved little-endian i16 PCM behind the 16-byte header.
    ///
    /// Returns nil for a body that is empty, malformed, or longer than 200 ms;
    /// the sender drops it instead of putting an empty PCM packet on the wire
    /// (D-14).
    public static func pcmPayload(
        ptsMicroseconds: UInt64,
        sampleRate: UInt32 = 48_000,
        channels: UInt8 = 2,
        pcm: Data
    ) -> Data? {
        guard [24_000, 44_100, 48_000].contains(sampleRate),
              [1, 2].contains(channels),
              !pcm.isEmpty,
              pcm.count.isMultiple(of: Int(channels) * 2),
              pcm.count <= Int(sampleRate) * Int(channels) * 2 / 5
        else { return nil }
        var data = Data()
        data.appendBE(ptsMicroseconds)
        data.appendBE(sampleRate)
        data.append(channels)
        data.append(AudioEncoding.pcm.rawValue)
        data.appendBE(UInt16(0))
        data.append(pcm)
        return data
    }
}

/// UTF-8 bytes up to `maximum`, never splitting a scalar.
private func truncatedUTF8(_ text: String, to maximum: Int) -> Data {
    let bytes = Array(text.utf8)
    guard bytes.count > maximum else { return Data(bytes) }
    var end = maximum
    while end > 0, String(bytes: bytes[0..<end], encoding: .utf8) == nil {
        end -= 1
    }
    return Data(bytes[0..<end])
}
