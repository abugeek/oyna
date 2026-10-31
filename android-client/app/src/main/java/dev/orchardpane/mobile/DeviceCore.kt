package dev.orchardpane.mobile

import android.content.Context
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import java.security.KeyStore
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
        // The identity file is sealed to the app's Keystore key, which only the
        // signed-in user's app can use. A biometric prompt for every add-device
        // action is the next step; see docs/design/phase-0-core-and-trust.md.
    }

    private fun loadOrCreateKey(): SecretKey {
        (keyStore.getEntry(ALIAS, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEY_STORE)
        generator.init(
            KeyGenParameterSpec.Builder(
                ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build(),
        )
        return generator.generateKey()
    }

    private companion object {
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
}
