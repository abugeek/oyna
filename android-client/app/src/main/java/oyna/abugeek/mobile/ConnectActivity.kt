package oyna.abugeek.mobile

import android.content.Intent
import android.net.InetAddresses
import android.os.Bundle
import android.util.Log
import android.view.HapticFeedbackConstants
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.*
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.*
import androidx.compose.ui.unit.dp
import androidx.lifecycle.lifecycleScope
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import java.io.Closeable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.Permissions
import uniffi.oyna_core_ffi.Platform
import uniffi.oyna_core_ffi.TrustedDevice

/** Parse literals only. Resolving a link's hostname must wait for confirmation. */
internal fun privateLanLiteral(host: String): Boolean =
    InetAddresses.isNumericAddress(host) && InetAddresses.parseNumericAddress(host).isSiteLocalAddress

/**
 * The code this app's own scanner read last. Scanning is the person's yes; the
 * same link from a web page or another app is not. It lives in memory because
 * [MainActivity] is exported, so an extra saying "scanned here" could be forged.
 */
internal object ScannedHere {
    @Volatile private var code: String? = null

    fun mark(scanned: String) {
        code = scanned
    }

    fun has(scanned: String): Boolean = scanned == code
}

/**
 * The home of the app (native-experience.md §4): Devices and This device, with
 * Settings as the third tab. The Session is [MainActivity]. Bottom bar on phones, a
 * rail on tablets.
 */
class ConnectActivity : ComponentActivity() {
    private var place by mutableIntStateOf(R.id.place_devices)
    /** Whether the Add a device sheet is open. */
    private var adding by mutableStateOf(false)
    private val content get() = window.decorView
    private lateinit var discovery: NearbyDiscovery
    private lateinit var remembered: RememberedDevices
    override fun attachBaseContext(newBase: android.content.Context) {
        super.attachBaseContext(AppLanguage.wrap(newBase))
    }

    private val sharedItems = SharedItems(this)
    private val scanQrLauncher = registerForActivityResult(ScanContract()) { result ->
        val raw = result.contents?.trim() ?: return@registerForActivityResult
        if (raw.startsWith("oyna://")) {
            ScannedHere.mark(raw)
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
    private var discoveryFailed = false
    private var trusted: List<TrustedDevice> = emptyList()
    /** Opened off the main thread by [loadTrusted]; null until then. */
    @Volatile private var core: Core? = null
    private var openingId: String? = null
    /** The card whose wake packet went out, and when to give up on it. */
    private var wakingId: String? = null
    /** Live pictures of the person's own nearby devices (wire command 30), by [Card.pictureKey]. */
    private val previews = mutableMapOf<List<Byte>, android.graphics.Bitmap>()
    private val previewRequests = ThumbnailRequests()
    private var visible = false
    private var wakingKey: ByteArray? = null
    /** A device a launcher shortcut asked for, until it can be opened. */
    private var pendingOpen: String? = null
    private var pendingOpenDeadline = 0L
    private var wakeDeadline = 0L
    internal var devices by mutableStateOf(DevicesUi())
        private set
    private val shortcutUpdates = Dispatchers.IO.limitedParallelism(1)
    private var cardsById = emptyMap<String, Card>()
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
    val appCaptureLauncher = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        thisDevice.onCaptureResult(result.resultCode, result.data, systemSelection = true)
    }
    val captureLauncher = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        thisDevice.onCaptureResult(result.resultCode, result.data)
    }

