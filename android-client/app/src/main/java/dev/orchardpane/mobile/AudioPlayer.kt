package dev.orchardpane.mobile

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.util.Locale
import java.util.concurrent.Executors
import kotlin.math.max
import kotlin.math.min

/**
 * Plays interleaved little-endian PCM from OPV1 type 13 packets.
 *
 * Packets are scheduled against the shared [PlaybackClock] rather than written
 * the instant they arrive. Gaps are filled with silence, late packets are
 * dropped, and the amount of audio queued ahead of the playout clock is
 * bounded so audio cannot drift far from video.
 */
class AudioPlayer(
    private val clock: PlaybackClock,
    /** How far ahead of the playout target to write into AudioTrack. */
    private val writeLeadMs: Int = 90,
) {
    private val packets = Channel<StreamClient.AudioPacket>(
        // 96 x 20 ms absorbs a Wi-Fi burst without making the playout queue
        // unbounded. The host heartbeat and sample-count PTS keep this queue
        // near the live edge; the extra depth is only a transient cushion.
        capacity = 96,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
        onUndeliveredElement = { packetsOverflowed += 1 },
    )
    private val executor = Executors.newSingleThreadExecutor { runnable ->
        Thread({
            android.os.Process.setThreadPriority(android.os.Process.THREAD_PRIORITY_AUDIO)
            runnable.run()
        }, "orchard-audio").apply { isDaemon = true }
    }
    private val scope = CoroutineScope(SupervisorJob() + executor.asCoroutineDispatcher())
    private var job: Job? = null

    @Volatile
    private var enabled = true

    private var track: AudioTrack? = null
    private var sampleRate = 0
    private var channels = 0
    private var latencyNs = 0L
    @Volatile private var writeEndNs = 0L
    @Volatile private var lastTargetLeadMs = 0L
    private var silenceBuffer = ByteArray(0)
    @Volatile private var packetsReceived = 0L
    @Volatile private var packetsPlayed = 0L
    @Volatile private var packetsDropped = 0L

    /** Approximate audio queued ahead of the playhead, for diagnostics. */
    val queueMs: Long
        get() = ((writeEndNs - System.nanoTime()) / NANOS_PER_MILLI).coerceAtLeast(0L)

    /** Latest packet's playout target ahead of its arrival, for diagnostics. */
    val targetLeadMs: Long
        get() = lastTargetLeadMs
    @Volatile private var packetsOverflowed = 0L
    /** Frames the network lost and never repaired (Opus over UDP). */
    @Volatile private var packetsLost = 0L

    fun start() {
        if (job != null) {
            return
        }
        job = scope.launch {
            while (isActive) {
                val packet = packets.receiveCatching().getOrNull() ?: break
                if (!enabled) {
                    continue
                }
                play(packet)
            }
        }
    }

    fun submit(packet: StreamClient.AudioPacket) {
        if (!enabled) {
            return
        }
        packetsReceived += 1
        packetsLost += packet.lostBefore
        // DROP_OLDEST evictions are counted by the channel's
        // onUndeliveredElement callback.
        packets.trySend(packet)
    }

    fun setEnabled(value: Boolean) {
        enabled = value
        if (!value) {
            while (packets.tryReceive().isSuccess) {
                // Discard queued audio so re-enabling starts near the live edge.
            }
            releaseTrack()
        }
    }

    fun stop() {
        enabled = false
        job?.cancel()
        job = null
        while (packets.tryReceive().isSuccess) {
            // Discard pending packets.
        }
        releaseTrack()
        scope.cancel()
        executor.shutdown()
    }

    private suspend fun play(packet: StreamClient.AudioPacket) {
        if (packet.pcm.isEmpty()) {
            return
        }
        val durationNs = packet.pcm.size.toLong() * NANOS_PER_SECOND /
            (packet.sampleRate.toLong() * packet.channels * 2)
        if (durationNs <= 0) {
            return
        }
        val initialTarget = clock.audioTargetNanos(packet.ptsUs, packet.receivedNs)
        val initialNow = System.nanoTime()
        if (kotlin.math.abs(initialTarget - initialNow) > RESET_JUMP_NS) {
            // Host/encoder restart or a corrupt timestamp. Discard the stale
            // packet and reset the track instead of writing seconds of silence
            // or dropping audio until the old playhead catches up.
            releaseTrack()
            writeEndNs = 0L
            return
        }
        val waitNs = initialTarget - initialNow - writeLeadMs * NANOS_PER_MILLI
        if (waitNs > 0) {
            delay((waitNs + NANOS_PER_MILLI - 1) / NANOS_PER_MILLI)
        }
        if (!enabled) {
            return
        }
        val current = ensureTrack(packet.sampleRate, packet.channels) ?: return
        val target = clock.audioTargetNanos(packet.ptsUs, packet.receivedNs)
        val now = System.nanoTime()
        lastTargetLeadMs = (target - now) / NANOS_PER_MILLI
        if (writeEndNs == 0L || writeEndNs < now - UNDERRUN_NS) {
            // The track underran or was just created; restart its playhead
            // estimate from the current time plus its output latency.
            writeEndNs = now + latencyNs
        }

        val gap = target - writeEndNs
        if (gap > MAX_GAP_NS) {
            val silenceNs = min(gap, MAX_SILENCE_NS)
            if (!writeSilence(current, silenceNs, packet.sampleRate, packet.channels)) {
                releaseTrack()
                return
            }
            writeEndNs += silenceNs
        } else if (target < writeEndNs - LATE_DROP_NS) {
            packetsDropped += 1
            if (packetsDropped == 1L || packetsDropped % 100L == 0L) {
                Log.i(TAG, "dropped late audio packets=$packetsDropped")
            }
            return
        }

        try {
            val written = current.write(packet.pcm, 0, packet.pcm.size)
            if (written < 0) {
                Log.w(TAG, "AudioTrack.write failed: $written")
                releaseTrack()
                return
            }
            writeEndNs = max(writeEndNs, target) + durationNs
            packetsPlayed += 1
            if (packetsPlayed == 1L || packetsPlayed % 200L == 0L) {
                val dropped = packetsDropped + packetsOverflowed + packetsLost
                val total = (packetsReceived + packetsLost).coerceAtLeast(packetsPlayed + dropped)
                val percent = if (total == 0L) 0.0 else dropped * 100.0 / total
                Log.i(
                    TAG,
                    "audio played=$packetsPlayed dropped=$dropped " +
                        "(${String.format(Locale.US, "%.2f", percent)}%) " +
                        "late=$packetsDropped overflow=$packetsOverflowed lost=$packetsLost " +
                        "target=${lastTargetLeadMs}ms " +
                        "queue=${(writeEndNs - now) / NANOS_PER_MILLI}ms",
                )
            }
        } catch (error: IllegalStateException) {
            Log.w(TAG, "audio playback failed", error)
            releaseTrack()
        }
    }

    private fun writeSilence(
        current: AudioTrack,
        durationNs: Long,
        rate: Int,
        channelCount: Int,
    ): Boolean {
        val bytesPerFrame = channelCount * 2
        var frames = (durationNs * rate / NANOS_PER_SECOND).toInt()
        if (frames <= 0) {
            return true
        }
        val needed = min(frames, SILENCE_CHUNK_FRAMES) * bytesPerFrame
        if (silenceBuffer.size < needed) {
            silenceBuffer = ByteArray(needed)
        }
        val silence = silenceBuffer
        while (frames > 0) {
            val chunkFrames = min(frames, SILENCE_CHUNK_FRAMES)
            val written = current.write(silence, 0, chunkFrames * bytesPerFrame)
            if (written < 0) {
                Log.w(TAG, "AudioTrack silence write failed: $written")
                return false
            }
            frames -= chunkFrames
        }
        return true
    }

    @Synchronized
    private fun ensureTrack(rate: Int, channelCount: Int): AudioTrack? {
        if (track != null && sampleRate == rate && channels == channelCount) {
            return track
        }
        releaseTrackLocked()
        if (!enabled) {
            return null
        }
        if (rate !in intArrayOf(24_000, 44_100, 48_000) || channelCount !in 1..2) {
            Log.w(TAG, "unsupported audio format ${rate}Hz/${channelCount}ch")
            return null
        }
        val channelMask = if (channelCount == 1) {
            AudioFormat.CHANNEL_OUT_MONO
        } else {
            AudioFormat.CHANNEL_OUT_STEREO
        }
        val minBuffer = AudioTrack.getMinBufferSize(
            rate,
            channelMask,
            AudioFormat.ENCODING_PCM_16BIT,
        )
        if (minBuffer <= 0) {
            Log.w(TAG, "AudioTrack buffer unavailable: $minBuffer")
            return null
        }
        val bufferSize = max(minBuffer, rate * channelCount * 2 / 5)
        return try {
            val created = AudioTrack.Builder()
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_GAME)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                        .build(),
                )
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(rate)
                        .setChannelMask(channelMask)
                        .build(),
                )
                .setTransferMode(AudioTrack.MODE_STREAM)
                .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                .setBufferSizeInBytes(bufferSize * 2)
                .build()
            created.play()
            track = created
            sampleRate = rate
            channels = channelCount
            latencyNs = MIN_LATENCY_MS.toLong() * NANOS_PER_MILLI
            writeEndNs = System.nanoTime() + latencyNs
            Log.i(
                TAG,
                "audio output ${rate}Hz/${channelCount}ch buffer=$bufferSize " +
                    "latency=${latencyNs / NANOS_PER_MILLI}ms lead=${writeLeadMs}ms",
            )
            created
        } catch (error: RuntimeException) {
            Log.w(TAG, "could not start audio output", error)
            null
        }
    }

    @Synchronized
    private fun releaseTrack() {
        releaseTrackLocked()
    }

    private fun releaseTrackLocked() {
        val current = track
        track = null
        sampleRate = 0
        channels = 0
        latencyNs = 0L
        writeEndNs = 0L
        if (current != null) {
            runCatching { current.pause() }
            runCatching { current.flush() }
            runCatching { current.stop() }
            runCatching { current.release() }
        }
    }

    companion object {
        private const val TAG = "OrchardMobile"
        private const val NANOS_PER_SECOND = 1_000_000_000L
        private const val NANOS_PER_MILLI = 1_000_000L
        private const val MAX_GAP_NS = 5 * NANOS_PER_MILLI
        /** A target this far from now is a new/corrupt timeline, not jitter. */
        private const val RESET_JUMP_NS = 2_000 * NANOS_PER_MILLI
        private const val MAX_SILENCE_NS = 200 * NANOS_PER_MILLI

        /**
         * The write lead already buffers 60-120 ms ahead of the clock. If the
         * target falls more than 150 ms behind the buffered write head, drop
         * packets until the queue drains to the timeline again; otherwise a
         * one-off PTS burst leaves audio permanently ~200 ms behind video.
         * The 250 ms value only caught grossly stale packets and let that
         * offset persist.
         */
        private const val LATE_DROP_NS = 150 * NANOS_PER_MILLI
        private const val UNDERRUN_NS = 500 * NANOS_PER_MILLI
        private const val MIN_LATENCY_MS = 20
        private const val SILENCE_CHUNK_FRAMES = 4_800
    }
}
