package oyna.abugeek.mobile

import android.util.Log

/**
 * Low-latency native Android AAudio output stream (`libaaudio.so` via JNI).
 *
 * Feeds a lock-free SPSC PCM ring drained directly by AAudio's real-time
 * `dataCallback` on the FastMixer/MMAP thread, avoiding blocking Java
 * `AudioTrack.write()` calls and 80 ms platform `getMinBufferSize()` traps.
 */
class NativeAAudioOutput private constructor(
    private var handle: Long,
    val sampleRate: Int,
    val channels: Int,
    val perfMode: Int,
    val sharingMode: Int,
    val framesPerBurst: Int,
    var bufferFrames: Int,
    val capacityFrames: Int,
    val isMmap: Boolean,
    val prefillMs: Int,
) : AutoCloseable {

    data class Timestamp(
        val presentationFrame: Long,
        val nanoTime: Long,
        val headFrame: Long,
        val writtenFrames: Long,
        val hasHardwareTimestamp: Boolean,
    )

    private val tsBuf = LongArray(4)

    fun write(pcm: ByteArray, offset: Int = 0, length: Int = pcm.size): Int {
        val current = handle
        if (current == 0L) return -1
        return nativeWrite(current, pcm, offset, length)
    }

    fun ringFrames(): Long {
        val current = handle
        return if (current == 0L) 0L else nativeRingFrames(current)
    }

    fun timestamp(): Timestamp? {
        val current = handle
        if (current == 0L) return null
        val ok = nativeTimestamp(current, tsBuf)
        return Timestamp(
            presentationFrame = tsBuf[0],
            nanoTime = tsBuf[1],
            headFrame = tsBuf[2],
            writtenFrames = tsBuf[3],
            hasHardwareTimestamp = ok,
        )
    }

    fun underrunCount(): Int {
        val current = handle
        return if (current == 0L) 0 else nativeUnderruns(current)
    }

    fun isDisconnected(): Boolean {
        val current = handle
        return current == 0L || nativeIsDisconnected(current)
    }

    fun tuneBufferFrames(targetFrames: Int): Int {
        val current = handle
        if (current == 0L) return bufferFrames
        val applied = nativeTuneBuffer(current, targetFrames)
        if (applied > 0) {
            bufferFrames = applied
        }
        return bufferFrames
    }

    override fun close() {
        val current = handle
        handle = 0L
        if (current != 0L) {
            nativeClose(current)
        }
    }

    companion object {
        private const val TAG = "Oyna"

        private val loaded: Boolean = runCatching {
            System.loadLibrary("oyna_transport")
            true
        }.onFailure { error ->
            Log.w(TAG, "liboyna_transport unavailable for AAudio", error)
        }.getOrDefault(false)

        fun open(sampleRate: Int, channels: Int, prefillMs: Int = 18): NativeAAudioOutput? {
            if (!loaded) return null
            val cleanPrefill = prefillMs.coerceIn(4, 40)
            val handle = runCatching { nativeOpen(sampleRate, channels, cleanPrefill) }.getOrDefault(0L)
            if (handle == 0L) return null
            val info = IntArray(6)
            nativeInfo(handle, info)
            return NativeAAudioOutput(
                handle = handle,
                sampleRate = sampleRate,
                channels = channels,
                perfMode = info[0],
                sharingMode = info[1],
                framesPerBurst = info[2].coerceAtLeast(1),
                bufferFrames = info[3].coerceAtLeast(1),
                capacityFrames = info[4].coerceAtLeast(1),
                isMmap = info[5] != 0,
                prefillMs = cleanPrefill,
            )
        }

        @JvmStatic private external fun nativeOpen(
            sampleRate: Int,
            channels: Int,
            prefillMs: Int,
        ): Long
        @JvmStatic private external fun nativeInfo(handle: Long, outInts: IntArray)
        @JvmStatic private external fun nativeWrite(
            handle: Long,
            pcm: ByteArray,
            offset: Int,
            length: Int,
        ): Int
        @JvmStatic private external fun nativeRingFrames(handle: Long): Long
        @JvmStatic private external fun nativeTimestamp(handle: Long, outLongs: LongArray): Boolean
        @JvmStatic private external fun nativeUnderruns(handle: Long): Int
        @JvmStatic private external fun nativeTuneBuffer(handle: Long, targetFrames: Int): Int
        @JvmStatic private external fun nativeIsDisconnected(handle: Long): Boolean
        @JvmStatic private external fun nativeClose(handle: Long)
    }
}