    private var cameraTarget: DropDevice? = null
    private var cameraFile: java.io.File? = null
    private var cameraDeadline = 0L
    private val takePhoto = registerForActivityResult(ActivityResultContracts.TakePicture()) { ok ->
        PhoneDrop.picking = false
        val target = cameraTarget
        val file = cameraFile
        if (!ok || file == null || target == null || android.os.SystemClock.elapsedRealtime() > cameraDeadline) {
            clearCamera()
            return@registerForActivityResult
        }
        lifecycleScope.launch {
            val image = withContext(Dispatchers.IO) { runCatching { DropPicture.load(file, 1000) }.getOrNull() }
            if (image == null || isFinishing) { clearCamera(); return@launch }
            android.app.AlertDialog.Builder(this@ConnectActivity)
                .setTitle(getString(R.string.quick_send, target.name))
                .setView(android.widget.ImageView(this@ConnectActivity).apply { setImageBitmap(image); adjustViewBounds = true })
                .setNegativeButton(android.R.string.cancel) { _, _ -> clearCamera() }
                .setOnCancelListener { clearCamera() }
                .setNeutralButton(R.string.quick_again) { _, _ -> launchCamera() }
                .setPositiveButton(R.string.quick_accept) { _, _ ->
                    if (target in PhoneDrop.nearby && android.os.SystemClock.elapsedRealtime() < cameraDeadline) {
                        PhoneDrop.send(cameraUri(file), target)
                        cameraFile = null
                    }
                    clearCamera()
                }.show()
        }
    }
    private val allowPhoto = registerForActivityResult(ActivityResultContracts.RequestPermission()) { allowed ->
        if (allowed) launchCamera() else clearCamera()
    }

    private fun clearCamera() {
        cameraTarget = null
        cameraFile?.delete()
        cameraFile = null
        PhoneDrop.picking = false
    }

    private fun cameraUri(file: java.io.File) = androidx.core.content.FileProvider.getUriForFile(this, packageName + ".camera", file)

    private fun launchCamera() {
        if (cameraTarget == null || android.os.SystemClock.elapsedRealtime() >= cameraDeadline) { clearCamera(); return }
        runCatching {
            cameraFile?.delete()
            val folder = java.io.File(cacheDir, "requested-photo").apply { mkdirs() }
            val file = java.io.File.createTempFile("photo-", ".jpg", folder)
            cameraFile = file
            PhoneDrop.picking = true
            takePhoto.launch(cameraUri(file))
        }.onFailure { clearCamera(); Toast.makeText(this, R.string.quick_no, Toast.LENGTH_SHORT).show() }
    }

    internal fun requestPhoto(target: DropDevice): Boolean {
        if (cameraTarget != null) return false
        cameraTarget = target
        cameraDeadline = android.os.SystemClock.elapsedRealtime() + 120_000
        allowPhoto.launch(android.Manifest.permission.CAMERA)
        return true
    }

    private var dropTarget: DropDevice? = null
    private val photoPicker = registerForActivityResult(ActivityResultContracts.PickVisualMedia()) { photo ->
        PhoneDrop.picking = false
        val device = dropTarget
        if (photo != null && device != null) PhoneDrop.send(photo, device)
    }

