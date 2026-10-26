package dev.orchardpane.mobile

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.os.Bundle
import android.text.InputType
import android.view.Gravity
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.math.roundToInt

/**
 * Launcher screen: collects the host address, port and pairing code, remembers
 * the host and port, then hands off to [MainActivity] through the same intent
 * extras the adb diagnostics use. The pairing code is deliberately not stored.
 */
class ConnectActivity : Activity() {
    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val prefs = getSharedPreferences(PREFS, Context.MODE_PRIVATE)

        fun label(text: String) = TextView(this).apply {
            this.text = text
            setTextColor(0xFF9CA3AF.toInt())
            textSize = 12f
            setPadding(0, 16.dp, 0, 4.dp)
        }

        fun field(hint: String, value: String, type: Int) = EditText(this).apply {
            setHint(hint)
            setText(value)
            inputType = type
            setSingleLine()
            setTextColor(Color.WHITE)
            setHintTextColor(0xFF6B7280.toInt())
        }

        val hostField = field(
            "192.168.1.5 or hostname",
            prefs.getString(KEY_HOST, "") ?: "",
            InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI,
        )
        val portField = field(
            DEFAULT_PORT.toString(),
            prefs.getInt(KEY_PORT, DEFAULT_PORT).toString(),
            InputType.TYPE_CLASS_NUMBER,
        )
        val pairingField = field(
            "optional",
            "",
            InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD,
        )
        val errorView = TextView(this).apply {
            setTextColor(0xFFFCA5A5.toInt())
            textSize = 13f
            setPadding(0, 12.dp, 0, 0)
        }

        val connect = Button(this).apply {
            text = "Connect"
            setOnClickListener {
                val host = hostField.text.toString().trim()
                val port = portField.text.toString().trim().toIntOrNull()
                when {
                    host.isEmpty() -> errorView.text = "Enter the host's address."
                    port == null || port !in 1..65535 -> errorView.text = "Port must be 1-65535."
                    else -> {
                        prefs.edit().putString(KEY_HOST, host).putInt(KEY_PORT, port).apply()
                        val launch = Intent(this@ConnectActivity, MainActivity::class.java)
                            .putExtra("host", host)
                            .putExtra("port", port)
                        pairingField.text.toString().trim().takeIf { it.isNotEmpty() }
                            ?.let { launch.putExtra("pairing", it) }
                        startActivity(launch)
                    }
                }
            }
        }

        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(24.dp, 48.dp, 24.dp, 24.dp)
            addView(TextView(this@ConnectActivity).apply {
                text = "Orchard Mobile"
                setTextColor(Color.WHITE)
                textSize = 22f
            })
            addView(TextView(this@ConnectActivity).apply {
                text = "Connect to a macOS or Windows OrchardPane host on your network."
                setTextColor(0xFF9CA3AF.toInt())
                textSize = 13f
                setPadding(0, 8.dp, 0, 8.dp)
            })
            addView(label("Host"))
            addView(hostField)
            addView(label("Port"))
            addView(portField)
            addView(label("Pairing code"))
            addView(pairingField)
            addView(errorView)
            addView(
                Button(this@ConnectActivity).apply {
                    text = "Share this screen (prototype)"
                    setOnClickListener { startActivity(Intent(this@ConnectActivity, HostActivity::class.java)) }
                },
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { topMargin = 12.dp },
            )
            addView(
                connect,
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { topMargin = 20.dp },
            )
        }
        // Phones are often in landscape here; scroll so Connect stays reachable.
        setContentView(
            ScrollView(this).apply {
                isFillViewport = true
                setBackgroundColor(0xFF111827.toInt())
                addView(column)
            },
        )
    }

    private companion object {
        const val PREFS = "orchard_connect"
        const val KEY_HOST = "host"
        const val KEY_PORT = "port"
        const val DEFAULT_PORT = 5901
    }
}
