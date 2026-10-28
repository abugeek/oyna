package dev.orchardpane.mobile

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTimestamp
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

/**
 * Plays interleaved little-endian PCM from OPV1 type 13 packets.
 *
 * Packets are scheduled against the shared [PlaybackClock]. The writer paces
 * each packet against the audio actually queued in AudioTrack, drops packets
 * whose playout slot has already passed, and flushes the device buffer when a
 * startup burst leaves it permanently full. Without that, `write()` blocks on
 * a full buffer and the stream stays one buffer behind the video for the whole
 * session.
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
    /** True until the first packet after a track start or underrun is written. */
    private var priming = true
    @Volatile private var lastTargetLeadMs = 0L
    @Volatile private var resyncs = 0L
    @Volatile private var packetsReceived = 0L
    @Volatile private var packetsPlayed = 0L
    @Volatile private var packetsDropped = 0L

    /** One written packet range mapped onto AudioTrack's frame position. */
    private data class FrameMark(
        val startFrame: Long,
        val endFrame: Long,
        val ptsUs: Long,
        /** Local time the Opus input reached the client (before decode). */
        val receivedNs: Long,
        /** Input arrival to PCM handed to AudioTrack (decode + scheduling queue). */
        val submitDelayMs: Long,
    )

    private val frameMarks = ArrayDeque<FrameMark>()
    private var writtenFrames = 0L
    private var silence = ByteArray(0)

    data class SyncSample(
        /** Host PTS of the sample the audio device reported as playing. */
        val hostPtsUs: Long,
        /** Local monotonic time reported by AudioTrack for that sample. */
        val timestampNs: Long,
        val framePosition: Long,
        val queueMs: Long,
        val targetLeadMs: Long,
        val hardwareLatencyMs: Long,
        val writeLeadMs: Int,
        /** Host PTS just past the newest frame handed to AudioTrack. */
        val writeHeadPtsUs: Long,
        /** Frames written but not yet played, per the hardware playhead. */
        val bufferedMs: Long,
        /** Host PTS at AudioTrack's playback head, for cross-checking. */
        val headPtsUs: Long,
        /** Difference between the playback head and the timestamped position. */
        val headVsTimestampMs: Long,
        /** Local time the audible sample reached the client. */
        val receivedNs: Long,
        /** Receive (Opus input) to hardware presentation: decode + queue + device. */
        val receivedToAudibleMs: Long,
        /** Input arrival to the PCM being written: decode + player queue. */
        val submitDelayMs: Long,
        /** Cumulative AudioTrack underrun count. */
        val underruns: Long,
    )

    /**
     * Maps AudioTrack's hardware frame position back to the host PTS that is
     * audible at the reported timestamp. This is the only measurement that
     * includes the write lead and the device's output buffer.
     */
    @Synchronized
    fun syncSample(): SyncSample? {
        val current = track ?: return null
        val rate = sampleRate
        if (rate <= 0) return null
        val timestamp = AudioTimestamp()
        if (!current.getTimestamp(timestamp)) return null
        val mark = synchronized(frameMarks) {
            frameMarks.firstOrNull {
                timestamp.framePosition >= it.startFrame && timestamp.framePosition < it.endFrame
            }
        } ?: return null
        val ptsUs = mark.ptsUs +
            (timestamp.framePosition - mark.startFrame) * 1_000_000L / rate
        val receivedNs = mark.receivedNs
        val writeHeadPtsUs = synchronized(frameMarks) {
            frameMarks.lastOrNull()?.let { mark ->
                mark.ptsUs + (mark.endFrame - mark.startFrame) * 1_000_000L / rate
            }
        } ?: return null
        val bufferedFrames = synchronized(frameMarks) {
            writtenFrames - timestamp.framePosition
        }
        // AudioTrack's playback head counts frames actually consumed by the
        // mixer. It is a separate, coarser clock than getTimestamp(), but the
        // two disagreeing by a buffer duration is how a stale HAL timestamp
        // shows up.
        val headFrame = runCatching { current.playbackHeadPosition.toLong() and 0xFFFF_FFFFL }
            .getOrDefault(0L)
        val headPtsUs = synchronized(frameMarks) {
            frameMarks.firstOrNull {
                headFrame >= it.startFrame && headFrame < it.endFrame
            }?.let { mark ->
                mark.ptsUs + (headFrame - mark.startFrame) * 1_000_000L / rate
            }
        } ?: ptsUs
        return SyncSample(
            hostPtsUs = ptsUs,
            timestampNs = timestamp.nanoTime,
            framePosition = timestamp.framePosition,
            queueMs = queueMs,
            targetLeadMs = lastTargetLeadMs,
            hardwareLatencyMs = latencyNs / NANOS_PER_MILLI,
            writeLeadMs = writeLeadMs,
            writeHeadPtsUs = writeHeadPtsUs,
            bufferedMs = bufferedFrames.coerceAtLeast(0L) * 1_000L / rate,
            headPtsUs = headPtsUs,
            headVsTimestampMs = (headFrame - timestamp.framePosition) * 1_000L / rate,
            receivedNs = receivedNs,
            receivedToAudibleMs = (timestamp.nanoTime - receivedNs) / NANOS_PER_MILLI,
            submitDelayMs = mark.submitDelayMs,
            underruns = runCatching { current.underrunCount.toLong() }.getOrDefault(-1L),
        )
    }

    /** Approximate audio queued ahead of the playhead, for diagnostics. */
    val queueMs: Long
        get() = ((writeEndNs - System.nanoTime()) / NANOS_PER_MILLI).coerceAtLeast(0L)

    /** Latest packet's playout target ahead of its arrival, for diagnostics. */
    val targetLeadMs: Long
        get() = lastTargetLeadMs

    /** Times the device buffer had to be flushed to recover from a backlog. */
    val resyncCount: Long
        get() = resyncs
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
        var now = System.nanoTime()
        if (writeEndNs == 0L || writeEndNs < now - UNDERRUN_NS) {
            // The track underran or was just created; its playhead is at
            // "now", not a buffer duration in the future.
            writeEndNs = now
            priming = true
        }
        if (!priming && bufferedNs() > MAX_BUFFERED_NS) {
            // More audio is queued than the schedule expects. write() then
            // blocks on the full device buffer, so the writer falls further
            // behind every packet and can never catch up. Recreate the track
            // rather than pause/flush/play: a driver that rejects flush leaves
            // it paused and write() blocks forever. The next packet rebuilds a
            // clean track, and stale packets are skipped until the live edge.
            resyncs += 1
            if (resyncs == 1L || resyncs % 20L == 0L) {
                Log.i(TAG, "audio resync (device buffer backlog) count=$resyncs")
            }
            releaseTrack()
            return
        }
        priming = false
        // Pace by the audio actually queued, not by a fixed lead: the packet
        // should reach the device just before its playout slot, so it is
        // neither replayed late nor queued so deep that later writes slip.
        var queuedNs = bufferedNs()
        val paceNs = target - WRITE_SAFETY_NS - queuedNs - now
        if (paceNs > 0) {
            delay((paceNs + NANOS_PER_MILLI - 1) / NANOS_PER_MILLI)
            now = System.nanoTime()
            queuedNs = bufferedNs()
        }
        lastTargetLeadMs = (target - now) / NANOS_PER_MILLI
        if (target < now - LATE_DROP_NS) {
            // The packet's playout slot has already passed; replaying it
            // would walk the playhead further behind the video. Skip the
            // content, but top the device buffer up with silence *without
            // blocking*: a blocking write here once stalled the decoder and
            // turned every following packet late. The silence keeps the mixer
            // fed through the gap instead of counting an underrun.
            packetsDropped += 1
            if (silence.size < packet.pcm.size) silence = ByteArray(packet.pcm.size)
            val silenceStart = synchronized(frameMarks) { writtenFrames }
            val silenceWritten = runCatching {
                current.write(silence, 0, packet.pcm.size, AudioTrack.WRITE_NON_BLOCKING)
            }.getOrDefault(0)
            if (silenceWritten > 0) {
                val framesWritten = silenceWritten / (packet.channels * 2)
                synchronized(frameMarks) {
                    frameMarks.addLast(
                        FrameMark(
                            startFrame = silenceStart,
                            endFrame = silenceStart + framesWritten,
                            ptsUs = packet.ptsUs,
                            receivedNs = packet.receivedNs,
                            submitDelayMs = (System.nanoTime() - packet.receivedNs) / NANOS_PER_MILLI,
                        ),
                    )
                    writtenFrames = silenceStart + framesWritten
                    while (frameMarks.size > 512) frameMarks.removeFirst()
                }
                writeEndNs = max(writeEndNs, System.nanoTime()) + durationNs
            }
            if (packetsDropped == 1L || packetsDropped % 100L == 0L) {
                Log.i(TAG, "dropped late audio packets=$packetsDropped (non-blocking silence)")
            }
            return
        }

        try {
            val bytesPerFrame = packet.channels * 2
            val startFrame = synchronized(frameMarks) { writtenFrames }
            val written = current.write(packet.pcm, 0, packet.pcm.size)
            if (written < 0) {
                Log.w(TAG, "AudioTrack.write failed: $written")
                releaseTrack()
                return
            }
            val framesWritten = written / bytesPerFrame
            if (framesWritten > 0) {
                synchronized(frameMarks) {
                    frameMarks.addLast(
                        FrameMark(
                            startFrame = startFrame,
                            endFrame = startFrame + framesWritten,
                            ptsUs = packet.ptsUs,
                            receivedNs = packet.receivedNs,
                            submitDelayMs = (System.nanoTime() - packet.receivedNs) / NANOS_PER_MILLI,
                        ),
                    )
                    writtenFrames = startFrame + framesWritten
                    // Ten seconds at 20 ms per packet; the device buffer is
                    // far smaller, so this bounds memory without evicting the
                    // mark the hardware timestamp is currently reading.
                    while (frameMarks.size > 512) frameMarks.removeFirst()
                }
            }
            writeEndNs = max(writeEndNs, System.nanoTime()) + durationNs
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

    /**
     * Audio written but not yet presented at the output, from AudioTrack.
     *
     * Uses the timestamped presentation position, not the playback head: the
     * head counts frames the mixer has consumed, which run ~25 ms ahead of
     * what the device has actually presented. Pacing on the head would leave
     * that difference as permanent audio lag behind video.
     */
    private fun bufferedNs(): Long {
        val current = track ?: return 0L
        val rate = sampleRate
        if (rate <= 0) return 0L
        val timestamp = AudioTimestamp()
        val position = if (current.getTimestamp(timestamp)) {
            timestamp.framePosition
        } else {
            runCatching { current.playbackHeadPosition.toLong() and 0xFFFF_FFFFL }
                .getOrDefault(0L)
        }
        val written = synchronized(frameMarks) { writtenFrames }
        val frames = (written - position).coerceAtLeast(0L)
        return frames * NANOS_PER_SECOND / rate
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
        // Keep the device buffer as small as the platform allows. AudioTrack
        // in stream mode holds whatever has been written, and the writer only
        // blocks once the buffer is full, so a 100 ms buffer parks the
        // playhead ~100 ms behind the write head no matter how tightly the
        // packets are scheduled.
        val bufferSize = max(minBuffer, rate * channelCount * 2 / 50)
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
                .setBufferSizeInBytes(bufferSize)
                .build()
            val bytesPerFrame = channelCount * 2
            val capacityFrames = bufferSize / bytesPerFrame
            // Target low-latency audio buffer: ~40 ms (1920 frames at 48 kHz).
            // A 24 ms buffer underran about once a second on this phone because
            // the timestamp position updates in steps and the writer cannot see
            // the last few milliseconds; 40 ms covers writer wake-up and
            // decoder-output jitter without a perceptible delay.
            val targetFrames = (rate * 40 / 1000).coerceAtLeast(192)
            val actualFrames = if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.N) {
                val configured = created.setBufferSizeInFrames(targetFrames)
                if (configured > 0) configured else capacityFrames
            } else {
                capacityFrames
            }
            created.play()
            val bufferMs = actualFrames.toLong() * 1_000 / rate.toLong()
            track = created
            sampleRate = rate
            channels = channelCount
            latencyNs = bufferMs * NANOS_PER_MILLI
            synchronized(frameMarks) {
                frameMarks.clear()
                writtenFrames = 0L
            }
            // A fresh track is empty: its playhead is now, not one buffer
            // duration ahead. Starting the model at now + buffer made every
            // packet look early and kept the device buffer permanently full,
            // which is exactly the latency this model is meant to avoid.
            writeEndNs = System.nanoTime()
            priming = true
            Log.i(
                TAG,
                "audio output ${rate}Hz/${channelCount}ch buffer=$bufferSize " +
                    "buffer_ms=$bufferMs lead=$writeLeadMs" +
                    "ms",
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
        priming = true
        synchronized(frameMarks) {
            frameMarks.clear()
            writtenFrames = 0L
        }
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
        /** A target this far from now is a new/corrupt timeline, not jitter. */
        private const val RESET_JUMP_NS = 2_000 * NANOS_PER_MILLI

        /** Write this far ahead of the packet's playout slot. */
        private const val WRITE_SAFETY_NS = 20 * NANOS_PER_MILLI
        /**
         * Audio queued ahead of the playhead beyond this means the writer has
         * fallen behind (typically the connection-start packet burst). The
         * device buffer is then permanently full and `write()` blocks, so the
         * queue has to be flushed rather than written down.
         */
        private const val MAX_BUFFERED_NS = 80 * NANOS_PER_MILLI

        /**
         * A packet whose slot is this far in the past cannot be played on
         * time any more; skipping it walks the queue back to the live edge.
         */
        private const val LATE_DROP_NS = 25 * NANOS_PER_MILLI
        private const val UNDERRUN_NS = 500 * NANOS_PER_MILLI
    }
}
