package dev.orchardpane.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.SystemClock
import android.util.Log
import android.view.WindowManager
import java.io.InputStream
import java.io.OutputStream
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

/**
 * Spike: share this phone's screen as an OrchardStream (OPV1 over TCP) H.264
 * host so the desktop viewer can watch it. View-only: input is ignored.
 *
 * MediaProjection allows one VirtualDisplay per token, so capture and encode
 * run for the life of the service and a connecting viewer just attaches to the
 * running encoder (and gets a fresh keyframe).
 */
class ScreenHostService : Service() {
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var encoder: MediaCodec? = null
    private var server: ServerSocket? = null
    private val running = AtomicBoolean(false)

    private var width = 0
    private var height = 0
    private var codecConfig: ByteArray? = null
    private val clientLock = Any()
    private var client: ClientSession? = null

    /**
     * The newest keyframe and every frame after it. An idle screen produces no
     * new frames, so a viewer that attaches later would otherwise wait for a
     * keyframe that never comes. Guarded by [clientLock].
     */
    private val gop = ArrayList<Pair<ByteArray, Long>>()

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopSelf()
            return START_NOT_STICKY
        }
        if (running.get()) return START_NOT_STICKY
        val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, 0) ?: 0
        val data = intent?.getParcelableExtra<Intent>(EXTRA_RESULT_DATA)
        if (data == null) {
            stopSelf()
            return START_NOT_STICKY
        }
        startInForeground()
        try {
            start(resultCode, data)
        } catch (error: Exception) {
            Log.e(TAG, "could not start screen host", error)
            stopSelf()
        }
        return START_NOT_STICKY
    }

    private fun startInForeground() {
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(
            NotificationChannel(CHANNEL, "Screen sharing", NotificationManager.IMPORTANCE_LOW),
        )
        val notification = Notification.Builder(this, CHANNEL)
            .setContentTitle("OrchardPane is sharing this screen")
            .setContentText("Viewers on your network can watch. Stop sharing to end.")
            .setSmallIcon(android.R.drawable.ic_menu_share)
            .setOngoing(true)
            .build()
        // Android 14+ requires the mediaProjection type before the projection is created.
        startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
    }

    private fun start(resultCode: Int, data: Intent) {
        val manager = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        val projection = manager.getMediaProjection(resultCode, data)
            ?: throw IllegalStateException("screen capture was not granted")
        this.projection = projection
        projection.registerCallback(object : MediaProjection.Callback() {
            override fun onStop() {
                Log.i(TAG, "projection stopped by the system or user")
                stopSelf()
            }
        }, null)

        val bounds = getSystemService(WindowManager::class.java).maximumWindowMetrics.bounds
        val longSide = maxOf(bounds.width(), bounds.height())
        val scale = minOf(1.0, MAX_LONG_SIDE.toDouble() / longSide)
        width = (bounds.width() * scale).toInt() and 1.inv()
        height = (bounds.height() * scale).toInt() and 1.inv()
        val densityDpi = resources.displayMetrics.densityDpi

        val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, width, height).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, BITRATE)
            setInteger(MediaFormat.KEY_FRAME_RATE, FPS)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
            // A still screen produces no frames; repeat the last one so a viewer
            // that attaches to an idle phone still gets a picture.
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000L)
            setInteger(MediaFormat.KEY_PRIORITY, 0)
        }
        val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        val surface = codec.createInputSurface()
        codec.start()
        encoder = codec
        display = projection.createVirtualDisplay(
            "orchardpane-host", width, height, densityDpi,
            DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, surface, null, null,
        )
        running.set(true)
        Log.i(TAG, "capturing ${width}x$height @ $FPS fps, $BITRATE bps")

        thread(name = "orchard-encode-drain") { drainEncoder(codec) }
        val socket = ServerSocket(PORT)
        server = socket
        thread(name = "orchard-accept") { acceptLoop(socket) }
        Log.i(TAG, "listening on port $PORT")
    }

    private fun acceptLoop(socket: ServerSocket) {
        while (running.get()) {
            val accepted = try {
                socket.accept()
            } catch (error: Exception) {
                if (running.get()) Log.w(TAG, "accept failed", error)
                return
            }
            thread(name = "orchard-client") { serve(accepted) }
        }
    }

    private fun serve(socket: Socket) {
        socket.tcpNoDelay = true
        val peer = socket.remoteSocketAddress
        Log.i(TAG, "client connected: $peer")
        val session = ClientSession(socket)
        try {
            val input = socket.getInputStream()
            val (kind, _) = readPacket(input)
            if (kind != TYPE_HELLO) {
                Log.w(TAG, "expected hello, got $kind")
                socket.close()
                return
            }
            synchronized(clientLock) {
                val existing = client
                if (existing != null && !existing.socket.isClosed) {
                    session.send(packet(TYPE_ACK, helloAck(STATUS_BUSY)))
                    socket.close()
                    Log.w(TAG, "rejected $peer: a viewer is already connected")
                    return
                }
                client = session
                session.send(packet(TYPE_ACK, helloAck(STATUS_OK)))
                // Start the viewer from the newest keyframe; live frames follow in order.
                for ((frame, ptsUs) in gop) sendVideo(session, frame, ptsUs, frame === gop.first().first)
                session.ready = true
            }
            requestKeyframe()
            while (true) {
                val (type, payload) = readPacket(input)
                when (type) {
                    TYPE_PING -> {
                        // Echo the client's timestamp with our receive/send times.
                        val reply = ByteBuffer.allocate(24)
                        reply.put(payload, 0, minOf(8, payload.size)).position(8)
                        reply.putLong(SystemClock.elapsedRealtimeNanos() / 1000)
                        reply.putLong(SystemClock.elapsedRealtimeNanos() / 1000)
                        session.send(packet(TYPE_PONG, reply.array()))
                    }
                    TYPE_CONTROL -> if (payload.isNotEmpty() && payload[0] == CONTROL_KEYFRAME.toByte()) requestKeyframe()
                    else -> Unit // input, clipboard, audio requests: not supported in the spike
                }
            }
        } catch (error: Exception) {
            Log.i(TAG, "client $peer ended: ${error.message}")
        } finally {
            synchronized(clientLock) { if (client === session) client = null }
            runCatching { socket.close() }
        }
    }

    private fun drainEncoder(codec: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        val startUs = SystemClock.elapsedRealtimeNanos() / 1000
        var outputs = 0
        var keyframes = 0
        var lastLog = SystemClock.elapsedRealtime()
        while (running.get()) {
            if (SystemClock.elapsedRealtime() - lastLog >= 2_000) {
                Log.i(TAG, "encoder output: $outputs frames, $keyframes keyframes, viewer=${client != null}")
                lastLog = SystemClock.elapsedRealtime()
            }
            val index = try {
                codec.dequeueOutputBuffer(info, 100_000)
            } catch (error: Exception) {
                if (running.get()) Log.w(TAG, "encoder stopped", error)
                return
            }
            if (index < 0) continue
            val buffer = codec.getOutputBuffer(index)
            if (buffer != null && info.size > 0) {
                buffer.position(info.offset)
                buffer.limit(info.offset + info.size)
                val bytes = ByteArray(info.size)
                buffer.get(bytes)
                if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                    codecConfig = bytes
                    Log.i(TAG, "codec config ${bytes.size} bytes")
                } else {
                    val keyframe = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
                    outputs++
                    if (keyframe) keyframes++
                    val ptsUs = (SystemClock.elapsedRealtimeNanos() / 1000 - startUs).coerceAtLeast(0)
                    deliver(bytes, keyframe, ptsUs)
                }
            }
            codec.releaseOutputBuffer(index, false)
        }
    }

    private fun deliver(frame: ByteArray, keyframe: Boolean, ptsUs: Long) {
        synchronized(clientLock) {
            val withConfig = if (keyframe && !startsWithParameterSets(frame)) (codecConfig ?: ByteArray(0)) + frame else frame
            if (keyframe) gop.clear()
            // A frame that arrives before any keyframe cannot start a decoder.
            if (gop.isEmpty() && !keyframe) return
            if (gop.size < MAX_GOP_FRAMES) gop.add(withConfig to ptsUs)
            val session = client ?: return
            if (!session.ready) return
            sendVideo(session, withConfig, ptsUs, keyframe)
        }
    }

    private fun sendVideo(session: ClientSession, data: ByteArray, ptsUs: Long, keyframe: Boolean) {
        val payload = ByteBuffer.allocate(12 + data.size)
        payload.putLong(ptsUs)
        payload.put(if (keyframe) 1 else 0)
        payload.put(byteArrayOf(0, 0, 0))
        payload.put(data)
        try {
            session.send(packet(TYPE_VIDEO, payload.array()))
        } catch (error: Exception) {
            Log.i(TAG, "dropping viewer: ${error.message}")
            runCatching { session.socket.close() }
        }
    }

    private fun requestKeyframe() {
        encoder?.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) })
    }

    private fun helloAck(status: Int): ByteArray {
        val ack = ByteBuffer.allocate(25)
        ack.put(status.toByte())
        ack.put(1) // H.264
        ack.putShort(width.toShort()).putShort(height.toShort()).putShort(FPS.toShort())
        ack.putInt(0) // display id
        ack.putFloat(width.toFloat()).putFloat(height.toFloat())
        ack.put(0) // TCP video
        ack.put(0) // pointer coordinates are video pixels
        ack.putShort(0) // no UDP source port
        ack.put(0) // no UDP uplink
        return ack.array()
    }

    override fun onDestroy() {
        running.set(false)
        runCatching { server?.close() }
        synchronized(clientLock) { client?.let { runCatching { it.socket.close() } } }
        runCatching { display?.release() }
        runCatching { encoder?.stop() }
        runCatching { encoder?.release() }
        runCatching { projection?.stop() }
        Log.i(TAG, "screen host stopped")
        super.onDestroy()
    }

    private class ClientSession(val socket: Socket) {
        @Volatile var ready = false
        private val out: OutputStream = socket.getOutputStream()
        private val writeLock = Any()

        fun send(bytes: ByteArray) = synchronized(writeLock) {
            out.write(bytes)
            out.flush()
        }
    }

    private fun startsWithParameterSets(frame: ByteArray): Boolean {
        // Annex-B start code (3 or 4 bytes) followed by an SPS NAL unit (type 7).
        val offset = if (frame.size > 4 && frame[2] == 1.toByte()) 3 else 4
        return frame.size > offset && (frame[offset].toInt() and 0x1F) == 7
    }

    private fun packet(type: Int, payload: ByteArray): ByteArray {
        val out = ByteBuffer.allocate(16 + payload.size)
        out.put(MAGIC).put(type.toByte()).put(0).putShort(0).putInt(0).putInt(payload.size).put(payload)
        return out.array()
    }

    private fun readPacket(input: InputStream): Pair<Int, ByteArray> {
        val header = readFully(input, 16)
        require(header.copyOfRange(0, 4).contentEquals(MAGIC)) { "bad magic" }
        val length = ByteBuffer.wrap(header, 12, 4).int
        require(length in 0..MAX_PAYLOAD) { "bad length $length" }
        return header[4].toInt() to readFully(input, length)
    }

    private fun readFully(input: InputStream, count: Int): ByteArray {
        val bytes = ByteArray(count)
        var offset = 0
        while (offset < count) {
            val read = input.read(bytes, offset, count - offset)
            if (read < 0) throw java.io.EOFException("connection closed")
            offset += read
        }
        return bytes
    }

    companion object {
        const val ACTION_STOP = "dev.orchardpane.mobile.STOP_HOST"
        const val EXTRA_RESULT_CODE = "resultCode"
        const val EXTRA_RESULT_DATA = "resultData"
        private const val TAG = "OrchardHost"
        private const val CHANNEL = "screen-host"
        private const val NOTIFICATION_ID = 41
        private const val PORT = 5901
        private const val FPS = 30
        private const val BITRATE = 8_000_000
        private const val MAX_LONG_SIDE = 1280
        private const val MAX_PAYLOAD = 1 shl 20
        private const val MAX_GOP_FRAMES = 150
        private val MAGIC = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'V'.code.toByte(), '1'.code.toByte())
        private const val TYPE_HELLO = 1
        private const val TYPE_ACK = 2
        private const val TYPE_VIDEO = 3
        private const val TYPE_CONTROL = 6
        private const val TYPE_PING = 7
        private const val TYPE_PONG = 8
        private const val CONTROL_KEYFRAME = 1
        private const val STATUS_OK = 0
        private const val STATUS_BUSY = 1
    }
}
