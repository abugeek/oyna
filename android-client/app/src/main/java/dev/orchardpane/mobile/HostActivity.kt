package dev.orchardpane.mobile

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.media.projection.MediaProjectionManager
import android.net.wifi.WifiManager
import android.os.Bundle
import android.view.Gravity
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView
import java.net.Inet4Address
import java.net.NetworkInterface
import kotlin.math.roundToInt

/**
 * Spike entry point for sharing this phone's screen. Asks for the system's
 * screen-capture consent, then hands the grant to [ScreenHostService].
 */
class HostActivity : Activity() {
    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    private lateinit var status: TextView

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        status = TextView(this).apply {
            setTextColor(0xFF9CA3AF.toInt())
            textSize = 14f
            setPadding(0, 12.dp, 0, 12.dp)
            text = "Viewers on the same Wi-Fi can watch this screen. This is a prototype: view-only, one viewer."
        }
        val start = Button(this).apply {
            text = "Start sharing"
            setOnClickListener { requestCapture() }
        }
        val stop = Button(this).apply {
            text = "Stop sharing"
            setOnClickListener {
                startService(Intent(this@HostActivity, ScreenHostService::class.java).setAction(ScreenHostService.ACTION_STOP))
                status.text = "Sharing stopped."
            }
        }
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(24.dp, 48.dp, 24.dp, 24.dp)
            addView(TextView(this@HostActivity).apply {
                text = "Share this screen"
                setTextColor(Color.WHITE)
                textSize = 22f
            })
            addView(status)
            addView(start)
            addView(stop)
        }
        setContentView(android.widget.ScrollView(this).apply {
            isFillViewport = true
            setBackgroundColor(0xFF111827.toInt())
            addView(column)
        })
        if (intent.getBooleanExtra("autostart", false)) requestCapture()
    }

    private fun requestCapture() {
        val manager = getSystemService(Context.MEDIA_PROJECTION_SERVICE) as MediaProjectionManager
        @Suppress("DEPRECATION")
        startActivityForResult(manager.createScreenCaptureIntent(), REQUEST_CAPTURE)
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != REQUEST_CAPTURE) return
        if (resultCode != RESULT_OK || data == null) {
            status.text = "Screen capture was not allowed."
            return
        }
        startForegroundService(
            Intent(this, ScreenHostService::class.java)
                .putExtra(ScreenHostService.EXTRA_RESULT_CODE, resultCode)
                .putExtra(ScreenHostService.EXTRA_RESULT_DATA, data),
        )
        status.text = "Sharing on ${localAddress() ?: "this device"}:5901"
    }

    private fun localAddress(): String? =
        NetworkInterface.getNetworkInterfaces().asSequence()
            .filter { it.isUp && !it.isLoopback }
            .flatMap { it.inetAddresses.asSequence() }
            .filterIsInstance<Inet4Address>()
            .map { it.hostAddress }
            .firstOrNull()

    private companion object {
        const val REQUEST_CAPTURE = 7
    }
}
