import Foundation
import Testing

@testable import OrchardStreamCore

private struct BitWriter {
    private var bits: [Bool] = []

    mutating func write(_ value: UInt32, _ count: Int) {
        for index in stride(from: count - 1, through: 0, by: -1) {
            bits.append(((value >> UInt32(index)) & 1) != 0)
        }
    }

    var data: Data {
        var bytes = [UInt8](repeating: 0, count: (bits.count + 7) / 8)
        for (index, bit) in bits.enumerated() where bit {
            bytes[index / 8] |= UInt8(1 << (7 - (index % 8)))
        }
        return Data(bytes)
    }
}

/// A reduced-still-picture profile-0 sequence header with 8-bit 4:2:0 and
/// level 0. It exercises every field the av1C writer reads.
private func sequenceHeaderObu() -> Data {
    var writer = BitWriter()
    writer.write(0, 3)  // seq_profile
    writer.write(0, 1)  // still_picture
    writer.write(1, 1)  // reduced_still_picture_header
    writer.write(0, 5)  // seq_level_idx[0]
    writer.write(0, 4)  // frame_width_bits_minus_1
    writer.write(0, 4)  // frame_height_bits_minus_1
    writer.write(0, 1)  // max_frame_width_minus_1
    writer.write(0, 1)  // max_frame_height_minus_1
    writer.write(0, 1)  // use_128x128_superblock
    writer.write(0, 1)  // enable_filter_intra
    writer.write(0, 1)  // enable_intra_edge_filter
    writer.write(0, 1)  // enable_superres
    writer.write(0, 1)  // enable_cdef
    writer.write(0, 1)  // enable_restoration
    writer.write(0, 1)  // high_bitdepth
    writer.write(0, 1)  // mono_chrome
    writer.write(0, 1)  // color_description_present_flag
    writer.write(0, 1)  // color_range
    writer.write(0, 2)  // chroma_sample_position
    writer.write(0, 1)  // separate_uv_delta_q
    writer.write(0, 1)  // film_grain_params_present
    let payload = writer.data
    return Data([0x0A, UInt8(payload.count)]) + payload
}

@Test func splitsAV1TemporalUnitsIntoOBUs() throws {
    let sequence = sequenceHeaderObu()
    let frame = Data([0x32, 0x02, 0x01, 0x02])
    let temporalUnit = Data([0x12, 0x00]) + sequence + frame

    let obus = try #require(Av1.parseObus(temporalUnit))
    #expect(obus.map(\.type) == [Av1.obuTemporalDelimiter, Av1.obuSequenceHeader, 6])
    #expect(Av1.sequenceHeader(temporalUnit) == sequence)
}

@Test func buildsTheAV1ConfigurationRecordFromTheSequenceHeader() throws {
    let sequence = sequenceHeaderObu()
    let record = try #require(Av1.codecConfigurationRecord(sequenceHeaderObu: sequence))
    #expect(Array(record.prefix(4)) == [0x81, 0x00, 0x0C, 0x00])
    #expect(Data(record.suffix(sequence.count)) == sequence)
}

@Test func stripsNonSampleAV1OBUs() {
    let sequence = sequenceHeaderObu()
    let frame = Data([0x32, 0x02, 0x01, 0x02])
    let temporalUnit = Data([0x12, 0x00]) + sequence + frame + Data([0x7A, 0x00])  // padding
    #expect(Av1.sampleData(temporalUnit) == sequence + frame)
}

@Test func rejectsMalformedOBUs() {
    #expect(Av1.parseObus(Data([0x80, 0x00])) == nil, "forbidden bit")
    #expect(Av1.parseObus(Data([0x32, 0x05, 0x01])) == nil, "size past end")
    #expect(Av1.parseObus(Data([0x32, 0x80])) == nil, "truncated size")
}

@Test func codecWireAndMaskValuesMatchTheTransport() {
    #expect(VideoCodec.h264.rawValue == 1)
    #expect(VideoCodec.hevc.rawValue == 2)
    #expect(VideoCodec.av1.rawValue == 3)
    #expect(VideoCodec.h264.mask == 1)
    #expect(VideoCodec.hevc.mask == 2)
    #expect(VideoCodec.av1.mask == 4)
    #expect(VideoCodec.av1.name == "AV1")
    #expect(VideoCodec.av1.codecType == 0x6176_3031)  // 'av01'
    #expect(!VideoCodec.av1.isAnnexB)
}

@Test func helloCarriesAOneBitAV1Mask() {
    let hello = OPV1Packet.hello(
        codec: .av1, width: 1280, height: 720, fps: 60,
        bitrate: 20_000, codecMask: VideoCodec.av1.mask)
    #expect(hello.payload.count == 16)
    #expect(hello.payload[2] == 3)
    #expect(hello.payload.last == 4)
}
