package oyna.abugeek.mobile

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.NetworkInterface
import kotlin.concurrent.thread

/** One Oyna device found on the local network. */
data class NearbyHost(
    val serviceName: String,
    val host: String,
    val port: Int,
    /** The name the device advertised, when it advertises one (Android hosts do). */
    val advertisedName: String?,
    /** Today's anonymous advertising id; only a trusted device can resolve it. */
    val rid: ByteArray?,
    val isLoginWindow: Boolean,
) {
    val label: String get() = advertisedName ?: serviceName
}

/**
 * The devices found so far. mDNS says when one is gone; a device found only by
 * the UDP probe is dropped once it stops answering. Each change returns whether
 * the list now differs. Main thread only.
 */
internal class NearbyList(private val now: () -> Long = SystemClock::elapsedRealtime) {
    private val hosts = linkedMapOf<String, NearbyHost>()
    /** When each UDP-only device last answered, by its key in [hosts]. */
    private val answeredAt = mutableMapOf<String, Long>()

    fun all(): List<NearbyHost> = hosts.values.toList()

    /** A service mDNS resolved; it replaces the probe's entry for that address. */
    fun resolved(found: NearbyHost) {
        val key = udpKey(found.host, found.port)
        hosts.remove(key)
        answeredAt.remove(key)
        hosts[found.serviceName] = found
    }

    fun lost(serviceName: String): Boolean = hosts.remove(serviceName) != null

    /** A probe reply. mDNS knows more, so its entry for the same address stays. */
    fun answered(found: NearbyHost): Boolean {
        val key = found.serviceName
        if (hosts.values.any { it.serviceName != key && it.host == found.host && it.port == found.port }) return false
        answeredAt[key] = now()
        val old = hosts.put(key, found) ?: return true
        // A data class compares arrays by reference, so the rid is compared apart.
        return old.copy(rid = null) != found.copy(rid = null) || !old.rid.contentEquals(found.rid)
    }

    /** Drops the UDP-only devices that stopped answering. */
    fun expire(): Boolean {
        val gone = answeredAt.filterValues { now() - it > UDP_EXPIRY_MS }.keys
        answeredAt.keys.removeAll(gone)
        return hosts.keys.removeAll(gone)
    }

    companion object {
        /** Three missed probe rounds, each 3 to 3.7 s long. */
        const val UDP_EXPIRY_MS = 10_000L

        fun udpKey(host: String, port: Int) = "udp:$host:$port"
    }
}

/**
 * Watches `_oyna._tcp` and keeps the list current: found devices appear, lost
 * ones disappear, so the Devices page never needs a Refresh button (§3).
 *
 * Android before 14 resolves one service at a time, so resolves are queued.
 * Every callback reaches [onChange] on the main thread.
 */
