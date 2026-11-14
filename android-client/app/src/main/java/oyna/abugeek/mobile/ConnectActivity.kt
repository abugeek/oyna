package oyna.abugeek.mobile

import android.content.Intent
import android.content.res.ColorStateList
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.util.Log
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.Menu
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.GridLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.PopupMenu
import android.widget.ScrollView
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.widget.TextViewCompat
import androidx.lifecycle.lifecycleScope
import com.google.android.material.R as MaterialR
import com.google.android.material.button.MaterialButton
import com.google.android.material.card.MaterialCardView
import com.google.android.material.navigation.NavigationBarView
import com.google.android.material.bottomnavigation.BottomNavigationView
import com.google.android.material.navigationrail.NavigationRailView
import com.google.android.material.progressindicator.CircularProgressIndicator
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.TrustedDevice
import kotlin.math.roundToInt

/**
 * The home of the app (native-experience.md §4): Devices and This device, with
 * Settings as a sheet. The Session is [MainActivity]. Bottom bar on phones, a
 * rail on tablets.
 */
class ConnectActivity : ComponentActivity() {
    private val Int.dp: Int
        get() = (this * resources.displayMetrics.density).roundToInt()

    private lateinit var content: FrameLayout
    private lateinit var navigation: NavigationBarView
    private lateinit var discovery: NearbyDiscovery
    private lateinit var remembered: RememberedDevices
    private lateinit var thisDevice: ThisDevicePage
    private var nearby: List<NearbyHost> = emptyList()
    private var discoveryFailed = false
    private var trusted: List<TrustedDevice> = emptyList()
    /** Opened off the main thread by [loadTrusted]; null until then. */
    @Volatile private var core: Core? = null
    private var openingId: String? = null
    private var devicesPage: View? = null
    val permissionLauncher = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { result ->
        thisDevice.onPermissionsResult(result.values.all { it })
    }
    val captureLauncher = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        thisDevice.onCaptureResult(result.resultCode, result.data)
    }

    /** One card on the Devices page. */
    private data class Card(
        val id: String,
        val name: String,
        val nearby: NearbyHost?,
        val remembered: RememberedDevices.Entry?,
        val known: Boolean,
    ) {
        val host get() = nearby?.host ?: remembered?.host
        val port get() = nearby?.port ?: remembered?.port ?: RememberedDevices.DEFAULT_PORT
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)
        remembered = RememberedDevices(this)
        thisDevice = ThisDevicePage(this) { trusted = it; renderDevices() }
        discovery = NearbyDiscovery(this) { hosts, failed ->
            nearby = hosts
            discoveryFailed = failed
            renderDevices()
        }

        content = FrameLayout(this)
        val wide = resources.configuration.smallestScreenWidthDp >= 600
        navigation = (if (wide) NavigationRailView(this) else BottomNavigationView(this)).apply {
            setBackgroundColor(ConsoleStyle.surface(context))
            itemActiveIndicatorColor = ColorStateList.valueOf(ConsoleStyle.accent(context) and 0x33FFFFFF)
            menu.add(Menu.NONE, R.id.place_devices, 0, R.string.place_devices).setIcon(R.drawable.ic_place_devices)
            menu.add(Menu.NONE, R.id.place_this_device, 1, thisDeviceTitle()).setIcon(R.drawable.ic_place_this_device)
            setOnItemSelectedListener { item -> render(item.itemId); true }
        }
        val shell = LinearLayout(this).apply {
            orientation = if (wide) LinearLayout.HORIZONTAL else LinearLayout.VERTICAL
            setBackgroundColor(ConsoleStyle.canvas(context))
            if (wide) {
                addView(navigation, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.MATCH_PARENT))
                addView(content, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.MATCH_PARENT, 1f))
            } else {
                addView(content, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
                addView(navigation, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            }
        }
        setContentView(shell)
        ConsoleStyle.insets(this, shell)
        // The shell already pads for the system bars; the bar must not add them again.
        androidx.core.view.ViewCompat.setOnApplyWindowInsetsListener(navigation) { _, _ -> androidx.core.view.WindowInsetsCompat.CONSUMED }
        val start = savedInstanceState?.getInt(KEY_PLACE) ?: R.id.place_devices
        navigation.selectedItemId = start
        render(start)
        if (savedInstanceState == null) openFromLink(intent?.data)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        openFromLink(intent.data)
    }

    /**
     * An `oyna://` link (a scanned QR code or an invite) opens the session
     * directly: the link carries the address and the one-time pairing secret.
     */
    private fun openFromLink(data: android.net.Uri?) {
        if (data == null || data.scheme != "oyna") return
        val raw = data.toString()
        var host = ""
        var port = RememberedDevices.DEFAULT_PORT
        var pairing: String? = null
        if (raw.startsWith("oyna://p#") || raw.contains("/p#")) {
            try {
                val address = uniffi.oyna_core_ffi.parseScanPayload(raw).addresses.firstOrNull() ?: return
                val parts = address.split(':')
                host = parts[0]
                if (parts.size > 1) port = parts[1].toIntOrNull() ?: RememberedDevices.DEFAULT_PORT
                pairing = raw
            } catch (e: Exception) {
                Log.w(TAG, "Could not parse the scanned link: $e")
                return
            }
        } else {
            host = data.host.orEmpty()
            if (data.port != -1) port = data.port
            pairing = data.getQueryParameter("code")
        }
        if (host.isEmpty() || port !in 1..65535) return
        val launch = Intent(this, MainActivity::class.java)
            .putExtra("host", host)
            .putExtra("port", port)
            .putExtra("add", pairing == null)
        if (pairing != null) launch.putExtra("pairing", pairing)
        startActivity(launch)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt(KEY_PLACE, navigation.selectedItemId)
    }

    override fun onStart() {
        super.onStart()
        discovery.start()
    }

    override fun onResume() {
        super.onResume()
        DeviceCore.attach(this)
        openingId = null
        thisDevice.reload()
        renderDevices()
    }

    override fun onStop() {
        discovery.stop()
        super.onStop()
    }

    override fun onDestroy() {
        thisDevice.dispose()
        super.onDestroy()
    }

    fun thisDeviceTitle(): String = getString(
        if (resources.configuration.smallestScreenWidthDp >= 600) R.string.place_this_tablet else R.string.place_this_phone,
    )

    /** Switches between the two places. Settings is a sheet over either. */
    fun show(place: Int) {
        if (navigation.selectedItemId != place) navigation.selectedItemId = place else render(place)
    }

    private fun render(place: Int) {
        content.removeAllViews()
        devicesPage = null
        when (place) {
            R.id.place_this_device -> content.addView(thisDevice.view(), matchParent())
            else -> {
                val page = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
                devicesPage = page
                content.addView(page, matchParent())
                renderDevices()
            }
        }
    }

    fun openSettings() = SettingsSheet(this) { show(R.id.place_this_device) }.show()

    /** A page header: the mark, a title and the Settings button. */
    fun header(title: String): View = LinearLayout(this).apply {
        gravity = Gravity.CENTER_VERTICAL
        setPadding(20.dp, 16.dp, 8.dp, 8.dp)
        addView(ImageView(context).apply {
            setImageResource(R.drawable.ic_console_mark)
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }, LinearLayout.LayoutParams(28.dp, 28.dp))
        addView(TextView(context).apply {
            text = title
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_HeadlineMedium)
            setTextColor(ConsoleStyle.text(context))
            setPadding(12.dp, 0, 0, 0)
            isFocusable = true
            isAccessibilityHeading = true
        }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        addView(MaterialButton(context, null, MaterialR.attr.materialIconButtonStyle).apply {
            setIconResource(R.drawable.ic_settings)
            iconTint = ColorStateList.valueOf(ConsoleStyle.text(context))
            contentDescription = getString(R.string.settings_title)
            setOnClickListener { openSettings() }
        }, LinearLayout.LayoutParams(48.dp, 48.dp))
    }

    private fun matchParent() = FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT)

    // MARK: Devices

    /** Your devices first (trusted or opened before), then nearby ones to add. */
    private fun cards(): List<Card> {
        val core = core
        val saved = remembered.all()
        val result = mutableListOf<Card>()
        val usedSaved = mutableSetOf<RememberedDevices.Entry>()
        val seenKeys = mutableSetOf<String>()
        // A Mac's login-window and user-session records resolve to one key: one card.
        val ordered = nearby.sortedBy { it.isLoginWindow }
        for (host in ordered) {
            val device = host.rid?.let { rid ->
                runCatching { core?.resolveAdvertisingRid(rid) }.onFailure { Log.w(TAG, "rid lookup failed", it) }.getOrNull()
            }
            val key = device?.publicKey?.joinToString("") { "%02x".format(it) }
            if (key != null && !seenKeys.add(key)) continue
            val match = saved.firstOrNull {
                (it.serviceName != null && it.serviceName == host.serviceName) || (it.host == host.host && it.port == host.port)
            }
            if (match != null) usedSaved += match
            // Android hosts advertise their name instead of a rid.
            val trustedByName = device == null && trusted.any { it.name == host.advertisedName }
            val name = device?.name ?: match?.name?.takeIf { it != match.host } ?: host.label
            result += Card(host.serviceName, name, host, match, known = device != null || match != null || trustedByName)
        }
        for (entry in saved) if (entry !in usedSaved) {
            result += Card("saved:${entry.host}:${entry.port}", entry.name, null, entry, known = true)
        }
        return result
    }

    private fun renderDevices() {
        val page = devicesPage as? LinearLayout ?: return
        page.removeAllViews()
        page.addView(header(getString(R.string.place_devices)))
        val all = cards()
        if (all.isEmpty()) {
            page.addView(emptyState(), LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
            return
        }
        val body = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(16.dp, 0, 16.dp, 24.dp)
        }
        section(body, getString(R.string.devices_yours), all.filter { it.known })
        section(body, getString(R.string.devices_nearby), all.filterNot { it.known })
        page.addView(ScrollView(this).apply { addView(body) }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
    }

    private fun section(parent: LinearLayout, title: String, cards: List<Card>) {
        if (cards.isEmpty()) return
        parent.addView(TextView(this).apply {
            text = title
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleSmall)
            setTextColor(ConsoleStyle.muted(context))
            setPadding(4.dp, 16.dp, 0, 8.dp)
            isAccessibilityHeading = true
        })
        val columns = (resources.configuration.screenWidthDp / 180).coerceIn(2, 5)
        val grid = GridLayout(this).apply { columnCount = columns }
        cards.forEach { card ->
            grid.addView(cardView(card), GridLayout.LayoutParams(
                GridLayout.spec(GridLayout.UNDEFINED),
                GridLayout.spec(GridLayout.UNDEFINED, 1f),
            ).apply { width = 0; setMargins(4.dp, 4.dp, 4.dp, 4.dp) })
        }
        parent.addView(grid)
    }

    private fun statusLine(card: Card): String = when {
        openingId == card.id -> getString(R.string.card_opening)
        card.nearby?.isLoginWindow == true -> getString(R.string.card_login_window)
        !card.known -> getString(R.string.card_tap_to_add)
        card.nearby != null -> getString(R.string.card_ready)
        else -> getString(R.string.card_not_seen)
    }

    /** Elevated card for one of your devices, outlined for a nearby one (§6). */
    private fun cardView(card: Card): View {
        val accent = ConsoleStyle.accent(this)
        val picture = FrameLayout(this).apply {
            background = GradientDrawable(
                GradientDrawable.Orientation.TL_BR,
                intArrayOf(withAlpha(accent, if (card.known) 0.55f else 0.16f), withAlpha(accent, if (card.known) 0.2f else 0.05f)),
            )
            addView(ImageView(context).apply {
                setImageResource(R.drawable.ic_place_devices)
                imageTintList = ColorStateList.valueOf(if (card.known) 0xE6FFFFFF.toInt() else ConsoleStyle.muted(context))
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, FrameLayout.LayoutParams(40.dp, 40.dp, Gravity.CENTER))
            if (openingId == card.id) {
                addView(CircularProgressIndicator(context).apply {
                    isIndeterminate = true
                    setIndicatorColor(ConsoleStyle.text(context))
                }, FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.CENTER))
            }
        }
        val nameRow = LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            addView(TextView(context).apply {
                text = card.name
                maxLines = 1
                ellipsize = android.text.TextUtils.TruncateAt.END
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleMedium)
                setTextColor(ConsoleStyle.text(context))
            }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            if (!card.known) addView(TextView(context).apply {
                text = getString(R.string.devices_nearby_tag)
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_LabelSmall)
                setTextColor(ConsoleStyle.muted(context))
                setPadding(7.dp, 2.dp, 7.dp, 2.dp)
                background = GradientDrawable().apply { cornerRadius = 50f.dp(); setColor(ConsoleStyle.surface(context)) }
            })
        }
        val label = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(12.dp, 10.dp, 12.dp, 12.dp)
            addView(nameRow)
            addView(TextView(context).apply {
                text = statusLine(card)
                maxLines = 1
                ellipsize = android.text.TextUtils.TruncateAt.END
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                setTextColor(ConsoleStyle.muted(context))
            })
        }
        return MaterialCardView(this).apply {
            radius = 20f.dp()
            if (card.known) {
                cardElevation = 2f.dp()
                setCardBackgroundColor(ConsoleStyle.surface(context))
                strokeWidth = 0
                alpha = if (card.nearby == null) 0.75f else 1f
            } else {
                cardElevation = 0f
                setCardBackgroundColor(ConsoleStyle.canvas(context))
                strokeWidth = 1.dp
                strokeColor = ConsoleStyle.muted(context) and 0x80FFFFFF.toInt()
            }
            addView(LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL
                addView(picture, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 92.dp))
                addView(label)
            })
            contentDescription = if (card.known) card.name else getString(R.string.card_nearby_description, card.name)
            stateDescription = statusLine(card)
            tag = if (card.known) "connectButton" else "nearbyDevice"
            setOnClickListener { view ->
                view.performHapticFeedback(HapticFeedbackConstants.CONTEXT_CLICK)
                open(card)
            }
            setOnLongClickListener { view -> showCardMenu(view, card); true }
        }
    }

    private fun showCardMenu(anchor: View, card: Card) {
        PopupMenu(this, anchor).apply {
            menu.add(0, 1, 0, if (card.known) R.string.card_open else R.string.card_add)
            if (card.remembered != null) menu.add(0, 2, 1, R.string.card_remove)
            setOnMenuItemClickListener { item ->
                when (item.itemId) {
                    1 -> open(card)
                    2 -> card.remembered?.let { remembered.forget(it); renderDevices() }
                }
                true
            }
        }.show()
    }

    /** One primary action per card: open a known device, add a nearby one (F2, F3). */
    private fun open(card: Card) {
        val host = card.host ?: return
        val serviceName = card.nearby?.serviceName ?: card.remembered?.serviceName
        openingId = card.id
        renderDevices()
        if (card.known) {
            remembered.remember(RememberedDevices.Entry(card.name, host, card.port, serviceName))
        }
        startActivity(
            Intent(this, MainActivity::class.java)
                .putExtra("host", host)
                .putExtra("port", card.port)
                .putExtra("name", card.name)
                .putExtra("serviceName", serviceName)
                .putExtra("add", !card.known),
        )
    }

    /** No devices yet: say what to do and keep watching (F1 step 2). */
    private fun emptyState(): View = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        gravity = Gravity.CENTER
        setPadding(32.dp, 0, 32.dp, 48.dp)
        addView(ImageView(context).apply {
            setImageResource(R.drawable.ic_console_mark)
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }, LinearLayout.LayoutParams(64.dp, 64.dp))
        addView(TextView(context).apply {
            text = getString(R.string.empty_title)
            gravity = Gravity.CENTER
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_TitleLarge)
            setTextColor(ConsoleStyle.text(context))
            setPadding(0, 20.dp, 0, 8.dp)
        })
        addView(TextView(context).apply {
            text = getString(if (discoveryFailed) R.string.empty_no_network else R.string.empty_body)
            gravity = Gravity.CENTER
            TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
            setTextColor(ConsoleStyle.muted(context))
        })
        if (!discoveryFailed) addView(LinearLayout(context).apply {
            gravity = Gravity.CENTER
            setPadding(0, 20.dp, 0, 0)
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
            addView(CircularProgressIndicator(context).apply {
                isIndeterminate = true
                indicatorSize = 18.dp
                setIndicatorColor(ConsoleStyle.accent(context))
            })
            addView(TextView(context).apply {
                text = getString(R.string.empty_looking)
                setTextColor(ConsoleStyle.muted(context))
                setPadding(8.dp, 0, 0, 0)
            })
        })
    }

    private fun Float.dp(): Float = this * resources.displayMetrics.density

    private fun withAlpha(color: Int, alpha: Float) = (color and 0x00FFFFFF) or ((alpha * 255).roundToInt() shl 24)

    /** Loads trusted devices off the main thread; the Devices page uses them to name Android hosts. */
    fun loadTrusted(onLoaded: (Result<List<TrustedDevice>>) -> Unit) {
        lifecycleScope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { DeviceCore.get(this@ConnectActivity).also { core = it }.trustedDevices() }
            }
            result.exceptionOrNull()?.let { Log.w(TAG, "trusted devices unreadable", it) }
            onLoaded(result)
        }
    }

    fun revoke(device: TrustedDevice, onDone: (Boolean) -> Unit) {
        lifecycleScope.launch {
            // The core may ask for the unlock; that blocks, so never on the main thread.
            val result = withContext(Dispatchers.IO) { runCatching { DeviceCore.get(this@ConnectActivity).revoke(device.publicKey) } }
            result.exceptionOrNull()?.let { Log.w(TAG, "revoke failed", it) }
            onDone(result.isSuccess)
        }
    }

    private companion object {
        const val TAG = "OynaDevices"
        const val KEY_PLACE = "place"
    }
}
