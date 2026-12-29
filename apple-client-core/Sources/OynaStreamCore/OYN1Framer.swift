import Foundation

/// TCP framing extracted from the macOS spike, with bounded untrusted lengths.
public struct OYN1Framer: Sendable {
    public static let maximumPayload = 16 * 1024 * 1024
    private var buffer = Data()

    private let limit: Int
    public init(maximumPayload: Int = Self.maximumPayload) {
        limit = min(Self.maximumPayload, max(0, maximumPayload))
    }

    public mutating func append(_ data: Data) throws -> [OYN1Packet] {
        buffer.append(data)
        var packets: [OYN1Packet] = []
        var offset = 0
        while buffer.count - offset >= 16 {
            let base = buffer.startIndex + offset
            guard buffer[base..<(base + 4)].elementsEqual("OYN1".utf8),
                  buffer[base + 6] == 0, buffer[base + 7] == 0,
                  let length: UInt32 = buffer.unsignedBE(offset + 12),
                  length <= limit,
                  let sequence: UInt32 = buffer.unsignedBE(offset + 8) else {
                throw WireError.malformed("header or payload length")
            }
            let total = 16 + Int(length)
            guard buffer.count - offset >= total else { break }
            packets.append(OYN1Packet(kind: buffer[base + 4], flags: buffer[base + 5],
                                      sequence: sequence,
                                      payload: buffer.subdata(in: (base + 16)..<(base + total))))
            offset += total
        }
        if offset > 0 { buffer.removeFirst(offset) }
        return packets
    }
}
