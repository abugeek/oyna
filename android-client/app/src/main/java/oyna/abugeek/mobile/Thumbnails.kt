package oyna.abugeek.mobile

import android.graphics.Bitmap
import android.graphics.ImageFormat
import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.SystemClock
import android.util.Log
import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.IOException
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import uniffi.oyna_core_ffi.Core

/**
 * One still picture of a paired device's screen for its card (wire command 30).
 *
 * The phone opens a pre-connected session (hello flag PRECONNECT), waits for
 * the hello-ack, sends CONTROL_THUMBNAIL and keeps the first keyframe. The
 * session never activates, so the other device shows no banner. Only over a
 * trusted-device TLS session: there is no pinned-code or plaintext path here.
 */
object ThumbnailWire {
    const val PRECONNECT_FLAG = 0x40
    const val CONTROL_THUMBNAIL = 30
    const val WIDTH = 480
    const val HEIGHT = 270
    const val MAX_KEYFRAME_BYTES = 1 shl 20
    const val MAX_PACKETS = 64
    const val TIMEOUT_MS = 4_000
    const val REFRESH_INTERVAL_MS = 30_000L
    const val HEADER_SIZE = 16
    private val MAGIC = byteArrayOf('O'.code.toByte(), 'Y'.code.toByte(), 'N'.code.toByte(), '1'.code.toByte())

    fun packet(kind: Int, payload: ByteArray): ByteArray {
        val bytes = ByteArray(HEADER_SIZE + payload.size)
        MAGIC.copyInto(bytes, 0)
        bytes[4] = kind.toByte()
        ByteBuffer.wrap(bytes, 12, 4).order(ByteOrder.BIG_ENDIAN).putInt(payload.size)
        payload.copyInto(bytes, HEADER_SIZE)
        return bytes
    }

    /** Small, TCP only, H.264, pre-connected. */
    fun hello(): ByteArray {
        val payload = ByteBuffer.allocate(16).order(ByteOrder.BIG_ENDIAN).apply {
            putShort(1)
            put(VideoCodec.H264.wire.toByte())
            put(PRECONNECT_FLAG.toByte())
            putShort(WIDTH.toShort())
            putShort(HEIGHT.toShort())
            putShort(10)
            putInt(1_500)
            put(60)
            put(VideoCodec.H264.mask.toByte())
        }.array()
        return packet(1, payload)
    }

    fun request(): ByteArray = packet(6, byteArrayOf(CONTROL_THUMBNAIL.toByte()))

    /** Reads one packet; the length is checked before anything is allocated. */
    fun read(input: DataInputStream): ThumbnailReader.Packet {
        val header = ByteArray(HEADER_SIZE)
        input.readFully(header)
        if (!header.copyOfRange(0, 4).contentEquals(MAGIC)) throw IOException("bad OYN1 magic")
        val length = ByteBuffer.wrap(header, 12, 4).order(ByteOrder.BIG_ENDIAN).int
        if (length < 0 || length > MAX_KEYFRAME_BYTES + 64) throw IOException("thumbnail packet too large")
        val payload = ByteArray(length)
        input.readFully(payload)
        return ThumbnailReader.Packet(header[4].toInt() and 0xFF, header[5].toInt() and 0xFF, payload)
    }
}

/** The picture a fetch returns: one keyframe, still encoded. */
class ThumbnailPicture(val codec: VideoCodec, val width: Int, val height: Int, val keyframe: ByteArray)

/** Reads a thumbnail session's packets in order and says what to do next. Pure, for tests. */
class ThumbnailReader {
    class Packet(val kind: Int, val flags: Int, val payload: ByteArray)

    sealed class Step {
        object Wait : Step()
        object SendRequest : Step()
        class Done(val picture: ThumbnailPicture) : Step()
    }

    private var codec: VideoCodec? = null
    private var width = 0
    private var height = 0
    private var packets = 0

    fun handle(packet: Packet): Step {
        packets += 1
        if (packets > ThumbnailWire.MAX_PACKETS) throw IOException("no thumbnail after ${ThumbnailWire.MAX_PACKETS} packets")
        return when (packet.kind) {
            2 -> {
                if (codec != null) throw IOException("second helloAck in a thumbnail")
                val ack = packet.payload
                if (ack.size < 21) throw IOException("short helloAck")
                if (ack[0].toInt() != 0) throw IOException("host refused the thumbnail (status ${ack[0]})")
                codec = VideoCodec.entries.firstOrNull { it.wire == (ack[1].toInt() and 0xFF) }
                    ?: throw IOException("unknown codec in helloAck")
                val buffer = ByteBuffer.wrap(ack).order(ByteOrder.BIG_ENDIAN)
                width = buffer.getShort(2).toInt() and 0xFFFF
                height = buffer.getShort(4).toInt() and 0xFFFF
                if (width == 0 || height == 0) throw IOException("empty size in helloAck")
                Step.SendRequest
            }
            3 -> {
                val streamCodec = codec ?: throw IOException("video before helloAck")
                val payload = packet.payload
                if (payload.size <= 12) throw IOException("short video packet")
                val keyframe = ((payload[8].toInt() or packet.flags) and 1) != 0
                if (!keyframe) return Step.Wait
                val data = payload.copyOfRange(12, payload.size)
                if (data.size > ThumbnailWire.MAX_KEYFRAME_BYTES) throw IOException("thumbnail keyframe too large")
                Step.Done(ThumbnailPicture(streamCodec, width, height, data))
            }
            else -> Step.Wait
        }
    }
}

object ThumbnailFetcher {
    private const val TAG = "Oyna"

