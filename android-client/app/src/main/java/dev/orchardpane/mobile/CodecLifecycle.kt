package dev.orchardpane.mobile

import android.media.MediaCodec
import android.util.Log
import android.view.Surface

/**
 * Abstracts [MediaCodec] stop/release for deterministic lifecycle ordering tests
 * (`KOTLIN-02`).
 */
internal interface CodecHandle {
    fun stop()
    fun release()
}

internal class MediaCodecHandle(private val codec: MediaCodec) : CodecHandle {
    override fun stop() {
        codec.stop()
    }

    override fun release() {
        codec.release()
    }
}

/**
 * Enforces the single safe teardown order across encoders and decoders:
 * 1. Stop feeding input (`stopFeeding`).
 * 2. Join all worker threads (`workers`) with a bounded timeout before touching
 *    the codec state so no thread is inside `dequeueInputBuffer` /
 *    `dequeueOutputBuffer` when `stop()` / `release()` runs.
 * 3. `codec.stop()` inside `runCatching`.
 * 4. `surface.release()` inside `runCatching`.
 * 5. `codec.release()` inside `runCatching`.
 * 6. Release any auxiliary resources (`releaseAuxiliary`, e.g. `AudioRecord`).
 */
internal object CodecLifecycle {
    internal const val DEFAULT_JOIN_TIMEOUT_MS = 500L

    fun teardown(
        tag: String,
        label: String,
        codec: CodecHandle?,
        workers: List<Thread?> = emptyList(),
        joinTimeoutMs: Long = DEFAULT_JOIN_TIMEOUT_MS,
        stopFeeding: () -> Unit = {},
        releaseSurface: () -> Unit = {},
        releaseAuxiliary: () -> Unit = {},
    ) {
        runCatching { stopFeeding() }
            .onFailure { Log.w(tag, "$label stopFeeding failed", it) }

        val currentThread = Thread.currentThread()
        for (worker in workers) {
            if (worker != null && worker !== currentThread) {
                runCatching {
                    worker.join(joinTimeoutMs)
                    if (worker.isAlive) {
                        Log.w(tag, "$label worker ${worker.name} did not exit within ${joinTimeoutMs}ms")
                    }
                }.onFailure {
                    Log.w(tag, "$label worker ${worker.name} join interrupted", it)
                }
            }
        }

        if (codec != null) {
            runCatching { codec.stop() }
                .onFailure { Log.w(tag, "$label stop failed", it) }
        }

        runCatching { releaseSurface() }
            .onFailure { Log.w(tag, "$label surface release failed", it) }

        if (codec != null) {
            runCatching { codec.release() }
                .onFailure { Log.w(tag, "$label release failed", it) }
        }

        runCatching { releaseAuxiliary() }
            .onFailure { Log.w(tag, "$label auxiliary release failed", it) }
    }

    fun teardownMediaCodec(
        tag: String,
        label: String,
        codec: MediaCodec?,
        surface: Surface? = null,
        workers: List<Thread?> = emptyList(),
        joinTimeoutMs: Long = DEFAULT_JOIN_TIMEOUT_MS,
        stopFeeding: () -> Unit = {},
        releaseAuxiliary: () -> Unit = {},
    ) {
        teardown(
            tag = tag,
            label = label,
            codec = codec?.let(::MediaCodecHandle),
            workers = workers,
            joinTimeoutMs = joinTimeoutMs,
            stopFeeding = stopFeeding,
            releaseSurface = { surface?.release() },
            releaseAuxiliary = releaseAuxiliary,
        )
    }
}
