package dev.orchardpane.mobile

/**
 * Parses H.264 Sequence Parameter Set (SPS) NAL units to extract true dimensions.
 *
 * When an encoder dynamically downscales (e.g. from 1280x720 to 960x540 or 480x270),
 * the keyframe contains an updated SPS. Querying dimensions directly from the SPS
 * ensures MediaCodec is configured with matching parameters rather than crashing
 * on vendor decoders (such as Qualcomm OMX) that reject dimension mismatches between
 * MediaFormat and csd-0.
 */
object H264SpsParser {

    data class SpsDimensions(
        val width: Int,
        val height: Int,
        val profileIdc: Int,
        val levelIdc: Int,
    )

    private fun findStartOffset(data: ByteArray): Int {
        if (hasFourByteStartCode(data)) return 4
        if (hasThreeByteStartCode(data)) return 3
        return 0
    }

    private fun hasFourByteStartCode(data: ByteArray): Boolean =
        data.size >= 4 && data[0] == 0.toByte() && data[1] == 0.toByte() &&
            data[2] == 0.toByte() && data[3] == 1.toByte()

    private fun hasThreeByteStartCode(data: ByteArray): Boolean =
        data.size >= 3 && data[0] == 0.toByte() && data[1] == 0.toByte() && data[2] == 1.toByte()

    fun parse(data: ByteArray): SpsDimensions? = runCatching {
        val start = findStartOffset(data)
        if (start >= data.size) return null
        val nalHeader = data[start].toInt() and 0xFF
        if ((nalHeader and 0x1F) != 7) return null // NAL unit type 7 = SPS

        val reader = BitReader(data, start + 1)
        val profileIdc = reader.readBits(8)
        reader.readBits(8) // constraint_set flags
        val levelIdc = reader.readBits(8)
        reader.readUe() // seq_parameter_set_id

        if (profileIdc in HIGH_PROFILES) {
            skipHighProfileParameters(reader)
        }

        reader.readUe() // log2_max_frame_num_minus4
        skipPicOrderCnt(reader)

        reader.readUe() // max_num_ref_frames
        reader.readBit() // gaps_in_frame_num_value_allowed_flag
        val picWidthInMbsMinus1 = reader.readUe()
        val picHeightInMapUnitsMinus1 = reader.readUe()
        val frameMbsOnlyFlag = reader.readBit()
        if (frameMbsOnlyFlag == 0) {
            reader.readBit() // mb_adaptive_frame_field_flag
        }
        reader.readBit() // direct_8x8_inference_flag

        val crop = readCropping(reader)
        val width = (picWidthInMbsMinus1 + 1) * 16 - (crop.left + crop.right) * 2
        val height = (picHeightInMapUnitsMinus1 + 1) * 16 * (2 - frameMbsOnlyFlag) - (crop.top + crop.bottom) * 2
        if (width <= 0 || height <= 0) return null
        SpsDimensions(width, height, profileIdc, levelIdc)
    }.getOrNull()

    private fun skipHighProfileParameters(reader: BitReader) {
        val chromaFormatIdc = reader.readUe()
        if (chromaFormatIdc == 3) {
            reader.readBit() // separate_colour_plane_flag
        }
        reader.readUe() // bit_depth_luma_minus8
        reader.readUe() // bit_depth_chroma_minus8
        reader.readBit() // qpprime_y_zero_transform_bypass_flag
        val seqScalingMatrixPresent = reader.readBit()
        if (seqScalingMatrixPresent == 1) {
            skipScalingMatrices(reader, chromaFormatIdc)
        }
    }

    private fun skipScalingMatrices(reader: BitReader, chromaFormatIdc: Int) {
        val count = if (chromaFormatIdc != 3) 8 else 12
        for (i in 0 until count) {
            val present = reader.readBit()
            if (present == 1) {
                val size = if (i < 6) 16 else 64
                var lastScale = 8
                var nextScale = 8
                for (j in 0 until size) {
                    if (nextScale != 0) {
                        val delta = reader.readSe()
                        nextScale = (lastScale + delta + 256) % 256
                    }
                    lastScale = if (nextScale == 0) lastScale else nextScale
                }
            }
        }
    }

    private fun skipPicOrderCnt(reader: BitReader) {
        val picOrderCntType = reader.readUe()
        if (picOrderCntType == 0) {
            reader.readUe() // log2_max_pic_order_cnt_lsb_minus4
        } else if (picOrderCntType == 1) {
            reader.readBit() // delta_pic_order_always_zero_flag
            reader.readSe() // offset_for_non_ref_pic
            reader.readSe() // offset_for_top_to_bottom_field
            val count = reader.readUe()
            for (i in 0 until count) {
                reader.readSe()
            }
        }
    }

    private data class Crop(val left: Int, val right: Int, val top: Int, val bottom: Int)

    private fun readCropping(reader: BitReader): Crop {
        val frameCroppingFlag = reader.readBit()
        if (frameCroppingFlag == 0) {
            return Crop(0, 0, 0, 0)
        }
        return Crop(
            left = reader.readUe(),
            right = reader.readUe(),
            top = reader.readUe(),
            bottom = reader.readUe(),
        )
    }

    private val HIGH_PROFILES = setOf(100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135)

    private class BitReader(private val bytes: ByteArray, startByte: Int) {
        private var byteOffset = startByte
        private var bitOffset = 0

        fun readBit(): Int {
            if (byteOffset >= bytes.size) {
                throw java.io.EOFException("SPS data truncated at byte $byteOffset")
            }
            val b = bytes[byteOffset].toInt() and 0xFF
            val bit = (b ushr (7 - bitOffset)) and 1
            bitOffset++
            if (bitOffset == 8) {
                bitOffset = 0
                byteOffset++
                advanceEmulationPrevention()
            }
            return bit
        }

        private fun advanceEmulationPrevention() {
            if (isEmulationPrevention()) {
                byteOffset++
            }
        }

        private fun isEmulationPrevention(): Boolean {
            if (byteOffset + 1 >= bytes.size || byteOffset < 2) return false
            return bytes[byteOffset - 2] == 0.toByte() &&
                bytes[byteOffset - 1] == 0.toByte() &&
                bytes[byteOffset] == 3.toByte()
        }

        fun readBits(n: Int): Int {
            var result = 0
            for (i in 0 until n) {
                result = (result shl 1) or readBit()
            }
            return result
        }

        fun readUe(): Int {
            var zeros = 0
            while (readBit() == 0 && zeros < 32) {
                zeros++
            }
            if (zeros == 0) return 0
            val suffix = readBits(zeros)
            return (1 shl zeros) - 1 + suffix
        }

        fun readSe(): Int {
            val ue = readUe()
            val sign = if ((ue and 1) != 0) 1 else -1
            return sign * ((ue + 1) shr 1)
        }
    }
}
