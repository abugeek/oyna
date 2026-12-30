package oyna.abugeek.mobile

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
 * Plays interleaved little-endian PCM from OYN1 type 13 packets.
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
    /** True on 5/6 GHz Wi-Fi, Ethernet, or USB links where tight 8 ms AAudio prefill is safe. */
    lowJitterLink: () -> Boolean = { false },
) {
    // Reading Wi-Fi state crosses Binder. Only the audio writer needs it,
    // and a video-only session never opens a track.
    private val lowJitterLink by lazy(LazyThreadSafetyMode.NONE, lowJitterLink)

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
        }, "oyna-audio").apply { isDaemon = true }
    }
    private val scope = CoroutineScope(SupervisorJob() + executor.asCoroutineDispatcher())
    private var job: Job? = null

    @Volatile
    private var enabled = true

    private var aaudio: NativeAAudioOutput? = null
    private var track: AudioTrack? = null
    private var sampleRate = 0
    private var channels = 0
    private var latencyNs = 0L
    private var activeBufferFrames = 0
    private var targetPacketFrames = 0
    private var lastUnderrunCount = 0
    private var lastUnderrunGrowNs = 0L
    @Volatile private var writeEndNs = 0L
    /** True until the first packet after a track start or underrun is written. */
    private var priming = true
    /** True once AudioTrack's hardware playhead has actually started advancing. */
    private var playheadStarted = false
    /** True once the initial DSP spin-up backlog has been trimmed to the live edge. */
    private var startupDrained = false
    /** Consecutive packets exceeding the device buffer ceiling. */
    private var highBufferStreak = 0
    /** Consecutive packets exceeding the soft ceiling (gentle 1-frame trim). */
    private var softTrimStreak = 0
    private val reserve = AudioReserve()
    @Volatile private var lastTargetLeadMs = 0L
    @Volatile private var resyncs = 0L
    @Volatile private var packetsReceived = 0L
    @Volatile private var packetsPlayed = 0L
    @Volatile private var packetsDropped = 0L

    /** One written packet range mapped onto AudioTrack's frame position. */
    private data class FrameMark(val startFrame: Long, val endFrame: Long, val ptsUs: Long)

    private val frameMarks = ArrayDeque<FrameMark>()
    private var writtenFrames = 0L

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
    )

    /**
     * Maps AudioTrack's hardware frame position back to the host PTS that is
     * audible at the reported timestamp. This is the only measurement that
     * includes the write lead and the device's output buffer.
     */
    @Synchronized
    fun syncSample(): SyncSample? {
        val rate = sampleRate
        if (rate <= 0) return null
        val native = aaudio
        if (native != null) {
            val ts = native.timestamp() ?: return null
            if (!ts.hasHardwareTimestamp) return null
            // MMAP AAudio refreshes getTimestamp() at a lower cadence (~25-50 ms);
            // extrapolate the hardware presentation position to `now` so
            // OynaAvSync compares audio_pts(now) against video_glass_pts(now).
            val now = System.nanoTime()
            val elapsedNs = (now - ts.nanoTime).coerceIn(0L, MAX_TIMESTAMP_EXTRAPOLATE_NS)
            val extrapolatedFrame = (ts.presentationFrame + elapsedNs * rate / NANOS_PER_SECOND)
                .coerceAtMost(ts.writtenFrames)
            val ptsUs = synchronized(frameMarks) {
                frameMarks.firstOrNull {
                    extrapolatedFrame >= it.startFrame && extrapolatedFrame < it.endFrame
                }?.let { mark ->
                    mark.ptsUs + (extrapolatedFrame - mark.startFrame) * 1_000_000L / rate
                }
            } ?: return null
            val writeHeadPtsUs = synchronized(frameMarks) {
                frameMarks.lastOrNull()?.let { mark ->
                    mark.ptsUs + (mark.endFrame - mark.startFrame) * 1_000_000L / rate
                }
            } ?: return null
            val bufferedFrames = (ts.writtenFrames - extrapolatedFrame).coerceAtLeast(0L)
            val headPtsUs = synchronized(frameMarks) {
                frameMarks.firstOrNull {
                    ts.headFrame >= it.startFrame && ts.headFrame < it.endFrame
                }?.let { mark ->
                    mark.ptsUs + (ts.headFrame - mark.startFrame) * 1_000_000L / rate
                }
            } ?: ptsUs
            return SyncSample(
                hostPtsUs = ptsUs,
                timestampNs = ts.nanoTime,
                framePosition = extrapolatedFrame,
                queueMs = queueMs,
                targetLeadMs = lastTargetLeadMs,
                hardwareLatencyMs = latencyNs / NANOS_PER_MILLI,
                writeLeadMs = writeLeadMs,
                writeHeadPtsUs = writeHeadPtsUs,
                bufferedMs = bufferedFrames * 1_000L / rate,
                headPtsUs = headPtsUs,
                headVsTimestampMs = (ts.headFrame - extrapolatedFrame) * 1_000L / rate,
            )
        }
        val current = track ?: return null
        val timestamp = AudioTimestamp()
        if (!current.getTimestamp(timestamp)) return null
        val ptsUs = synchronized(frameMarks) {
            frameMarks.firstOrNull {
                timestamp.framePosition >= it.startFrame && timestamp.framePosition < it.endFrame
            }?.let { mark ->
                mark.ptsUs + (timestamp.framePosition - mark.startFrame) * 1_000_000L / rate
            }
        } ?: return null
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
            clock.resetAudioTimeline()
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
        if (!enabled) {
            return
        }
        val coldStart = aaudio == null && track == null
        val packetFrames = packet.pcm.size / (packet.channels * 2)
        if (!ensureOutput(packet.sampleRate, packet.channels, packetFrames)) return
        var activePacket = packet
        var activeDurationNs = durationNs
        if (coldStart) {
            // Cold-opening audio output takes ~40-180 ms on Android. Advance to
            // the newest queued packet so playback starts cleanly at the live
            // edge instead of flooding the fresh stream with a stale burst.
            while (true) {
                val newer = packets.tryReceive().getOrNull() ?: break
                if (newer.pcm.isNotEmpty() &&
                    newer.sampleRate == packet.sampleRate &&
                    newer.channels == packet.channels
                ) {
                    val newerDuration = newer.pcm.size.toLong() * NANOS_PER_SECOND /
                        (newer.sampleRate.toLong() * newer.channels * 2)
                    if (newerDuration > 0L) {
                        activePacket = newer
                        activeDurationNs = newerDuration
                    }
                }
            }
        }
        val activePacketFrames = activePacket.pcm.size / (activePacket.channels * 2)
        track?.let { currentTrack ->
            if (activePacketFrames > 0 && activePacketFrames != targetPacketFrames) {
                // Mode switch between 20 ms desk chunks and 10 ms game chunks:
                // retune the active AudioTrack write threshold without rebuilding.
                tuneActiveBuffer(currentTrack, activePacket.sampleRate, activePacketFrames)
            }
        }
        val wasStarted = playheadStarted
        var currentBufferedNs = bufferedNs()
        if (!wasStarted && playheadStarted && !startupDrained) {
            // The hardware DSP just finished its cold spin-up and started
            // draining the stream. Advance past any packets that piled up in
            // the channel while waiting for the DSP so they do not stay trapped
            // as permanent latency for the rest of the session.
            startupDrained = true
            lastUnderrunCount = currentUnderrunCount()
            while (true) {
                val newer = packets.tryReceive().getOrNull() ?: break
                if (newer.pcm.isNotEmpty() &&
                    newer.sampleRate == activePacket.sampleRate &&
                    newer.channels == activePacket.channels
                ) {
                    val newerDuration = newer.pcm.size.toLong() * NANOS_PER_SECOND /
                        (newer.sampleRate.toLong() * newer.channels * 2)
                    if (newerDuration > 0L) {
                        activePacket = newer
                        activeDurationNs = newerDuration
                    }
                }
            }
            currentBufferedNs = bufferedNs()
        }
        // The packet's own duration is the frame duration the host is sending:
        // 20 ms in desk mode, 10 ms in game mode (plan 12 M2).
        val frameDurationUs = activeDurationNs / NANOS_PER_MICRO
        var target = clock.audioTargetNanos(activePacket.ptsUs, activePacket.receivedNs, frameDurationUs)
        var now = System.nanoTime()
        if (kotlin.math.abs(target - now) > RESET_JUMP_NS) {
            // Host/encoder restart, audio pause, or route toggle jumped the
            // timeline. Reset the audio baseline immediately so live packets
            // resume right away instead of dropping for the next 10 seconds.
            clock.resetAudioTimeline()
            target = clock.audioTargetNanos(activePacket.ptsUs, activePacket.receivedNs, frameDurationUs)
            if (kotlin.math.abs(target - now) > RESET_JUMP_NS) {
                releaseTrack()
                return
            }
        }
        if (writeEndNs == 0L || writeEndNs < now - UNDERRUN_NS) {
            // The track underran or was just created; its playhead is at
            // "now", not a buffer duration in the future.
            writeEndNs = now
            priming = true
        }
        val maxAllowedBufferedNs = if (playheadStarted) {
            maxOf(MAX_BUFFERED_NS, latencyNs * 2)
        } else {
            // Hardware Audio DSP cold-start can hold playbackHeadPosition at 0
            // for ~80-120 ms after play(). Do not destroy and recreate AudioTrack
            // in a startup loop while the DSP is still spinning up.
            STARTUP_MAX_BUFFERED_NS
        }
        if (!priming && currentBufferedNs > maxAllowedBufferedNs) {
            highBufferStreak += 1
            if (highBufferStreak >= RESYNC_STREAK_PACKETS) {
                // Sustained backlog beyond the device buffer ceiling: write()
                // would block on a full buffer and lock in permanent lag.
                // Recreate the track and drain stale packets so the next write
                // resumes cleanly at the live edge without a rebuild cascade.
                resyncs += 1
                if (resyncs == 1L || resyncs % 20L == 0L) {
                    Log.i(
                        TAG,
                        "audio resync (device buffer backlog) count=$resyncs " +
                            "buffered_ms=${currentBufferedNs / NANOS_PER_MILLI} " +
                            "limit_ms=${maxAllowedBufferedNs / NANOS_PER_MILLI}",
                    )
                }
                highBufferStreak = 0
                softTrimStreak = 0
                while (packets.tryReceive().isSuccess) {
                    // Drain stale backlog so rebuilding starts at the live edge.
                }
                releaseTrack()
                return
            }
        } else {
            highBufferStreak = 0
        }
        // Trim one packet when the reserve has gone unused for a while, or when
        // it nears the resync ceiling. A burst after a Wi-Fi gap is not a
        // backlog: it is the reserve the next gap will need, and trimming it
        // straight away made every gap audible twice.
        val waitingNs = aaudio?.let { it.ringFrames() * NANOS_PER_SECOND / activePacket.sampleRate }
            ?: (currentBufferedNs - latencyNs)
        // What piled up while the device was starting is a backlog, though.
        val starting = writtenFrames < STARTUP_SECONDS * activePacket.sampleRate
        val softCeilingNs = if (starting || activeDurationNs <= GAME_PACKET_MAX_NS) {
            maxOf(LOW_SOFT_TRIM_NS, latencyNs * 2 + SOFT_TRIM_HEADROOM_NS)
        } else {
            DESK_SOFT_TRIM_NS
        }
        softTrimStreak = if (!priming && playheadStarted && currentBufferedNs > softCeilingNs) {
            softTrimStreak + 1
        } else {
            0
        }
        if (reserve.isSpare(waitingNs, now) || softTrimStreak >= SOFT_TRIM_STREAK_PACKETS) {
            softTrimStreak = 0
            packetsDropped += 1
            return
        }
        priming = false
        // Pace by the audio actually queued, not by a fixed lead: the packet
        // should reach the device just before its playout slot, so it is
        // neither replayed late nor queued so deep that later writes slip.
        var queuedNs = currentBufferedNs
        val paceNs = target - WRITE_SAFETY_NS - queuedNs - now
        if (paceNs > 0) {
            delay((paceNs + NANOS_PER_MILLI - 1) / NANOS_PER_MILLI)
            now = System.nanoTime()
            queuedNs = bufferedNs()
        }
        if (!enabled) {
            return
        }
        lastTargetLeadMs = (target - now) / NANOS_PER_MILLI
        if (target < now - LATE_DROP_NS && queuedNs > LATE_DROP_MIN_QUEUED_NS) {
            // Only trim late packets when AudioTrack already has buffered
            // audio ahead of the playhead. Dropping packets when the track is
            // nearly empty starves AudioTrack into continuous underruns.
            packetsDropped += 1
            if (packetsDropped == 1L || packetsDropped % 100L == 0L) {
                Log.i(TAG, "dropped late audio packets=$packetsDropped")
            }
            return
        }

        try {
            val bytesPerFrame = activePacket.channels * 2
            val startFrame = synchronized(frameMarks) { writtenFrames }
            val native = aaudio
            val framesWritten = if (native != null) {
                val res = native.write(activePacket.pcm, 0, activePacket.pcm.size)
                if (res < 0) {
                    Log.w(TAG, "AAudio stream disconnected; reopening")
                    releaseTrack()
                    return
                }
                res
            } else {
                val current = track ?: return
                val written = current.write(activePacket.pcm, 0, activePacket.pcm.size)
                if (written < 0) {
                    Log.w(TAG, "AudioTrack.write failed: $written")
                    releaseTrack()
                    return
                }
                written / bytesPerFrame
            }
            if (framesWritten > 0) {
                synchronized(frameMarks) {
                    frameMarks.addLast(
                        FrameMark(startFrame, startFrame + framesWritten, activePacket.ptsUs),
                    )
                    writtenFrames = startFrame + framesWritten
                    // Ten seconds at 20 ms per packet; the device buffer is
                    // far smaller, so this bounds memory without evicting the
                    // mark the hardware timestamp is currently reading.
                    while (frameMarks.size > 512) frameMarks.removeFirst()
                }
            }
            writeEndNs = max(writeEndNs, System.nanoTime()) + activeDurationNs
            if (playheadStarted) {
                val underruns = currentUnderrunCount()
                if (underruns > lastUnderrunCount) {
                    val writeNow = System.nanoTime()
                    lastUnderrunCount = underruns
                    if (writeNow - lastUnderrunGrowNs >= UNDERRUN_GROW_COOLDOWN_NS) {
                        val nativeOut = aaudio
                        if (nativeOut != null && nativeOut.bufferFrames < nativeOut.capacityFrames) {
                            val nextFrames = minOf(
                                nativeOut.capacityFrames,
                                nativeOut.bufferFrames + nativeOut.framesPerBurst,
                            )
                            val applied = nativeOut.tuneBufferFrames(nextFrames)
                            activeBufferFrames = applied
                            latencyNs = applied.toLong() * NANOS_PER_SECOND / sampleRate
                            lastUnderrunGrowNs = writeNow
                            Log.i(
                                TAG,
                                "AAudio buffer raised to ${applied * 1_000 / sampleRate}ms " +
                                    "after underrun count=$underruns",
                            )
                        } else {
                            val current = track
                            if (current != null && activeBufferFrames < current.bufferCapacityInFrames) {
                                val stepFrames = sampleRate / 100 // +10 ms
                                val nextFrames = minOf(
                                    current.bufferCapacityInFrames,
                                    activeBufferFrames + stepFrames,
                                )
                                val applied = current.setBufferSizeInFrames(nextFrames)
                                if (applied > 0) {
                                    activeBufferFrames = applied
                                    latencyNs = applied.toLong() * NANOS_PER_SECOND / sampleRate
                                    lastUnderrunGrowNs = writeNow
                                    Log.i(
                                        TAG,
                                        "audio buffer raised to ${applied * 1_000 / sampleRate}ms " +
                                            "after underrun count=$underruns",
                                    )
                                }
                            }
                        }
                    }
                }
            }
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
                        "resyncs=$resyncs underruns=${currentUnderrunCount()} " +
                        "target=${lastTargetLeadMs}ms " +
                        "buf=${queuedNs / NANOS_PER_MILLI}ms " +
                        "active=${activeBufferFrames * 1_000 / sampleRate}ms " +
                        "queue=${(writeEndNs - now) / NANOS_PER_MILLI}ms",
                )
            }
        } catch (error: IllegalStateException) {
            Log.w(TAG, "audio playback failed", error)
            releaseTrack()
        }
    }

    private fun currentUnderrunCount(): Int =
        aaudio?.underrunCount() ?: track?.underrunCount ?: 0

    /**
     * Audio written but not yet presented at the output, from AAudio or AudioTrack.
     *
     * Uses the timestamped presentation position extrapolated to `now`, not
     * the raw HAL snapshot or playback head: Android Audio HAL updates
     * timestamps periodically (often 30-80 ms behind wall clock), so reading
     * `framePosition` without extrapolating by `now - nanoTime` overstates
     * queued audio by a full HAL period and causes spurious track resyncs.
     */
    private fun bufferedNs(): Long {
        val rate = sampleRate
        if (rate <= 0) return 0L
        val now = System.nanoTime()
        val native = aaudio
        if (native != null) {
            val ts = native.timestamp() ?: return 0L
            val position = if (ts.hasHardwareTimestamp &&
                ts.presentationFrame > 0L &&
                ts.nanoTime > 0L
            ) {
                val elapsedNs = (now - ts.nanoTime).coerceIn(0L, MAX_TIMESTAMP_EXTRAPOLATE_NS)
                ts.presentationFrame + elapsedNs * rate / NANOS_PER_SECOND
            } else {
                ts.headFrame
            }
            if (position > 0L) {
                playheadStarted = true
            }
            val frames = (ts.writtenFrames - position).coerceAtLeast(0L)
            return frames * NANOS_PER_SECOND / rate
        }
        val current = track ?: return 0L
        val timestamp = AudioTimestamp()
        val position = if (current.getTimestamp(timestamp) &&
            timestamp.framePosition > 0L &&
            timestamp.nanoTime > 0L
        ) {
            val elapsedNs = (now - timestamp.nanoTime).coerceIn(0L, MAX_TIMESTAMP_EXTRAPOLATE_NS)
            timestamp.framePosition + elapsedNs * rate / NANOS_PER_SECOND
        } else {
            runCatching { current.playbackHeadPosition.toLong() and 0xFFFF_FFFFL }
                .getOrDefault(0L)
        }
        if (position > 0L) {
            playheadStarted = true
        }
        val written = synchronized(frameMarks) { writtenFrames }
        val frames = (written - position).coerceAtLeast(0L)
        return frames * NANOS_PER_SECOND / rate
    }

    private fun tuneActiveBuffer(current: AudioTrack, rate: Int, packetFrames: Int) {
        val capacity = current.bufferCapacityInFrames
        if (capacity <= 0 || rate <= 0) return
        // Keep the active AudioTrack write threshold tight (20 ms for 10 ms
        // game chunks, 30 ms for 20 ms desk chunks) instead of filling the full
        // 80 ms platform minBuffer during DSP cold-start. Hardware underruns
        // automatically nudge this upward up to `capacity`.
        val desiredMs = if (packetFrames * 1_000 / rate <= 12) {
            GAME_INITIAL_BUFFER_MS
        } else {
            DESK_INITIAL_BUFFER_MS
        }
        val desiredFrames = max(packetFrames, rate * desiredMs / 1_000)
            .coerceIn(rate / 100, capacity)
        val applied = current.setBufferSizeInFrames(desiredFrames)
        activeBufferFrames = if (applied > 0) applied else current.bufferSizeInFrames
        targetPacketFrames = packetFrames
        latencyNs = activeBufferFrames.toLong() * NANOS_PER_SECOND / rate
    }

    @Synchronized
    private fun ensureOutput(rate: Int, channelCount: Int, packetFrames: Int): Boolean {
        val existingNative = aaudio
        if (existingNative != null &&
            !existingNative.isDisconnected() &&
            sampleRate == rate &&
            channels == channelCount
        ) {
            return true
        }
        if (track != null && sampleRate == rate && channels == channelCount) {
            return true
        }
        releaseTrackLocked()
        if (!enabled) {
            return false
        }
        if (rate !in intArrayOf(24_000, 44_100, 48_000) || channelCount !in 1..2) {
            Log.w(TAG, "unsupported audio format ${rate}Hz/${channelCount}ch")
            return false
        }
        // Prefer native AAudio callback stream (lowest MMAP/FastMixer latency,
        // non-blocking lock-free SPSC ring). Scale initial prefill to the link:
        // ~8 ms on clean 5/6 GHz Wi-Fi or wired links, ~18-28 ms on 2.4 GHz.
        val jitterMs = clock.audioJitterP95Ms
        val prefillMs = if (lowJitterLink) {
            (8L + jitterMs).toInt().coerceIn(8, 22)
        } else {
            (18L + jitterMs / 2).toInt().coerceIn(18, 28)
        }
        val opened = NativeAAudioOutput.open(rate, channelCount, prefillMs)
        if (opened != null) {
            aaudio = opened
            sampleRate = rate
            channels = channelCount
            activeBufferFrames = opened.bufferFrames
            targetPacketFrames = packetFrames
            latencyNs = opened.bufferFrames.toLong() * NANOS_PER_SECOND / rate
            lastUnderrunCount = opened.underrunCount()
            lastUnderrunGrowNs = 0L
            synchronized(frameMarks) {
                frameMarks.clear()
                writtenFrames = 0L
            }
            writeEndNs = System.nanoTime()
            priming = true
            playheadStarted = false
            startupDrained = false
            highBufferStreak = 0
            softTrimStreak = 0
            Log.i(
                TAG,
                "audio output AAudio ${rate}Hz/${channelCount}ch perf=${opened.perfMode} " +
                    "sharing=${opened.sharingMode} mmap=${opened.isMmap} " +
                    "burst=${opened.framesPerBurst} prefill_ms=${opened.prefillMs} " +
                    "active_ms=${opened.bufferFrames * 1_000 / rate} " +
                    "cap_ms=${opened.capacityFrames * 1_000 / rate}",
            )
            return true
        }
        return ensureTrack(rate, channelCount, packetFrames) != null
    }

    @Synchronized
    private fun ensureTrack(rate: Int, channelCount: Int, packetFrames: Int): AudioTrack? {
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
            val effectivePacketFrames = if (packetFrames > 0) packetFrames else rate / 50
            tuneActiveBuffer(created, rate, effectivePacketFrames)
            created.play()
            val activeMs = activeBufferFrames.toLong() * 1_000 / rate
            val capMs = created.bufferCapacityInFrames.toLong() * 1_000 / rate
            track = created
            sampleRate = rate
            channels = channelCount
            lastUnderrunCount = created.underrunCount
            lastUnderrunGrowNs = 0L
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
            playheadStarted = false
            startupDrained = false
            highBufferStreak = 0
            softTrimStreak = 0
            Log.i(
                TAG,
                "audio output ${rate}Hz/${channelCount}ch perf=${created.performanceMode} " +
                    "active_ms=$activeMs cap_ms=$capMs lead=${writeLeadMs}ms",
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
        val native = aaudio
        aaudio = null
        val current = track
        track = null
        sampleRate = 0
        channels = 0
        latencyNs = 0L
        activeBufferFrames = 0
        targetPacketFrames = 0
        lastUnderrunCount = 0
        lastUnderrunGrowNs = 0L
        writeEndNs = 0L
        priming = true
        playheadStarted = false
        startupDrained = false
        highBufferStreak = 0
        softTrimStreak = 0
        reserve.reset()
        synchronized(frameMarks) {
            frameMarks.clear()
            writtenFrames = 0L
        }
        if (native != null) {
            runCatching { native.close() }
        }
        if (current != null) {
            runCatching { current.pause() }
            runCatching { current.flush() }
            runCatching { current.stop() }
            runCatching { current.release() }
        }
    }

    companion object {
        private const val TAG = "Oyna"
        private const val NANOS_PER_SECOND = 1_000_000_000L
        private const val NANOS_PER_MILLI = 1_000_000L
        private const val NANOS_PER_MICRO = 1_000L
        /** A target this far from now is a new/corrupt timeline, not jitter. */
        private const val RESET_JUMP_NS = 2_000 * NANOS_PER_MILLI

        /** Write this far ahead of the packet's playout slot. */
        private const val WRITE_SAFETY_NS = 20 * NANOS_PER_MILLI
        /**
         * Minimum ceiling for sustained audio queued ahead of the playhead.
         * Scaled against `2 * latencyNs` so hardware tracks with an 80 ms
         * minimum buffer do not resync on normal Wi-Fi bursts.
         */
        private const val MAX_BUFFERED_NS = 140 * NANOS_PER_MILLI
        /** Grace ceiling while a newly started AudioTrack's DSP is spinning up. */
        private const val STARTUP_MAX_BUFFERED_NS = 300 * NANOS_PER_MILLI
        /** Upper bound on HAL timestamp extrapolation to guard against stalls. */
        private const val MAX_TIMESTAMP_EXTRAPOLATE_NS = 250 * NANOS_PER_MILLI
        /** Consecutive over-limit packets required before recreating AudioTrack. */
        private const val RESYNC_STREAK_PACKETS = 5
        /** Game packets are 10 ms, desk packets 20 ms. */
        private const val GAME_PACKET_MAX_NS = 12 * NANOS_PER_MILLI
        private const val STARTUP_SECONDS = 2L
        /** Soft ceilings above which single frames are trimmed: low at the start and in games. */
        private const val LOW_SOFT_TRIM_NS = 70 * NANOS_PER_MILLI
        private const val DESK_SOFT_TRIM_NS = 120 * NANOS_PER_MILLI
        private const val SOFT_TRIM_HEADROOM_NS = 45 * NANOS_PER_MILLI
        private const val SOFT_TRIM_STREAK_PACKETS = 3
        /** Initial active AudioTrack write threshold for 10 ms game chunks. */
        private const val GAME_INITIAL_BUFFER_MS = 28
        /** Initial active AudioTrack write threshold for 20 ms desk chunks. */
        private const val DESK_INITIAL_BUFFER_MS = 40
        /** Minimum interval between automatic +10 ms buffer growths on underrun. */
        private const val UNDERRUN_GROW_COOLDOWN_NS = 500 * NANOS_PER_MILLI

        /**
         * A packet whose slot is this far in the past cannot be played on
         * time any more; skipping it walks the queue back to the live edge.
         */
        private const val LATE_DROP_NS = 120 * NANOS_PER_MILLI
        private const val LATE_DROP_MIN_QUEUED_NS = 40 * NANOS_PER_MILLI
        private const val UNDERRUN_NS = 500 * NANOS_PER_MILLI
    }
}
