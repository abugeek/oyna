package oyna.abugeek.mobile

import android.annotation.SuppressLint
import android.app.Activity
import android.app.Application
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.util.Log
import android.webkit.MimeTypeMap
import android.widget.Toast
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.DeviceKind
import uniffi.oyna_core_ffi.DropContent
import uniffi.oyna_core_ffi.DropCue
import uniffi.oyna_core_ffi.DropEnd
import uniffi.oyna_core_ffi.DropEvent
import uniffi.oyna_core_ffi.DropFailure
import uniffi.oyna_core_ffi.DropFile
import uniffi.oyna_core_ffi.DropListener
import uniffi.oyna_core_ffi.DropPeer
import uniffi.oyna_core_ffi.DropPhase
import uniffi.oyna_core_ffi.DropReceiver
import uniffi.oyna_core_ffi.DropReceiving
import uniffi.oyna_core_ffi.DropSendEvent
import uniffi.oyna_core_ffi.DropSendListener
import uniffi.oyna_core_ffi.DropSender
import uniffi.oyna_core_ffi.DropSide
import uniffi.oyna_core_ffi.readDropAdvertisement

/** A device this phone knows that takes files, or a screen, right now. */
internal data class DropDevice(val key: List<Byte>, val name: String, val host: String, val port: Int, val mine: Boolean)

/**
 * Drop on this phone: being found, finding others, and the moment itself. It
 * runs while any of the app's screens is open.
 *
 * Who may send is decided in Rust on the receiving side. This only shows what
 * it is told and passes the person's hand on. Main thread only.
 */
@SuppressLint("StaticFieldLeak") // The screen in front is forgotten when it goes.
internal object PhoneDrop : Application.ActivityLifecycleCallbacks {
    /** My Devices and Saved that can be reached now, by name. */
    var ready by mutableStateOf(emptyList<DropDevice>())
        private set
    /** My Devices among them: a photo goes to these. */
    val nearby get() = ready.filter { it.mine }
    var receives by mutableStateOf(true)
        private set
    var onNearby: () -> Unit = {}

    private const val TAG = "OynaDrop"
    private const val PREFS = "oyna_settings"
    private const val OFF_KEY = "receiving_off"
    private const val ASKED_KEY = "drop_asked_bluetooth"
    private val main = Handler(Looper.getMainLooper())
    private val scope: CoroutineScope = MainScope()

    private var app: Application? = null
    private var front: Activity? = null
    private var open = 0
    /** The system's photo picker covers the app, which is still in use. */
    var picking = false

    private var core: Core? = null
    private var network: DropNearby? = null
    private var radio: DropRadio? = null
    private var noticing: Job? = null
    private var receiver: DropReceiver? = null
    private var powerUpdates: Job? = null
    private val lowPower = mutableSetOf<List<Byte>>()
    private val readings = mutableMapOf<List<Byte>, Pair<Long, Int>>()

    fun previousBattery(key: List<Byte>): Pair<Int, Long>? {
        val (whenRead, reading) = readings[key] ?: return null
        val minutes = (android.os.SystemClock.elapsedRealtime() - whenRead) / 60_000
        return if (minutes < 1440 && (reading and 255) <= 100) reading to minutes else null
    }

    fun publish(target: DropDevice, mode: Int, name: String = "", data: ByteArray = byteArrayOf()): Boolean =
        runCatching { receiver?.publishShared(target.key.toByteArray(), mode.toUByte(), name, data) != null }.getOrDefault(false)

    suspend fun shared(target: DropDevice, item: String): ByteArray? {
        val source = nearby.firstOrNull { it.key == target.key } ?: return null
        val current = core ?: return null
        return withContext(Dispatchers.IO) {
            runCatching { current.readShared(source.host, source.port.toUShort(), source.key.toByteArray(), item) }.getOrNull()
        }
    }