    /**
     * Blocks for up to [ThumbnailWire.TIMEOUT_MS]; call it off the main thread.
     * Fails unless the device that answers holds [publicKey].
     */
    fun fetch(core: Core, host: String, port: Int, publicKey: ByteArray): ThumbnailPicture {
        Socket().use { raw ->
            raw.tcpNoDelay = true
            raw.connect(InetSocketAddress(host, port), 2_000)
            raw.soTimeout = ThumbnailWire.TIMEOUT_MS
            val started = SystemClock.elapsedRealtime()
            val tls = CoreTls.connect(core, raw, pairing = false)
            if (!tls.peerPublicKey().contentEquals(publicKey)) throw IOException("another device answered")
            val output = TlsOutput(raw, tls)
            val input = DataInputStream(BufferedInputStream(TlsInput(raw, tls)))
            output.write(ThumbnailWire.hello())
            output.flush()
            val reader = ThumbnailReader()
            while (SystemClock.elapsedRealtime() - started < ThumbnailWire.TIMEOUT_MS) {
                when (val step = reader.handle(ThumbnailWire.read(input))) {
                    ThumbnailReader.Step.Wait -> Unit
                    ThumbnailReader.Step.SendRequest -> {
                        output.write(ThumbnailWire.request())
                        output.flush()
                    }
                    is ThumbnailReader.Step.Done -> return step.picture
                }
            }
            throw IOException("the device did not send a picture in time")
        }
    }

    /** Decodes the keyframe into a bitmap; null when this phone cannot. H.264 and HEVC only. */
    fun decode(picture: ThumbnailPicture): Bitmap? {
        if (picture.codec == VideoCodec.AV1) return null
        if (!validThumbnailSize(picture.width, picture.height)) return null
        val mime = picture.codec.mime
        val format = MediaFormat.createVideoFormat(mime, picture.width, picture.height)
        format.setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible)
        // One small still should leave the hardware decoder free for the
        // live stream. The default component remains available as a fallback.
        val software = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.firstOrNull {
            !it.isEncoder && it.isSoftwareOnly && mime in it.supportedTypes &&
                it.getCapabilitiesForType(mime).isFormatSupported(format)
        }
        val codec = software?.let { runCatching { MediaCodec.createByCodecName(it.name) }.getOrNull() }
            ?: MediaCodec.createDecoderByType(mime)
        try {
            codec.configure(format, null, null, 0)
            codec.start()
            val inIndex = codec.dequeueInputBuffer(500_000)
            if (inIndex < 0) return null
            val input = codec.getInputBuffer(inIndex) ?: return null
            input.clear()
            if (input.remaining() < picture.keyframe.size) return null
            input.put(picture.keyframe)
            codec.queueInputBuffer(inIndex, 0, picture.keyframe.size, 0, MediaCodec.BUFFER_FLAG_KEY_FRAME)
            val endIndex = codec.dequeueInputBuffer(500_000)
            if (endIndex >= 0) codec.queueInputBuffer(endIndex, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
            val info = MediaCodec.BufferInfo()
            val deadline = SystemClock.elapsedRealtime() + 1_500
            while (SystemClock.elapsedRealtime() < deadline) {
                val out = codec.dequeueOutputBuffer(info, 100_000)
                if (out >= 0) {
                    try {
                        if (info.size > 0) {
                            return codec.getOutputImage(out)?.use { it.thumbnail() }
                        }
                        if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) return null
                    } finally {
                        codec.releaseOutputBuffer(out, false)
                    }
                }
            }
            return null
        } catch (error: Exception) {
            Log.w(TAG, "thumbnail decode failed", error)
            return null
        } finally {
            runCatching { codec.stop() }
            codec.release()
        }
    }

    // Decoder surfaces can use opaque vendor formats that an RGBA ImageReader
    // rejects. Read the negotiated flexible YUV planes, including row padding
    // and the pixel stride of interleaved chroma.
    private fun Image.thumbnail(): Bitmap? {
        if (format != ImageFormat.YUV_420_888) return null
        val crop = cropRect
        val width = crop.width()
        val height = crop.height()
        if (!validThumbnailSize(width, height)) return null
        val (y, u, v) = planes.map { ThumbnailPlane(it.buffer.slice(), it.rowStride, it.pixelStride) }
        val pixels = IntArray(width * height)
        var index = 0
        for (row in crop.top until crop.bottom) {
            for (col in crop.left until crop.right) {
                pixels[index++] = thumbnailColor(y[col, row], u[col / 2, row / 2], v[col / 2, row / 2])
            }
        }
        return Bitmap.createBitmap(pixels, width, height, Bitmap.Config.ARGB_8888)
    }
}

// Validate both the peer ACK and the actual output crop before allocation.
internal fun validThumbnailSize(width: Int, height: Int): Boolean =
    width in 1..1920 && height in 1..1920 && width * height <= 1920 * 1080

internal class ThumbnailPlane(private val bytes: ByteBuffer, private val rowStride: Int, private val pixelStride: Int) {
    operator fun get(x: Int, y: Int): Int = bytes.get(y * rowStride + x * pixelStride).toInt() and 255
}

// Limited-range BT.709, the color matrix used by the Mac capture encoder.
internal fun thumbnailColor(y: Int, u: Int, v: Int): Int {
    val luma = 298 * (y - 16) + 128
    val cb = u - 128
    val cr = v - 128
    val red = ((luma + 459 * cr) shr 8).coerceIn(0, 255)
    val green = ((luma - 55 * cb - 136 * cr) shr 8).coerceIn(0, 255)
    val blue = ((luma + 541 * cb) shr 8).coerceIn(0, 255)
    return (255 shl 24) or (red shl 16) or (green shl 8) or blue
}
