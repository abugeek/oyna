public enum VideoCodec: UInt8, CaseIterable, Sendable, Identifiable, Codable {
    case h264 = 1
    case hevc = 2

    public var id: UInt8 { rawValue }
    public var name: String { self == .h264 ? "H.264" : "HEVC" }
    public var parameterSetTypes: [UInt8] { self == .h264 ? [7, 8] : [32, 33, 34] }

    public func nalType(_ byte: UInt8) -> UInt8 {
        self == .h264 ? byte & 0x1f : (byte >> 1) & 0x3f
    }
}