    suspend fun battery(key: List<Byte>): Int? {
        val device = ready.firstOrNull { it.mine && it.key == key } ?: return null
        val core = core ?: return null
        val now = android.os.SystemClock.elapsedRealtime()
        readings[key]?.let { if (now - it.first < 60_000) return it.second }
        val value = withContext(Dispatchers.IO) {
            runCatching { core.readBattery(device.host, device.port.toUShort(), key.toByteArray()).toInt() }.getOrNull()
        } ?: return null
        if (device !in ready) return null
        val last = readings[key]
        val level = value and 255
        if (last == null || now - last.first > 180_000 || level >= 25) lowPower.remove(key)
        if (level <= 20 && lowPower.add(key) && last != null && now - last.first <= 180_000 &&
            (last.second and 255) in 21..100 && (value shr 8) == 2) {
            front?.let { Toast.makeText(it, it.getString(R.string.device_low_power, device.name), Toast.LENGTH_LONG).show() }
        }
        readings[key] = now to value
        return value
    }

    private fun localBattery(): UShort {
        val intent = app?.registerReceiver(null, android.content.IntentFilter(Intent.ACTION_BATTERY_CHANGED))
            ?: return 255u
        if (!intent.getBooleanExtra("present", true)) return 0x1ffu
        val level = intent.getIntExtra("level", -1)
        val scale = intent.getIntExtra("scale", 0)
        val percent = if (scale > 0 && level in 0..scale) (level * 100L / scale).toInt() else 255
        val state = when (intent.getIntExtra("status", 0)) {
            android.os.BatteryManager.BATTERY_STATUS_CHARGING -> 3
            android.os.BatteryManager.BATTERY_STATUS_FULL -> 4
            else -> if (intent.getIntExtra("plugged", 0) != 0) 5 else 2
        }
        return ((state shl 8) or percent).toUShort()
    }
    private var running: Job? = null
    private var spots = emptyList<DropSpot>()
    private var resolving: Job? = null
    private var ownId: List<Byte>? = null
    private var midnight: Job? = null

    private var moment: DropMoment? = null
    private var closing: Job? = null
    private var incoming: ULong? = null
    /** The question on the screen is about a screen, not files. */
    private var asksScreen = false
    private var outgoing: Outgoing? = null
    /** Gets this phone's screen once Android allows the recording. */
    var screenFor: DropDevice? = null
    /** Asking to show it. The person may leave the app meanwhile, so [stop] keeps it. */
    private var showing: DropSender? = null
    /** Looks for the nearest device until the person picks one. */
    private var seeking: Job? = null

    /** [key] is nobody yet, while the nearest device is still looked for. */
    private class Outgoing(var key: List<Byte>?) {
        var file: File? = null
        var picture: DropPicture? = null
        var sender: DropSender? = null
        /** Tells the events of one connection from those of the next. */
        var attempt = 0
        var connected = false
        var retry: Job? = null
    }

    // MARK: Which screen is in front

    /** Follows the app's screens from now on. Call it before the first one starts. */
    fun attach(activity: Activity) {
        if (app != null) return
        app = activity.application.also { it.registerActivityLifecycleCallbacks(this) }
        receives = !activity.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(OFF_KEY, false)
    }

    override fun onActivityStarted(activity: Activity) {
        open++
        front = activity
        main.removeCallbacks(stopLater)
        start()
    }

    override fun onActivityResumed(activity: Activity) {
        front = activity
        UniversalClipboard.resume(activity)
        // The person may just have allowed Bluetooth.
        if (noticing == null) beNoticed()
    }

    override fun onActivityStopped(activity: Activity) {
        // The next screen starts a moment later, and a turned one starts again.
        if (--open == 0) {
            if (!activity.isChangingConfigurations) UniversalClipboard.background()
            main.postDelayed(stopLater, if (picking) 120_000 else 700)
        }
    }

    override fun onActivityDestroyed(activity: Activity) {
        if (moment?.activity === activity) leave()
        if (front === activity) front = null
    }

    override fun onActivityCreated(activity: Activity, state: Bundle?) = Unit
    override fun onActivityPaused(activity: Activity) = UniversalClipboard.pause(activity)
    override fun onActivitySaveInstanceState(activity: Activity, state: Bundle) = Unit

    private val stopLater = Runnable { stop() }

    // MARK: Being found and finding

