public enum VideoCodec: UInt8, CaseIterable, Sendable, Identifiable, Codable {
    case h264 = 1
    case hevc = 2
    case av1 = 3

    public var id: UInt8 { rawValue }

    public var name: String {
        switch self {
        case .h264: "H.264"
        case .hevc: "HEVC"
        case .av1: "AV1"
        }
    }

    /// Codec type used by VideoToolbox/CoreMedia `'av01'`. Declared explicitly
    /// so the clients build against SDKs that predate `kCMVideoCodecType_AV1`.
    public var codecType: UInt32 {
        switch self {
        case .h264: 0x6176_6331  // 'avc1'
        case .hevc: 0x6876_6331  // 'hvc1'
        case .av1: 0x6176_3031  // 'av01'
        }
    }

    /// Annex-B parameter-set NAL types. AV1 uses OBUs, not NAL units.
    public var parameterSetTypes: [UInt8] {
        switch self {
        case .h264: [7, 8]
        case .hevc: [32, 33, 34]
        case .av1: []
        }
    }

    public var isAnnexB: Bool { self != .av1 }

    /// Capability-mask bit shared with the hosts.
    public var mask: UInt8 {
        UInt8(1) << (rawValue - 1)
    }

    public func nalType(_ byte: UInt8) -> UInt8 {
        switch self {
        case .h264: byte & 0x1f
        case .hevc: (byte >> 1) & 0x3f
        case .av1: 0
        }
    }
}
