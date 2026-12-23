package oyna.abugeek.mobile

/**
 * Thin JNI owner for the repository's Rust OYN2 UDP sender (FEC, pacing,
 * retransmit cache). One instance per viewer; the sender runs its own worker
 * thread, so [sendFrame] only queues. A null [token] gives a plaintext sender;
 * a 32-byte pairing token authenticates and encrypts every datagram. With a 16-byte
 * [sessionNonce] as well, the keys also depend on that per-session value, which the host
 * sends the viewer in the hello ack (see docs/design/oyn2-session-keys.md).
 */
class Oyn2Sender(
    sessionId: Int,
    peerIp: String,
    peerPort: Int,
    bitrateBps: Int,
    dataShards: Int,
    parityShards: Int,
    queueFrames: Int,
    token: ByteArray?,
    sessionNonce: ByteArray? = null,
) : AutoCloseable {
    private var handle: Long =
        nativeNew(sessionId, peerIp, peerPort, bitrateBps, dataShards, parityShards, queueFrames, token, sessionNonce)

    /** False when the native sender could not start (bad address, socket error). */
    val isOpen: Boolean get() = handle != 0L

    /** UDP port the host sends from; the client's NAT/firewall must accept it. */
    val localPort: Int get() = handle.let { if (it == 0L) 0 else nativeLocalPort(it) }

    /** Queues one Annex-B access unit. 0 ok, 1 dropped until the next keyframe, 2 closed, -1 invalid. */
    fun sendFrame(data: ByteArray, ptsUs: Long, keyframe: Boolean): Int {
        val current = handle
        return if (current == 0L) 2 else nativeSendFrame(current, data, data.size, ptsUs.toInt(), keyframe)
    }

    /** Queues one Opus packet on the media socket. */
    fun sendAudio(data: ByteArray, ptsUs: Long, sampleRate: Int, channels: Int, frameDurationUs: Int): Int {
        val current = handle
        return if (current == 0L) 2 else nativeSendAudio(current, data, data.size, ptsUs, sampleRate, channels, frameDurationUs)
    }

    fun nack(frameId: Int, groupId: Int, indices: ByteArray): Int {
        val current = handle
        return if (current == 0L) 2 else nativeNack(current, frameId, groupId, indices)
    }

    /** What the sender's ABR controller wants after a receiver report. */
    class Decision(val bitrateBps: Int, val parityShards: Int, val changed: Boolean, val resolutionPercent: Int)

    fun feedback(
        received: Int, lost: Int, nacks: Int, fecRecovered: Int,
        rttMs: Int, gapP95Ms: Int, decodeQueue: Int, playoutQueue: Int,
        delayGradientUs: Int = 0,
    ): Decision? {
        val current = handle
        if (current == 0L) return null
        val out = IntArray(4)
        if (nativeFeedback(current, received, lost, nacks, fecRecovered, rttMs, gapP95Ms, decodeQueue, playoutQueue, delayGradientUs, out) != 0) {
            return null
        }
        return Decision(out[0], out[1], (out[2] and 0xFF) != 0, out[3])
    }

    fun setDelayGradient(enabled: Boolean) {
        val current = handle
        if (current != 0L) nativeSetDelayGradient(current, enabled)
    }

    fun setBitrate(bitrateBps: Int) {
        val current = handle
        if (current != 0L) nativeSetBitrate(current, bitrateBps)
    }

    fun setMaxBitrate(maxBitrateBps: Int) {
        val current = handle
        if (current != 0L) nativeSetMaxBitrate(current, maxBitrateBps)
    }

    fun setAudioRedundancy(frames: Int) {
        val current = handle
        if (current != 0L) nativeSetAudioRedundancy(current, frames)
    }

    fun pollInput(): ByteArray? {
        val current = handle
        return if (current == 0L) null else nativePollInput(current)
    }

    fun inputAck(highestSeq: Int): Int {
        val current = handle
        return if (current == 0L) 2 else nativeInputAck(current, highestSeq)
    }

    /** frames, packets, bytes, dropped frames, dropped packets, retransmits, send errors. */
    fun stats(): LongArray? {
        val current = handle
        if (current == 0L) return null
        return LongArray(7).also { nativeStats(current, it) }
    }

    override fun close() {
        val current = handle
        handle = 0L
        if (current != 0L) nativeFree(current)
    }

    private external fun nativeNew(
        sessionId: Int, peerIp: String, peerPort: Int, bitrateBps: Int,
        dataShards: Int, parityShards: Int, queueFrames: Int, token: ByteArray?, sessionNonce: ByteArray?,
    ): Long

    private external fun nativeSendFrame(handle: Long, data: ByteArray, length: Int, ptsUs: Int, keyframe: Boolean): Int
    private external fun nativeSendAudio(
        handle: Long, data: ByteArray, length: Int, ptsUs: Long,
        sampleRate: Int, channels: Int, frameDurationUs: Int,
    ): Int
    private external fun nativeNack(handle: Long, frameId: Int, groupId: Int, indices: ByteArray): Int
    private external fun nativeFeedback(
        handle: Long, received: Int, lost: Int, nacks: Int, fecRecovered: Int,
        rttMs: Int, gapP95Ms: Int, decodeQueue: Int, playoutQueue: Int, delayGradientUs: Int, out: IntArray,
    ): Int
    private external fun nativeSetDelayGradient(handle: Long, enabled: Boolean): Int
    private external fun nativeSetBitrate(handle: Long, bitrateBps: Int): Int
    private external fun nativeSetMaxBitrate(handle: Long, maxBitrateBps: Int): Int
    private external fun nativeSetAudioRedundancy(handle: Long, frames: Int): Int
    private external fun nativePollInput(handle: Long): ByteArray?
    private external fun nativeInputAck(handle: Long, highestSeq: Int): Int
    private external fun nativeLocalPort(handle: Long): Int
    private external fun nativeStats(handle: Long, out: LongArray)
    private external fun nativeFree(handle: Long)

    private companion object {
        init {
            System.loadLibrary("oyna_transport")
        }
    }
}
