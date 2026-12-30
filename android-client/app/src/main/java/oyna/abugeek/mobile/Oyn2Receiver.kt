package oyna.abugeek.mobile

import android.util.Log

/**
 * Thin JNI owner for the repository's Rust OYN2 receiver.
 *
 * The UDP worker, playback settings and shutdown share one native handle.
 * Serialize each JNI call with replacement and release. Rust requires
 * exclusive access until the call returns, including during teardown.
 * The returned frame
 * buffer starts with the same 12-byte OYN1 video prefix used by TCP:
 * [u64 pts][u8 keyframe][3 reserved][Annex-B access unit].
 */
class Oyn2Receiver(private val sessionId: Int, token: ByteArray? = null) : AutoCloseable {
    private var handle: Long = if (token != null) {
        nativeNewAuthenticated(sessionId, token)
    } else {
        nativeNew(sessionId)
    }

    @Synchronized fun ingest(data: ByteArray, length: Int = data.size): Int {
        val current = handle
        return if (current != 0L) nativeIngest(current, data, length) else -1
    }

    /** Returns the next completed/reordered frame or null when none is ready. */
    @Synchronized fun pop(): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativePop(current)
    }

    /**
     * Returns the next Opus frame in sequence order, or null:
     * [u64 pts][u32 sequence][u32 lostBefore][u32 sampleRate][u8 channels]
     * [u8 encoding][2 reserved][Opus packet].
     */
    @Synchronized fun popAudio(): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativePopAudio(current)
    }

    /** received, duplicates, late, recovered, lost, nacks, malformed. */
    @Synchronized fun audioStats(): LongArray? {
        val current = handle
        return if (current == 0L) null else nativeAudioStats(current)
    }

    /** Polls reorder deadlines and returns whether an IDR should be requested. */
    @Synchronized fun poll(): Boolean {
        val current = handle
        return current != 0L && nativePoll(current)
    }

    @Synchronized fun control(): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativeControl(current)
    }

    /**
     * Seals an encoded NACK from [control] for the host's UDP sender port.
     * Returns null when the NACK must go over TCP: the session is unpaired or
     * the UDP uplink stopped getting answers.
     */
    @Synchronized fun sealNack(control: ByteArray): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativeSealNack(current, control)
    }

    /** Smoothed NACK-to-repair round trip in microseconds; 0 before the first repair. */
    @Synchronized fun repairRttUs(): Int {
        val current = handle
        return if (current == 0L) 0 else nativeRepairRttUs(current)
    }

    @Synchronized fun report(rttMs: Int, frameIntervalMs: Int): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativeReport(current, rttMs, frameIntervalMs)
    }

    @Synchronized fun setFrameIntervalUs(intervalUs: Int) {
        val current = handle
        if (current != 0L) nativeSetFrameIntervalUs(current, intervalUs)
    }

    /**
     * Re-keys this receiver for a session whose host sent a per-session nonce in the hello
     * ack (see docs/design/oyn2-session-keys.md). Call before any datagram is ingested;
     * the old handle is released. Returns false, leaving the receiver closed, if the
     * native receiver could not be built.
     */
    @Synchronized fun useSessionKeys(token: ByteArray, nonce: ByteArray): Boolean {
        val old = handle
        if (old == 0L) return false
        handle = nativeNewAuthenticatedSession(sessionId, token, nonce)
        nativeFree(old)
        return handle != 0L
    }

    @Synchronized override fun close() {
        val current = handle
        handle = 0L
        if (current != 0L) {
            nativeFree(current)
        }
    }

    private external fun nativeNew(sessionId: Int): Long
    private external fun nativeNewAuthenticated(sessionId: Int, token: ByteArray): Long
    private external fun nativeNewAuthenticatedSession(sessionId: Int, token: ByteArray, nonce: ByteArray): Long
    private external fun nativeIngest(handle: Long, data: ByteArray, length: Int): Int
    private external fun nativePop(handle: Long): ByteArray?
    private external fun nativePopAudio(handle: Long): ByteArray?
    private external fun nativeAudioStats(handle: Long): LongArray?
    private external fun nativePoll(handle: Long): Boolean
    private external fun nativeControl(handle: Long): ByteArray?
    private external fun nativeRepairRttUs(handle: Long): Int
    private external fun nativeSealNack(handle: Long, control: ByteArray): ByteArray?
    private external fun nativeReport(handle: Long, rttMs: Int, frameIntervalMs: Int): ByteArray?
    private external fun nativeSetFrameIntervalUs(handle: Long, intervalUs: Int)
    private external fun nativeFree(handle: Long)

    companion object {
        private const val TAG = "Oyna"

        val available: Boolean by lazy {
            runCatching {
                System.loadLibrary("oyna_transport")
                true
            }.getOrElse { error ->
                Log.w(TAG, "OYN2 native receiver unavailable", error)
                false
            }
        }
    }
}
