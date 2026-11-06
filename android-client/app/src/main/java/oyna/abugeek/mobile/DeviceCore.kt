package oyna.abugeek.mobile

import android.content.Context
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import java.lang.ref.WeakReference
import java.security.KeyStore
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.KeyStoreFailure
import uniffi.oyna_core_ffi.Platform
import uniffi.oyna_core_ffi.PlatformKeyStore
import uniffi.oyna_core_ffi.StoreMode

/**
 * The core's wrapping key in Android Keystore.
 *
 * The core generates the Ed25519 identity key, but Android Keystore cannot hold
 * Ed25519 keys. It can hold the AES-256-GCM key that seals the identity and the
 * trust store, so the plain private key exists only in the core's memory while
 * running.
 */
class AndroidPlatformKeyStore : PlatformKeyStore {
    private val keyStore: KeyStore = KeyStore.getInstance(KEY_STORE).apply { load(null) }

    private val key: SecretKey by lazy { loadOrCreateKey() }

    override fun seal(plaintext: ByteArray): ByteArray {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, key)
        val iv = cipher.iv
        val sealed = cipher.doFinal(plaintext)
        return iv + sealed
    }

    override fun unseal(sealed: ByteArray): ByteArray {
        if (sealed.size <= IV_LENGTH) {
            throw KeyStoreFailure.Rejected()
        }
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(
            Cipher.DECRYPT_MODE,
            key,
            GCMParameterSpec(TAG_BITS, sealed, 0, IV_LENGTH),
        )
        return cipher.doFinal(sealed, IV_LENGTH, sealed.size - IV_LENGTH)
    }

    override fun authenticate(reason: String) = authenticate(reason, reuseGrace = true)

    /**
     * Asks for the unlock, or reuses a recent one.
     *
     * `reuseGrace = false` is for destructive actions: "Forget everything" must
     * prove the person is here even if a session unlocked the store a minute
     * ago. The grace exists so reconnects do not prompt, not so a wipe can ride
     * on one.
     */
    fun authenticate(reason: String, reuseGrace: Boolean) {
        if (DeviceCore.skipUnlockForRig) {
            Log.w(TAG, "unlock skipped for the test rig")
            return
        }
        // One unlock covers a short burst of trust operations. Without this the
        // core asks on every reconnect (it signs fresh introductions each
        // session), and on a flaky link the phone put up the fingerprint sheet
        // ten times in a row (rig, 2026-11-01). Five minutes matches sudo's
        // rule: long enough to be usable, short enough that a phone left on a
        // table is not a permanent key.
        val now = System.currentTimeMillis()
        if (reuseGrace && now - lastUnlockAt < UNLOCK_GRACE_MS) {
            Log.i(TAG, "unlock reused ($reason)")
            return
        }
        val activity = DeviceCore.activity()
        if (activity == null) {
            // Background host service or no visible screen: the Keystore key
            // is still scoped to this app and user.
            return
        }
        val manager = activity.getSystemService(BiometricManager::class.java)
        val allowed = BiometricManager.Authenticators.BIOMETRIC_WEAK or
            BiometricManager.Authenticators.DEVICE_CREDENTIAL
        if (manager?.canAuthenticate(allowed) != BiometricManager.BIOMETRIC_SUCCESS) {
            Log.w(TAG, "no biometric or device credential available; continuing")
            return
        }
        val latch = CountDownLatch(1)
        var verified = false
        val cancellation = CancellationSignal()
        val prompt = BiometricPrompt.Builder(activity)
            .setTitle("Add a device")
            .setSubtitle(reason)
            .setAllowedAuthenticators(allowed)
            .build()
        val callback = object : BiometricPrompt.AuthenticationCallback() {
            override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult?) {
                verified = true
                latch.countDown()
            }

            override fun onAuthenticationError(errorCode: Int, errString: CharSequence?) {
                Log.w(TAG, "unlock refused ($errorCode): $errString")
                latch.countDown()
            }
        }
        activity.runOnUiThread {
            prompt.authenticate(cancellation, activity.mainExecutor, callback)
        }
        if (!latch.await(120, TimeUnit.SECONDS)) {
            cancellation.cancel()
            throw KeyStoreFailure.Denied()
        }
        if (!verified) {
            throw KeyStoreFailure.Denied()
        }
        lastUnlockAt = System.currentTimeMillis()
    }

    /** Process-wide, so every keystore instance sees the same grace window. */
    private var lastUnlockAt: Long
        get() = DeviceCore.unlockTimestamp
        set(value) { DeviceCore.unlockTimestamp = value }

    /** Deletes the wrapping key. The sealed stores become unreadable even if a
     * copy survives somewhere. */
    fun deleteWrappingKey() {
        runCatching { keyStore.deleteEntry(ALIAS) }
            .onFailure { Log.w(TAG, "could not delete the wrapping key: $it") }
    }

    private fun loadOrCreateKey(): SecretKey {
        (keyStore.getEntry(ALIAS, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }
        // Prefer the discrete secure element when the phone has one; fall back
        // to the normal Keystore key on devices without StrongBox.
        return try {
            generateKey(strongBox = true)
        } catch (error: Exception) {
            Log.i(TAG, "StrongBox unavailable; using the normal Keystore key", error)
            generateKey(strongBox = false)
        }
    }

    private fun generateKey(strongBox: Boolean): SecretKey {
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEY_STORE)
        val builder = KeyGenParameterSpec.Builder(
            ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
        if (strongBox) builder.setIsStrongBoxBacked(true)
        generator.init(builder.build())
        return generator.generateKey()
    }

    private companion object {
        /** How long one successful unlock is reused, in milliseconds. */
        const val UNLOCK_GRACE_MS = 5 * 60 * 1000L
        const val TAG = "Oyna"
        const val KEY_STORE = "AndroidKeyStore"
        const val ALIAS = "oyna-device-wrap-v1"
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val IV_LENGTH = 12
        const val TAG_BITS = 128
    }
}

