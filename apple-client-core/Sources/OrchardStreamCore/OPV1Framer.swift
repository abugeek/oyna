import Foundation

// OPV1 TCP framing: the 16-byte header and one frame at a time.
//
// This is the only Swift implementation of the header layout. Hosts and
// viewers keep their sockets and call ``OPV1Header/decode(_:)`` before reading
// a payload, then ``OPV1Framer`` or ``OPV1Frame/decode(_:)`` per frame. The
// byte-exact specification is `docs/design/opv1-wire.md`.
//
// Unknown packet types are returned as ``PacketType/unknown(_:)`` so a receiver
// can ignore a future extension without closing the connection. Only
// ``PacketType/init(strict:)`` rejects them.

/// The fixed 16-byte OPV1 header.
///
///     magic[4] "OPV1" | type: u8 | flags: u8 | reserved: u16 |
///     sequence: u32 | payload length: u32        (all integers big-endian)
public struct OPV1Header: Equatable, Sendable {
    /// Magic at the start of every OPV1 frame.
    public static let magic: [UInt8] = Array("OPV1".utf8)
    /// Fixed header size before the payload.
    public static let size = 16
    /// Largest payload a frame may declare: 16 MiB.
    public static let maximumPayload = 16 * 1024 * 1024

    public let type: PacketType
    public let flags: UInt8
    /// Senders write zero; receivers ignore a non-zero value (D-02).
    public let reserved: UInt16
    /// Advisory per-sender counter. Preserved on re-encode, never ordered on.
    public let sequence: UInt32
    /// Declared payload length. ``decode(_:)`` has already bounded it.
    public let payloadLength: UInt32

    /// The wire type byte. Kept for callers that model packets as bytes.
    public var kind: UInt8 { type.wireID }

    public init(
        type: PacketType,
        flags: UInt8 = 0,
        reserved: UInt16 = 0,
        sequence: UInt32 = 0,
        payloadLength: UInt32
    ) {
        self.type = type
        self.flags = flags
        self.reserved = reserved
        self.sequence = sequence
        self.payloadLength = payloadLength
    }

    public init(
        kind: UInt8,
        flags: UInt8 = 0,
        reserved: UInt16 = 0,
        sequence: UInt32 = 0,
        payloadLength: UInt32
    ) {
        self.init(
            type: PacketType(wire: kind),
            flags: flags,
            reserved: reserved,
            sequence: sequence,
            payloadLength: payloadLength)
    }

    /// Decode a header from the start of `data`.
    ///
    /// A declared payload above ``maximumPayload`` is rejected here, before
    /// any caller allocates or reads the body. Unknown type bytes are accepted.
    ///
    /// - Throws: ``OPV1Error/badMagic``, ``OPV1Error/truncated(needed:actual:)``
    ///   or ``OPV1Error/lengthExceedsMax(_:)``.
    public static func decode(_ data: Data) throws -> OPV1Header {
        guard data.count >= size else {
            throw OPV1Error.truncated(needed: size, actual: data.count)
        }
        let base = data.startIndex
        guard data[base] == magic[0],
            data[base + 1] == magic[1],
            data[base + 2] == magic[2],
            data[base + 3] == magic[3]
        else {
            throw OPV1Error.badMagic
        }
        guard let reserved: UInt16 = data.unsignedBE(6),
            let sequence: UInt32 = data.unsignedBE(8),
            let payloadLength: UInt32 = data.unsignedBE(12)
        else {
            throw OPV1Error.truncated(needed: size, actual: data.count)
        }
        guard Int(payloadLength) <= maximumPayload else {
            throw OPV1Error.lengthExceedsMax(Int(payloadLength))
        }
        return OPV1Header(
            kind: data[base + 4],
            flags: data[base + 5],
            reserved: reserved,
            sequence: sequence,
            payloadLength: payloadLength)
    }

    /// The 16 header bytes. Appends the preserved reserved and sequence fields.
    public var encoded: Data {
        var data = Data(OPV1Header.magic)
        data.append(type.wireID)
        data.append(flags)
        data.appendBE(reserved)
        data.appendBE(sequence)
        data.appendBE(payloadLength)
        return data
    }
}