class NearbyDiscovery(context: Context, private val onChange: (List<NearbyHost>, Boolean) -> Unit) {
    private val manager = context.getSystemService(NsdManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private val hosts = NearbyList()
    private val pending = ArrayDeque<NsdServiceInfo>()
    private var resolving = false
    private var listener: NsdManager.DiscoveryListener? = null
    private var broadcastRunning = false
    private var broadcastSocket: DatagramSocket? = null
    private var failed = false

    fun start() {
        val manager = manager ?: return fail("no NsdManager")
        if (listener != null) return
        val discovery = object : NsdManager.DiscoveryListener {
            override fun onDiscoveryStarted(regType: String) = Log.d(TAG, "discovery started: $regType").let { }
            override fun onServiceFound(service: NsdServiceInfo) {
                main.post { pending.addLast(service); resolveNext() }
            }
            override fun onServiceLost(service: NsdServiceInfo) {
                main.post {
                    if (hosts.lost(service.serviceName)) publish()
                }
            }
            override fun onDiscoveryStopped(serviceType: String) = Log.d(TAG, "discovery stopped").let { }
            override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) = fail("start failed: $errorCode")
            override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) =
                Log.w(TAG, "stop discovery failed: $errorCode").let { }
        }
        listener = discovery
        startBroadcastProbe()
        try {
            manager.discoverServices("_oyna._tcp.", NsdManager.PROTOCOL_DNS_SD, discovery)
        } catch (error: IllegalArgumentException) {
            listener = null
            fail("discoverServices threw ${error.message}")
        }
    }

    fun stop() {
        broadcastRunning = false
        runCatching { broadcastSocket?.close() }
        broadcastSocket = null
        val active = listener ?: return
        listener = null
        try {
            manager?.stopServiceDiscovery(active)
        } catch (error: IllegalArgumentException) {
            Log.w(TAG, "stopServiceDiscovery: ${error.message}")
        }
        pending.clear()
    }

    private fun startBroadcastProbe() {
        if (broadcastRunning) return
        broadcastRunning = true
        thread(name = "oyna-bcast-probe", isDaemon = true) {
            val socket = runCatching {
                DatagramSocket().apply {
                    broadcast = true
                    soTimeout = 700
                }
            }.getOrNull() ?: return@thread
            broadcastSocket = socket
            val query = PROBE_MAGIC.toByteArray(Charsets.UTF_8)
            val buf = ByteArray(1024)
            val respPacket = DatagramPacket(buf, buf.size)
            while (broadcastRunning && !socket.isClosed) {
                val targets = linkedSetOf(InetAddress.getByName("255.255.255.255"))
                runCatching {
                    val ifaces = NetworkInterface.getNetworkInterfaces()
                    while (ifaces != null && ifaces.hasMoreElements()) {
                        val iface = ifaces.nextElement()
                        if (!iface.isUp || iface.isLoopback) continue
                        for (addr in iface.interfaceAddresses) {
                            addr.broadcast?.let { targets.add(it) }
                        }
                    }
                }
                for (target in targets) {
                    runCatching { socket.send(DatagramPacket(query, query.size, target, DISCOVERY_PORT)) }
                }
                val deadline = System.currentTimeMillis() + 1_200L
                while (broadcastRunning && System.currentTimeMillis() < deadline && !socket.isClosed) {
                    try {
                        respPacket.length = buf.size
                        socket.receive(respPacket)
                        val text = String(respPacket.data, respPacket.offset, respPacket.length, Charsets.UTF_8)
                        if (text.startsWith(PROBE_RESPONSE_PREFIX)) {
                            val json = org.json.JSONObject(text.removePrefix(PROBE_RESPONSE_PREFIX))
                            val hostIp = respPacket.address.hostAddress ?: continue
                            if (isLocalAddress(respPacket.address)) continue
                            val port = json.optInt("port", RememberedDevices.DEFAULT_PORT)
                            val rid = json.optString("rid", "").takeIf { it.isNotEmpty() }?.let(::hexBytes)
                            val role = json.optString("role", "host")
                            val name = json.optString("name", "").trim().takeIf { it.isNotEmpty() }
                            val found = NearbyHost(
                                serviceName = NearbyList.udpKey(hostIp, port),
                                host = hostIp,
                                port = port,
                                advertisedName = name,
                                rid = rid,
                                isLoginWindow = role == "loginwindow",
                            )
                            main.post {
                                if (listener != null && hosts.answered(found)) publish()
                            }
                        }
                    } catch (_: Exception) {
                        // Receive timeout or socket closed; continue until deadline.
                    }
                }
                main.post { if (listener != null && hosts.expire()) publish() }
                if (broadcastRunning) runCatching { Thread.sleep(1_800L) }
            }
            runCatching { socket.close() }
        }
    }

    private fun resolveNext() {
        val manager = manager ?: return
        if (resolving || listener == null) return
        val next = pending.removeFirstOrNull() ?: return
        resolving = true
        @Suppress("DEPRECATION") // resolveService is the only API before Android 14.
        manager.resolveService(next, object : NsdManager.ResolveListener {
            override fun onResolveFailed(info: NsdServiceInfo, errorCode: Int) {
                Log.w(TAG, "resolve failed for ${info.serviceName}: $errorCode")
                main.post { resolving = false; resolveNext() }
            }

            override fun onServiceResolved(info: NsdServiceInfo) {
                @Suppress("DEPRECATION")
                val inetAddress = info.host
                val address = inetAddress?.hostAddress?.takeUnless { isLocalAddress(inetAddress) }
                val found = address?.let {
                    val txt = info.attributes.orEmpty()
                    fun text(key: String) = txt[key]?.toString(Charsets.UTF_8)?.trim()?.takeIf { it.isNotEmpty() }
                    NearbyHost(
                        serviceName = info.serviceName ?: "Oyna",
                        host = it,
                        port = info.port,
                        advertisedName = text("name"),
                        rid = text("rid")?.let(::hexBytes),
                        isLoginWindow = text("role") == "loginwindow",
                    )
                }
                main.post {
                    if (found != null && listener != null) {
                        hosts.resolved(found)
                        publish()
                    }
                    resolving = false
                    resolveNext()
                }
            }
        })
    }

    private fun publish() = onChange(hosts.all(), failed)

    private fun fail(reason: String) {
        Log.w(TAG, "discovery unavailable: $reason")
        main.post { failed = true; publish() }
    }

    companion object {
        private const val TAG = "OynaNearby"
        const val DISCOVERY_PORT = 5909
        private const val PROBE_MAGIC = "OYNA_PROBE_V1"
        private const val PROBE_RESPONSE_PREFIX = "OYNA_RESP_V1:"

        private fun hexBytes(hex: String): ByteArray? {
            if (hex.length % 2 != 0) return null
            return runCatching { ByteArray(hex.length / 2) { hex.substring(it * 2, it * 2 + 2).toInt(16).toByte() } }.getOrNull()
        }

        private fun isLocalAddress(address: java.net.InetAddress): Boolean {
            if (address.isLoopbackAddress) return true
            val target = address.hostAddress ?: return false
            return runCatching {
                NetworkInterface.getNetworkInterfaces().toList().any { iface ->
                    iface.inetAddresses.toList().any { it.hostAddress == target }
                }
            }.getOrDefault(false)
        }
    }
}

