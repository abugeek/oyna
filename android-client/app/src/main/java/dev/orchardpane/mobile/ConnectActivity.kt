package dev.orchardpane.mobile

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Bundle
import android.text.InputType
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.math.roundToInt

/**
 * Launcher screen: discovers active OrchardPane hosts over mDNS, collects the host address,
 * port and 6-digit PIN or pairing code, remembers the host and port, then hands off to
 * [MainActivity].
 */
class ConnectActivity : Activity() {
    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    private var nsdManager: NsdManager? = null
    private var discoveryListener: NsdManager.DiscoveryListener? = null
    private val discoveredHosts = mutableMapOf<String, DiscoveredHost>()
    private var discoveredContainer: LinearLayout? = null
    private var searchingNotice: TextView? = null

    data class DiscoveredHost(val name: String, val host: String, val port: Int)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DebugStrictMode.install(this)
        val prefs = getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        nsdManager = getSystemService(NsdManager::class.java)

        fun label(text: String) = TextView(this).apply {
            this.text = text
            setTextColor(0xFF9CA3AF.toInt())
            textSize = 12f
            setPadding(0, 14.dp, 0, 4.dp)
        }

        fun field(hint: String, value: String, type: Int) = EditText(this).apply {
            setHint(hint)
            setText(value)
            inputType = type
            setSingleLine()
            setTextColor(Color.WHITE)
            setHintTextColor(0xFF6B7280.toInt())
            background = GradientDrawable().apply {
                setColor(0xFF1F2937.toInt())
                cornerRadius = 8.dp.toFloat()
                setStroke(1.dp, 0xFF374151.toInt())
            }
            setPadding(12.dp, 10.dp, 12.dp, 10.dp)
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
            "e.g. 482190 (optional)",
            "",
            InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD,
        )
        val errorView = TextView(this).apply {
            setTextColor(0xFFFCA5A5.toInt())
            textSize = 13f
            setPadding(0, 8.dp, 0, 0)
        }

        val connect = Button(this).apply {
            text = "Connect"
            setTextColor(Color.WHITE)
            textSize = 14f
            background = GradientDrawable().apply {
                setColor(0xFF2563EB.toInt())
                cornerRadius = 8.dp.toFloat()
            }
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

        val discoveredLayout = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            discoveredContainer = this
        }

        searchingNotice = TextView(this).apply {
            text = "📡 Searching Wi-Fi for OrchardPane hosts…"
            setTextColor(0xFF6B7280.toInt())
            textSize = 12f
            setPadding(0, 4.dp, 0, 8.dp)
            discoveredLayout.addView(this)
        }

        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(24.dp, 36.dp, 24.dp, 24.dp)
            addView(ImageView(this@ConnectActivity).apply {
                setImageResource(R.drawable.ic_launcher)
                layoutParams = LinearLayout.LayoutParams(64.dp, 64.dp).apply {
                    bottomMargin = 14.dp
                }
            })
            addView(TextView(this@ConnectActivity).apply {
                text = "OrchardPane"
                setTextColor(Color.WHITE)
                textSize = 24f
            })
            addView(TextView(this@ConnectActivity).apply {
                text = "ULTRA-STREAM DISPLAY ENGINE"
                setTextColor(0xFF10B981.toInt())
                textSize = 10f
                setPadding(0, 2.dp, 0, 6.dp)
            })
            addView(TextView(this@ConnectActivity).apply {
                text = "Connect to a Windows PC or Mac screen-sharing host on your network."
                setTextColor(0xFF9CA3AF.toInt())
                textSize = 13f
                setPadding(0, 4.dp, 0, 16.dp)
            })

            addView(label("Discovered Hosts (LAN)"))
            addView(discoveredLayout)

            addView(label("Host IP Address"))
            addView(hostField)
            addView(label("Port"))
            addView(portField)
            addView(label("6-Digit PIN or Pairing Code"))
            addView(pairingField)
            addView(errorView)

