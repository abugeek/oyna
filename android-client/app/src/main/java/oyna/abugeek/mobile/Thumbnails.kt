package oyna.abugeek.mobile

import android.graphics.Bitmap
import android.graphics.ColorSpace
import android.graphics.PixelFormat
import android.hardware.HardwareBuffer
import android.media.ImageReader
import android.media.MediaCodec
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
        val reader = ImageReader.newInstance(
            picture.width, picture.height, PixelFormat.RGBA_8888, 2,
            HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE or HardwareBuffer.USAGE_GPU_COLOR_OUTPUT,
        )
        val codec = MediaCodec.createDecoderByType(picture.codec.mime)
        try {
            val format = MediaFormat.createVideoFormat(picture.codec.mime, picture.width, picture.height)
            codec.configure(format, reader.surface, null, 0)
            codec.start()
            val inIndex = codec.dequeueInputBuffer(500_000)
            if (inIndex < 0) return null
            codec.getInputBuffer(inIndex)?.apply { clear(); put(picture.keyframe) }
            codec.queueInputBuffer(inIndex, 0, picture.keyframe.size, 0, MediaCodec.BUFFER_FLAG_KEY_FRAME)
            val endIndex = codec.dequeueInputBuffer(500_000)
            if (endIndex >= 0) codec.queueInputBuffer(endIndex, 0, 0, 0, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
            val info = MediaCodec.BufferInfo()
            val deadline = SystemClock.elapsedRealtime() + 1_500
            while (SystemClock.elapsedRealtime() < deadline) {
                val out = codec.dequeueOutputBuffer(info, 100_000)
                if (out >= 0) {
                    codec.releaseOutputBuffer(out, info.size > 0)
                    if (info.size > 0) break
                    if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) return null
                }
            }
            val imageDeadline = SystemClock.elapsedRealtime() + 500
            while (SystemClock.elapsedRealtime() < imageDeadline) {
                reader.acquireLatestImage()?.use { image ->
                    val buffer = image.hardwareBuffer ?: return null
                    buffer.use {
                        val wrapped = Bitmap.wrapHardwareBuffer(it, ColorSpace.get(ColorSpace.Named.SRGB)) ?: return null
                        return wrapped.copy(Bitmap.Config.ARGB_8888, false)
                    }
                }
                SystemClock.sleep(20)
            }
            return null
        } catch (error: Exception) {
            Log.w(TAG, "thumbnail decode failed", error)
            return null
        } finally {
            runCatching { codec.stop() }
            codec.release()
            reader.close()
        }
    }
}
