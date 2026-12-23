package oyna.abugeek.mobile

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothManager
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.ParcelUuid
import android.util.Log
import java.nio.ByteBuffer
import java.util.UUID

/**
 * Bluetooth, only to tell which device is near: it says who this phone is, in a
 * way only its own devices can read, and hears the others. Nothing connects and
 * nothing is sent this way, and without it everything else works.
 */
@SuppressLint("MissingPermission") // Every way in checks isAllowed first.
internal class DropRadio(private val context: Context) {
    private val adapter get() = context.getSystemService(BluetoothManager::class.java)?.adapter?.takeIf { it.isEnabled }
    private var saying: AdvertiseCallback? = null
    private var hearing: ScanCallback? = null

    val isAllowed get() = canAsk && NEEDS.all { context.checkSelfPermission(it) == PackageManager.PERMISSION_GRANTED }
    /** False when Bluetooth is off or not allowed. */
    val hears get() = hearing != null

    /** Replaces what this phone broadcasts; null broadcasts nothing. */
    fun broadcast(uuid: ByteArray?) {
        if (!isAllowed) return
        val speaker = adapter?.bluetoothLeAdvertiser
        saying?.let { old -> trying { speaker?.stopAdvertising(old) } }
        saying = null
        if (uuid == null || speaker == null) return
        val callback = object : AdvertiseCallback() {
            override fun onStartFailure(error: Int) { Log.i(TAG, "cannot broadcast: $error") }
        }
        val settings = AdvertiseSettings.Builder().setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_HIGH).setConnectable(false).build()
        trying {
            speaker.startAdvertising(settings, AdvertiseData.Builder().addServiceUuid(ParcelUuid(read(uuid))).build(), callback)
            saying = callback
        }
    }

    /** Hears devices whose id begins like [ours], until [stopListening]. */
    fun listen(ours: ByteArray, heard: (ByteArray, Int) -> Unit) {
        if (hearing != null || !isAllowed) return
        val ears = adapter?.bluetoothLeScanner ?: return
        val callback = object : ScanCallback() {
            override fun onScanResult(type: Int, found: ScanResult) {
                found.scanRecord?.serviceUuids?.forEach { heard(write(it.uuid), found.rssi) }
            }
            override fun onScanFailed(error: Int) { Log.i(TAG, "cannot listen: $error") }
        }
        // Android holds back a scan without a filter while Location is off.
        val filter = ScanFilter.Builder().setServiceUuid(ParcelUuid(read(ours)), ParcelUuid(UUID(-1L, 0L))).build()
        trying {
            ears.startScan(listOf(filter), ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY).build(), callback)
            hearing = callback
        }
    }

    fun stopListening() {
        hearing?.let { old -> trying { adapter?.bluetoothLeScanner?.stopScan(old) } }
        hearing = null
    }

    /** Bluetooth and the permission can both go away at any moment. */
    private fun trying(work: () -> Unit) {
        try { work() } catch (error: RuntimeException) { Log.i(TAG, "Bluetooth: ${error.message}") }
    }

    companion object {
        private const val TAG = "OynaDrop"
        /** Before Android 12 this needed the person's location; those choose by name. */
        val canAsk = Build.VERSION.SDK_INT >= Build.VERSION_CODES.S
        val NEEDS = arrayOf(Manifest.permission.BLUETOOTH_SCAN, Manifest.permission.BLUETOOTH_ADVERTISE)

        fun read(bytes: ByteArray): UUID = ByteBuffer.wrap(bytes).let { UUID(it.long, it.long) }
        fun write(uuid: UUID): ByteArray =
            ByteBuffer.allocate(16).putLong(uuid.mostSignificantBits).putLong(uuid.leastSignificantBits).array()
    }
}
