import Foundation

/// AV1 low-overhead OBU helpers shared by the iOS and macOS clients.
///
/// The Windows host sends one temporal unit per frame. Keyframes carry the
/// sequence header OBU (and reinsert it when NVENC omits it), so the Apple
/// clients can build a VideoToolbox format description without a separate
/// codec-configuration exchange.
public enum Av1 {
    public static let obuSequenceHeader: UInt8 = 1
    public static let obuTemporalDelimiter: UInt8 = 2

    /// One OBU inside a temporal unit. `range` covers the whole OBU, including
    /// its header and size field.
    public struct Obu: Sendable, Equatable {
        public let type: UInt8
        public let range: Range<Int>

        public init(type: UInt8, range: Range<Int>) {
            self.type = type
            self.range = range
        }
    }

    /// Splits a temporal unit into OBUs. Returns nil for a malformed stream
    /// (forbidden bit set, truncated size field, or a size past the end).
    public static func parseObus(_ data: Data) -> [Obu]? {
        let bytes = [UInt8](data)
        var obus: [Obu] = []
        var offset = 0
        while offset < bytes.count {
            let header = bytes[offset]
            guard header & 0x80 == 0 else { return nil }
            let type = (header >> 3) & 0x0F
            let hasExtension = header & 0x04 != 0
            let hasSize = header & 0x02 != 0
            var cursor = offset + 1 + (hasExtension ? 1 : 0)
            guard cursor <= bytes.count else { return nil }
            let end: Int
            if hasSize {
                guard let (size, next) = readLeb128(bytes, cursor) else { return nil }
                cursor = next
                guard size <= bytes.count - cursor else { return nil }
                end = cursor + size
            } else {
                end = bytes.count
            }
            obus.append(Obu(type: type, range: offset..<end))
            offset = end
        }
        return obus
    }

    /// The whole sequence-header OBU of this temporal unit, if present.
    public static func sequenceHeader(_ data: Data) -> Data? {
        guard let obus = parseObus(data),
            let obu = obus.first(where: { $0.type == obuSequenceHeader })
        else {
            return nil
        }
        return data.subdata(in: obu.range)
    }

    /// Sample data in the shape VideoToolbox/AVSampleBufferDisplayLayer wants:
    /// the OBUs needed to decode the frame, without the temporal-delimiter,
    /// redundant-frame-header, tile-list, and padding OBUs.
    public static func sampleData(_ data: Data) -> Data {
        guard let obus = parseObus(data), !obus.isEmpty else { return data }
        var sample = Data()
        for obu in obus {
            switch obu.type {
            case obuTemporalDelimiter, 7, 8, 15:
                continue
            default:
                sample.append(data.subdata(in: obu.range))
            }
        }
        return sample.isEmpty ? data : sample
    }

    /// Builds an `AV1CodecConfigurationRecord` for the `av1C` sample
    /// description atom. `sequenceHeaderObu` must include the OBU header and
    /// size field, matching the FFmpeg/VideoToolbox payload.
    public static func codecConfigurationRecord(sequenceHeaderObu: Data) -> Data? {
        guard let parameters = sequenceParameters(sequenceHeaderObu: sequenceHeaderObu) else {
            return nil
        }
        var record = Data()
        record.append(0x81)  // marker = 1, version = 1
        record.append((parameters.profile << 5) | (parameters.level & 0x1F))
        var profileByte: UInt8 = parameters.tier << 7
        profileByte |= (parameters.highBitDepth ? 1 : 0) << 6
        profileByte |= (parameters.twelveBit ? 1 : 0) << 5
        profileByte |= (parameters.monochrome ? 1 : 0) << 4
        profileByte |= (parameters.chromaSubsamplingX ? 1 : 0) << 3
        profileByte |= (parameters.chromaSubsamplingY ? 1 : 0) << 2
        profileByte |= parameters.chromaSamplePosition & 0x03
        record.append(profileByte)
        // The host does not signal an initial presentation delay. Keep the
        // reserved nibble zero exactly as FFmpeg's av1C writer does.
        record.append(0)
        record.append(sequenceHeaderObu)
        return record
    }

    /// Parses the fields the AV1CodecConfigurationRecord needs from a
    /// sequence-header OBU. Mirrors the reference parser in FFmpeg's
    /// `libavformat/av1.c`.
    public static func sequenceParameters(sequenceHeaderObu: Data) -> SequenceParameters? {
        let bytes = [UInt8](sequenceHeaderObu)
        guard let payload = obuPayload(bytes) else { return nil }
        var reader = BitReader(bytes: bytes, bitOffset: payload.start * 8)
        let payloadEnd = (payload.start + payload.size) * 8
        return try? parseSequenceHeader(&reader, payloadEnd: payloadEnd)
    }

