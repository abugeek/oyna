import Foundation

/// One OPV1 packet: the header fields a receiver needs plus its payload.
///
/// The byte layout lives in ``OPV1Header``/``OPV1Frame``; this type is the
/// application-facing model. ``reserved`` and ``sequence`` are preserved so a
/// decode/encode round trip is byte-exact (D-02, D-16).
public struct OPV1Packet: Sendable, Equatable {
    public let kind: UInt8
    public let flags: UInt8
    public let reserved: UInt16
    public let sequence: UInt32
    public let payload: Data

    public var type: PacketType { PacketType(wire: kind) }

    public init(
        kind: UInt8,
        flags: UInt8 = 0,
        reserved: UInt16 = 0,
        sequence: UInt32 = 0,
        payload: Data
    ) {
        self.kind = kind
        self.flags = flags
        self.reserved = reserved
        self.sequence = sequence
        self.payload = payload
    }

    public init(
        type: PacketType,
        flags: UInt8 = 0,
        reserved: UInt16 = 0,
        sequence: UInt32 = 0,
        payload: Data
    ) {
        self.init(
            kind: type.wireID,
            flags: flags,
            reserved: reserved,
            sequence: sequence,
            payload: payload)
    }

    /// The typed frame for this packet.
    public var frame: OPV1Frame {
        OPV1Frame(
            header: OPV1Header(
                type: type,
                flags: flags,
                reserved: reserved,
                sequence: sequence,
                payloadLength: UInt32(truncatingIfNeeded: payload.count)),
            payload: payload)
    }

    /// Strict encode. Rejects a payload above the 16 MiB framing limit.
    public func encodedFrame() throws -> Data {
        try frame.encoded()
    }

    /// Compatibility convenience for app senders whose payloads are already
    /// bounded (hello/mouse/key/clipboard builders). Senders that can carry a
    /// large payload use ``encodedFrame()`` so the limit is enforced.
    public var encoded: Data {
        var data = OPV1Header(
            type: type,
            flags: flags,
            reserved: reserved,
            sequence: sequence,
            payloadLength: UInt32(truncatingIfNeeded: payload.count)
        ).encoded
        data.append(payload)
        return data
    }

    /// Mouse action byte for a mouse packet, otherwise nil.
    public var mouseAction: UInt8? {
        guard kind == PacketType.mouse.wireID, payload.count >= 6 else { return nil }
        return payload[payload.startIndex + 5]
    }

    /// An absolute pointer move can be replaced by a newer move without
    /// changing the resulting cursor state.
    public var isCoalescablePointerMove: Bool { mouseAction == MouseAction.move.rawValue }

    public static func hello(
        codec: VideoCodec, width: UInt16, height: UInt16,
        fps: UInt16, bitrate: UInt32, quality: UInt8 = 72,
        udpPort: UInt16 = 0, sessionID: UInt32 = 0,
        codecMask: UInt8? = nil
    ) -> Self {
        var payload = Data([0, 1, codec.rawValue, 0])  // v1, TCP; no display-mode switch
        if udpPort != 0 { payload[3] = 2 }
        payload.appendBE(width)
        payload.appendBE(height)
        payload.appendBE(fps)
        payload.appendBE(bitrate)
        payload.append(min(95, max(50, quality)))
        if udpPort != 0 {
            payload.appendBE(udpPort)
            payload.appendBE(sessionID)
        }
        // Optional trailing capability mask. Older hosts ignore it and honour
        // the desired-codec byte, so omitting it keeps them working.
        if let codecMask { payload.append(codecMask) }
        return Self(kind: PacketType.hello.wireID, payload: payload)
    }

    public static func control(_ command: UInt8, value: UInt32? = nil) -> Self {
        var payload = Data([command])
        if let value { payload.appendBE(value) }
        return Self(kind: PacketType.control.wireID, payload: payload)
    }

    public static func clipboard(_ text: String) -> Self {
        Self(kind: PacketType.clipboard.wireID, payload: OPV1Clipboard.payload(text))
    }

    public static func mouse(
        x: UInt16, y: UInt16, buttons: UInt8, action: UInt8,
        scrollX: Int16 = 0, scrollY: Int16 = 0
    ) -> Self {
        var payload = Data()
        payload.appendBE(x)
        payload.appendBE(y)
        payload.append(contentsOf: [buttons, action, 0, 0])
        payload.appendBE(UInt16(bitPattern: scrollX))
        payload.appendBE(UInt16(bitPattern: scrollY))
        return Self(kind: PacketType.mouse.wireID, payload: payload)
    }

    public static func key(down: Bool, keysym: UInt32) -> Self {
        var payload = Data([down ? 1 : 0, 0])
        payload.appendBE(keysym)
        return Self(kind: PacketType.key.wireID, payload: payload)
    }
}