    private fun start() {
        val app = app ?: return
        if (running != null) return
        running = scope.launch {
            val opened = withContext(Dispatchers.IO) {
                runCatching { DeviceCore.get(app) }.onFailure { Log.w(TAG, "no device core", it) }.getOrNull()
            }
            if (opened == null) {
                running = null
                return@launch
            }
            core = opened
            network = DropNearby(app, ::found).also { it.search() }
            radio = DropRadio(app)
            listen()
            // The app was closed between saving a file and handing it on.
            val old = inbox(app).listFiles { file -> !file.isHidden && System.currentTimeMillis() - file.lastModified() > 60_000 }
            if (!old.isNullOrEmpty()) deliver(app, old.toList())
        }
    }

    fun stop() {
        running?.cancel()
        running = null
        midnight?.cancel()
        network?.publish(null, 0)
        network?.stopSearch()
        network = null
        noticing?.cancel()
        noticing = null
        radio?.broadcast(null)
        powerUpdates?.cancel()
        readings.clear()
        lowPower.clear()
        app?.let(UniversalClipboard::stop)
        receiver?.stop()
        receiver = null
        leave()
        radio = null
        core = null
    }

    private fun listen() {
        val app = app ?: return
        val core = core ?: return
        try {
            receiver = core.startDropReceiver(inbox(app).path, object : DropListener {
                override fun onDrop(id: ULong, event: DropEvent) { main.post { heard(id, event) } }
                override fun onReceiverStopped() {
                    main.postDelayed({
                        if (receiver != null) {
                            UniversalClipboard.stop(app)
                            receiver = null
                            listen()
                        }
                    }, 500)
                }
            }).also { UniversalClipboard.start(app, it) }
            advertise()
        } catch (error: Exception) {
            Log.w(TAG, "cannot receive", error)
        }
    }

    fun receive(on: Boolean) {
        receives = on
        app?.getSharedPreferences(PREFS, Context.MODE_PRIVATE)?.edit()?.putBoolean(OFF_KEY, !on)?.apply()
        advertise()
    }

    private fun advertise() {
        val receiver = receiver ?: return
        powerUpdates?.cancel()
        if (receives) powerUpdates = scope.launch {
            while (true) {
                receiver.setBattery(localBattery())
                delay(60_000)
            }
        }
        receiver.setReceiving(if (receives) DropReceiving.KNOWN else DropReceiving.OFF)
        UniversalClipboard.update()
        val tablet = (app?.resources?.configuration?.smallestScreenWidthDp ?: 0) >= 600
        val advertisement = receiver.advertisement(if (tablet) "Tablet" else "Phone")
        ownId = advertisement?.let { readDropAdvertisement(it.txt)?.rid?.toList() }
        network?.publish(advertisement, receiver.port().toInt())
        beNoticed()
        // The id changes at midnight UTC.
        midnight?.cancel()
        midnight = scope.launch {
            delay(86_400_000 - System.currentTimeMillis() % 86_400_000 + 1_000)
            advertise()
        }
    }

    private fun found(spots: List<DropSpot>) {
        this.spots = spots
        resolving?.cancel()
        resolving = scope.launch { resolve(spots) }
    }

    /** Names the devices behind the changing ids. */
    private suspend fun resolve(spots: List<DropSpot>) {
        val core = core ?: return
        val devices = mutableMapOf<List<Byte>, DropDevice>()
        var again = false
        for (spot in spots) {
            if (spot.rid == ownId) continue
            val found = withContext(Dispatchers.IO) {
                runCatching { core.identifyDropDevice(spot.rid.toByteArray(), spot.host, spot.port.toUShort()) }
                    .onFailure { Log.w(TAG, "cannot identify a device", it) }.getOrNull()
            } ?: continue
            again = again || found.again
            val device = found.device ?: continue
            val key = device.publicKey.toList()
            devices[key] = DropDevice(key, device.nickname?.takeIf { it.isNotBlank() } ?: device.name,
                spot.host, spot.port, device.kind == DeviceKind.PERSONAL)
        }
        val personal = withContext(Dispatchers.IO) {
            runCatching { core.myDevices().map { it.publicKey.toList() }.toSet() }.getOrDefault(emptySet())
        }
        readings.keys.retainAll(personal)
        lowPower.retainAll(devices.filterValues { it.mine }.keys)
        ready = devices.values.sortedBy { it.name.lowercase() }
        UniversalClipboard.peers()
        onNearby()
        if (outgoing?.connected == false) connect()
        if (again) {
            delay(3_000)
            resolve(spots)
        }
    }

