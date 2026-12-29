package oyna.abugeek.mobile

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.media.session.MediaSession
import android.media.session.PlaybackState
import android.os.Handler
import android.os.Looper
import android.widget.Toast
import java.io.DataInputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import kotlin.concurrent.thread

/** A user-started player. The screen viewer and its input handlers never start. */
class ListenService : Service() {
    companion object {
        val source = androidx.compose.runtime.mutableStateOf<String?>(null)
    }

    private var active: Socket? = null
    private val main = Handler(Looper.getMainLooper())
    private lateinit var media: MediaSession
    private lateinit var focus: AudioFocusRequest

    override fun onBind(intent: Intent?) = null

    override fun onCreate() {
        super.onCreate()
        getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel("listen", getString(R.string.listen_here), NotificationManager.IMPORTANCE_LOW),
        )
        focus = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).build())
            .setOnAudioFocusChangeListener({ if (it < 0) stopSelf() }, main).build()
        media = MediaSession(this, "Oyna").apply {
            setCallback(object : MediaSession.Callback() {
                override fun onStop() = stopSelf()
                override fun onPause() = stopSelf()
            })
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val key = intent?.getByteArrayExtra("key")
        val host = intent?.getStringExtra("host")
        if (key == null || host == null) {
            stopSelf()
            return START_NOT_STICKY
        }
        val port = intent.getIntExtra("port", 5901)
        val stop = PendingIntent.getService(this, 0, Intent(this, ListenService::class.java), PendingIntent.FLAG_IMMUTABLE)
        val notification = Notification.Builder(this, "listen")
            .setContentTitle(intent.getStringExtra("name"))
            .setContentText(getString(R.string.listening))
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setOngoing(true)
            .addAction(Notification.Action.Builder(null, getString(R.string.stop_listening), stop).build())
            .setStyle(Notification.MediaStyle().setMediaSession(media.sessionToken).setShowActionsInCompactView(0))
            .build()
        startForeground(5191, notification)
        if (getSystemService(AudioManager::class.java).requestAudioFocus(focus) != AudioManager.AUDIOFOCUS_REQUEST_GRANTED) {
            stopSelf()
            return START_NOT_STICKY
        }
        media.setPlaybackState(PlaybackState.Builder().setActions(PlaybackState.ACTION_STOP)
            .setState(PlaybackState.STATE_PLAYING, PlaybackState.PLAYBACK_POSITION_UNKNOWN, 1f).build())
        media.isActive = true
        source.value = intent.getStringExtra("name")
        active?.close()
        val socket = Socket()
        active = socket
        thread(name = "oyna-listen") {
            try {
                socket.use { receive(it, host, port, key) }
            } catch (_: Exception) {
                main.post {
                    if (active === socket) {
                        Toast.makeText(this, R.string.listen_error, Toast.LENGTH_LONG).show()
                        stopSelf(startId)
                    }
                }
            }
        }
        return START_NOT_STICKY
    }

    private fun receive(socket: Socket, host: String, port: Int, key: ByteArray) {
        socket.connect(InetSocketAddress(host, port), 8000)
        socket.soTimeout = 15000
        val core = DeviceCore.get(this)
        fun stillPersonal() = core.trustedDevices().any {
            it.kind == uniffi.oyna_core_ffi.DeviceKind.PERSONAL && it.publicKey.contentEquals(key)
        }
        require(stillPersonal())
        CoreTls.connect(core, socket, false).use { tls ->
            require(key.contentEquals(tls.peerPublicKey()))
            val input = DataInputStream(TlsInput(socket, tls))
            TlsOutput(socket, tls).write(ListenWire.request())
            require(ListenWire.read(input, 51).contentEquals(byteArrayOf(1)))
            val player = AudioPlayer(PlaybackClock())
            val decoder = OpusAudioDecoder(player::submit)
            try {
                player.start()
                var nextCheck = 0L
                while (!socket.isClosed) {
                    if (android.os.SystemClock.elapsedRealtime() >= nextCheck) {
                        require(stillPersonal())
                        nextCheck = android.os.SystemClock.elapsedRealtime() + 1000
                    }
                    val audio = requireNotNull(OpusWire.parseTcp(ListenWire.read(input, 13)))
                    require(audio.channels == 2 && audio.frameUs == 20000L)
                    audio.frames.forEachIndexed { index, data ->
                        decoder.submit(OpusAudioDecoder.Input(audio.ptsUs + index * audio.frameUs,
                            audio.sampleRate, audio.channels, data, 0))
                    }
                }
            } finally {
                decoder.close()
                player.stop()
            }
        }
    }

    override fun onDestroy() {
        active?.close()
        active = null
        source.value = null
        media.release()
        getSystemService(AudioManager::class.java).abandonAudioFocusRequest(focus)
        super.onDestroy()
    }
}

internal object ListenWire {
    private const val MAGIC = 0x4f594e31
    fun request(): ByteArray = ByteBuffer.allocate(17).putInt(MAGIC).putInt(51 shl 24)
        .putInt(0).putInt(1).put(1).array()

    fun read(input: DataInputStream, kind: Int): ByteArray {
        require(input.readInt() == MAGIC && input.readInt() == (kind shl 24))
        input.readInt()
        val size = input.readInt()
        require(size in 1..8192)
        return ByteArray(size).also { input.readFully(it) }
    }

    fun audio(opus: ByteArray, pts: Long): ByteArray {
        require(opus.size in 1..OpusWire.MAX_PACKET_BYTES)
        return ByteBuffer.allocate(18 + opus.size).putLong(pts).putInt(48000)
            .put(2).put(2).putShort(960).putShort(opus.size.toShort()).put(opus).array()
    }
}