/**
 * One core per process: one identity, one trust store, shared by the viewer and
 * the Android screen host.
 */
object DeviceCore {
    private const val TAG = "Oyna"

    @Volatile
    private var core: Core? = null

    @Volatile
    private var roomCore: Core? = null

    /** Debug rig only: `HostActivity --ez skipUnlock true` bypasses the presence prompt. */
    @Volatile
    var skipUnlockForRig: Boolean = false

    /** When the last successful unlock happened, in wall-clock milliseconds. */
    @Volatile
    internal var unlockTimestamp: Long = 0

    @Volatile
    private var currentActivity: WeakReference<android.app.Activity>? = null

    fun attach(activity: android.app.Activity) {
        currentActivity = WeakReference(activity)
    }

    fun activity(): android.app.Activity? = currentActivity?.get()

    fun get(context: Context): Core {
        core?.let { return it }
        return synchronized(this) {
            core ?: Core(
                AndroidPlatformKeyStore(),
                context.filesDir.resolve("device").apply { mkdirs() }.absolutePath,
                StoreMode.PERSONAL,
                Build.MODEL ?: "Android",
                Platform.ANDROID,
            ).also {
                core = it
                Log.i(TAG, "device core opened as ${it.thisDevice().name}")
            }
        }
    }

    /** Returns or creates the Core instance scoped to Room panel operation (Phase 2 D2/D3). */
    fun getRoom(context: Context, roomName: String = "Room 204"): Core {
        roomCore?.let { return it }
        return synchronized(this) {
            roomCore ?: Core(
                AndroidPlatformKeyStore(),
                context.filesDir.resolve("room").apply { mkdirs() }.absolutePath,
                StoreMode.ROOM,
                roomName,
                Platform.ANDROID,
            ).also {
                roomCore = it
                Log.i(TAG, "room core opened as ${it.thisDevice().name}")
            }
        }
    }

    /**
     * Deletes everything this app keeps about its identity, after a fresh
     * presence check (plan 14 D).
     *
     * Order matters: close the cores, delete the sealed stores, delete the
     * Android Keystore wrapping key (so a recovered file would still be
     * useless), then the preferences that remember the host and the chosen
     * quality. Returns false when the person cancelled the unlock; nothing is
     * deleted in that case.
     */
    fun forgetEverything(context: Context): Boolean {
        val keyStore = AndroidPlatformKeyStore()
        try {
            keyStore.authenticate("Forget this phone's Oyna identity, pairings and settings", reuseGrace = false)
        } catch (denied: KeyStoreFailure) {
            Log.i(TAG, "forget everything cancelled: ${denied.message}")
            return false
        }
        synchronized(this) {
            core = null
            roomCore = null
        }
        context.filesDir.resolve("device").deleteRecursively()
        context.filesDir.resolve("room").deleteRecursively()
        keyStore.deleteWrappingKey()
        runCatching { KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            .takeIf { it.containsAlias("oyna-host-identity-v2") }
            ?.deleteEntry("oyna-host-identity-v2") }
        for (name in listOf("oyna_connect", "stream_quality", "oyna_pairing", "oyna_settings")) {
            context.getSharedPreferences(name, Context.MODE_PRIVATE).edit().clear().commit()
        }
        unlockTimestamp = 0
        Log.i(TAG, "forget everything: identity, pairings, keys and settings deleted")
        return true
    }

    /**
     * The separate room identity a shared panel uses. Room stores accept only
     * room devices, and a device there cannot open a session it did not receive.
     */
    fun getRoom(context: Context): Core {
        roomCore?.let { return it }
        return synchronized(this) {
            roomCore ?: Core(
                AndroidPlatformKeyStore(),
                context.filesDir.resolve("room").apply { mkdirs() }.absolutePath,
                StoreMode.ROOM,
                Build.MODEL ?: "Android panel",
                Platform.ANDROID,
            ).also {
                roomCore = it
                Log.i(TAG, "room core opened as ${it.thisDevice().name}")
            }
        }
    }
}