    /** The person added, renamed or removed a device. */
    fun refresh() = found(spots)

    /** Lets My Devices tell how near this phone is, once Bluetooth is allowed. */
    private fun beNoticed() {
        noticing?.cancel()
        noticing = null
        val radio = radio ?: return
        if (!receives || receiver == null) return radio.broadcast(null)
        if (!radio.isAllowed) return
        noticing = scope.launch {
            while (true) {
                val beacon = core?.dropBeacon() ?: return@launch
                radio.broadcast(beacon.uuid)
                delay(beacon.secondsLeft.toLong() * 1_000)
            }
        }
    }

    /** Asks for Bluetooth once, and only someone with devices to tell apart. */
    private suspend fun askForBluetooth() {
        val core = core ?: return
        val activity = front ?: return
        val prefs = activity.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        if (!DropRadio.canAsk || radio?.isAllowed != false || prefs.getBoolean(ASKED_KEY, false)) return
        val several = withContext(Dispatchers.IO) {
            runCatching { core.trustedDevices().count { it.kind == DeviceKind.PERSONAL } > 1 }.getOrDefault(false)
        }
        if (!several) return
        prefs.edit().putBoolean(ASKED_KEY, true).apply()
        activity.requestPermissions(DropRadio.NEEDS, 0)
    }

    // MARK: Sending

    /**
     * Opens the moment with this photo at the bottom of the gap. Without a
     * device, it is for the nearest one.
     */
    fun send(photo: Uri, device: DropDevice?) {
        if (moment != null && closing == null) return
        drop()
        val sending = Outgoing(device?.key)
        val moment = open(DropSide.SENDER, device?.name.orEmpty()) ?: return
        outgoing = sending
        moment.onCue = ::sending
        moment.onMotion = { outgoing?.sender?.moved(it) }
        if (device != null) moment.title = say(R.string.drop_looking, device.name) else seekNearest()
        scope.launch {
            val read = withContext(Dispatchers.IO) {
                runCatching { keep(moment.activity, photo).let { it to DropPicture(it) } }
                    .onFailure { Log.w(TAG, "cannot read the photo", it) }.getOrNull()
            }
            if (outgoing !== sending) return@launch
            if (read == null) return@launch stopped(DropFailure.BAD_FILES)
            sending.file = read.first
            sending.picture = read.second
            moment.show(read.second.image)
            connect()
            askForBluetooth()
        }
    }

    /** The photo as the file it is, in its own format: Rust reads it from a path. */
    private fun keep(context: Context, photo: Uri): File {
        if (photo.authority == context.packageName + ".camera") {
            val input = File(context.cacheDir, "requested-photo").resolve(photo.lastPathSegment ?: throw IOException())
            val folder = File(context.cacheDir, "drop").apply { mkdirs() }
            val file = File.createTempFile("Oyna-", ".jpg", folder)
            try {
                val bitmap = DropPicture.load(input, 4096)
                file.outputStream().use { if (!bitmap.compress(android.graphics.Bitmap.CompressFormat.JPEG, 92, it)) throw IOException() }
                return file
            } finally { input.delete() }
        }
        val name = context.contentResolver.query(photo, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        }
        val folder = File(context.cacheDir, "drop").apply { deleteRecursively(); mkdirs() }
        // Another app chose this name.
        val file = File(folder, File(name.orEmpty()).name.trimStart('.').ifBlank { "photo.jpg" })
        val input = context.contentResolver.openInputStream(photo) ?: throw IOException("no such photo")
        input.use { from -> file.outputStream().use { from.copyTo(it) } }
        return file
    }

