package dev.orchardpane.mobile

import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaFormat
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.Executors

/**
 * Decodes 48 kHz Opus frames with MediaCodec (`audio/opus`) on its own thread
 * and hands 16-bit PCM to [output] as ordinary [StreamClient.AudioPacket]s, so
 * the existing [AudioPlayer] keeps scheduling, A/V sync, and gap filling.
 *
 * Frames arrive in sequence order (the Rust jitter buffer or TCP guarantees
 * that). A frame the network lost is never decoded; its absence shows up as a
 * PTS gap, which [AudioPlayer] fills with silence, and as `lostBefore` on the
 * next packet for the drop statistics.
 */
class OpusAudioDecoder(
    private val output: (StreamClient.AudioPacket) -> Unit,
) {
    data class Input(
        val ptsUs: Long,
        val sampleRate: Int,
        val channels: Int,
        val data: ByteArray,
        val lostBefore: Int,
        val receivedNs: Long = System.nanoTime(),
    )

    private val executor = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "opus-decoder").apply { isDaemon = true }
    }
    private val scope = CoroutineScope(SupervisorJob() + executor.asCoroutineDispatcher())
    private val inputs = Channel<Input>(
        capacity = 64,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
        onUndeliveredElement = { overflowed += 1 },
    )

    private var codec: MediaCodec? = null
    private var codecRate = 0
    private var codecChannels = 0
    /** Arrival time and loss count by PTS, re-attached to decoded output. */
    private val pendingMeta = ArrayDeque<Triple<Long, Long, Int>>()

    @Volatile var decoded = 0L
        private set
    @Volatile var overflowed = 0L
        private set
    @Volatile var errors = 0L
        private set

    init {
        scope.launch {
            while (isActive) {
                val input = inputs.receiveCatching().getOrNull() ?: break
                decode(input)
            }
        }
    }

    fun submit(input: Input) {
        inputs.trySend(input)
    }

    fun close() {
        inputs.close()
        scope.launch {
            releaseCodec()
        }.invokeOnCompletion {
            scope.cancel()
            executor.shutdown()
        }
    }

    private fun decode(input: Input) {
        val current = ensureCodec(input.sampleRate, input.channels) ?: return
        try {
            val index = current.dequeueInputBuffer(INPUT_TIMEOUT_US)
            if (index < 0) {
                // The decoder is stuck; drop this frame rather than block the
                // audio path. Its PTS gap becomes silence downstream.
                errors += 1
                drain(current, 0)
                return
            }
            val buffer = current.getInputBuffer(index) ?: return
            buffer.clear()
            buffer.put(input.data)
            pendingMeta.addLast(Triple(input.ptsUs, input.receivedNs, input.lostBefore))
            while (pendingMeta.size > MAX_PENDING_META) {
                pendingMeta.removeFirst()
            }
            current.queueInputBuffer(index, 0, input.data.size, input.ptsUs, 0)
            drain(current, OUTPUT_TIMEOUT_US)
        } catch (error: IllegalStateException) {
            Log.w(TAG, "Opus decode failed; recreating decoder", error)
            errors += 1
            releaseCodec()
        }
    }

    private fun drain(current: MediaCodec, firstTimeoutUs: Long) {
        val info = MediaCodec.BufferInfo()
        var timeout = firstTimeoutUs
        while (true) {
            val index = current.dequeueOutputBuffer(info, timeout)
            timeout = 0
            when {
                index >= 0 -> {
                    val buffer = current.getOutputBuffer(index)
                    if (buffer != null && info.size > 0) {
                        val pcm = ByteArray(info.size)
                        buffer.position(info.offset)
                        buffer.get(pcm, 0, info.size)
                        emit(info.presentationTimeUs, pcm)
                    }
                    current.releaseOutputBuffer(index, false)
                }
                index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> continue
                else -> return
            }
        }
    }

    private fun emit(ptsUs: Long, pcm: ByteArray) {
        var receivedNs = System.nanoTime()
        var lostBefore = 0
        while (pendingMeta.isNotEmpty() && pendingMeta.first().first <= ptsUs) {
            val meta = pendingMeta.removeFirst()
            if (meta.first == ptsUs) {
                receivedNs = meta.second
            }
            lostBefore += meta.third
        }
        decoded += 1
        // The decoder runs without pre-skip so no audio is discarded; its
        // output therefore trails the input by the encoder's 6.5 ms lookahead.
        output(
            StreamClient.AudioPacket(
                ptsUs = (ptsUs - ENCODER_LOOKAHEAD_US).coerceAtLeast(0),
                sampleRate = codecRate,
                channels = codecChannels,
                pcm = pcm,
                receivedNs = receivedNs,
                lostBefore = lostBefore,
            ),
        )
    }

    private fun ensureCodec(rate: Int, channels: Int): MediaCodec? {
        codec?.let { current ->
            if (rate == codecRate && channels == codecChannels) {
                return current
            }
        }
        releaseCodec()
        return try {
            val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, rate, channels).apply {
                setByteBuffer("csd-0", opusHead(rate, channels))
                // Codec delay (pre-skip) and seek pre-roll, in nanoseconds.
                setByteBuffer("csd-1", nanosLe(0))
                setByteBuffer("csd-2", nanosLe(SEEK_PREROLL_NS))
            }
            val name = MediaCodecList(MediaCodecList.REGULAR_CODECS).findDecoderForFormat(format)
            val created = if (name != null) {
                MediaCodec.createByCodecName(name)
            } else {
                MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
            }
            created.configure(format, null, null, 0)
            created.start()
            codec = created
            codecRate = rate
            codecChannels = channels
            Log.i(TAG, "Opus decoder ${created.name} ${rate}Hz/${channels}ch")
            created
        } catch (error: Exception) {
            Log.w(TAG, "could not start the Opus decoder", error)
            errors += 1
            null
        }
    }

    private fun releaseCodec() {
        val current = codec
        codec = null
        codecRate = 0
        codecChannels = 0
        pendingMeta.clear()
        if (current != null) {
            runCatching { current.stop() }.onFailure { Log.w(TAG, "Opus decoder stop failed", it) }
            runCatching { current.release() }.onFailure { Log.w(TAG, "Opus decoder release failed", it) }
        }
    }

    companion object {
        private const val TAG = "OrchardMobile"
        private const val INPUT_TIMEOUT_US = 10_000L
        private const val OUTPUT_TIMEOUT_US = 2_000L
        private const val MAX_PENDING_META = 64
        private const val SEEK_PREROLL_NS = 80_000_000L
        private const val ENCODER_LOOKAHEAD_US = 6_500L

        /** Whether this device has an `audio/opus` decoder. */
        val supported: Boolean by lazy {
            runCatching {
                MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
                    !info.isEncoder && info.supportedTypes.any {
                        it.equals(MediaFormat.MIMETYPE_AUDIO_OPUS, ignoreCase = true)
                    }
                }
            }.getOrElse { error ->
                Log.w(TAG, "could not query Opus decoders", error)
                false
            }
        }

        /** RFC 7845 identification header, channel mapping family 0. */
        private fun opusHead(rate: Int, channels: Int): ByteBuffer =
            ByteBuffer.allocate(19).order(ByteOrder.LITTLE_ENDIAN).apply {
                put("OpusHead".toByteArray(Charsets.US_ASCII))
                put(1)
                put(channels.toByte())
                putShort(0)
                putInt(rate)
                putShort(0)
                put(0)
                flip()
            }

        private fun nanosLe(value: Long): ByteBuffer =
            ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).apply {
                putLong(value)
                flip()
            }
    }
}
