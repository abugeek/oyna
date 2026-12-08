package oyna.abugeek.mobile

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecInfo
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
    private var encoder: MediaCodec? = null

    val available: Boolean
        get() = context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED &&
            runCatching { MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS).release() }.isSuccess

    @Synchronized
    fun start(): Boolean {
        if (running.get()) return true
        if (context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED || !available) return false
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
            val minBuf = AudioRecord.getMinBufferSize(
                SAMPLE_RATE,
                AudioFormat.CHANNEL_IN_STEREO,
                AudioFormat.ENCODING_PCM_16BIT,
            )
            val bufferSize = if (minBuf > 0) maxOf(minBuf, FRAME_BYTES * 2) else FRAME_BYTES * 4
            val recorder = AudioRecord.Builder()
                .setAudioFormat(format)
                .setAudioPlaybackCaptureConfig(config)
                .setBufferSizeInBytes(bufferSize)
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
            val audioStartPtsUs = (SystemClock.elapsedRealtimeNanos() / 1000 - streamStartUs).coerceAtLeast(0L)
            recorder.startRecording()
            record = recorder
            encoder = opus
            running.set(true)
            thread(name = "oyna-audio-in") { pump(recorder, opus) }
            thread(name = "oyna-audio-out") { drain(opus, audioStartPtsUs) }
            Log.i(TAG, "playback audio capture started")
            return true
        } catch (error: Exception) {
            Log.w(TAG, "playback audio capture unavailable", error)
            stop()
            return false
        }
    }

    private fun pump(recorder: AudioRecord, opus: MediaCodec) {
        runCatching { android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_URGENT_AUDIO) }
        val pcm = ByteArray(FRAME_BYTES)
        var timestampUs = 0L
        while (running.get()) {
            var filled = 0
            while (filled < FRAME_BYTES && running.get()) {
                val read = recorder.read(pcm, filled, FRAME_BYTES - filled)
                if (read < 0) return
                filled += read
            }
            if (filled < FRAME_BYTES) return
            val index = try { opus.dequeueInputBuffer(20_000) } catch (_: Exception) { return }
            if (index < 0) continue
            val buffer = opus.getInputBuffer(index) ?: continue
            buffer.clear()
            buffer.put(pcm, 0, FRAME_BYTES)
            opus.queueInputBuffer(index, 0, FRAME_BYTES, timestampUs, 0)
            timestampUs += FRAME_US
        }
    }

    private fun drain(opus: MediaCodec, audioStartPtsUs: Long) {
        runCatching { android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_URGENT_AUDIO) }
        val info = MediaCodec.BufferInfo()
        while (running.get()) {
            val index = try { opus.dequeueOutputBuffer(info, 100_000) } catch (_: Exception) { return }
            if (index < 0) continue
            val buffer = opus.getOutputBuffer(index)
            if (buffer != null && info.size > 0 && info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0) {
                buffer.position(info.offset)
                buffer.limit(info.offset + info.size)
                val packet = ByteArray(info.size)
                buffer.get(packet)
                onPacket(packet, audioStartPtsUs + info.presentationTimeUs)
            }
            opus.releaseOutputBuffer(index, false)
        }
    }

    @Synchronized
    fun stop() {
        running.set(false)
        runCatching { record?.stop() }
        runCatching { record?.release() }
        runCatching { encoder?.stop() }
        runCatching { encoder?.release() }
        record = null
        encoder = null
    }

    companion object {
        const val SAMPLE_RATE = 48_000
        const val FRAME_US = 20_000
        private const val FRAME_BYTES = SAMPLE_RATE / 50 * 2 * 2 // 20 ms, stereo, 16-bit
        private const val BITRATE = 128_000
        private const val TAG = "OynaAudio"
    }
}