    /** Follows the nearest device until the person takes the photo or picks one. */
    private fun seekNearest() {
        val began = System.currentTimeMillis()
        tell(say(R.string.drop_looking_any), "")
        seeking = scope.launch {
            // Shared from another app, Oyna may still be opening.
            while (core == null || radio == null) delay(50)
            val near = core?.dropNearness() ?: return@launch
            val ours = core?.dropBeacon()?.uuid ?: return@launch
            while (moment?.isOver == false) {
                radio?.listen(ours) { uuid, strength -> near.heard(uuid, strength.toShort()) }
                val ready = nearby
                Log.d(TAG, "near: ${ready.map { near.level(it.key.toByteArray()) ?: "-" }} dBm")
                val nearest = near.nearest(ready.map { it.key.toByteArray() })?.toList()
                val device = ready.firstOrNull { it.key == nearest }
                if (device != null) {
                    pick(device)
                } else if (outgoing?.key == null && System.currentTimeMillis() - began > 1_500) {
                    // The network has had time to show them all.
                    when {
                        ready.size == 1 -> pick(ready[0])
                        ready.isEmpty() -> tell(say(R.string.drop_open_any), say(R.string.drop_open_there_detail))
                        radio?.hears == true -> tell(say(R.string.drop_bring_close), say(R.string.drop_or_choose))
                        else -> tell(say(R.string.drop_choose_device), "")
                    }
                }
                delay(200)
            }
        }
    }

    private fun stopSeeking() {
        seeking?.cancel()
        seeking = null
        radio?.stopListening()
    }

    /** The person's own choice: from now on being near changes nothing. */
    fun choose(device: DropDevice) {
        stopSeeking()
        pick(device)
    }

    private fun pick(device: DropDevice) {
        val sending = outgoing ?: return
        val moment = moment ?: return
        if (sending.key == device.key || (moment.phase != DropPhase.APART && moment.phase != DropPhase.TOGETHER)) return
        disconnect()
        sending.key = device.key
        moment.peer = device.name
        tell(say(R.string.drop_looking, device.name), "")
        moment.change { setNear(false) }
        connect()
    }

    private fun disconnect() {
        outgoing?.run {
            retry?.cancel()
            sender?.cancel()
            sender = null
            connected = false
            attempt++
        }
    }

    private fun connect() {
        val sending = outgoing ?: return
        if (sending.sender != null || sending.picture == null || moment?.isOver != false) return
        val key = sending.key ?: return
        val device = nearby.firstOrNull { it.key == key } ?: return waitForIt()
        val attempt = ++sending.attempt
        sending.sender = runCatching {
            core?.startDrop(device.host, device.port.toUShort(), device.key.toByteArray(), object : DropSendListener {
                override fun onSend(event: DropSendEvent) {
                    main.post { if (outgoing === sending && sending.attempt == attempt) heard(event) }
                }
            })
        }.onFailure { Log.w(TAG, "cannot start", it) }.getOrNull()
        if (sending.sender == null) waitForIt()
    }

    /** The other device is not there, or its Oyna is closed. */
    private fun waitForIt() {
        val sending = outgoing ?: return
        sending.retry?.cancel()
        sending.retry = scope.launch {
            delay(1_200)
            val moment = moment
            if (outgoing !== sending || sending.connected || moment == null || moment.isOver) return@launch
            tell(say(R.string.drop_open_there, moment.peer), say(R.string.drop_open_there_detail))
            connect()
        }
    }

    private fun sending(cue: DropCue) {
        val sending = outgoing ?: return
        val moment = moment ?: return
        when (cue) {
            DropCue.MEET -> tell(say(R.string.drop_push), say(R.string.drop_to, moment.peer))
            DropCue.SEND -> {
                stopSeeking()
                tell(say(R.string.drop_sending), "")
                val file = sending.file ?: return stopped(DropFailure.BAD_FILES)
                val sender = sending.sender ?: return stopped(DropFailure.UNREACHABLE)
                runCatching { sender.send(listOf(DropFile(file.name, file.path))) }
                    .onFailure { Log.w(TAG, "cannot send", it); stopped(DropFailure.BAD_FILES) }
            }
            DropCue.SAVED -> {
                tell(say(R.string.drop_saved_on, moment.peer), "")
                finish(2_200)
            }
            else -> Unit
        }
    }