/// One decoded frame.
///
/// ``consumed`` is `16 + payload length`; trailing bytes in the source buffer
/// belong to the next frame and are never part of the payload (D-17).
public struct OPV1Frame: Equatable, Sendable {
    public let header: OPV1Header
    public let payload: Data

    public var consumed: Int { OPV1Header.size + payload.count }
    public var type: PacketType { header.type }

    /// Build a frame from a header and payload without validating that the two
    /// agree. ``encoded()`` reports `payload_length_mismatch` for the mismatch.
    public init(header: OPV1Header, payload: Data) {
        self.header = header
        self.payload = payload
    }

    /// Build a frame whose header length is derived from `payload`.
    ///
    /// - Throws: ``OPV1Error/lengthExceedsMax(_:)`` above 16 MiB.
    public init(
        type: PacketType,
        flags: UInt8 = 0,
        reserved: UInt16 = 0,
        sequence: UInt32 = 0,
        payload: Data
    ) throws {
        guard payload.count <= OPV1Header.maximumPayload else {
            throw OPV1Error.lengthExceedsMax(payload.count)
        }
        self.init(
            header: OPV1Header(
                type: type,
                flags: flags,
                reserved: reserved,
                sequence: sequence,
                payloadLength: UInt32(payload.count)),
            payload: payload)
    }

    /// Decode exactly one frame and ignore every byte after it.
    ///
    /// - Throws: the header errors from ``OPV1Header/decode(_:)``, or
    ///   ``OPV1Error/truncated(needed:actual:)`` when the payload is incomplete.
    public static func decode(_ data: Data) throws -> OPV1Frame {
        let header = try OPV1Header.decode(data)
        let length = Int(header.payloadLength)
        let total = OPV1Header.size + length
        guard data.count >= total else {
            throw OPV1Error.truncated(needed: total, actual: data.count)
        }
        let start = data.startIndex + OPV1Header.size
        return OPV1Frame(header: header, payload: Data(data[start..<(start + length)]))
    }

    /// Decode one frame and reject any bytes after it (strict/exact mode).
    ///
    /// - Throws: the errors from ``decode(_:)``, plus
    ///   ``OPV1Error/payloadLengthMismatch(expected:actual:)``.
    public static func decodeExact(_ data: Data) throws -> OPV1Frame {
        let frame = try decode(data)
        guard frame.consumed == data.count else {
            throw OPV1Error.payloadLengthMismatch(expected: frame.consumed, actual: data.count)
        }
        return frame
    }

    /// Encode this frame, preserving flags, reserved, and sequence.
    ///
    /// - Throws: ``OPV1Error/payloadLengthMismatch(expected:actual:)`` when the
    ///   header length and payload disagree, or ``OPV1Error/lengthExceedsMax(_:)``.
    public func encoded() throws -> Data {
        let declared = Int(header.payloadLength)
        guard declared == payload.count else {
            throw OPV1Error.payloadLengthMismatch(expected: declared, actual: payload.count)
        }
        guard payload.count <= OPV1Header.maximumPayload else {
            throw OPV1Error.lengthExceedsMax(payload.count)
        }
        var data = header.encoded
        data.append(payload)
        return data
    }

    /// Encode into a caller-provided buffer and return the bytes written.
    ///
    /// - Throws: the errors from ``encoded()``, plus
    ///   ``OPV1Error/bufferTooSmall(needed:available:)``.
    public func encode(into destination: inout [UInt8]) throws -> Int {
        let declared = Int(header.payloadLength)
        guard declared == payload.count else {
            throw OPV1Error.payloadLengthMismatch(expected: declared, actual: payload.count)
        }
        guard payload.count <= OPV1Header.maximumPayload else {
            throw OPV1Error.lengthExceedsMax(payload.count)
        }
        let total = OPV1Header.size + payload.count
        guard destination.count >= total else {
            throw OPV1Error.bufferTooSmall(needed: total, available: destination.count)
        }
        let headerBytes = header.encoded
        destination.withUnsafeMutableBufferPointer { buffer in
            guard let base = buffer.baseAddress else { return }
            for (index, byte) in headerBytes.enumerated() {
                base[index] = byte
            }
            guard !payload.isEmpty else { return }
            payload.copyBytes(
                to: UnsafeMutableRawBufferPointer(
                    start: UnsafeMutableRawPointer(base.advanced(by: OPV1Header.size)),
                    count: payload.count))
        }
        return total
    }
}

