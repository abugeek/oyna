package dev.orchardpane.mobile

import android.media.MediaCodec
import android.media.MediaFormat
import android.util.Log
import android.view.Surface
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.channels.ReceiveChannel
import java.io.IOException
import java.nio.ByteBuffer

/** H.264 Annex-B -> MediaCodec -> Surface decoder. */
class VideoDecoder(
    private val clock: PlaybackClock,
) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
    private var job: Job? = null

    @Volatile
    private var codec: MediaCodec? = null

    private var decoded = 0L

    fun start(
        surface: Surface,
        width: Int,
        height: Int,
        fps: Int,
        codecName: String,
        frames: ReceiveChannel<StreamClient.Frame>,
    ) {
        stop()
        job = scope.launch {
            var configured = false
            while (isActive) {
                val frame = frames.receiveCatching().getOrNull() ?: break
                if (!configured) {
                    if (!frame.keyframe) {
                        continue
                    }
                    if (!configure(surface, width, height, fps, codecName, frame.data)) {
                        continue
                    }
                    configured = true
                }
                try {
                    feed(frame)
                    drain()
                } catch (error: Exception) {
                    Log.w(TAG, "decoder failure", error)
                    releaseCodec()
                    configured = false
                }
            }
        }
    }

    fun stop() {
        job?.cancel()
        job = null
        releaseCodec()
    }

    private fun configure(
        surface: Surface,
        width: Int,
        height: Int,
        fps: Int,
        codecName: String,
        keyframe: ByteArray,
    ): Boolean {
        val hevc = codecName.equals("HEVC", ignoreCase = true)
        val mime = if (hevc) MediaFormat.MIMETYPE_VIDEO_HEVC else MediaFormat.MIMETYPE_VIDEO_AVC
        return try {
            val format = MediaFormat.createVideoFormat(mime, width, height)
            if (hevc) {
                val vps = findParameterSet(keyframe, 32, true)
                val sps = findParameterSet(keyframe, 33, true)
                val pps = findParameterSet(keyframe, 34, true)
                if (vps == null || sps == null || pps == null) {
                    Log.w(TAG, "HEVC keyframe missing parameter sets")
                    return false
                }
                format.setByteBuffer("csd-0", ByteBuffer.wrap(concatenate(vps, sps, pps)))
            } else {
                val sps = findParameterSet(keyframe, 7, false) ?: return false
                val pps = findParameterSet(keyframe, 8, false) ?: return false
                format.setByteBuffer("csd-0", ByteBuffer.wrap(sps))
                format.setByteBuffer("csd-1", ByteBuffer.wrap(pps))
            }
            format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4 * 1024 * 1024)
            format.setInteger(MediaFormat.KEY_PRIORITY, 0)
            format.setInteger(MediaFormat.KEY_OPERATING_RATE, fps)
            val decoder = MediaCodec.createDecoderByType(mime)
            decoder.configure(format, surface, null, 0)
            decoder.start()
            codec = decoder
            decoded = 0
            Log.i(TAG, "decoder configured $codecName ${width}x$height@$fps")
            true
        } catch (error: IOException) {
            Log.e(TAG, "decoder configure failed", error)
            releaseCodec()
            false
        } catch (error: RuntimeException) {
            Log.e(TAG, "decoder configure failed", error)
            releaseCodec()
            false
        }
    }

    private fun concatenate(vararg arrays: ByteArray): ByteArray {
        val output = ByteArray(arrays.sumOf { it.size })
        var offset = 0
        for (array in arrays) {
            array.copyInto(output, offset)
            offset += array.size
        }
        return output
    }

    private fun feed(frame: StreamClient.Frame) {
        val decoder = codec ?: return
        val index = decoder.dequeueInputBuffer(10_000)
        if (index < 0) {
            return
        }
        val buffer = decoder.getInputBuffer(index) ?: return
        buffer.clear()
        if (buffer.capacity() < frame.data.size) {
            Log.w(TAG, "access unit too large: ${frame.data.size} > ${buffer.capacity()}")
            decoder.queueInputBuffer(index, 0, 0, frame.ptsUs, 0)
            return
        }
        buffer.put(frame.data)
        decoder.queueInputBuffer(index, 0, frame.data.size, frame.ptsUs, 0)
    }

    private fun drain() {
        val decoder = codec ?: return
        val info = MediaCodec.BufferInfo()
        while (true) {
            when (val index = decoder.dequeueOutputBuffer(info, 0)) {
                in 0..Int.MAX_VALUE -> {
                    val targetNs = clock.targetNanos(info.presentationTimeUs)
                    decoder.releaseOutputBuffer(index, maxOf(targetNs, System.nanoTime()))
                    decoded++
                    if (decoded % 300L == 0L) {
                        Log.i(TAG, "decoded=$decoded pts=${info.presentationTimeUs}")
                    }
                }
                MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                    val format = decoder.outputFormat
                    Log.i(
                        TAG,
                        "output format ${format.getInteger(MediaFormat.KEY_WIDTH)}x" +
                            format.getInteger(MediaFormat.KEY_HEIGHT),
                    )
                }
                else -> break
            }
        }
    }

    @Synchronized
    private fun releaseCodec() {
        val current = codec
        codec = null
        if (current != null) {
            runCatching { current.stop() }
            runCatching { current.release() }
        }
    }

    private fun findParameterSet(data: ByteArray, wantedType: Int, hevc: Boolean): ByteArray? {
        var index = 0
        while (index + 4 < data.size) {
            val headerOffset = when {
                data[index] == 0.toByte() && data[index + 1] == 0.toByte() && data[index + 2] == 1.toByte() -> {
                    val header = index + 3
                    index += 3
                    header
                }
                data[index] == 0.toByte() && data[index + 1] == 0.toByte() &&
                    data[index + 2] == 0.toByte() && data[index + 3] == 1.toByte() -> {
                    val header = index + 4
                    index += 4
                    header
                }
                else -> {
                    index++
                    continue
                }
            }
            if (headerOffset >= data.size) {
                break
            }
            val header = data[headerOffset].toInt() and 0xFF
            val nalType = if (hevc) (header and 0x7E) ushr 1 else header and 0x1F
            val next = findNextStart(data, headerOffset + 1)
            var end = if (next < 0) data.size else next
            while (end > headerOffset && data[end - 1] == 0.toByte()) {
                end--
            }
            if (nalType == wantedType && end > headerOffset) {
                val output = ByteArray(4 + (end - headerOffset))
                output[3] = 1
                data.copyInto(output, 4, headerOffset, end)
                return output
            }
            index = end
        }
        return null
    }

    private fun findNextStart(data: ByteArray, from: Int): Int {
        for (index in from until data.size - 3) {
            if (data[index] == 0.toByte() && data[index + 1] == 0.toByte()) {
                if (data[index + 2] == 1.toByte() ||
                    (data[index + 2] == 0.toByte() && data[index + 3] == 1.toByte())
                ) {
                    return index
                }
            }
        }
        return -1
    }

    companion object {
        private const val TAG = "OrchardMobile"
    }
}


