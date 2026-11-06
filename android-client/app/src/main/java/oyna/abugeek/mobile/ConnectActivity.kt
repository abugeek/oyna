package oyna.abugeek.mobile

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
import com.google.android.material.button.MaterialButton as Button
import com.google.android.material.textfield.TextInputEditText as EditText
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import kotlin.math.roundToInt

/**
 * Launcher screen: discovers active Oyna hosts over mDNS, collects the host address,
 * port and pairing code, remembers the host and port, then hands off to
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
        val prefs = getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        nsdManager = getSystemService(NsdManager::class.java)
        fun label(resource: Int, size: Float = 16f) = TextView(this).apply {
            text = getString(resource); ConsoleStyle.type(this, size >= 20f); setTextColor(ConsoleStyle.text(context))
            setPadding(0, 20.dp, 0, 8.dp)
        }
        fun field(hint: String, value: String, type: Int) = EditText(this).apply {
            id = View.generateViewId(); setHint(hint); setText(value); inputType = type; setSingleLine()
            minHeight = 48.dp; ConsoleStyle.type(this); typeface = android.graphics.Typeface.DEFAULT; setTextColor(ConsoleStyle.text(context))
            setHintTextColor(ConsoleStyle.muted(context)); contentDescription = hint
        }
        val hostField = field(getString(R.string.console_address_hint), prefs.getString(KEY_HOST, "") ?: "", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI)
        val portField = field(getString(R.string.console_port), prefs.getInt(KEY_PORT, DEFAULT_PORT).toString(), InputType.TYPE_CLASS_NUMBER)
        val pairingField = field(getString(R.string.console_pairing_hint), "", InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD)

        applyScanData(intent?.data, hostField, portField, pairingField)
        val oneOffBox = android.widget.CheckBox(this).apply {
            text = getString(R.string.console_one_off)
            setTextColor(ConsoleStyle.text(context))
            contentDescription = getString(R.string.console_one_off_hint)
        }
        val errorView = TextView(this).apply { setTextColor(getColor(android.R.color.holo_red_light)); textSize = 14f; accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE }
        val connect = Button(this).apply {
            text = getString(R.string.console_connect); ConsoleStyle.button(this, true)
            setOnClickListener {
                var host = hostField.text.toString().trim()
                var port = portField.text.toString().trim().toIntOrNull()
                var code = pairingField.text.toString().trim()
                if (host.startsWith("oyna://p#") || host.contains("/p#")) {
                    try {
                        val parsed = uniffi.oyna_core_ffi.parseScanPayload(host)
                        val primaryAddr = parsed.addresses.firstOrNull()
                        if (primaryAddr != null) {
                            val addrParts = primaryAddr.split(':')
                            host = addrParts[0]
                            if (addrParts.size > 1) {
                                port = addrParts[1].toIntOrNull() ?: DEFAULT_PORT
                            }
                            if (code.isEmpty()) {
                                code = hostField.text.toString().trim()
                            }
                        }
                    } catch (e: Exception) {
                        Log.w("ConnectActivity", "Could not parse scan QR payload: $e")
                    }
                } else if (host.startsWith("oyna://")) {
                    val invite = android.net.Uri.parse(host)
                    host = invite.host.orEmpty()
                    if (invite.port != -1) port = invite.port
                    invite.getQueryParameter("code")?.let { code = it }
                }
                when {
                    host.isEmpty() || host.any { it.isWhitespace() } -> errorView.text = getString(R.string.console_address_error)
                    port == null || port !in 1..65535 -> errorView.text = getString(R.string.console_port_error)
                    else -> {
                        prefs.edit().putString(KEY_HOST, host).putInt(KEY_PORT, port).apply()
                        val launch = Intent(this@ConnectActivity, MainActivity::class.java).putExtra("host", host).putExtra("port", port)
                        if (code.isNotEmpty()) launch.putExtra("pairing", code)
                        if (oneOffBox.isChecked) launch.putExtra("oneOff", true)
                        startActivity(launch)
                    }
                }
            }
        }
        val form = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(label(R.string.console_address)); addView(hostField)
            addView(label(R.string.console_pairing)); addView(pairingField)
            addView(oneOffBox, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 12.dp })
            val options = LinearLayout(this@ConnectActivity).apply { orientation = LinearLayout.VERTICAL; visibility = View.GONE; addView(label(R.string.console_port)); addView(portField) }
            addView(Button(this@ConnectActivity).apply {
                text = getString(R.string.console_options); ConsoleStyle.button(this)
                setOnClickListener { options.visibility = if (options.visibility == View.VISIBLE) View.GONE else View.VISIBLE }
            })
            addView(options); addView(errorView)
            addView(connect, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 16.dp })
            // Plan 14 D: the person can see and erase what is stored. Kept off
            // the main path and behind a confirmation plus a fresh unlock.
            addView(Button(this@ConnectActivity).apply {
                text = getString(R.string.forget_everything)
                ConsoleStyle.button(this)
                setBackgroundColor(0x00000000)
                setTextColor(ConsoleStyle.muted(context))
                setOnClickListener { confirmForgetEverything() }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        }
        val deviceColumn = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL; setPadding(0, 0, 0, 24.dp)
            addView(label(R.string.console_devices, 20f))
            val devices = LinearLayout(this@ConnectActivity).apply {
                orientation = LinearLayout.VERTICAL; discoveredContainer = this
            }
            searchingNotice = TextView(this@ConnectActivity).apply {
                text = getString(R.string.console_discovering); textSize = 14f
                setTextColor(ConsoleStyle.muted(context)); setPadding(0, 12.dp, 0, 12.dp)
            }
            devices.addView(searchingNotice)
            addView(devices)
            addView(label(R.string.console_this_device, 20f))
            addView(TextView(this@ConnectActivity).apply {
                text = getString(R.string.console_share_hint); textSize = 16f; setTextColor(ConsoleStyle.muted(context)); setPadding(0,8.dp,0,12.dp)
            })
            addView(Button(this@ConnectActivity).apply {
                text = getString(R.string.console_share); ConsoleStyle.button(this)
                setOnClickListener { startActivity(Intent(this@ConnectActivity, HostActivity::class.java)) }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(Button(this@ConnectActivity).apply {
                text = getString(R.string.room_panel_open); ConsoleStyle.button(this)
                setOnClickListener { startActivity(Intent(this@ConnectActivity, RoomPanelActivity::class.java)) }
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { topMargin = 8.dp })
        }
        val expanded = resources.configuration.screenWidthDp >= 840
        val workspaces = LinearLayout(this).apply {
            orientation = if (expanded) LinearLayout.HORIZONTAL else LinearLayout.VERTICAL
            addView(form, LinearLayout.LayoutParams(if (expanded) 0 else ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, if (expanded) 1f else 0f))
            addView(deviceColumn, LinearLayout.LayoutParams(if (expanded) 0 else ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, if (expanded) 1f else 0f).apply { if (expanded) marginStart = 32.dp })
        }
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL; setPadding(24.dp,24.dp,24.dp,32.dp)
            addView(LinearLayout(this@ConnectActivity).apply {
                gravity = Gravity.CENTER_VERTICAL
                addView(ImageView(this@ConnectActivity).apply { setImageResource(R.drawable.ic_console_mark); importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO }, LinearLayout.LayoutParams(32.dp,32.dp))
                addView(TextView(this@ConnectActivity).apply { text = "Oyna"; textSize = 22f; setTextColor(ConsoleStyle.text(context)); setPadding(12.dp,0,0,0) })
            })
            addView(label(R.string.console_title, 28f))
            addView(TextView(this@ConnectActivity).apply { text = getString(R.string.console_subtitle); textSize = 16f; setTextColor(ConsoleStyle.muted(context)) })
            addView(workspaces)
        }
        val scroll = ScrollView(this).apply { isFillViewport = true; setBackgroundColor(ConsoleStyle.canvas(context)); addView(column) }
        setContentView(scroll); ConsoleStyle.insets(this, scroll)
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
                manager.resolveService(service, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                        Log.w(TAG, "Resolve failed for ${serviceInfo.serviceName}: $errorCode")
                    }

                    override fun onServiceResolved(serviceInfo: NsdServiceInfo) {
                        val hostAddress = serviceInfo.host?.hostAddress ?: return
                        val port = serviceInfo.port
                        val name = serviceInfo.serviceName ?: "Oyna"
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
                runOnUiThread { searchingNotice?.text = getString(R.string.console_discovery_error) }
            }

            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
                Log.w(TAG, "Stop discovery failed: $errorCode")
            }
        }

        discoveryListener = listener
        try {
            manager.discoverServices("_oyna._tcp.", NsdManager.PROTOCOL_DNS_SD, listener)
        } catch (e: Exception) {
            Log.w(TAG, "Failed to initiate mDNS discovery", e)
            searchingNotice?.text = getString(R.string.console_discovery_error)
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
            text = "${discovered.name}\n${discovered.host}:${discovered.port}"
            ConsoleStyle.button(this)
            gravity = Gravity.START or Gravity.CENTER_VERTICAL
            setPadding(16.dp, 12.dp, 16.dp, 12.dp)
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

    private fun confirmForgetEverything() {
        android.app.AlertDialog.Builder(this)
            .setTitle(R.string.forget_everything)
            .setMessage(R.string.forget_everything_confirm)
            .setNegativeButton(android.R.string.cancel, null)
            .setPositiveButton(android.R.string.ok) { _, _ -> forgetEverything() }
            .show()
    }

    /**
     * Runs the wipe off the UI thread: the presence prompt blocks its caller
     * while it waits for a finger, and blocking the UI thread there would be an
     * ANR underneath the system dialog.
     */
    private fun forgetEverything() {
        Thread({
            val erased = runCatching { DeviceCore.forgetEverything(this) }
                .onFailure { Log.w(TAG, "forget everything failed", it) }
                .getOrDefault(false)
            runOnUiThread {
                android.widget.Toast.makeText(
                    this,
                    if (erased) R.string.forget_everything_done else R.string.forget_everything_cancelled,
                    android.widget.Toast.LENGTH_LONG,
                ).show()
                if (erased) recreate()
            }
        }, "oyna-forget").start()
    }

    private fun applyScanData(
        data: android.net.Uri?,
        hostField: EditText,
        portField: EditText,
        pairingField: EditText,
    ) {
        if (data == null) return
        val raw = data.toString()
        if (raw.startsWith("oyna://p#") || raw.contains("/p#")) {
            try {
                val parsed = uniffi.oyna_core_ffi.parseScanPayload(raw)
                val primaryAddr = parsed.addresses.firstOrNull()
                if (primaryAddr != null) {
                    val parts = primaryAddr.split(':')
                    hostField.setText(parts[0])
                    if (parts.size > 1) {
                        portField.setText(parts[1])
                    }
                }
                pairingField.setText(raw)
            } catch (e: Exception) {
                Log.w(TAG, "Could not parse QR scan URL from intent: $e")
            }
        } else if (raw.startsWith("oyna://")) {
            val host = data.host.orEmpty()
            if (host.isNotEmpty()) hostField.setText(host)
            if (data.port != -1) portField.setText(data.port.toString())
            data.getQueryParameter("code")?.let { pairingField.setText(it) }
        }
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
        const val TAG = "OynaConnect"
        const val PREFS = "oyna_connect"
        const val KEY_HOST = "host"
        const val KEY_PORT = "port"
        const val DEFAULT_PORT = 5901
    }
}
