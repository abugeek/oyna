package dev.orchardpane.mobile

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.os.SystemClock
import android.util.Log
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

/**
 * Captures what this phone is playing (media, games, unknown) through the
 * screen-capture grant and encodes it as 48 kHz stereo Opus, 20 ms per packet.
 * Apps can opt out of playback capture, and DRM audio is silent.
 *
 * Needs the RECORD_AUDIO permission. [available] says whether it can start.
 */
class PlaybackAudioCapture(
    private val context: Context,
    private val projection: MediaProjection,
    private val streamStartUs: Long,
    private val onPacket: (opus: ByteArray, ptsUs: Long) -> Unit,
) {
    private val running = AtomicBoolean(false)
    private var record: AudioRecord? = null
    @Volatile
    private var encoder: MediaCodec? = null
    private var pumpThread: Thread? = null
    private var drainThread: Thread? = null

    val available: Boolean
        get() = context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED &&
            encoderSupported

    @Synchronized
    fun start(): Boolean {
        if (running.get()) return true
        if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
            return false
        }
        if (!encoderSupported) return false
        try {
            val config = AudioPlaybackCaptureConfiguration.Builder(projection)
                .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
                .addMatchingUsage(AudioAttributes.USAGE_GAME)
                .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
                .build()
            val format = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(SAMPLE_RATE)
                .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
                .build()
            val recorder = AudioRecord.Builder()
                .setAudioFormat(format)
                .setAudioPlaybackCaptureConfig(config)
                .setBufferSizeInBytes(FRAME_BYTES * 8)
                .build()
            val opus = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS)
            opus.configure(
                MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, SAMPLE_RATE, 2).apply {
                    setInteger(MediaFormat.KEY_BIT_RATE, BITRATE)
                    setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
                },
                null, null, MediaCodec.CONFIGURE_FLAG_ENCODE,
            )
            opus.start()
            recorder.startRecording()
            record = recorder
            encoder = opus
            running.set(true)
            pumpThread = thread(name = "orchard-audio-in") { pump(recorder, opus) }
            drainThread = thread(name = "orchard-audio-out") { drain(opus) }
            Log.i(TAG, "playback audio capture started")
            return true
        } catch (error: Exception) {
            Log.w(TAG, "playback audio capture unavailable", error)
            stop()
            return false
        }
    }

    private fun pump(recorder: AudioRecord, opus: MediaCodec) {
        val pcm = ByteArray(FRAME_BYTES)
        var timestampUs = 0L
        while (running.get() && encoder === opus) {
            var filled = 0
            while (filled < FRAME_BYTES && running.get() && encoder === opus) {
                val read = recorder.read(pcm, filled, FRAME_BYTES - filled)
                if (read < 0) return
                filled += read
            }
            if (filled < FRAME_BYTES || !running.get() || encoder !== opus) return
            val index = try { opus.dequeueInputBuffer(20_000) } catch (_: Exception) { return }
            if (index < 0) continue
            val buffer = try { opus.getInputBuffer(index) } catch (_: Exception) { return } ?: continue
            buffer.clear()
            buffer.put(pcm, 0, FRAME_BYTES)
            try {
                opus.queueInputBuffer(index, 0, FRAME_BYTES, timestampUs, 0)
            } catch (_: Exception) {
                return
            }
            timestampUs += FRAME_US
        }
    }

    private fun drain(opus: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        while (running.get() && encoder === opus) {
            val index = try { opus.dequeueOutputBuffer(info, 20_000) } catch (_: Exception) { return }
            if (index < 0) continue
            val buffer = try { opus.getOutputBuffer(index) } catch (_: Exception) { return }
            if (buffer != null && info.size > 0 && info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0) {
                buffer.position(info.offset)
                buffer.limit(info.offset + info.size)
                val packet = ByteArray(info.size)
                buffer.get(packet)
                onPacket(packet, SystemClock.elapsedRealtimeNanos() / 1000 - streamStartUs)
            }
            try {
                opus.releaseOutputBuffer(index, false)
            } catch (_: Exception) {
                return
            }
        }
    }

    @Synchronized
    fun stop() {
        val currentRecord = record
        val currentEncoder = encoder
        val workers = listOf(pumpThread, drainThread)
        record = null
        encoder = null
        pumpThread = null
        drainThread = null
        CodecLifecycle.teardownMediaCodec(
            tag = TAG,
            label = "audio encoder",
            codec = currentEncoder,
            workers = workers,
            joinTimeoutMs = WORKER_JOIN_TIMEOUT_MS,
            stopFeeding = {
                running.set(false)
                currentRecord?.stop()
            },
            releaseAuxiliary = {
                currentRecord?.release()
            },
        )
    }

    companion object {
        const val SAMPLE_RATE = 48_000
        const val FRAME_US = 20_000
        private const val FRAME_BYTES = SAMPLE_RATE / 50 * 2 * 2 // 20 ms, stereo, 16-bit
        private const val BITRATE = 128_000
        private const val WORKER_JOIN_TIMEOUT_MS = 500L
        private const val TAG = "OrchardAudio"

        /**
         * Queries [MediaCodecList] once instead of instantiating and releasing an
         * Opus encoder on every [available] property read (`KOTLIN-02`).
         */
        val encoderSupported: Boolean by lazy {
            runCatching {
                hasOpusEncoder(
                    MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.map { info ->
                        info.isEncoder to info.supportedTypes.toList()
                    },
                )
            }.getOrElse { error ->
                Log.w(TAG, "could not query Opus encoders", error)
                false
            }
        }

        internal fun hasOpusEncoder(codecs: List<Pair<Boolean, List<String>>>): Boolean =
            codecs.any { (isEncoder, supportedTypes) ->
                isEncoder && supportedTypes.any {
                    it.equals(MediaFormat.MIMETYPE_AUDIO_OPUS, ignoreCase = true)
                }
            }
    }
}