/**
 * Devices this phone has opened before, so a card can stay on the page when the
 * device is not nearby (the iPhone app's saved hosts). Only a name and where
 * it was last seen; trust itself lives in the core.
 */
class RememberedDevices(context: Context) {
    data class Entry(
        val name: String,
        val host: String,
        val port: Int,
        val serviceName: String?,
        /** When a session to it last opened, Unix seconds; 0 when never. */
        val lastUsed: Long = 0,
    )

    private val preferences = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    fun all(): List<Entry> {
        val raw = preferences.getString(KEY_DEVICES, null) ?: return legacy()
        return runCatching {
            val array = org.json.JSONArray(raw)
            (0 until array.length()).map { index ->
                val item = array.getJSONObject(index)
                Entry(
                    item.getString("name"),
                    item.getString("host"),
                    item.getInt("port"),
                    item.optString("service").takeIf { it.isNotEmpty() },
                    item.optLong("lastUsed", 0),
                )
            }
        }.onFailure { Log.w("OynaRemembered", "unreadable list, starting empty", it) }.getOrDefault(emptyList())
    }

    /** Adds or moves the entry to the front, stamped as used now; matched by service name, then address. */
    fun remember(entry: Entry) {
        val rest = all().filterNot { it.matches(entry) }
        save(listOf(entry.copy(lastUsed = System.currentTimeMillis() / 1000)) + rest)
    }

    fun forget(entry: Entry) = save(all().filterNot { it.matches(entry) })

    private fun Entry.matches(other: Entry) =
        (serviceName != null && serviceName == other.serviceName) ||
            (host == other.host && (port == other.port || name.equals(other.name, ignoreCase = true)))

    private fun save(entries: List<Entry>) {
        val array = org.json.JSONArray()
        entries.take(MAX).forEach { entry ->
            array.put(
                org.json.JSONObject()
                    .put("name", entry.name)
                    .put("host", entry.host)
                    .put("port", entry.port)
                    .put("service", entry.serviceName.orEmpty())
                    .put("lastUsed", entry.lastUsed),
            )
        }
        preferences.edit().putString(KEY_DEVICES, array.toString()).apply()
    }

    /** Before the Devices page, the app remembered one address. Keep it as a card. */
    private fun legacy(): List<Entry> {
        val host = preferences.getString(KEY_HOST, null)?.takeIf { it.isNotBlank() } ?: return emptyList()
        return listOf(Entry(host, host, preferences.getInt(KEY_PORT, DEFAULT_PORT), null))
    }

    companion object {
        /** Same file as before, so "Forget everything" still clears it. */
        const val PREFS = "oyna_connect"
        const val KEY_HOST = "host"
        const val KEY_PORT = "port"
        const val DEFAULT_PORT = 5901
        private const val KEY_DEVICES = "devices"
        private const val MAX = 12
    }
}

/** The hidden developer toggle (N6): tap the version five times in Settings. */
object DeveloperMode {
    private const val PREFS = "oyna_settings"
    private const val KEY = "developer"

    fun isOn(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(KEY, false)

    fun set(context: Context, on: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(KEY, on).apply()
    }
}

/**
 * Whether a controller drives the desktop cursor instead of the game (05-M3).
 *
 * Off by default: a pad plugged into a phone is there to play, and the old
 * behaviour — sticks as relative mouse, A/B/X as clicks — is only what a person
 * wants when they are navigating a desktop. When it is on, the pad-as-mouse
 * path takes the events and the shared gamepad mapping does not see them.
 */
object ControllerMouseMode {
    private const val PREFS = "oyna_settings"
    private const val KEY = "controller_as_mouse"

    fun isOn(context: Context) = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getBoolean(KEY, false)

    fun set(context: Context, on: Boolean) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putBoolean(KEY, on).apply()
    }
}