    private fun heard(event: DropSendEvent) {
        val sending = outgoing ?: return
        val moment = moment ?: return
        when (event) {
            is DropSendEvent.Connected -> {
                sending.connected = true
                sending.retry?.cancel()
                moment.peer = nameOf(event.peer)
                sending.picture?.let {
                    sending.sender?.near(DropContent.PHOTOS, 1u, it.grid)
                    sending.sender?.preview(it.preview)
                }
                moment.change { setNear(true) }
            }
            is DropSendEvent.Saved -> moment.change { saved() }
            is DropSendEvent.Failed -> {
                sending.sender = null
                sending.connected = false
                stopped(event.reason)
            }
            else -> Unit
        }
    }

    private fun stopped(reason: DropFailure) {
        val moment = moment ?: return
        val sent = moment.phase == DropPhase.FLYING || moment.phase == DropPhase.LANDED
        moment.change { failed() }
        when (reason) {
            DropFailure.UNREACHABLE, DropFailure.STOPPED, DropFailure.CANCELLED -> {
                if (sent) tell(say(R.string.drop_not_arrived), say(R.string.drop_again, moment.peer))
                return waitForIt()
            }
            DropFailure.BAD_FILES -> tell(say(R.string.drop_bad_photo), "")
            DropFailure.DECLINED -> tell(say(R.string.drop_said_no, moment.peer), "")
            DropFailure.NOT_ALLOWED -> tell(say(R.string.drop_not_allowed, moment.peer), "")
            DropFailure.BUSY -> tell(say(R.string.drop_busy, moment.peer), say(R.string.drop_busy_detail))
            DropFailure.TOO_LARGE -> tell(say(R.string.drop_too_large, moment.peer), "")
            DropFailure.NO_SPACE -> tell(say(R.string.drop_no_space, moment.peer), "")
        }
        moment.isOver = true
    }

    // MARK: Showing this phone's screen

    /**
     * Asks [device] to open this phone's screen, which is already shared. With
     * [started], it is shared only for this and stops again after a no.
     */
    fun show(device: DropDevice, started: Boolean) {
        val activity = front ?: return
        val context = activity.applicationContext
        val core = core
        showing?.cancel()
        var asking: DropSender? = null
        val waiting = OynaDialog(activity).setTitle(say(R.string.show_asking, device.name)).setMessage(say(R.string.show_asking_detail))
            .setCancelable(false).setNegativeButton(android.R.string.cancel) { _, _ -> asking?.cancel() }
        fun ended(failure: DropFailure?) {
            if (showing === asking) showing = null
            // Its screen may be gone by now.
            runCatching { waiting.dismiss() }
            if (failure == null) return Toast.makeText(context, context.getString(R.string.show_opening, device.name), Toast.LENGTH_LONG).show()
            if (started && ScreenHostService.viewerName == null) {
                context.startService(Intent(context, ScreenHostService::class.java).setAction(ScreenHostService.ACTION_STOP))
            }
            if (failure == DropFailure.CANCELLED) return
            val no = failure == DropFailure.DECLINED
            runCatching {
                OynaDialog(front ?: return)
                    .setTitle(say(if (no) R.string.drop_said_no else R.string.show_failed, device.name))
                    .setMessage(if (no) "" else say(R.string.show_failed_detail))
                    .setPositiveButton(android.R.string.ok, null).show()
            }
        }
        waiting.show()
        asking = runCatching {
            core?.startDrop(device.host, device.port.toUShort(), device.key.toByteArray(), object : DropSendListener {
                override fun onSend(event: DropSendEvent) {
                    main.post {
                        when (event) {
                            is DropSendEvent.Saved -> ended(null)
                            is DropSendEvent.Failed -> ended(event.reason)
                            else -> Unit
                        }
                    }
                }
            })
        }.onFailure { Log.w(TAG, "cannot ask", it) }.getOrNull()
        showing = asking ?: return ended(DropFailure.UNREACHABLE)
        asking?.show(RememberedDevices.DEFAULT_PORT.toUShort())
    }

    // MARK: Receiving

    private var requesting = false

    fun request(device: DropDevice, code: Int) {
        val core = core ?: return
        if (requesting || !device.mine || device !in nearby) return
        requesting = true
        scope.launch {
            val accepted = withContext(Dispatchers.IO) {
                runCatching { core.requestAction(device.host, device.port.toUShort(), device.key.toByteArray(), code.toUByte()) }.getOrDefault(false)
            }
            requesting = false
            front?.let { Toast.makeText(it, if (accepted) R.string.quick_ok else R.string.quick_no, Toast.LENGTH_LONG).show() }
        }
    }

