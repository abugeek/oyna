import Foundation

public struct OYN1Packet: Sendable, Equatable {
    public let kind: UInt8
    public let flags: UInt8
    public let sequence: UInt32
    public let payload: Data

    public init(kind: UInt8, flags: UInt8 = 0, sequence: UInt32 = 0, payload: Data) {
        self.kind = kind
        self.flags = flags
        self.sequence = sequence
        self.payload = payload
    }

    public var encoded: Data {
        var data = Data("OYN1".utf8)
        data.append(contentsOf: [kind, flags, 0, 0])
        data.appendBE(sequence)
        data.appendBE(UInt32(payload.count))
        data.append(payload)
        return data
    }

    /// Mouse action byte for a mouse packet, otherwise nil.
    public var mouseAction: UInt8? {
        guard kind == 4, payload.count >= 6 else { return nil }
        return payload[payload.startIndex + 5]
    }

    /// An absolute pointer move can be replaced by a newer move without
    /// changing the resulting cursor state.
    public var isCoalescablePointerMove: Bool { mouseAction == 0 }

    /// Hello flag: the viewer keys its UDP media with the per-session nonce.
    public static let helloSessionKeys: UInt8 = 0x04

    public static func hello(codec: VideoCodec, width: UInt16, height: UInt16,
                             fps: UInt16, bitrate: UInt32, quality: UInt8 = 72,
                             udpPort: UInt16 = 0, sessionID: UInt32 = 0,
                             codecMask: UInt8? = nil, flags: UInt8 = 0) -> Self {
        // v1, then the codec, then the flag byte (see `HelloFlags` in the protocol crate).
        var payload = Data([0, 1, codec.rawValue, flags])
        if udpPort != 0 { payload[3] |= 2 }
        payload.appendBE(width)
        payload.appendBE(height)
        payload.appendBE(fps)
        payload.appendBE(bitrate)
        payload.append(min(95, max(50, quality)))
        if udpPort != 0 { payload.appendBE(udpPort); payload.appendBE(sessionID) }
        // Optional trailing capability mask. Older hosts ignore it and honour
        // the desired-codec byte, so omitting it keeps them working.
        if let codecMask { payload.append(codecMask) }
        return Self(kind: 1, payload: payload)
    }

    public static func control(_ command: UInt8, value: UInt32? = nil) -> Self {
        var payload = Data([command])
        if let value { payload.appendBE(value) }
        return Self(kind: 6, payload: payload)
    }

    public static func clipboard(_ text: String) -> Self {
        var payload = Data(text.utf8.prefix(65_536))
        // A byte limit must not split a multibyte Unicode scalar.
        while String(data: payload, encoding: .utf8) == nil { payload.removeLast() }
        return Self(kind: 14, payload: payload)
    }

    /// One PNG or JPEG file for the computer's clipboard. Only to a host that
    /// offers `clipboardPictures`.
    public static func clipboardPicture(_ picture: Data) -> Self {
        Self(kind: 51, payload: picture)
    }

    public static func mouse(x: UInt16, y: UInt16, buttons: UInt8, action: UInt8,
                             scrollX: Int16 = 0, scrollY: Int16 = 0) -> Self {
        var payload = Data()
        payload.appendBE(x)
        payload.appendBE(y)
        payload.append(contentsOf: [buttons, action, 0, 0])
        payload.appendBE(scrollX)
        payload.appendBE(scrollY)
        return Self(kind: 4, payload: payload)
    }

    /// A relative pointer move (action 4): `dx` and `dy` are signed deltas.
    ///
    /// The host applies them as a running total, so a lost packet heals on the
    /// next one rather than leaving the pointer short.
    public static func relative(dx: Int16, dy: Int16, buttons: UInt8,
                                scrollX: Int16 = 0, scrollY: Int16 = 0) -> Self {
        var payload = Data()
        payload.appendBE(UInt16(bitPattern: dx))
        payload.appendBE(UInt16(bitPattern: dy))
        payload.append(contentsOf: [buttons, 4, 0, 0])
        payload.appendBE(scrollX)
        payload.appendBE(scrollY)
        return Self(kind: 4, payload: payload)
    }

    public static func key(down: Bool, keysym: UInt32) -> Self {
        var payload = Data([down ? 1 : 0, 0])
        payload.appendBE(keysym)
        return Self(kind: 5, payload: payload)
    }

    /// Multi-touch contact packet (Phase 2 D5).
    public static func touch(id: UInt32, x: UInt16, y: UInt16, action: UInt8,
                             pressure: UInt16 = 512, majorAxis: UInt16 = 10, minorAxis: UInt16 = 10) -> Self {
        var payload = Data()
        payload.appendBE(id)
        payload.appendBE(x)
        payload.appendBE(y)
        payload.append(contentsOf: [action, 0])
        payload.appendBE(pressure)
        payload.appendBE(majorAxis)
        payload.appendBE(minorAxis)
        return Self(kind: 34, payload: payload)
    }

    /// Stylus pen packet (Phase 2 D5).
    public static func pen(x: UInt16, y: UInt16, pressure: UInt16 = 512,
                           tiltX: Int8 = 0, tiltY: Int8 = 0, buttons: UInt8 = 0, action: UInt8 = 0) -> Self {
        var payload = Data()
        payload.appendBE(x)
        payload.appendBE(y)
        payload.appendBE(pressure)
        payload.append(contentsOf: [UInt8(bitPattern: tiltX), UInt8(bitPattern: tiltY), buttons, action, 0, 0])
        return Self(kind: 35, payload: payload)
    }

    /// Pause or resume streaming control packet (Phase 2 D5).
    public static func pause(_ paused: Bool) -> Self {
        control(24, value: paused ? 1 : 0)
    }

    /// Fallback to TCP media stream packet (Phase 2 D7).
    public static func fallbackTcp() -> Self {
        control(25)
    }
}