            addView(
                connect,
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    46.dp,
                ).apply { topMargin = 20.dp },
            )

            addView(
                Button(this@ConnectActivity).apply {
                    text = "Share this screen (prototype)"
                    setTextColor(0xFF9CA3AF.toInt())
                    background = null
                    setOnClickListener { startActivity(Intent(this@ConnectActivity, HostActivity::class.java)) }
                },
                LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { topMargin = 10.dp },
            )
        }

        setContentView(
            ScrollView(this).apply {
                isFillViewport = true
                setBackgroundColor(0xFF0F172A.toInt())
                addView(column)
            },
        )

        startDiscovery(hostField, portField, pairingField)
    }

    private fun startDiscovery(
        hostField: EditText,
        portField: EditText,
        pairingField: EditText,
    ) {
        val manager = nsdManager ?: return
        val listener = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(regType: String) {
                Log.d(TAG, "Service discovery started: $regType")
            }

            override fun onServiceFound(service: NsdServiceInfo) {
                Log.d(TAG, "Service found: ${service.serviceName}")
                @Suppress("DEPRECATION")
                manager.resolveService(service, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                        Log.w(TAG, "Resolve failed for ${serviceInfo.serviceName}: $errorCode")
                    }

                    override fun onServiceResolved(serviceInfo: NsdServiceInfo) {
                        @Suppress("DEPRECATION")
                        val hostAddress = serviceInfo.host?.hostAddress ?: return
                        val port = serviceInfo.port
                        val name = serviceInfo.serviceName ?: "OrchardPane Host"
                        val key = "$hostAddress:$port"
                        val discovered = DiscoveredHost(name, hostAddress, port)

                        runOnUiThread {
                            if (!discoveredHosts.containsKey(key)) {
                                discoveredHosts[key] = discovered
                                addDiscoveredHostView(discovered, hostField, portField, pairingField)
                            }
                        }
                    }
                })
            }

            override fun onServiceLost(service: NsdServiceInfo) {
                Log.d(TAG, "Service lost: ${service.serviceName}")
            }

            override fun onDiscoveryStopped(serviceType: String) {
                Log.d(TAG, "Discovery stopped: $serviceType")
            }

            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
                Log.w(TAG, "Start discovery failed: $errorCode")
            }

            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
                Log.w(TAG, "Stop discovery failed: $errorCode")
            }
        }

        discoveryListener = listener
        try {
            manager.discoverServices("_orchardpane._tcp.", NsdManager.PROTOCOL_DNS_SD, listener)
        } catch (e: Exception) {
            Log.w(TAG, "Failed to initiate mDNS discovery", e)
        }
    }

    private fun addDiscoveredHostView(
        discovered: DiscoveredHost,
        hostField: EditText,
        portField: EditText,
        pairingField: EditText,
    ) {
        searchingNotice?.visibility = View.GONE
        val container = discoveredContainer ?: return

        val itemButton = Button(this).apply {
            text = "⚡ ${discovered.name} (${discovered.host}:${discovered.port})"
            setTextColor(0xFF93C5FD.toInt())
            textSize = 12f
            isAllCaps = false
            background = GradientDrawable().apply {
                setColor(0xFF1E293B.toInt())
                cornerRadius = 6.dp.toFloat()
                setStroke(1.dp, 0xFF3B82F6.toInt())
            }
            setPadding(12.dp, 6.dp, 12.dp, 6.dp)
            setOnClickListener {
                hostField.setText(discovered.host)
                portField.setText(discovered.port.toString())
                pairingField.requestFocus()
            }
        }

        container.addView(
            itemButton,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = 6.dp },
        )
    }

    override fun onDestroy() {
        super.onDestroy()
        discoveryListener?.let {
            try {
                nsdManager?.stopServiceDiscovery(it)
            } catch (e: Exception) {
                Log.w(TAG, "Failed to stop discovery on destroy", e)
            }
        }
    }

    private companion object {
        const val TAG = "OrchardConnect"
        const val PREFS = "orchard_connect"
        const val KEY_HOST = "host"
        const val KEY_PORT = "port"
        const val DEFAULT_PORT = 5901
    }
}