/// One framed packet plus the receive interval measured from caller-supplied
/// socket-arrival timestamps.
public struct OPV1PacketArrival: Equatable, Sendable {
    public let packet: OPV1Packet
    /// Time from the frame's 16-byte header becoming available to its last
    /// payload byte. nil when the caller appended bytes without a timestamp.
    public let receiveMicroseconds: UInt32?

    public init(packet: OPV1Packet, receiveMicroseconds: UInt32?) {
        self.packet = packet
        self.receiveMicroseconds = receiveMicroseconds
    }
}

/// Incremental stream decoder: append reads, get every complete frame.
///
/// Bytes after a complete frame stay buffered for the next ``append(_:)``. A
/// malformed header throws; the caller closes the connection because the byte
/// position is unrecoverable.
public struct OPV1Framer: Sendable {
    /// Kept for callers that referenced the old constant.
    public static let maximumPayload = OPV1Header.maximumPayload

    private var buffer = Data()
    /// Byte ranges of the buffered data with the time they arrived, used only
    /// by the timed overload. Consumed as frames are emitted.
    private var arrivals: [(end: Int, timeMicroseconds: UInt64)] = []

    public init() {}

    /// Append bytes and return every frame that is now complete.
    public mutating func append(_ data: Data) throws -> [OPV1Packet] {
        try decode(data, receivedAtMicroseconds: nil).map(\.packet)
    }

    /// Append bytes that arrived at `receivedAtMicroseconds` and report each
    /// frame's payload read interval (header wait excluded).
    public mutating func append(
        _ data: Data,
        receivedAtMicroseconds: UInt64
    ) throws -> [OPV1PacketArrival] {
        try decode(data, receivedAtMicroseconds: receivedAtMicroseconds)
    }

    /// Drop buffered bytes, for example after the session closes.
    public mutating func reset() {
        buffer.removeAll(keepingCapacity: true)
        arrivals.removeAll(keepingCapacity: true)
    }

    private mutating func decode(
        _ data: Data,
        receivedAtMicroseconds: UInt64?
    ) throws -> [OPV1PacketArrival] {
        if let receivedAtMicroseconds {
            arrivals.append((end: buffer.count + data.count, timeMicroseconds: receivedAtMicroseconds))
        } else if !arrivals.isEmpty {
            // Mixing timed and untimed appends would make the timestamps lie.
            arrivals.removeAll(keepingCapacity: true)
        }
        buffer.append(data)
        var packets: [OPV1PacketArrival] = []
        while buffer.count >= OPV1Header.size {
            let header = try OPV1Header.decode(buffer)
            let total = OPV1Header.size + Int(header.payloadLength)
            guard buffer.count >= total else { break }
            let receiveMicroseconds: UInt32?
            if arrivals.isEmpty {
                receiveMicroseconds = nil
            } else {
                let headerTime = arrivalTime(atLeast: OPV1Header.size)
                let payloadTime = arrivalTime(atLeast: total) ?? headerTime
                if let headerTime, let payloadTime, payloadTime >= headerTime {
                    receiveMicroseconds = UInt32(clamping: payloadTime - headerTime)
                } else {
                    receiveMicroseconds = nil
                }
            }
            let start = buffer.startIndex + OPV1Header.size
            let packet = OPV1Packet(
                type: header.type,
                flags: header.flags,
                reserved: header.reserved,
                sequence: header.sequence,
                payload: Data(buffer[start..<(start + Int(header.payloadLength))]))
            packets.append(
                OPV1PacketArrival(packet: packet, receiveMicroseconds: receiveMicroseconds))
            buffer.removeFirst(total)
            if !arrivals.isEmpty {
                arrivals = arrivals.compactMap { entry in
                    let end = entry.end - total
                    return end > 0
                        ? (end: end, timeMicroseconds: entry.timeMicroseconds)
                        : nil
                }
            }
        }
        return packets
    }

    /// The first arrival time at which at least `count` buffered bytes existed.
    private func arrivalTime(atLeast count: Int) -> UInt64? {
        for entry in arrivals where entry.end >= count {
            return entry.timeMicroseconds
        }
        return arrivals.last?.timeMicroseconds
    }
}
