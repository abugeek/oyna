package oyna.abugeek.mobile

import android.content.Context
import android.content.Intent
import android.hardware.biometrics.BiometricManager
import android.hardware.biometrics.BiometricPrompt
import android.os.Build
import android.os.CancellationSignal
import android.provider.Settings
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

private const val FORGET_REASON = "Forget everything"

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

    /** The core gives its reasons in English; what the person approves is shown in their language. */
    private fun promptTitle(context: Context, reason: String): String = when (reason) {
        "Add a device", "Save this device" -> context.getString(R.string.this_device_add)
        "Add to My Devices" -> context.getString(R.string.saved_make_mine)
        "Remove a device" -> context.getString(R.string.trusted_remove)
        FORGET_REASON -> context.getString(R.string.forget_everything)
        else -> reason
    }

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
            .setTitle(promptTitle(activity, reason))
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
     * copy survives somewhere. Returns whether the key is gone. */
    fun deleteWrappingKey(): Boolean {
        if (keyStore.containsAlias(ALIAS)) keyStore.deleteEntry(ALIAS)
        return !keyStore.containsAlias(ALIAS)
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

    /**
     * Friendly device name guess used until the user chooses a name in onboarding
     * or Settings (Task 28 §3.2).
     */
    fun guessDeviceName(context: Context): String {
        val globalName = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N_MR1) {
            runCatching {
                Settings.Global.getString(context.contentResolver, Settings.Global.DEVICE_NAME)
            }.getOrNull()?.trim()?.takeIf { it.isNotEmpty() }
        } else {
            null
        }
        if (globalName != null) return globalName
        val manufacturer = Build.MANUFACTURER?.trim().orEmpty()
        val model = Build.MODEL?.trim().orEmpty()
        val combined = when {
            manufacturer.isNotEmpty() && model.isNotEmpty() ->
                if (model.startsWith(manufacturer, ignoreCase = true)) model else "$manufacturer $model"
            model.isNotEmpty() -> model
            manufacturer.isNotEmpty() -> manufacturer
            else -> ""
        }.trim()
        return combined.ifEmpty { "Android" }
    }

    /** Returns the core's chosen device name when open, or a friendly guess. */
    fun deviceName(context: Context): String =
        core?.deviceName()?.trim()?.takeIf { it.isNotEmpty() } ?: guessDeviceName(context)

    internal fun opened(): Core? = core

    fun get(context: Context): Core {
        core?.let { return it }
        return synchronized(this) {
            core ?: Core(
                AndroidPlatformKeyStore(),
                context.filesDir.resolve("device").apply { mkdirs() }.absolutePath,
                guessDeviceName(context),
                Platform.ANDROID,
            ).also {
                core = it
                Log.i(TAG, "device core opened as ${it.deviceName()}")
            }
        }
    }

    /**
     * Deletes everything this app keeps about its identity, after a fresh
     * presence check (plan 14 D).
     *
     * Order matters: close the core, delete the sealed stores, delete the
     * Android Keystore wrapping key (so a recovered file would still be
     * useless), then the preferences that remember the host, onboarding and
     * chosen quality. Returns false when the person cancelled the unlock;
     * nothing is deleted in that case. Every step runs even when one fails;
     * then it throws [IncompleteWipe], so the app never says all is gone when
     * something is left.
     */
    fun forgetEverything(context: Context): Boolean {
        val keyStore = AndroidPlatformKeyStore()
        try {
            keyStore.authenticate(FORGET_REASON, reuseGrace = false)
        } catch (denied: KeyStoreFailure) {
            Log.i(TAG, "forget everything cancelled: ${denied.message}")
            return false
        }
        // Sharing keeps the keys in memory and writes the session list.
        context.stopService(Intent(context, ScreenHostService::class.java))
        synchronized(this) {
            core = null
        }
        val preferences = listOf("oyna_connect", "stream_quality", "oyna_pairing", "oyna_settings", "oyna_onboarding",
            "session_controls", "oyna_host_history", HostActivity.PREFS)
        val left = failedSteps(
            listOf<Pair<String, () -> Boolean>>(
                "device files" to { context.filesDir.resolve("device").deleteRecursively() },
                "wrapping key" to { keyStore.deleteWrappingKey() },
                "host key" to {
                    val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
                    if (store.containsAlias(HOST_KEY_ALIAS)) store.deleteEntry(HOST_KEY_ALIAS)
                    !store.containsAlias(HOST_KEY_ALIAS)
                },
                // Also drops the copy held in memory, which would be written back.
                "session history" to { HostSessionHistory.clear(context); true },
            ) + preferences.map { name ->
                name to { context.getSharedPreferences(name, Context.MODE_PRIVATE).edit().clear().commit() }
            },
        )
        unlockTimestamp = 0
        if (left.isNotEmpty()) throw IncompleteWipe(left)
        Log.i(TAG, "forget everything: identity, pairings, keys and settings deleted")
        return true
    }
}

private const val HOST_KEY_ALIAS = "oyna-host-identity-v2"

/** Some of what "Forget everything" promises to delete is still on the phone. */
class IncompleteWipe(val left: List<String>) : Exception("could not delete: ${left.joinToString()}")

/** Runs every step, also after one fails, and returns the names of those that returned false or threw. */
internal fun failedSteps(steps: List<Pair<String, () -> Boolean>>): List<String> =
    steps.filterNot { (_, step) -> runCatching(step).getOrDefault(false) }.map { it.first }
