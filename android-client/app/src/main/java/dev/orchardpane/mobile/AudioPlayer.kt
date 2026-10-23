package dev.orchardpane.mobile

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.util.Log
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.channels.BufferOverflow
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlin.math.max

/**
 * Plays interleaved little-endian PCM from OPV1 type 13 packets.
 *
 * The host sends at most 200 ms per packet, so a small streaming buffer keeps
 * latency bounded while still absorbing scheduler jitter. Packets are dropped
 * when the queue is saturated instead of blocking the video/socket reader.
 */
class AudioPlayer {
    private val packets = Channel<StreamClient.AudioPacket>(
        capacity = 32,
        onBufferOverflow = BufferOverflow.DROP_OLDEST,
    )
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var job: Job? = null

    @Volatile
    private var enabled = true

    private var track: AudioTrack? = null
    private var sampleRate = 0
    private var channels = 0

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
        if (enabled) {
            packets.trySend(packet)
        }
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
    }

    private fun play(packet: StreamClient.AudioPacket) {
        if (packet.pcm.isEmpty()) {
            return
        }
        val current = ensureTrack(packet.sampleRate, packet.channels) ?: return
        try {
            val written = current.write(packet.pcm, 0, packet.pcm.size)
            if (written < 0) {
                Log.w(TAG, "AudioTrack.write failed: $written")
                releaseTrack()
            }
        } catch (error: IllegalStateException) {
            Log.w(TAG, "audio playback failed", error)
            releaseTrack()
        }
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
                        .setUsage(AudioAttributes.USAGE_MEDIA)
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
                .setBufferSizeInBytes(bufferSize * 2)
                .build()
            created.play()
            track = created
            sampleRate = rate
            channels = channelCount
            Log.i(TAG, "audio output ${rate}Hz/${channelCount}ch buffer=$bufferSize")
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
        if (current != null) {
            runCatching { current.pause() }
            runCatching { current.flush() }
            runCatching { current.stop() }
            runCatching { current.release() }
        }
    }

    companion object {
        private const val TAG = "OrchardMobile"
    }
}