    private fun heard(id: ULong, event: DropEvent) {
        when (event) {
            // Also for one that came while something else was on the screen.
            is DropEvent.Action -> {
                val current = receiver ?: return
                QuickActions.receive(front, event.code.toInt(), event.peer.name,
                    nearby.firstOrNull { it.key == event.peer.publicKey.toList() },
                    { receiver === current && current.claimAction(id) }, { current.answer(id, it) })
            }
            is DropEvent.Saved -> saved(event.names, moment.takeIf { incoming == id })
            is DropEvent.Near -> if (show(id, event.peer)) {
                event.grid?.let(DropPicture::fromGrid)?.let { moment?.show(it) }
                moment?.change { setNear(true) }
            }
            is DropEvent.Offer -> if (show(id, event.peer)) moment?.let { moment ->
                if (event.ask) {
                    moment.asks = true
                    moment.change { setNear(true) }
                    tell(
                        if (event.items.size == 1) say(R.string.drop_wants_one, moment.peer)
                        else say(R.string.drop_wants_many, moment.peer, event.items.size),
                        if (event.items.any { it.risky }) say(R.string.drop_risky) else "",
                    )
                } else moment.change { offered() }
            }
            is DropEvent.Show -> if (show(id, event.peer)) moment?.let { moment ->
                moment.asks = true
                asksScreen = true
                moment.change { setNear(true) }
                tell(say(R.string.show_wants, moment.peer), "")
            } else receiver?.answer(id, false)
            // Only ever after the person's yes.
            is DropEvent.Open -> if (incoming == id) moment?.let { moment ->
                val activity = moment.activity
                val name = moment.peer
                drop()
                activity.startActivity(
                    Intent(activity, MainActivity::class.java)
                        .putExtra("host", event.host).putExtra("port", event.port.toInt()).putExtra("name", name),
                )
            }
            else -> if (incoming == id) moment?.let { follow(event, it) }
        }
    }

    private fun follow(event: DropEvent, moment: DropMoment) {
        when (event) {
            is DropEvent.Gone -> {
                moment.change { setNear(false) }
                finish(700)
            }
            is DropEvent.Moved -> moment.change { peerMoved(event.movement) }
            is DropEvent.Preview -> scope.launch {
                val image = withContext(Dispatchers.Default) { runCatching { DropPicture.load(event.jpeg, 640) }.getOrNull() }
                if (image != null && this@PhoneDrop.moment === moment) moment.show(image)
            }
            is DropEvent.Progress -> moment.change { setReceived(event.received.toFloat() / maxOf(event.total, 1uL).toFloat()) }
            is DropEvent.Ended -> {
                moment.asks = false
                val began = moment.phase == DropPhase.FLYING || moment.phase == DropPhase.LANDED
                moment.change { failed() }
                val quiet = !began || event.reason == DropEnd.SENDER_CANCELLED || event.reason == DropEnd.DECLINED
                tell(if (quiet) "" else say(R.string.drop_not_arrived), "")
                finish(if (quiet) 700 else 2_200)
            }
            else -> Unit
        }
    }

    /** Whether this Drop is the one on the screen, opening it when there is room. */
    private fun show(id: ULong, peer: DropPeer): Boolean {
        if (incoming == id && moment != null) {
            closing?.cancel()
            closing = null
            return true
        }
        if (moment != null && closing == null) return false
        drop()
        val name = nameOf(peer)
        val moment = open(DropSide.RECEIVER, name) ?: return false
        incoming = id
        moment.title = say(R.string.drop_from, name)
        return true
    }

    private fun nameOf(peer: DropPeer) = ready.firstOrNull { it.key == peer.publicKey.toList() }?.name ?: peer.name

    fun answer(yes: Boolean) {
        val id = incoming ?: return
        val moment = moment ?: return
        moment.asks = false
        receiver?.answer(id, yes)
        // A screen has nothing to catch: it opens as soon as Rust says so.
        if (yes && !asksScreen) {
            tell(say(R.string.drop_from, moment.peer), "")
            moment.change { offered() }
        }
    }

