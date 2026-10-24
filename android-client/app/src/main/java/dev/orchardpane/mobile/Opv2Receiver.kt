package dev.orchardpane.mobile

import android.util.Log

/**
 * Thin JNI owner for the repository's Rust OPV2 receiver.
 *
 * All calls must be made from the same UDP coroutine. The returned frame
 * buffer starts with the same 12-byte OPV1 video prefix used by TCP:
 * [u64 pts][u8 keyframe][3 reserved][Annex-B access unit].
 */
class Opv2Receiver(sessionId: Int, token: ByteArray? = null) : AutoCloseable {
    private var handle: Long = if (token != null) {
        nativeNewAuthenticated(sessionId, token)
    } else {
        nativeNew(sessionId)
    }

    fun ingest(data: ByteArray): Int {
        val current = handle
        return if (current != 0L) nativeIngest(current, data) else -1
    }

    /** Returns the next completed/reordered frame or null when none is ready. */
    fun pop(): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativePop(current)
    }

    /**
     * Returns the next Opus frame in sequence order, or null:
     * [u64 pts][u32 sequence][u32 lostBefore][u32 sampleRate][u8 channels]
     * [u8 encoding][2 reserved][Opus packet].
     */
    fun popAudio(): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativePopAudio(current)
    }

    /** received, duplicates, late, recovered, lost, nacks, malformed. */
    fun audioStats(): LongArray? {
        val current = handle
        return if (current == 0L) null else nativeAudioStats(current)
    }

    /** Polls reorder deadlines and returns whether an IDR should be requested. */
    fun poll(): Boolean {
        val current = handle
        return current != 0L && nativePoll(current)
    }

    fun control(): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativeControl(current)
    }

    fun report(rttMs: Int, frameIntervalMs: Int): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativeReport(current, rttMs, frameIntervalMs)
    }

    override fun close() {
        val current = handle
        handle = 0L
        if (current != 0L) {
            nativeFree(current)
        }
    }

    private external fun nativeNew(sessionId: Int): Long
    private external fun nativeNewAuthenticated(sessionId: Int, token: ByteArray): Long
    private external fun nativeIngest(handle: Long, data: ByteArray): Int
    private external fun nativePop(handle: Long): ByteArray?
    private external fun nativePopAudio(handle: Long): ByteArray?
    private external fun nativeAudioStats(handle: Long): LongArray?
    private external fun nativePoll(handle: Long): Boolean
    private external fun nativeControl(handle: Long): ByteArray?
    private external fun nativeReport(handle: Long, rttMs: Int, frameIntervalMs: Int): ByteArray?
    private external fun nativeFree(handle: Long)

    companion object {
        private const val TAG = "OrchardMobile"

        val available: Boolean by lazy {
            runCatching {
                System.loadLibrary("orchardpane_transport")
                true
            }.getOrElse { error ->
                Log.w(TAG, "OPV2 native receiver unavailable", error)
                false
            }
        }
    }
}
