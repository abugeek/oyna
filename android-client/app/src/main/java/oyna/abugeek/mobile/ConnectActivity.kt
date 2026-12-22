package oyna.abugeek.mobile

import android.content.Intent
import android.content.res.ColorStateList
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.provider.Settings
import android.util.Log
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.Menu
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.animation.DecelerateInterpolator
import android.widget.FrameLayout
import android.widget.GridLayout
import android.widget.ImageButton
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.PopupMenu
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.widget.TextViewCompat
import androidx.lifecycle.lifecycleScope
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import com.google.android.material.R as MaterialR
import com.google.android.material.button.MaterialButton
import com.google.android.material.card.MaterialCardView
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.google.android.material.navigation.NavigationBarView
import com.google.android.material.bottomnavigation.BottomNavigationView
import com.google.android.material.navigationrail.NavigationRailView
import com.google.android.material.progressindicator.CircularProgressIndicator
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.Permissions
import uniffi.oyna_core_ffi.Platform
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
    override fun attachBaseContext(newBase: android.content.Context) {
        super.attachBaseContext(AppLanguage.wrap(newBase))
    }

    private val scanQrLauncher = registerForActivityResult(ScanContract()) { result ->
        val raw = result.contents?.trim() ?: return@registerForActivityResult
        if (raw.startsWith("oyna://")) {
            openFromLink(android.net.Uri.parse(raw))
        } else {
            Toast.makeText(this, getString(R.string.scan_qr_invalid), Toast.LENGTH_SHORT).show()
        }
    }

    private fun startQrScan() {
        val options = ScanOptions().apply {
            setDesiredBarcodeFormats(ScanOptions.QR_CODE)
            setPrompt(getString(R.string.scan_qr_prompt))
            setBeepEnabled(false)
            setOrientationLocked(false)
        }
        scanQrLauncher.launch(options)
    }
    private lateinit var thisDevice: ThisDevicePage
    private var nearby: List<NearbyHost> = emptyList()
    /** When the Devices page first showed nothing, for the help line after a while. */
    private var emptySinceMs = 0L
    private var discoveryFailed = false
    private var trusted: List<TrustedDevice> = emptyList()
    /** Opened off the main thread by [loadTrusted]; null until then. */
    @Volatile private var core: Core? = null
    private var openingId: String? = null
    /** The card whose wake packet went out, and when to give up on it. */
    private var wakingId: String? = null
    /** Live pictures of the person's own nearby devices (wire command 30), by card id. */
    private val previews = mutableMapOf<String, android.graphics.Bitmap>()
    private val previewAskedAt = mutableMapOf<String, Long>()
    private val previewsInFlight = mutableSetOf<String>()
    private var visible = false
    private var wakingKey: ByteArray? = null
    /** A device a launcher shortcut asked for, until it can be opened. */
    private var pendingOpen: String? = null
    private var pendingOpenDeadline = 0L
    private var wakeDeadline = 0L
    private var devicesPage: View? = null
    private var whatsNewChecked = false

    data class DeviceLists(
        val myDevices: List<TrustedDevice>,
        val savedDevices: List<TrustedDevice>,
        val staleMyDevices: List<TrustedDevice>,
        val deviceName: String,
    )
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
        /** The trust-store record behind the card, when it is a paired device. */
        val device: TrustedDevice? = null,
    ) {
        /** From the paired device's own record; a name guess only for the rest. */
        val isHandheld: Boolean
            get() = when (device?.platform) {
                Platform.IOS, Platform.ANDROID -> true
                Platform.WINDOWS, Platform.MAC_OS, Platform.LINUX -> false
                else -> listOf("iphone", "ipad", "phone", "tablet", "android", "galaxy", "pixel", "redmi", "honor", "xiaomi", "oneplus")
                    .any { name.lowercase().contains(it) }
            }

        val host get() = nearby?.host ?: remembered?.host
        val port get() = nearby?.port ?: remembered?.port ?: RememberedDevices.DEFAULT_PORT
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)
        remembered = RememberedDevices(this)
        thisDevice = ThisDevicePage(this) { trusted = it; renderDevices(); tryPendingOpen() }
        discovery = NearbyDiscovery(this) { hosts, failed ->
            nearby = hosts
            discoveryFailed = failed
            if (wakingKey != null) checkWake(cards())
            renderDevices()
            tryPendingOpen()
        }

        content = FrameLayout(this)
        val wide = resources.configuration.smallestScreenWidthDp >= 600
        navigation = (if (wide) NavigationRailView(this) else BottomNavigationView(this)).apply {
            setBackgroundColor(ConsoleStyle.surface(context))
            itemActiveIndicatorColor = ColorStateList.valueOf(ConsoleStyle.accent(context) and 0x33FFFFFF)
            menu.add(Menu.NONE, R.id.place_devices, 0, R.string.place_devices).setIcon(R.drawable.ic_place_devices)
            menu.add(Menu.NONE, R.id.place_this_device, 1, thisDeviceTitle()).setIcon(R.drawable.ic_place_this_device)
            menu.add(Menu.NONE, R.id.place_settings, 2, R.string.settings_title).setIcon(R.drawable.ic_settings)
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
        if (savedInstanceState == null) {
            if (intent?.action == ACTION_OPEN_DEVICE) {
                takeShortcut(intent)
            } else if (intent?.action == ACTION_SCAN_QR) {
                startQrScan()
            } else if (intent?.data != null) {
                openFromLink(intent?.data)
            } else if (!OnboardingPrefs.isDone(this)) {
                startActivity(Intent(this, OnboardingActivity::class.java))
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        when (intent.action) {
            ACTION_OPEN_DEVICE -> takeShortcut(intent)
            // From the last step of first-run setup: show Devices and open the camera.
            ACTION_SCAN_QR -> {
                navigation.selectedItemId = R.id.place_devices
                startQrScan()
            }
            else -> openFromLink(intent.data)
        }
    }

    /** A device picked from the launcher's long-press menu. */
    private fun takeShortcut(intent: Intent) {
        val name = intent.getStringExtra(EXTRA_DEVICE)?.takeIf { it.isNotBlank() } ?: return
        pendingOpen = name
        pendingOpenDeadline = System.currentTimeMillis() + SHORTCUT_WAIT_MS
        getSystemService(android.content.pm.ShortcutManager::class.java)?.reportShortcutUsed(shortcutId(name))
        content.postDelayed({ tryPendingOpen() }, SHORTCUT_WAIT_MS)
        tryPendingOpen()
    }

    /**
     * Opens the shortcut's device once discovery sees it, or after a short
     * wait opens it anyway, so a sleeping one is woken and an absent one says so.
     */
    private fun tryPendingOpen() {
        val name = pendingOpen ?: return
        val card = cards().firstOrNull { it.known && it.name.equals(name, ignoreCase = true) }
        val waited = System.currentTimeMillis() >= pendingOpenDeadline
        if (card == null) {
            if (waited) pendingOpen = null
            return
        }
        if (card.nearby == null && !waited) return
        pendingOpen = null
        open(card)
    }

    /** The launcher's long-press menu lists the devices opened last. */
    private fun publishShortcuts() {
        val manager = getSystemService(android.content.pm.ShortcutManager::class.java) ?: return
        val recent = remembered.all().filter { it.lastUsed > 0 }.sortedByDescending { it.lastUsed }
            .take(minOf(MAX_SHORTCUTS, manager.maxShortcutCountPerActivity))
        val shortcuts = recent.mapIndexed { rank, entry ->
            android.content.pm.ShortcutInfo.Builder(this, shortcutId(entry.name))
                .setShortLabel(entry.name.take(24))
                .setLongLabel(getString(R.string.shortcut_open_device, entry.name))
                .setIcon(android.graphics.drawable.Icon.createWithResource(this, R.drawable.ic_sym_desktop_windows))
                .setRank(rank)
                .setIntent(
                    Intent(this, ConnectActivity::class.java)
                        .setAction(ACTION_OPEN_DEVICE)
                        .putExtra(EXTRA_DEVICE, entry.name),
                )
                .build()
        }
        runCatching { manager.dynamicShortcuts = shortcuts }
            .onFailure { Log.w(TAG, "could not publish launcher shortcuts", it) }
    }

    private fun shortcutId(name: String) = "device:" + name.lowercase()

    /**
     * An `oyna://` link (a scanned QR code or an invite) opens the session
     * directly: the link carries the address and the one-time pairing secret.
     */
    private fun openFromLink(data: android.net.Uri?) {
        if (data == null || data.scheme != "oyna") return
        if (data.host == "labs" && data.path == "/compose") {
            // A test switch: any web page can open an oyna:// link, so only a
            // debug build listens to it.
            if ((applicationInfo.flags and android.content.pm.ApplicationInfo.FLAG_DEBUGGABLE) == 0) return
            ComposeFlag.set(this, data.getQueryParameter("on") == "1")
            renderDevices()
            return
        }
        val raw = data.toString()
        var host = ""
        var port = RememberedDevices.DEFAULT_PORT
        var pairing: String? = null
        var scanUrl: String? = null
        if (ScanLink.isScanLink(raw)) {
            // A scanned QR code: the link's secret pairs this device, then the
            // session opens over device TLS. It is not an old long code, so it
            // must not go in "pairing" (that looped on "invalid pairing code").
            try {
                val addresses = uniffi.oyna_core_ffi.parseScanPayload(raw).addresses
                val target = addresses.firstNotNullOfOrNull {
                    ScanLink.splitAddress(it, RememberedDevices.DEFAULT_PORT)
                } ?: return
                host = target.first
                port = target.second
                scanUrl = raw
            } catch (e: Exception) {
                Log.w(TAG, "Could not parse the scanned link: $e")
                Toast.makeText(this, R.string.scan_link_invalid, Toast.LENGTH_LONG).show()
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
            .putExtra("add", pairing == null && scanUrl == null)
        if (pairing != null) launch.putExtra("pairing", pairing)
        if (scanUrl != null) launch.putExtra("scanUrl", scanUrl)
        // Any app or web page can open an oyna:// link, so a link never
        // connects or pairs on its own: the person says yes first.
        MaterialAlertDialogBuilder(this)
            .setTitle(getString(R.string.link_open_title, host))
            .setMessage(if (scanUrl != null) R.string.link_open_pair_body else R.string.link_open_body)
            .setPositiveButton(R.string.link_open_connect) { _, _ -> startActivity(launch) }
            .setNegativeButton(android.R.string.cancel, null)
            .show()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt(KEY_PLACE, navigation.selectedItemId)
    }

    override fun onStart() {
        super.onStart()
        visible = true
        discovery.start()
    }

    override fun onResume() {
        super.onResume()
        DeviceCore.attach(this)
        openingId = null
        thisDevice.reload()
        renderDevices()
        if (!whatsNewChecked) {
            whatsNewChecked = true
            OnboardingPrefs.pendingWhatsNew(this)?.let { entry ->
                OnboardingPrefs.markWhatsNewShown(this, entry.id)
                MaterialAlertDialogBuilder(this)
                    .setTitle(entry.titleRes)
                    .setMessage(entry.bodyRes)
                    .setPositiveButton(android.R.string.ok, null)
                    .show()
            }
        }
    }

    override fun onStop() {
        visible = false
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

    /** Switches between the three places: Devices, This device and Settings. */
    fun show(place: Int) {
        if (navigation.selectedItemId != place) navigation.selectedItemId = place else render(place)
    }

    private fun render(place: Int) {
        content.removeAllViews()
        devicesPage = null
        when (place) {
            R.id.place_this_device -> content.addView(thisDevice.view(), matchParent())
            R.id.place_settings -> content.addView(settings.view(), matchParent())
            else -> {
                val page = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
                devicesPage = page
                content.addView(page, matchParent())
                renderDevices()
            }
        }
    }

    private val settings by lazy { SettingsSheet(this) { show(R.id.place_this_device) } }

    fun openSettings() = show(R.id.place_settings)

    /** A page header: the mark, a title and the scan button. */
    fun header(title: String): View = LinearLayout(this).apply {
        gravity = Gravity.CENTER_VERTICAL
        setPadding(20.dp, 16.dp, 8.dp, 8.dp)
        addView(ImageView(context).apply {
            setImageResource(R.drawable.ic_console_mark)
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }, LinearLayout.LayoutParams(28.dp, 28.dp))
        addView(TextView(context).apply {
            text = title
            TextViewCompat.setTextAppearance(this, R.style.TextAppearance_Oyna_TitleLarge)
            maxLines = 1
            TextViewCompat.setAutoSizeTextTypeUniformWithConfiguration(
                this,
                16,
                22,
                1,
                android.util.TypedValue.COMPLEX_UNIT_SP,
            )
            ellipsize = android.text.TextUtils.TruncateAt.END
            setTextColor(ConsoleStyle.text(context))
            setPadding(12.dp, 0, 8.dp, 0)
            isFocusable = true
            isAccessibilityHeading = true
        }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        addView(MaterialButton(context, null, MaterialR.attr.materialIconButtonStyle).apply {
            setIconResource(R.drawable.ic_qr_scanner)
            iconTint = ColorStateList.valueOf(ConsoleStyle.text(context))
            contentDescription = getString(R.string.scan_qr_code)
            setOnClickListener { startQrScan() }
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
            val resolvedName = device?.let { it.nickname?.takeIf { nick -> nick.isNotBlank() } ?: it.name }
            val match = saved.firstOrNull {
                (it.serviceName != null && it.serviceName == host.serviceName) ||
                    (it.host == host.host && it.port == host.port) ||
                    (resolvedName != null && it.name.equals(resolvedName, ignoreCase = true)) ||
                    (it.host == host.host && saved.count { entry -> entry.host == host.host } == 1)
            }
            if (match != null) usedSaved += match
            // Android hosts advertise their name instead of a rid.
            val trustedByName = device == null && trusted.any {
                it.name == host.advertisedName || it.nickname == host.advertisedName
            }
            val name = resolvedName ?: match?.name?.takeIf { it != match.host } ?: host.label
            val record = device ?: trustedNamed(name)
            result += Card(host.serviceName, name, host, match, known = device != null || match != null || trustedByName, device = record)
        }
        for (entry in saved) if (entry !in usedSaved) {
            result += Card("saved:${entry.host}:${entry.port}", entry.name, null, entry, known = true, device = trustedNamed(entry.name))
        }
        // The device you used last comes first; never-used ones keep their order.
        return result.sortedByDescending { it.remembered?.lastUsed ?: 0 }
    }

    private fun trustedNamed(name: String): TrustedDevice? =
        trusted.firstOrNull { it.name.equals(name, ignoreCase = true) || it.nickname?.equals(name, ignoreCase = true) == true }

    private fun renderDevices() {
        val page = devicesPage as? LinearLayout ?: return
        page.removeAllViews()
        page.addView(header(getString(R.string.place_devices)))
        if (OnboardingPrefs.isDone(this) &&
            OnboardingPrefs.hasMissingPermissions(this) &&
            !OnboardingPrefs.isPermissionsBannerDismissed(this)
        ) {
            page.addView(permissionsBanner())
        }
        val all = cards()
        refreshPreviews(all)
        if (all.isEmpty()) {
            if (emptySinceMs == 0L) emptySinceMs = System.currentTimeMillis()
            page.addView(emptyState(), LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f).apply {
                setMargins(16.dp, 8.dp, 16.dp, 16.dp)
            })
            return
        }
        emptySinceMs = 0L
        if (ComposeFlag.isOn(this)) {
            page.addView(composeDevices(all), LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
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

    private fun permissionsBanner(): View = MaterialCardView(this).apply {
        radius = 16f.dp()
        cardElevation = 0f
        setCardBackgroundColor(ConsoleStyle.surface(context))
        strokeWidth = 0
        layoutParams = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
        ).apply { setMargins(16.dp, 8.dp, 16.dp, 4.dp) }
        addView(LinearLayout(context).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(16.dp, 14.dp, 16.dp, 10.dp)
            addView(TextView(context).apply {
                text = getString(R.string.home_permissions_banner)
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodyMedium)
                setTextColor(ConsoleStyle.text(context))
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(LinearLayout(context).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.END
                setPadding(0, 6.dp, 0, 0)
                addView(MaterialButton(context, null, androidx.appcompat.R.attr.borderlessButtonStyle).apply {
                    text = getString(R.string.home_permissions_dismiss)
                    isAllCaps = false
                    minHeight = 48.dp
                    setOnClickListener {
                        OnboardingPrefs.setPermissionsBannerDismissed(this@ConnectActivity, true)
                        renderDevices()
                    }
                })
                addView(MaterialButton(context, null, MaterialR.attr.materialButtonOutlinedStyle).apply {
                    text = getString(R.string.home_permissions_review)
                    isAllCaps = false
                    minHeight = 48.dp
                    setOnClickListener {
                        startActivity(
                            Intent(this@ConnectActivity, OnboardingActivity::class.java)
                                .putExtra(OnboardingActivity.EXTRA_REPLAY, true)
                                .putExtra(OnboardingActivity.EXTRA_START_STEP, OnboardingActivity.STEP_PERMISSIONS),
                        )
                    }
                }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
                    marginStart = 8.dp
                })
            }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        })
    }

    /**
     * Asks the person's own nearby devices for a picture, each at most every
     * 30 s, one at a time per card, and only while this page is on screen.
     * Same limits as the Mac and iPhone: My Devices only, paired, not at the
     * login window. A failure leaves the icon in place and is tried again later.
     */
    private fun refreshPreviews(all: List<Card>) {
        if (!visible) return
        val core = runCatching { DeviceCore.get(this) }.getOrNull() ?: return
        val now = android.os.SystemClock.elapsedRealtime()
        for (card in all) {
            val host = card.host ?: continue
            if (!card.known || card.nearby == null || card.nearby.isLoginWindow) continue
            if (card.device?.kind != uniffi.oyna_core_ffi.DeviceKind.PERSONAL) continue
            if (card.id in previewsInFlight) continue
            val last = previewAskedAt[card.id]
            if (last != null && now - last < ThumbnailWire.REFRESH_INTERVAL_MS) continue
            previewAskedAt[card.id] = now
            previewsInFlight += card.id
            val id = card.id
            val port = card.port
            lifecycleScope.launch {
                val bitmap = withContext(Dispatchers.IO) {
                    runCatching { ThumbnailFetcher.decode(ThumbnailFetcher.fetch(core, host, port)) }
                        .onFailure { Log.i(TAG, "thumbnail for $id failed: ${it.message}") }
                        .getOrNull()
                }
                previewsInFlight -= id
                if (bitmap != null) {
                    previews[id] = bitmap
                    renderDevices()
                }
            }
        }
    }

    /** The same cards and actions as the View grid, drawn by Compose (flagged). */
    private fun composeDevices(all: List<Card>): View {
        fun ui(card: Card) = DeviceCardUi(
            id = card.id,
            name = card.name,
            status = statusLine(card),
            known = card.known,
            handheld = card.isHandheld,
            busy = openingId == card.id || wakingId == card.id,
            preview = previews[card.id],
        )
        val byId = all.associateBy { it.id }
        val view = androidx.compose.ui.platform.ComposeView(this)
        view.setContent {
            OynaComposeTheme {
                DevicesGrid(
                    yoursTitle = getString(R.string.devices_yours),
                    nearbyTitle = getString(R.string.devices_nearby),
                    yours = all.filter { it.known }.map(::ui),
                    nearby = all.filterNot { it.known }.map(::ui),
                    onOpen = { id -> byId[id]?.let(::open) },
                    onMenu = { id -> byId[id]?.let { showCardMenu(view, it) } },
                )
            }
        }
        return view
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
        var columns = (resources.configuration.screenWidthDp / 240).coerceIn(1, 4)
        if (cards.size == 1 && columns == 2 && resources.configuration.screenWidthDp < 600) {
            columns = 1
        }
        val grid = GridLayout(this).apply { columnCount = columns }
        cards.forEach { card ->
            grid.addView(cardView(card), GridLayout.LayoutParams(
                GridLayout.spec(GridLayout.UNDEFINED),
                GridLayout.spec(GridLayout.UNDEFINED, 1f),
            ).apply { width = 0; setMargins(4.dp, 4.dp, 4.dp, 4.dp) })
        }
        parent.addView(grid)
    }

    private fun statusLine(card: Card): String {
        val state = when {
            openingId == card.id -> return getString(R.string.card_opening)
            wakingId == card.id -> return getString(R.string.card_waking)
            card.nearby?.isLoginWindow == true -> getString(R.string.card_login_window)
            !card.known -> return getString(R.string.card_tap_to_add)
            card.nearby != null -> getString(R.string.card_ready)
            card.device?.canWake == true -> getString(R.string.card_tap_to_wake)
            else -> getString(R.string.card_not_seen)
        }
        val lastUsed = lastUsedText(card.remembered?.lastUsed ?: 0)
        return if (lastUsed == null) state else "$state · $lastUsed"
    }

    /** "Last used today", "yesterday", "3 days ago" or a date; null when never. */
    private fun lastUsedText(seconds: Long): String? {
        if (seconds <= 0) return null
        val then = java.time.Instant.ofEpochSecond(seconds).atZone(java.time.ZoneId.systemDefault()).toLocalDate()
        val days = java.time.temporal.ChronoUnit.DAYS.between(then, java.time.LocalDate.now())
        return when {
            days <= 0 -> getString(R.string.card_last_used_today)
            days == 1L -> getString(R.string.card_last_used_yesterday)
            days < 7 -> resources.getQuantityString(R.plurals.card_last_used_days, days.toInt(), days.toInt())
            else -> getString(
                R.string.card_last_used_date,
                then.format(java.time.format.DateTimeFormatter.ofLocalizedDate(java.time.format.FormatStyle.MEDIUM)),
            )
        }
    }

    /** Elevated card for one of your devices, outlined for a nearby one (§6). */
    private fun cardView(card: Card): View {
        val accent = ConsoleStyle.accent(this)
        val isHandheld = card.isHandheld
        val picture = FrameLayout(this).apply {
            background = GradientDrawable(
                GradientDrawable.Orientation.TL_BR,
                intArrayOf(withAlpha(accent, if (card.known) 0.55f else 0.16f), withAlpha(accent, if (card.known) 0.2f else 0.05f)),
            )
            val preview = previews[card.id]
            if (preview != null) {
                addView(ImageView(context).apply {
                    setImageBitmap(preview)
                    scaleType = ImageView.ScaleType.CENTER_CROP
                    importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                }, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
            } else {
                addView(ImageView(context).apply {
                    setImageResource(if (isHandheld) R.drawable.ic_place_this_device else R.drawable.ic_place_devices)
                    imageTintList = ColorStateList.valueOf(if (card.known) 0xE6FFFFFF.toInt() else ConsoleStyle.muted(context))
                    importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
                }, FrameLayout.LayoutParams(40.dp, 40.dp, Gravity.CENTER))
            }
            if (openingId == card.id || wakingId == card.id) {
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
            // Actions were long-press only; this button shows the same menu.
            if (card.remembered != null || (card.known && card.nearby == null && card.device?.canWake == true)) {
                addView(ImageButton(context).apply {
                    setImageResource(R.drawable.ic_sym_more_horiz)
                    imageTintList = android.content.res.ColorStateList.valueOf(ConsoleStyle.muted(context))
                    background = null
                    contentDescription = getString(R.string.card_more_named, card.name)
                    setOnClickListener { view -> showCardMenu(view, card) }
                }, LinearLayout.LayoutParams(48.dp, 48.dp).apply { marginStart = 4.dp })
            }
            if (!card.known) addView(TextView(context).apply {
                text = getString(R.string.devices_nearby_tag)
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_LabelSmall)
                setTextColor(ConsoleStyle.muted(context))
                setPadding(7.dp, 2.dp, 7.dp, 2.dp)
                background = GradientDrawable().apply { cornerRadius = 50f.dp(); setColor(ConsoleStyle.surface(context)) }
            })
        }
        // Theme colours, so the dots keep their contrast in light and dark mode.
        val dotColor = when {
            card.nearby?.isLoginWindow == true -> getColor(R.color.status_caution)
            !card.known -> ConsoleStyle.accent(this)
            card.nearby != null -> getColor(R.color.status_ready)
            else -> getColor(R.color.m3_outline)
        }
        val statusRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, 2.dp, 0, 0)
            addView(View(context).apply {
                background = GradientDrawable().apply {
                    shape = GradientDrawable.OVAL
                    setColor(dotColor)
                }
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, LinearLayout.LayoutParams(8.dp, 8.dp).apply { marginEnd = 6.dp })
            addView(TextView(context).apply {
                text = statusLine(card)
                maxLines = 2
                ellipsize = android.text.TextUtils.TruncateAt.END
                TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                setTextColor(ConsoleStyle.muted(context))
            }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        }
        val label = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(14.dp, 12.dp, 6.dp, 14.dp)
            addView(nameRow)
            addView(statusRow)
        }
        return MaterialCardView(this).apply {
            radius = 20f.dp()
            if (card.known) {
                cardElevation = 2f.dp()
                setCardBackgroundColor(ConsoleStyle.surface(context))
                strokeWidth = 0
            } else {
                cardElevation = 0f
                setCardBackgroundColor(ConsoleStyle.canvas(context))
                strokeWidth = 1.dp
                strokeColor = ConsoleStyle.muted(context) and 0x80FFFFFF.toInt()
            }
            addView(LinearLayout(context).apply {
                orientation = LinearLayout.VERTICAL
                // Only the picture fades for one of your devices that's away;
                // the name and status keep full contrast.
                if (card.known && card.nearby == null) picture.alpha = 0.6f
                addView(picture, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 92.dp))
                addView(label)
            })
            contentDescription = if (card.known) card.name else getString(R.string.card_nearby_description, card.name)
            stateDescription = statusLine(card)
            tag = if (card.known) "connectButton" else "nearbyDevice"
            setOnTouchListener { view, event ->
                val animationsOn = Settings.Global.getFloat(
                    contentResolver,
                    Settings.Global.ANIMATOR_DURATION_SCALE,
                    1f,
                ) != 0f
                if (animationsOn) {
                    when (event.actionMasked) {
                        MotionEvent.ACTION_DOWN -> view.animate()
                            .scaleX(0.97f)
                            .scaleY(0.97f)
                            .setDuration(110)
                            .setInterpolator(DecelerateInterpolator())
                            .start()
                        MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> view.animate()
                            .scaleX(1f)
                            .scaleY(1f)
                            .setDuration(160)
                            .setInterpolator(DecelerateInterpolator())
                            .start()
                    }
                }
                false
            }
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
            if (card.known && card.nearby == null && card.device?.canWake == true) menu.add(0, 3, 1, R.string.card_wake)
            if (card.remembered != null) menu.add(0, 2, 2, R.string.card_remove)
            setOnMenuItemClickListener { item ->
                when (item.itemId) {
                    1 -> open(card)
                    3 -> wake(card)
                    2 -> card.remembered?.let {
                        remembered.forget(it)
                        previews.remove(card.id)
                        publishShortcuts()
                        renderDevices()
                    }
                }
                true
            }
        }.show()
    }

    /** One primary action per card: open a known device, add a nearby one (F2, F3). */
    private fun open(card: Card) {
        if (wakingId == card.id) return
        if (card.known && card.nearby == null && card.device?.canWake == true) {
            wake(card)
            return
        }
        if (card.known && card.nearby == null) {
            MaterialAlertDialogBuilder(this)
                .setTitle(card.name)
                .setMessage(getString(R.string.session_sharing_off, card.name))
                .setPositiveButton(android.R.string.ok, null)
                .setNeutralButton(R.string.session_try_anyway) { _, _ -> launchSession(card) }
                .show()
            return
        }
        launchSession(card)
    }

    /**
     * Sends a sleeping device its magic packet, then opens it as soon as
     * discovery sees it, giving it 30 seconds.
     */
    private fun wake(card: Card) {
        val device = card.device ?: return
        val core = core ?: return
        wakingId = card.id
        wakingKey = device.publicKey
        wakeDeadline = System.currentTimeMillis() + WAKE_TIMEOUT_MS
        renderDevices()
        lifecycleScope.launch {
            val sent = withContext(Dispatchers.IO) {
                runCatching { core.wakeDevice(device.publicKey) }
                    .onFailure { Log.w(TAG, "wake failed", it) }
                    .isSuccess
            }
            if (!sent) {
                clearWake()
                renderDevices()
                Toast.makeText(this@ConnectActivity, getString(R.string.card_wake_failed, card.name), Toast.LENGTH_LONG).show()
                return@launch
            }
            devicesPage?.postDelayed({ finishWake(card.id, card.name) }, WAKE_TIMEOUT_MS)
        }
    }

    /** On each discovery change: once the woken device shows up, open it. */
    private fun checkWake(cards: List<Card>) {
        val key = wakingKey ?: return
        val woken = cards.firstOrNull { it.nearby != null && it.device?.publicKey?.contentEquals(key) == true } ?: return
        clearWake()
        launchSession(woken)
    }

    private fun finishWake(id: String, name: String) {
        if (wakingId != id || System.currentTimeMillis() < wakeDeadline) return
        clearWake()
        renderDevices()
        Toast.makeText(this, getString(R.string.card_wake_timeout, name), Toast.LENGTH_LONG).show()
    }

    private fun clearWake() {
        wakingId = null
        wakingKey = null
    }

    private fun launchSession(card: Card) {
        val host = card.host ?: return
        val serviceName = card.nearby?.serviceName ?: card.remembered?.serviceName
        openingId = card.id
        renderDevices()
        if (card.known) {
            remembered.remember(RememberedDevices.Entry(card.name, host, card.port, serviceName))
            publishShortcuts()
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
        // Ivory belongs to first-run and empty screens (native-experience.md).
        background = GradientDrawable().apply { cornerRadius = ConsoleStyle.cardRadius(context); setColor(ConsoleStyle.ivory(context)) }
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
        addView(MaterialButton(context, null, MaterialR.attr.materialButtonTonalStyle).apply {
            text = getString(R.string.scan_qr_code)
            isAllCaps = false
            minHeight = 48.dp
            setOnClickListener { startQrScan() }
        }, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
            topMargin = 20.dp
        })
        if (!discoveryFailed) addView(LinearLayout(context).apply {
            gravity = Gravity.CENTER
            setPadding(0, 16.dp, 0, 0)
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
        // After a while with nothing found, say what usually fixes it
        // instead of spinning forever.
        if (!discoveryFailed) {
            val waited = System.currentTimeMillis() - emptySinceMs
            if (waited >= EMPTY_HELP_AFTER_MS) {
                addView(TextView(context).apply {
                    text = getString(R.string.empty_help)
                    gravity = Gravity.CENTER
                    TextViewCompat.setTextAppearance(this, MaterialR.style.TextAppearance_Material3_BodySmall)
                    setTextColor(ConsoleStyle.muted(context))
                    setPadding(0, 12.dp, 0, 0)
                })
            } else {
                postDelayed({ if (isAttachedToWindow && cards().isEmpty()) renderDevices() }, EMPTY_HELP_AFTER_MS - waited)
            }
        }
    }

    private fun Float.dp(): Float = this * resources.displayMetrics.density

    private fun withAlpha(color: Int, alpha: Float) = (color and 0x00FFFFFF) or ((alpha * 255).roundToInt() shl 24)

    /** Loads My Devices, Saved, stale review list and chosen name off the main thread. */
    fun loadDeviceLists(onLoaded: (Result<DeviceLists>) -> Unit) {
        lifecycleScope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    val active = DeviceCore.get(this@ConnectActivity).also { core = it }
                    DeviceLists(
                        myDevices = active.myDevices(),
                        savedDevices = active.savedDevices(),
                        staleMyDevices = active.staleMyDevices(),
                        deviceName = active.deviceName(),
                    )
                }
            }
            result.exceptionOrNull()?.let { Log.w(TAG, "trusted devices unreadable", it) }
            onLoaded(result)
        }
    }

    private fun runCoreAction(label: String, onDone: (Boolean) -> Unit, block: (Core) -> Unit) {
        lifecycleScope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    val active = DeviceCore.get(this@ConnectActivity).also { core = it }
                    block(active)
                }
            }
            result.exceptionOrNull()?.let { Log.w(TAG, "$label failed", it) }
            onDone(result.isSuccess)
        }
    }

    fun updateDeviceName(name: String, onDone: (Boolean) -> Unit) =
        runCoreAction("setDeviceName", onDone) { it.setDeviceName(name) }

    fun setAskEachTime(device: TrustedDevice, ask: Boolean, onDone: (Boolean) -> Unit) =
        runCoreAction("setAskEachTime", onDone) { it.setAskEachTime(device.publicKey, ask) }

    fun setDevicePermissions(device: TrustedDevice, permissions: Permissions, onDone: (Boolean) -> Unit) =
        runCoreAction("setPermissions", onDone) { it.setPermissions(device.publicKey, permissions) }

    fun promoteToMine(device: TrustedDevice, onDone: (Boolean) -> Unit) =
        runCoreAction("promoteToMine", onDone) { it.promoteToMine(device.publicKey) }

    fun removeSavedDevice(device: TrustedDevice, onDone: (Boolean) -> Unit) =
        runCoreAction("removeSavedDevice", onDone) { it.removeSavedDevice(device.publicKey) }

    fun setDeviceNickname(device: TrustedDevice, nickname: String?, onDone: (Boolean) -> Unit) =
        runCoreAction("setDeviceNickname", onDone) { it.setDeviceNickname(device.publicKey, nickname) }

    fun revoke(device: TrustedDevice, onDone: (Boolean) -> Unit) =
        runCoreAction("revoke", onDone) { it.revoke(device.publicKey) }

    fun revokeAll(devices: List<TrustedDevice>, onDone: (Boolean) -> Unit) =
        runCoreAction("revokeAll", onDone) { active ->
            devices.forEach { active.revoke(it.publicKey) }
        }

    companion object {
        private const val TAG = "OynaDevices"
        private const val KEY_PLACE = "place"
        private const val WAKE_TIMEOUT_MS = 30_000L
        private const val ACTION_OPEN_DEVICE = "oyna.abugeek.mobile.OPEN_DEVICE"
        private const val EMPTY_HELP_AFTER_MS = 20_000L
        /** Opens the QR scanner on the Devices page. It only opens the camera, so it is harmless if another app sends it. */
        const val ACTION_SCAN_QR = "oyna.abugeek.mobile.SCAN_QR"
        private const val EXTRA_DEVICE = "device"
        private const val SHORTCUT_WAIT_MS = 3_000L
        private const val MAX_SHORTCUTS = 4
    }
}