    private fun saved(names: List<String>, moment: DropMoment?) {
        val app = app ?: return
        val files = names.map { File(inbox(app), it) }
        scope.launch {
            if (moment != null) {
                // Before it is moved away.
                val image = withContext(Dispatchers.IO) { runCatching { DropPicture.load(files.first(), 2048) }.getOrNull() }
                if (image != null && this@PhoneDrop.moment === moment) moment.show(image)
            }
            val place = deliver(app, files)
            askForBluetooth()
            if (moment == null || this@PhoneDrop.moment !== moment) return@launch
            moment.onCue = { cue ->
                if (cue == DropCue.SAVED) {
                    tell(say(place), say(R.string.drop_from, moment.peer))
                    finish(3_000)
                }
            }
            moment.change { saved() }
        }
    }

    // MARK: Where files go

    /** Finished files wait here for a moment on their way to the gallery. */
    private fun inbox(context: Context) = File(context.filesDir, "received").apply { mkdirs() }

    /** Photos and videos go to the gallery, everything else to Downloads. Returns the words for it. */
    private suspend fun deliver(context: Context, files: List<File>): Int = withContext(Dispatchers.IO) {
        val inGallery = files.map { file ->
            val type = MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "application/octet-stream"
            val (collection, folder) = when {
                type.startsWith("image/") -> MediaStore.Images.Media.EXTERNAL_CONTENT_URI to Environment.DIRECTORY_PICTURES
                type.startsWith("video/") -> MediaStore.Video.Media.EXTERNAL_CONTENT_URI to Environment.DIRECTORY_MOVIES
                else -> MediaStore.Downloads.EXTERNAL_CONTENT_URI to Environment.DIRECTORY_DOWNLOADS
            }
            val isMedia = folder != Environment.DIRECTORY_DOWNLOADS
            when {
                publish(context, file, type, collection, folder) -> isMedia
                // The gallery takes only the kinds it knows.
                else -> !(isMedia && publish(context, file, type, MediaStore.Downloads.EXTERNAL_CONTENT_URI, Environment.DIRECTORY_DOWNLOADS))
            }
        }
        if (inGallery.all { it }) R.string.drop_saved_gallery else R.string.drop_saved_downloads
    }

    /** The file stays in the inbox, to be tried again, when it can't be copied. */
    private fun publish(context: Context, file: File, type: String, collection: Uri, folder: String): Boolean {
        val resolver = context.contentResolver
        var target: Uri? = null
        return try {
            val values = ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, file.name)
                put(MediaStore.MediaColumns.MIME_TYPE, type)
                put(MediaStore.MediaColumns.RELATIVE_PATH, "$folder/Oyna")
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
            target = resolver.insert(collection, values) ?: throw IOException("no place for it")
            val output = resolver.openOutputStream(target) ?: throw IOException("cannot write")
            output.use { to -> file.inputStream().use { it.copyTo(to) } }
            resolver.update(target, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
            file.delete()
            true
        } catch (error: Exception) {
            Log.w(TAG, "cannot hand a file on", error)
            target?.let { runCatching { resolver.delete(it, null, null) } }
            false
        }
    }

    // MARK: The moment

    private fun open(side: DropSide, peer: String): DropMoment? {
        val activity = front?.takeUnless { it.isFinishing || it.isDestroyed } ?: return null
        return DropMoment(activity, side, peer, scope).also {
            moment = it
            it.open()
        }
    }

    private fun say(id: Int, vararg args: Any): String = (moment?.activity ?: front ?: app)?.getString(id, *args).orEmpty()

    private fun tell(title: String, detail: String) {
        moment?.title = title
        moment?.detail = detail
    }

    private fun finish(after: Long) {
        closing?.cancel()
        closing = scope.launch {
            delay(after)
            closing = null
            drop()
        }
    }

    /** The person closed the moment. */
    fun leave() {
        incoming?.let { receiver?.cancel(it) }
        drop()
    }

    private fun drop() {
        closing?.cancel()
        closing = null
        stopSeeking()
        disconnect()
        outgoing?.file?.delete()
        outgoing = null
        incoming = null
        asksScreen = false
        moment?.close()
        moment = null
    }
}
