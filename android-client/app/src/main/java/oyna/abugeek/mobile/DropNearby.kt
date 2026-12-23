package oyna.abugeek.mobile

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import java.net.Inet4Address
import uniffi.oyna_core_ffi.DropAdvertisement
import uniffi.oyna_core_ffi.DropSighting
import uniffi.oyna_core_ffi.readDropAdvertisement

/** A service that takes Drops, as mDNS shows it. */
internal data class DropSpot(val host: String, val port: Int, val rid: List<Byte>)

/** Publishes this device on `_oyna-drop._tcp` and finds the others there. Main thread only. */
internal class DropNearby(context: Context, private val onChange: (List<DropSpot>) -> Unit) {
    // Android before 14 resolves one service at a time for each NsdManager. The
    // application's is another one than the activity's, which finds the hosts.
    private val manager = context.applicationContext.getSystemService(NsdManager::class.java)
    private val main = Handler(Looper.getMainLooper())
    private val spots = sortedMapOf<String, DropSpot>()
    private val pending = ArrayDeque<Pair<NsdServiceInfo, Int>>()
    private var resolving = false
    private var search: NsdManager.DiscoveryListener? = null
    private var published: NsdManager.RegistrationListener? = null

    fun search() {
        if (search != null || manager == null) return
        val listener = object : NsdManager.DiscoveryListener {
            override fun onServiceFound(service: NsdServiceInfo) = on(this) {
                // The limit is for a network that is full of false services.
                if (pending.size + spots.size < 128) pending.addLast(service to 0)
                resolveNext()
            }
            override fun onServiceLost(service: NsdServiceInfo) = on(this) {
                pending.removeAll { it.first.serviceName == service.serviceName }
                if (spots.remove(service.serviceName) != null) tell()
            }
            override fun onStartDiscoveryFailed(type: String, error: Int) = on(this) {
                Log.w(TAG, "search failed: $error")
                search = null
            }
            override fun onDiscoveryStarted(type: String) = Unit
            override fun onDiscoveryStopped(type: String) = Unit
            override fun onStopDiscoveryFailed(type: String, error: Int) = Unit
        }
        search = listener
        runCatching { manager.discoverServices(TYPE, NsdManager.PROTOCOL_DNS_SD, listener) }
            .onFailure { Log.w(TAG, "search failed", it); search = null }
    }

    fun stopSearch() {
        val listener = search ?: return
        search = null
        runCatching { manager?.stopServiceDiscovery(listener) }.onFailure { Log.w(TAG, "stop search", it) }
        pending.clear()
        spots.clear()
        tell()
    }

    /** Runs what a search says, unless that search is over. */
    private fun on(listener: NsdManager.DiscoveryListener, change: () -> Unit) {
        main.post { if (search === listener) change() }
    }

    /** Replaces what this device says about itself; null says nothing. */
    fun publish(advertisement: DropAdvertisement?, port: Int) {
        published?.let { old -> runCatching { manager?.unregisterService(old) } }
        published = null
        if (advertisement == null) return
        val info = NsdServiceInfo().apply {
            serviceName = advertisement.serviceName
            serviceType = TYPE
            setPort(port)
            advertisement.txt.forEach { (key, value) -> setAttribute(key, value) }
        }
        val listener = object : NsdManager.RegistrationListener {
            override fun onServiceRegistered(info: NsdServiceInfo) = Unit
            override fun onRegistrationFailed(info: NsdServiceInfo, error: Int) { Log.w(TAG, "publish failed: $error") }
            override fun onServiceUnregistered(info: NsdServiceInfo) = Unit
            override fun onUnregistrationFailed(info: NsdServiceInfo, error: Int) = Unit
        }
        published = listener
        runCatching { manager?.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener) }
            .onFailure { Log.w(TAG, "publish failed", it); published = null }
    }

    private fun resolveNext() {
        val manager = manager ?: return
        if (resolving || search == null) return
        val (next, tries) = pending.removeFirstOrNull() ?: return
        resolving = true
        @Suppress("DEPRECATION") // resolveService is the only API before Android 14.
        manager.resolveService(next, object : NsdManager.ResolveListener {
            override fun onResolveFailed(info: NsdServiceInfo, error: Int) {
                main.postDelayed({
                    resolving = false
                    if (search != null && tries < 3) pending.addLast(next to tries + 1)
                    resolveNext()
                }, 300)
            }

            override fun onServiceResolved(info: NsdServiceInfo) {
                val spot = read(info)
                main.post {
                    resolving = false
                    if (search != null && spot != null && spots.put(next.serviceName, spot) != spot) tell()
                    resolveNext()
                }
            }
        })
    }

    private fun read(info: NsdServiceInfo): DropSpot? {
        val txt = info.attributes.orEmpty().mapValues { it.value?.toString(Charsets.UTF_8).orEmpty() }
        val sighting: DropSighting = readDropAdvertisement(txt) ?: return null
        @Suppress("DEPRECATION")
        val all = if (Build.VERSION.SDK_INT >= 34) info.hostAddresses else listOfNotNull(info.host)
        val address = (all.firstOrNull { it is Inet4Address } ?: all.firstOrNull())?.hostAddress ?: return null
        return DropSpot(address, info.port, sighting.rid.toList())
    }

    private fun tell() = onChange(spots.values.toList())

    private companion object {
        const val TAG = "OynaDrop"
        const val TYPE = "_oyna-drop._tcp."
    }
}
