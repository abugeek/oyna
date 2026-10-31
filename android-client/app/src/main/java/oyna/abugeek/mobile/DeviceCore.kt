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
import uniffi.orchardpane_core_ffi.Core
import uniffi.orchardpane_core_ffi.KeyStoreFailure
import uniffi.orchardpane_core_ffi.Platform
import uniffi.orchardpane_core_ffi.PlatformKeyStore
import uniffi.orchardpane_core_ffi.StoreMode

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

    override fun authenticate(reason: String) {
        if (DeviceCore.skipUnlockForRig) {
            Log.w(TAG, "unlock skipped for the test rig")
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
        const val TAG = "OrchardMobile"
        const val KEY_STORE = "AndroidKeyStore"
        const val ALIAS = "orchardpane-device-wrap-v1"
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
    private const val TAG = "OrchardMobile"

    @Volatile
    private var core: Core? = null

    @Volatile
    private var roomCore: Core? = null

    /** Debug rig only: `HostActivity --ez skipUnlock true` bypasses the presence prompt. */
    @Volatile
    var skipUnlockForRig: Boolean = false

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