    private fun pickPhoto(device: DropDevice) {
        dropTarget = device
        PhoneDrop.picking = true
        photoPicker.launch(androidx.activity.result.PickVisualMediaRequest(ActivityResultContracts.PickVisualMedia.ImageOnly))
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
        /** Set while it takes files through Drop. */
        val drop: DropDevice? = null,
        /** Set while it can be asked to open this phone's screen. */
        val screen: DropDevice? = null,
    ) {
        /** One of My Devices that takes files but can't be opened, such as an iPhone. */
        val filesOnly: Boolean get() = drop != null && nearby == null && remembered == null

        /** From the paired device's own record; a name guess only for the rest. */
        val isHandheld: Boolean
            get() = when (device?.platform) {
                Platform.IOS, Platform.ANDROID -> true
                Platform.WINDOWS, Platform.MAC_OS, Platform.LINUX -> false
                else -> listOf("iphone", "ipad", "phone", "tablet", "android", "galaxy", "pixel", "redmi", "honor", "xiaomi", "oneplus")
                    .any { name.lowercase().contains(it) }
            }

        /** My Devices; every other known device is Saved. */
        val isMine: Boolean get() = known && device?.kind == uniffi.oyna_core_ffi.DeviceKind.PERSONAL

        /**
         * The device's own key when this card may have a screen picture: one of
         * My Devices, nearby and not at its login window. Null for every other card.
         */
        val pictureKey: List<Byte>?
            get() = device?.publicKey?.toList()?.takeIf { isMine && nearby != null && !nearby.isLoginWindow }

        val directAddress: String?
            get() = remembered?.takeIf { nearby == null && it.serviceName == null }?.host
        val host get() = nearby?.host ?: remembered?.host
        val port get() = nearby?.port ?: remembered?.port ?: RememberedDevices.DEFAULT_PORT
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DeviceCore.attach(this)
        PhoneDrop.attach(this)
        PhoneDrop.onNearby = ::renderDevices
        remembered = RememberedDevices(this)
        thisDevice = ThisDevicePage(this) {
            trusted = it
            PhoneDrop.refresh()
            // A device removed on any page, or no longer one of My Devices, loses its picture.
            previews.keys.retainAll(
                it.filter { device -> device.kind == uniffi.oyna_core_ffi.DeviceKind.PERSONAL }
                    .map { device -> device.publicKey.toList() }.toSet(),
            )
            renderDevices()
            tryPendingOpen()
        }
        discovery = NearbyDiscovery(this) { hosts, failed ->
            nearby = hosts
            discoveryFailed = failed
            if (wakingKey != null) checkWake(cards())
            renderDevices()
            tryPendingOpen()
        }

        place = savedInstanceState?.getInt(KEY_PLACE) ?: R.id.place_devices
        renderDevices()
        setContent { OynaComposeTheme { Home() } }
        if (savedInstanceState == null) {
            if (intent?.action == ACTION_OPEN_DEVICE) {
                takeShortcut(intent)
            } else if (intent?.action == ACTION_SCAN_QR) {
                startQrScan()
            } else if (intent?.data != null) {
                openFromLink(intent?.data)
            } else if (!OnboardingPrefs.isDone(this)) {
                startActivity(Intent(this, OnboardingActivity::class.java))
            } else {
                takeShared(intent)
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        when (intent.action) {
            ACTION_OPEN_DEVICE -> takeShortcut(intent)
            Intent.ACTION_SEND -> takeShared(intent)
            // From the last step of first-run setup: show Devices and open the camera.
            ACTION_SCAN_QR -> {
                place = R.id.place_devices
                startQrScan()
            }
            else -> openFromLink(intent.data)
        }
    }

    private var shared: android.net.Uri? = null

    /**
     * A photo another app shared, dropped once this screen is in front. Only
     * what that app itself can offer: never a path, nor one of Oyna's own files.
     */
    private fun takeShared(intent: Intent?) {
        if (intent?.action != Intent.ACTION_SEND) return
        @Suppress("DEPRECATION")
        val photo = intent.getParcelableExtra<android.os.Parcelable>(Intent.EXTRA_STREAM) as? android.net.Uri ?: return
        val owner = photo.authority?.substringAfterLast('@')
        if (photo.scheme != "content" || owner == null || owner.startsWith(packageName)) return
        shared = photo
    }

    override fun onPostResume() {
        super.onPostResume()
        shared?.let { PhoneDrop.send(it, null) }
        shared = null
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
        // Launcher IPC can stall the activity handoff. Serialize updates so
        // an older recent list cannot overwrite a newer one.
        lifecycleScope.launch(shortcutUpdates) { updateShortcuts() }
    }

    private fun updateShortcuts() {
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
        // Retired labs links must never start a session with host "labs".
        if (data.host == "labs" && data.path == "/compose") return
        val raw = data.toString()
        var host = ""
        var port = RememberedDevices.DEFAULT_PORT
        var pairing: String? = null
        var scanned: String? = null
        if (ScanLink.isScanLink(raw)) {
            // The link's secret pairs this device, then the session opens over
            // device TLS. It is not an old long code, so it never goes in "pairing".
            try {
                val target = uniffi.oyna_core_ffi.parseScanPayload(raw).addresses.firstNotNullOfOrNull {
                    ScanLink.splitAddress(it, RememberedDevices.DEFAULT_PORT)
                } ?: return
                host = target.first
                port = target.second
                scanned = raw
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
            .putExtra("add", pairing == null)
        if (pairing != null) launch.putExtra("pairing", pairing)
        if (scanned != null) launch.putExtra("scanned", scanned)
        // Scanning here is the person's yes. Any other app or web page can open
        // the same link, so from outside it asks before anything connects.
        if (scanned != null && ScannedHere.has(scanned)) return startActivity(launch)
        confirmLink(host, launch, scanned)
    }

    private var preparingViewer = false

    /** Load local viewer code and codec metadata while a real destination
     * is on screen. No address lookup, socket, or decoder allocation. */
    private fun prepareViewer() {
        if (preparingViewer) return
        preparingViewer = true
        val context = applicationContext
        lifecycleScope.launch(Dispatchers.Default) {
            StreamClient.prepareRuntime()
            if (StreamQuality.load(context).automaticQuality) PolicyCapabilities.prepareDecoders()
            // A class literal alone leaves ART verification until activity
            // launch. Initialize only local code, once, without creating
            // an Activity, a codec, an audio track or a network connection.
            for (type in listOf(MainActivity::class.java, VideoDecoder::class.java, AudioPlayer::class.java)) {
                Class.forName(type.name, true, type.classLoader)
            }
        }
    }

    private var launchWifi: Closeable? = null

    private fun releaseLaunchWifi(lock: Closeable?) {
        if (lock != null && launchWifi === lock) {
            launchWifi = null
            lock.close()
        }
    }

    private fun primeViewerWifi(durationMs: Long): Closeable? {
        val radio = acquireViewerWifi() ?: return null
        launchWifi = radio
        lifecycleScope.launch {
            delay(durationMs)
            releaseLaunchWifi(radio)
        }
        return radio
    }

    internal fun confirmLink(host: String, launch: Intent, scanned: String?) {
        val code = launch.getStringExtra("pairing")?.trim()
        val key = if (scanned == null) PairingKey.parse(code) else null
        val port = launch.getIntExtra("port", RememberedDevices.DEFAULT_PORT)
        if (key != null) prepareViewer()
        releaseLaunchWifi(launchWifi)
        val wakeRadio = key != null && (privateLanLiteral(host) ||
            ViewerDial.pinnedLogin.matches(host, port, key.fingerprint))
        val radio = if (wakeRadio) primeViewerWifi(ViewerDial.LAUNCH_LIFETIME_MS) else null
        OynaDialog(this)
            .setTitle(getString(R.string.link_open_title, host))
            .setMessage(if (scanned != null) R.string.link_open_pair_body else R.string.link_open_body)
            .setPositiveButton(R.string.link_open_connect) { _, _ ->
                launch.putExtra(FirstFrameTrace.EXTRA_LINK_TAP_NS, System.nanoTime())
                if (key != null) launch.prepareDial(host, port, code)
                scanned?.let(ScannedHere::mark)
                startActivity(launch)
            }
            .setNegativeButton(android.R.string.cancel, null)
            .setOnDismissListener { releaseLaunchWifi(radio) }
            .show()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        outState.putInt(KEY_PLACE, place)
    }

    override fun onStart() {
        super.onStart()
        discovery.start()
    }

    override fun onResume() {
        super.onResume()
        visible = true
        DeviceCore.attach(this)
        openingId = null
        thisDevice.reload()
        renderDevices()
        if (!whatsNewChecked) {
            whatsNewChecked = true
            OnboardingPrefs.pendingWhatsNew(this)?.let { entry ->
                OnboardingPrefs.markWhatsNewShown(this, entry.id)
                OynaDialog(this)
                    .setTitle(entry.titleRes)
                    .setMessage(entry.bodyRes)
                    .setPositiveButton(android.R.string.ok, null)
                    .show()
            }
        }
    }

    override fun onPause() {
        visible = false
        previewRequests.cancel()
        super.onPause()
    }

    override fun onStop() {
        releaseLaunchWifi(launchWifi)
        discovery.stop()
        super.onStop()
    }

    override fun onDestroy() {
        releaseLaunchWifi(launchWifi)
        thisDevice.dispose()
        super.onDestroy()
    }

    fun thisDeviceTitle(): String = getString(
        if (resources.configuration.smallestScreenWidthDp >= 600) R.string.place_this_tablet else R.string.place_this_phone,
    )

    /** Switches between the three places: Devices, This device and Settings. */
    fun show(place: Int) {
        this.place = place
        if (place != R.id.place_devices) previewRequests.cancel()
        renderDevices()
    }

    private val settings by lazy { SettingsSheet(this) }
    fun openSettings() = show(R.id.place_settings)

    @Composable
    private fun Home() {
        val wide = resources.configuration.smallestScreenWidthDp >= 600
        val tabs = listOf(
            Triple(R.id.place_devices, R.drawable.ic_place_devices, getString(R.string.place_devices)),
            Triple(R.id.place_this_device, R.drawable.ic_place_this_device, thisDeviceTitle()),
            Triple(R.id.place_settings, R.drawable.ic_settings, getString(R.string.settings_title)),
        )
        if (adding && place == R.id.place_devices) AddSheet()
        Row(Modifier.fillMaxSize().safeDrawingPadding()) {
            if (wide) NavigationRail(windowInsets = WindowInsets(0)) {
                tabs.forEach { (id, icon, label) ->
                    NavigationRailItem(place == id, { show(id) }, { Icon(painterResource(icon), null) }, label = { Text(label) })
                }
            }
            Column(Modifier.weight(1f)) {
                Row(Modifier.fillMaxWidth().heightIn(min = 72.dp).padding(start = 20.dp, end = 16.dp),
                    verticalAlignment = Alignment.CenterVertically) {
                    Text(tabs.first { it.first == place }.third,
                        Modifier.weight(1f).semantics { heading() },
                        style = MaterialTheme.typography.headlineMedium)
                    if (place == R.id.place_devices) FilledTonalIconButton({ adding = true }, Modifier.size(48.dp),
                        shape = MaterialTheme.shapes.large) {
                        Icon(painterResource(R.drawable.ic_add), getString(R.string.this_device_add))
                    }
                }
                Box(Modifier.weight(1f)) {
                    when (place) {
                        R.id.place_this_device -> thisDevice.Screen()
                        R.id.place_settings -> settings.Screen()
                        else -> DevicesScreen(
                            devices,
                            onScan = ::startQrScan,
                            onAddress = { settings.openByAddress() },
                            onDismiss = {
                                OnboardingPrefs.setPermissionsBannerDismissed(this@ConnectActivity, true)
                                renderDevices()
                            },
                            onReview = {
                                startActivity(Intent(this@ConnectActivity, OnboardingActivity::class.java)
                                    .putExtra(OnboardingActivity.EXTRA_REPLAY, true)
                                    .putExtra(OnboardingActivity.EXTRA_START_STEP, OnboardingActivity.STEP_PERMISSIONS))
                            },
                            onAction = ::handleDeviceAction,
                        )
                    }
                }
                if (!wide) NavigationBar(windowInsets = WindowInsets(0)) {
                    tabs.forEach { (id, icon, label) ->
                        NavigationBarItem(place == id, { show(id) }, { Icon(painterResource(icon), null) }, label = { Text(label) })
                    }
                }
            }
        }
    }

    @Composable
    private fun AddSheet() = AddDeviceSheet(
        nearby = devices.cards.filterNot { it.known },
        onClose = { adding = false },
        onScan = ::startQrScan,
        onAdd = { handleDeviceAction(it, DeviceAction.Open) },
        onHelpOnce = {
            settings.helpOnce(cardsById.values.filterNot { it.known }.map { card -> card.name to { launchSession(card, "oneOff") } })
        },
        onAddress = { settings.openByAddress() },
        onShowCode = {
            show(R.id.place_this_device)
            thisDevice.showMyCode()
        },
    )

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
        val ready = PhoneDrop.nearby.associateBy { it.key }
        val shown = result.map { card ->
            val key = card.device?.publicKey?.toList()
            card.copy(drop = ready[key], screen = PhoneDrop.ready.firstOrNull { it.key == key })
        }
        val filesOnly = (ready - shown.mapNotNull { it.drop?.key }.toSet()).values.map { device ->
            Card("drop:" + device.key.hashCode(), device.name, null, null, known = true,
                device = trusted.firstOrNull { it.publicKey.toList() == device.key }, drop = device, screen = device)
        }
        // A reachable computer gets the first slot, then order by recency.
        return (shown + filesOnly).sortedWith(
            compareByDescending<Card> { it.nearby != null && !it.nearby.isLoginWindow }
                .thenByDescending { it.remembered?.lastUsed ?: 0L },
        )
    }

    private fun trustedNamed(name: String): TrustedDevice? =
        trusted.firstOrNull { it.name.equals(name, ignoreCase = true) || it.nickname?.equals(name, ignoreCase = true) == true }

    private fun renderDevices() {
        if (place != R.id.place_devices) return
        val all = cards()
        if (visible && !preparingViewer && all.any { it.known && it.device != null && it.nearby != null }) {
            prepareViewer()
            // Bound the radio hint to the first preview window. No socket
            // or authentication is started by this hint.
            if (launchWifi == null && all.any { it.pictureKey != null }) primeViewerWifi(850)
        }
        cardsById = all.associateBy { it.id }
        refreshPreviews(all)
        devices = DevicesUi(
            cards = all.map { card ->
                DeviceCardUi(
                    id = card.id,
                    name = card.name,
                    status = statusLine(card),
                    known = card.known,
                    mine = card.isMine,
                    paired = card.known && card.device != null,
                    handheld = card.isHandheld,
                    busy = openingId == card.id || wakingId == card.id,
                    online = card.nearby != null || card.filesOnly,
                    batteryKey = card.device?.takeIf { card.isMine }?.publicKey?.toList(),
                    shared = card.isMine && card.drop != null,
                    quick = card.isMine && card.drop != null && card.device?.platform in
                        listOf(Platform.WINDOWS, Platform.MAC_OS, Platform.ANDROID),
                    takesFiles = card.drop != null,
                    takesScreen = card.screen != null,
                    filesOnly = card.filesOnly,
                    loginWindow = card.nearby?.isLoginWindow == true,
                    canWake = card.known && card.nearby == null && card.device?.canWake == true,
                    removable = card.remembered != null,
                    preview = card.pictureKey?.let(previews::get),
                )
            },
            discoveryFailed = discoveryFailed,
            showPermissions = OnboardingPrefs.isDone(this) &&
                OnboardingPrefs.hasMissingPermissions(this) &&
                !OnboardingPrefs.isPermissionsBannerDismissed(this),
        )
    }

    /**
     * Asks the person's own nearby devices for a picture, each at most every
     * 30 s, one at a time per card, and only while this page is on screen.
     * Same limits as the Mac and iPhone: My Devices only, paired, not at the
     * login window. A picture that arrives after that stopped being true is
     * thrown away. A failure leaves the icon in place and is tried again later.
     */
    private fun refreshPreviews(all: List<Card>) {
        if (!visible || openingId != null) return
        val core = runCatching { DeviceCore.get(this) }.getOrNull() ?: return
        for (card in all) {
            val key = card.pictureKey ?: continue
            val id = card.id
            // Resolve the current address after the delay. Re-check ownership
            // before spending a decoder and again before showing the image.
            fun current() = cardsById[id]?.takeIf {
                visible && openingId == null && it.pictureKey == key && it.host != null
            }
            previewRequests.schedule(lifecycleScope, key, ::current) { target ->
                val host = target.host ?: return@schedule
                val picture = withContext(Dispatchers.IO) {
                    runCatching { ThumbnailFetcher.fetch(core, host, target.port, key.toByteArray()) }
                        .onFailure { Log.i(TAG, "thumbnail for $id failed: ${it.message}") }
                        .getOrNull()
                } ?: return@schedule
                if (current() == null) return@schedule
                val bitmap = withContext(Dispatchers.IO) {
                    runCatching { ThumbnailFetcher.decode(picture) }
                        .onFailure { Log.i(TAG, "thumbnail decode failed: ${it.message}") }
                        .getOrNull()
                }
                if (bitmap != null && current() != null) {
                    previews[key] = bitmap
                    renderDevices()
                }
            }
        }
    }

    private fun statusLine(card: Card): String {
        val state = when {
            openingId == card.id -> return getString(R.string.card_opening)
            wakingId == card.id -> return getString(R.string.card_waking)
            card.filesOnly -> return getString(R.string.drop_ready)
            card.nearby?.isLoginWindow == true -> getString(R.string.card_login_window)
            !card.known -> return getString(R.string.devices_nearby_tag)
            card.nearby != null -> getString(R.string.card_ready)
            card.directAddress != null -> return card.directAddress.orEmpty()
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

    private fun handleDeviceAction(id: String, action: DeviceAction) {
        val card = cardsById[id] ?: return
        when (action) {
            DeviceAction.Open -> {
                content.performHapticFeedback(HapticFeedbackConstants.CONTEXT_CLICK)
                open(card)
            }
            DeviceAction.Shared -> card.drop?.let { sharedItems.show(it) }
            DeviceAction.Quick -> card.drop?.let { QuickActions.choose(this, it, card.device?.platform) }
            DeviceAction.Listen -> {
                if (!card.isMine) return
                startForegroundService(Intent(this, ListenService::class.java)
                    .putExtra("host", card.host ?: return).putExtra("port", card.port)
                    .putExtra("key", card.device?.publicKey ?: return).putExtra("name", card.name))
            }
            DeviceAction.Wake -> wake(card)
            DeviceAction.SendFiles -> card.drop?.let(::pickPhoto) ?: launchSession(card, "sendFiles")
            DeviceAction.ShowHere -> card.screen?.let(thisDevice::showOn)
            DeviceAction.Rename -> card.device?.let(thisDevice::rename)
            DeviceAction.Access -> card.device?.let(thisDevice::showAccess)
            // A paired device is asked about first and leaves the trust store;
            // an address opened before is only a line in this list.
            DeviceAction.Remove -> if (card.device != null) thisDevice.confirmRemove(card.device) { forget(card) } else forget(card)
        }
    }

    private fun forget(card: Card) {
        card.remembered?.let(remembered::forget)
        card.device?.let { previews.remove(it.publicKey.toList()) }
        publishShortcuts()
        renderDevices()
    }

    /** One primary action per card: open a known device, add a nearby one (F2, F3). */
    private fun open(card: Card) {
        if (wakingId == card.id) return
        if (card.filesOnly) return card.drop?.let(::pickPhoto) ?: Unit
        if (card.directAddress != null) return launchSession(card)
        if (card.known && card.nearby == null && card.device?.canWake == true) {
            wake(card)
            return
        }
        if (card.known && card.nearby == null) {
            OynaDialog(this)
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
            content.postDelayed({ finishWake(card.id, card.name) }, WAKE_TIMEOUT_MS)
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

    private fun Intent.prepareDial(host: String, port: Int, code: String? = null) {
        val identity = DeviceCore.opened() ?: return
        // A confirmed stream replaces the card immediately. Let the new
        // SurfaceView latch without competing with a window transition.
        addFlags(Intent.FLAG_ACTIVITY_NO_ANIMATION)
        val wifi = launchWifi.also { launchWifi = null }
        val ticket = ViewerDial.pending.begin(host, port, identity, code, wifi,
            applicationContext::viewerWifiNetwork) { acquireViewerWifi() }
        putExtra(ViewerDial.EXTRA_TICKET, ticket)
        prepareViewer()
    }

    /** [purpose] is a yes/no extra of [MainActivity]: "oneOff" to help someone once, "sendFiles" to pick files first. */
    private fun launchSession(card: Card, purpose: String? = null) {
        val tapNs = System.nanoTime()
        if (ListenService.source.value != null) stopService(Intent(this, ListenService::class.java))
        val host = card.host ?: return
        val serviceName = card.nearby?.serviceName ?: card.remembered?.serviceName
        openingId = card.id
        // Discovery already resolved the endpoint. Avoid another trust
        // lookup, preview refresh and full card sort on the tap path.
        devices = devices.copy(cards = devices.cards.map {
            if (it.id == card.id) it.copy(busy = true, status = getString(R.string.card_opening)) else it
        })
        startActivity(
            Intent(this, MainActivity::class.java)
                .putExtra(FirstFrameTrace.EXTRA_TAP_NS, tapNs)
                .putExtra("host", host)
                .putExtra("port", card.port)
                .putExtra("name", card.name)
                .putExtra("serviceName", serviceName)
                .putExtra("add", !card.known)
                .apply {
                    if (purpose != null) putExtra(purpose, true)
                    else if (card.known && card.device != null) prepareDial(host, card.port)
                },
        )
        if (card.known) {
            remembered.remember(RememberedDevices.Entry(card.name, host, card.port, serviceName))
            publishShortcuts()
        }
    }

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
        /** Opens the QR scanner. It only opens the camera, so it is harmless from another app. */
        const val ACTION_SCAN_QR = "oyna.abugeek.mobile.SCAN_QR"
        private const val EXTRA_DEVICE = "device"
        private const val SHORTCUT_WAIT_MS = 3_000L
        private const val MAX_SHORTCUTS = 4
    }
}