    public struct SequenceParameters: Sendable, Equatable {
        public var profile: UInt8 = 0
        public var level: UInt8 = 0
        public var tier: UInt8 = 0
        public var highBitDepth = false
        public var twelveBit = false
        public var monochrome = false
        public var chromaSubsamplingX = false
        public var chromaSubsamplingY = false
        public var chromaSamplePosition: UInt8 = 0
    }

    private static func parseSequenceHeader(
        _ reader: inout BitReader,
        payloadEnd: Int
    ) throws -> SequenceParameters {
        var parameters = SequenceParameters()
        parameters.profile = UInt8(try reader.read(3))
        _ = try reader.read(1)  // still_picture
        let reducedStillPictureHeader = try reader.read(1) != 0

        if reducedStillPictureHeader {
            parameters.level = UInt8(try reader.read(5))
            parameters.tier = 0
        } else {
            var decoderModelInfoPresent = false
            var bufferDelayLengthMinusOne = 0
            if try reader.read(1) != 0 {  // timing_info_present_flag
                _ = try reader.read(32)  // num_units_in_display_tick
                _ = try reader.read(32)  // time_scale
                if try reader.read(1) != 0 {  // equal_picture_interval
                    try reader.skipUvlc()
                }
                decoderModelInfoPresent = try reader.read(1) != 0
                if decoderModelInfoPresent {
                    bufferDelayLengthMinusOne = Int(try reader.read(5))
                    _ = try reader.read(32)  // num_units_in_decoding_tick
                    _ = try reader.read(10)  // buffer removal/presentation lengths
                }
            }
            let initialDisplayDelayPresent = try reader.read(1) != 0
            let operatingPointsMinusOne = Int(try reader.read(5))
            for index in 0...operatingPointsMinusOne {
                _ = try reader.read(12)  // operating_point_idc
                let level = UInt8(try reader.read(5))
                var tier: UInt8 = 0
                if level > 7, try reader.read(1) != 0 {
                    tier = 1
                }
                if decoderModelInfoPresent, try reader.read(1) != 0 {
                    _ = try reader.read(bufferDelayLengthMinusOne + 1)  // decoder_buffer_delay
                    _ = try reader.read(bufferDelayLengthMinusOne + 1)  // encoder_buffer_delay
                    _ = try reader.read(1)  // low_delay_mode_flag
                }
                if initialDisplayDelayPresent, try reader.read(1) != 0 {
                    _ = try reader.read(4)  // initial_display_delay_minus_1
                }
                if index == 0 {
                    parameters.level = level
                    parameters.tier = tier
                }
            }
        }

        let frameWidthBits = Int(try reader.read(4)) + 1
        let frameHeightBits = Int(try reader.read(4)) + 1
        _ = try reader.read(frameWidthBits)  // max_frame_width_minus_1
        _ = try reader.read(frameHeightBits)  // max_frame_height_minus_1

        if !reducedStillPictureHeader, try reader.read(1) != 0 {  // frame_id_numbers_present_flag
            _ = try reader.read(7)
        }
        _ = try reader.read(3)  // superblock, filter intra, intra edge filter

        if !reducedStillPictureHeader {
            _ = try reader.read(4)  // interintra, masked compound, warped motion, dual filter
            let enableOrderHint = try reader.read(1) != 0
            if enableOrderHint {
                _ = try reader.read(2)  // jnt_comp, ref_frame_mvs
            }
            let chooseScreenContentTools = try reader.read(1) != 0
            let forceScreenContentTools =
                chooseScreenContentTools
                ? 2
                : Int(try reader.read(1))
            if forceScreenContentTools != 0, try reader.read(1) == 0 {  // seq_choose_integer_mv
                _ = try reader.read(1)  // seq_force_integer_mv
            }
            if enableOrderHint {
                _ = try reader.read(3)  // order_hint_bits_minus_1
            }
        }

        _ = try reader.read(3)  // superres, cdef, restoration
        let profile = parameters.profile
        try parseColorConfig(&reader, profile: profile, parameters: &parameters)
        _ = try reader.read(1)  // film_grain_params_present

        guard reader.bitOffset <= payloadEnd else { throw Av1Error.malformedSequenceHeader }
        return parameters
    }

    private static func parseColorConfig(
        _ reader: inout BitReader,
        profile: UInt8,
        parameters: inout SequenceParameters
    ) throws {
        let highBitDepth = try reader.read(1) != 0
        parameters.highBitDepth = highBitDepth
        var twelveBit = false
        if profile == 2, highBitDepth {
            twelveBit = try reader.read(1) != 0
        }
        parameters.twelveBit = twelveBit

        if profile == 1 {
            parameters.monochrome = false
        } else {
            parameters.monochrome = try reader.read(1) != 0
        }

        let colorDescriptionPresent = try reader.read(1) != 0
        var colorPrimaries: UInt8 = 0
        var transferCharacteristics: UInt8 = 0
        var matrixCoefficients: UInt8 = 0
        if colorDescriptionPresent {
            colorPrimaries = UInt8(try reader.read(8))
            transferCharacteristics = UInt8(try reader.read(8))
            matrixCoefficients = UInt8(try reader.read(8))
        }

        if parameters.monochrome {
            _ = try reader.read(1)  // color_range
            parameters.chromaSubsamplingX = true
            parameters.chromaSubsamplingY = true
            parameters.chromaSamplePosition = 0
        } else if colorDescriptionPresent,
            colorPrimaries == 1,  // BT.709
            transferCharacteristics == 13,  // sRGB
            matrixCoefficients == 0
        {  // identity
            parameters.chromaSubsamplingX = false
            parameters.chromaSubsamplingY = false
        } else {
            _ = try reader.read(1)  // color_range
            switch profile {
            case 0:
                parameters.chromaSubsamplingX = true
                parameters.chromaSubsamplingY = true
            case 1:
                parameters.chromaSubsamplingX = false
                parameters.chromaSubsamplingY = false
            default:
                if twelveBit {
                    parameters.chromaSubsamplingX = try reader.read(1) != 0
                    parameters.chromaSubsamplingY =
                        parameters.chromaSubsamplingX
                        ? try reader.read(1) != 0
                        : false
                } else {
                    // Profile 2 with 10-bit samples is 4:2:2.
                    parameters.chromaSubsamplingX = true
                    parameters.chromaSubsamplingY = false
                }
            }
            if parameters.chromaSubsamplingX, parameters.chromaSubsamplingY {
                parameters.chromaSamplePosition = UInt8(try reader.read(2))
            }
        }

        _ = try reader.read(1)  // separate_uv_delta_q
    }

    private static func obuPayload(_ bytes: [UInt8]) -> (start: Int, size: Int)? {
        guard let header = bytes.first, header & 0x80 == 0 else { return nil }
        let hasExtension = header & 0x04 != 0
        let hasSize = header & 0x02 != 0
        var offset = 1 + (hasExtension ? 1 : 0)
        guard offset < bytes.count else { return nil }
        if hasSize {
            guard let (size, next) = readLeb128(bytes, offset) else { return nil }
            offset = next
            guard size <= bytes.count - offset else { return nil }
            return (offset, size)
        }
        return (offset, bytes.count - offset)
    }

    private static func readLeb128(_ bytes: [UInt8], _ start: Int) -> (value: Int, next: Int)? {
        var value = 0
        var offset = start
        for index in 0..<8 {
            guard offset < bytes.count else { return nil }
            let byte = bytes[offset]
            offset += 1
            value |= Int(byte & 0x7F) << (index * 7)
            if byte & 0x80 == 0 {
                return (value, offset)
            }
        }
        return nil
    }
}

public enum Av1Error: Error, Equatable {
    case malformedSequenceHeader
    case unsupportedSequenceHeader
}

/// MSB-first bit reader for the AV1 sequence header.
private struct BitReader {
    private let bytes: [UInt8]
    private(set) var bitOffset: Int

    init(bytes: [UInt8], bitOffset: Int) {
        self.bytes = bytes
        self.bitOffset = bitOffset
    }

    mutating func read(_ count: Int) throws -> UInt32 {
        guard count >= 0, count <= 32 else { throw Av1Error.malformedSequenceHeader }
        var value: UInt32 = 0
        for _ in 0..<count {
            let byteIndex = bitOffset >> 3
            guard byteIndex < bytes.count else { throw Av1Error.malformedSequenceHeader }
            let bitIndex = 7 - (bitOffset & 7)
            value = (value << 1) | UInt32((bytes[byteIndex] >> bitIndex) & 1)
            bitOffset += 1
        }
        return value
    }

    mutating func skipUvlc() throws {
        var leadingZeros = 0
        while leadingZeros < 32 {
            if try read(1) == 1 { break }
            leadingZeros += 1
        }
        if leadingZeros >= 32 { throw Av1Error.malformedSequenceHeader }
        try skip(leadingZeros)
    }

    mutating func skip(_ count: Int) throws {
        guard count >= 0 else { throw Av1Error.malformedSequenceHeader }
        guard bitOffset + count <= bytes.count * 8 else {
            throw Av1Error.malformedSequenceHeader
        }
        bitOffset += count
    }
}
