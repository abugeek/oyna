package dev.orchardpane.mobile

import android.content.Context
import android.content.SharedPreferences
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.cert.X509Certificate
import java.security.spec.ECGenParameterSpec
import java.util.Base64
import java.util.Date
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLServerSocket
import javax.net.ssl.SSLSocket
import javax.security.auth.x500.X500Principal

/**
 * This phone's pairing identity and Android Keystore-backed credential store:
 * - Host role: a TLS 1.3 EC certificate in `AndroidKeyStore`, an ephemeral
 *   [PinTracker] (6-digit PIN, single-use, 120 s lifetime, 5 attempts max),
 *   per-`client_id` tokens enrolled via `OPA2`, and a static 256-bit token for
 *   64-byte pairing codes.
 * - Client role: a per-install printable `client_id` and AES-GCM Keystore-encrypted
 *   `PairingKey` (`fingerprint + token`) entries per `host:port`.
 *
 * All secret tokens persisted in [SharedPreferences] are encrypted with
 * AES-256-GCM under a non-exportable `AndroidKeyStore` secret key
 * (`SECRET_ALIAS`), never stored in plaintext.
 */
class PairingStore @JvmOverloads constructor(
    context: Context? = null,
    preferences: SharedPreferences? = null,
) {
    private val preferences: SharedPreferences = preferences
        ?: runCatching { context?.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE) }.getOrNull()
        ?: InMemorySharedPreferences()
    // The in-memory fallback exists for JVM unit tests (no Context). On a real
    // device a missing AndroidKeyStore must fail loudly instead of silently
    // encrypting credentials under a throwaway key.
    private val keyStore: KeyStore? = if (context == null) {
        runCatching { KeyStore.getInstance("AndroidKeyStore").apply { load(null) } }.getOrNull()
    } else {
        KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    }
    private val fallbackVaultKey: SecretKey by lazy {
        KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
    }

    /** Ephemeral PIN tracker for `OPA2` and legacy `OPA1` PIN handshakes. */
    val pinTracker: PinTracker = PinTracker()

    /**
     * Whether legacy `OPA1` PIN pairing is accepted alongside `OPA2`.
     * Defaults to `true` per design §2.8; stored `OPA2` tokens are always
     * accepted on later `OPA1` reconnects regardless of this flag.
     */
    var allowLegacyPairing: Boolean
        get() = preferences.getBoolean(KEY_ALLOW_LEGACY_PAIRING, true)
        set(value) {
            preferences.edit().putBoolean(KEY_ALLOW_LEGACY_PAIRING, value).apply()
        }

    /**
     * The 32-byte token authenticated on the most recent [authenticate] call
     * (either the `OPA2`-derived per-client token or the matched `OPA1` token).
     */
    @Volatile
    var sessionToken: ByteArray? = null
        private set

    init {
        keyStore?.let { ks ->
            // The first prototype key could not sign for TLS; drop it.
            if (ks.containsAlias(OLD_ALIAS)) ks.deleteEntry(OLD_ALIAS)
            if (!ks.containsAlias(ALIAS)) generateIdentity()
            if (!ks.containsAlias(SECRET_ALIAS)) generateVaultSecretKey()
        }
        ensureClientId(this.preferences)
        ensureHostToken()
    }

    private fun generateIdentity() {
        val now = System.currentTimeMillis()
        val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_SIGN or KeyProperties.PURPOSE_VERIFY)
            .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
            // TLS signs a precomputed hash, which the Keystore calls the NONE digest.
            .setDigests(KeyProperties.DIGEST_NONE, KeyProperties.DIGEST_SHA256)
            .setCertificateSubject(X500Principal("CN=orchardpane-paired-host"))
            .setCertificateNotBefore(Date(now - 60_000))
            .setCertificateNotAfter(Date(now + 3650L * 24 * 3600 * 1000))
            .build()
        KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, "AndroidKeyStore").run {
            initialize(spec)
            generateKeyPair()
        }
    }

    private fun generateVaultSecretKey() {
        val spec = KeyGenParameterSpec.Builder(
            SECRET_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(spec)
            generateKey()
        }
    }

    private fun vaultKey(): SecretKey {
        val ks = keyStore ?: return fallbackVaultKey
        if (!ks.containsAlias(SECRET_ALIAS)) {
            generateVaultSecretKey()
        }
        return ks.getKey(SECRET_ALIAS, null) as SecretKey
    }

    private fun sealBytes(plaintext: ByteArray, aad: ByteArray): String {
        val cipher = Cipher.getInstance(AES_GCM_TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, vaultKey())
        cipher.updateAAD(aad)
        val iv = cipher.iv
        val ciphertext = cipher.doFinal(plaintext)
        val packed = ByteArray(1 + iv.size + ciphertext.size)
        packed[0] = iv.size.toByte()
        iv.copyInto(packed, 1)
        ciphertext.copyInto(packed, 1 + iv.size)
        return Base64.getEncoder().encodeToString(packed)
    }

    private fun openBytes(encoded: String, aad: ByteArray): ByteArray? = runCatching {
        val packed = Base64.getMimeDecoder().decode(encoded)
        if (packed.size < 2) return null
        val ivLen = packed[0].toInt() and 0xFF
        if (ivLen !in 12..16 || packed.size <= 1 + ivLen + 16) return null
        val iv = packed.copyOfRange(1, 1 + ivLen)
        val ciphertext = packed.copyOfRange(1 + ivLen, packed.size)
        val cipher = Cipher.getInstance(AES_GCM_TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, vaultKey(), GCMParameterSpec(GCM_TAG_BITS, iv))
        cipher.updateAAD(aad)
        cipher.doFinal(ciphertext)
    }.getOrNull()

    private fun ensureHostToken() {
        val encrypted = preferences.getString(KEY_TOKEN_ENC, null)
        if (encrypted != null && openBytes(encrypted, AAD_HOST_TOKEN)?.size == 32) {
            return
        }
        // Migrate legacy unencrypted token if present, then remove plaintext key.
        val legacyPlain = preferences.getString(KEY_TOKEN_LEGACY, null)?.let {
            runCatching { Base64.getMimeDecoder().decode(it) }.getOrNull()
        }
        if (legacyPlain != null && legacyPlain.size == 32) {
            val sealed = sealBytes(legacyPlain, AAD_HOST_TOKEN)
            preferences.edit().putString(KEY_TOKEN_ENC, sealed).remove(KEY_TOKEN_LEGACY).apply()
            legacyPlain.fill(0)
            return
        }
        rotateToken()
    }

    /** Replaces the host token and clears enrolled client tokens. */
    fun rotateToken() {
        val fresh = ByteArray(32).also { SecureRandom().nextBytes(it) }
        val sealed = sealBytes(fresh, AAD_HOST_TOKEN)
        fresh.fill(0)
        val editor = preferences.edit()
            .putString(KEY_TOKEN_ENC, sealed)
            .remove(KEY_TOKEN_LEGACY)
        for (key in preferences.all.keys) {
            if (key.startsWith(PREFIX_CLIENT_TOKEN)) {
                editor.remove(key)
            }
        }
        editor.apply()
        pinTracker.regenerate()
    }

    /** Per-install printable ASCII `client_id` (`1..=64` bytes). */
    val clientId: String
        get() = ensureClientId(preferences)

    val token: ByteArray
        get() {
            val encrypted = preferences.getString(KEY_TOKEN_ENC, null)
            if (encrypted != null) {
                openBytes(encrypted, AAD_HOST_TOKEN)?.takeIf { it.size == 32 }?.let { return it }
            }
            rotateToken()
            val retry = preferences.getString(KEY_TOKEN_ENC, null) ?: return ByteArray(32)
            return openBytes(retry, AAD_HOST_TOKEN) ?: ByteArray(32)
        }

    private val certificate: X509Certificate?
        get() = keyStore?.getCertificate(ALIAS) as? X509Certificate

    val fingerprint: ByteArray
        get() = certificate?.let { MessageDigest.getInstance("SHA-256").digest(it.encoded) } ?: ByteArray(32)

    /** The Base64 code a viewer enters to pair with this phone. */
    val pairingCode: String
        get() = Base64.getEncoder().encodeToString(fingerprint + token)

    /** Current 6-digit PIN for `OPA2` pairing. */
    val currentPin: String
        get() = pinTracker.pin()

    /** Stores a v2-enrolled client token encrypted under the Keystore secret key. */
    fun storeClientToken(clientId: String, clientToken: ByteArray) {
        if (!PairingV2Protocol.isValidClientId(clientId) || clientToken.size != 32) return
        val aad = "$PREFIX_CLIENT_TOKEN$clientId".toByteArray(Charsets.UTF_8)
        val sealed = sealBytes(clientToken, aad)
        preferences.edit().putString("$PREFIX_CLIENT_TOKEN$clientId", sealed).apply()
    }

    /** Returns all decrypted per-`client_id` tokens enrolled via `OPA2`. */
    fun storedClientTokens(): List<ByteArray> {
        val result = ArrayList<ByteArray>()
        for ((key, value) in preferences.all) {
            if (key.startsWith(PREFIX_CLIENT_TOKEN) && value is String) {
                val aad = key.toByteArray(Charsets.UTF_8)
                val opened = openBytes(value, aad)
                if (opened != null && opened.size == 32) {
                    result.add(opened)
                }
            }
        }
        return result
    }

    /** Saves an `OPA2`-enrolled host credential (`fingerprint + token`) encrypted in Keystore. */
    fun savePairedHost(host: String, port: Int, key: PairingKey) {
        if (key.isPin || key.fingerprint.size != 32 || key.token.size != 32) return
        val prefKey = "$PREFIX_HOST_CREDENTIAL${host.trim().lowercase()}:$port"
        val combined = ByteArray(PairingKey.LENGTH)
        key.fingerprint.copyInto(combined, 0, 0, 32)
        key.token.copyInto(combined, 32, 0, 32)
        val sealed = sealBytes(combined, prefKey.toByteArray(Charsets.UTF_8))
        combined.fill(0)
        preferences.edit().putString(prefKey, sealed).apply()
    }

    /** Loads a previously enrolled `PairingKey` for `[host]:[port]`, or null if none is stored. */
    fun loadPairedHost(host: String, port: Int): PairingKey? {
        val prefKey = "$PREFIX_HOST_CREDENTIAL${host.trim().lowercase()}:$port"
        val sealed = preferences.getString(prefKey, null) ?: return null
        val opened = openBytes(sealed, prefKey.toByteArray(Charsets.UTF_8)) ?: return null
        if (opened.size != PairingKey.LENGTH) {
            opened.fill(0)
            return null
        }
        val fp = opened.copyOfRange(0, 32)
        val tk = opened.copyOfRange(32, 64)
        opened.fill(0)
        return PairingKey.fromParts(fp, tk)
    }

    /** Clears any stored `PairingKey` for `[host]:[port]`. */
    fun removePairedHost(host: String, port: Int) {
        val prefKey = "$PREFIX_HOST_CREDENTIAL${host.trim().lowercase()}:$port"
        preferences.edit().remove(prefKey).apply()
    }

    /** TLS 1.3 server socket presenting the keystore certificate. */
    fun serverSocket(port: Int): SSLServerSocket {
        val ks = checkNotNull(keyStore) { "AndroidKeyStore is required for serverSocket" }
        val keyManagers = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm())
            .apply { init(ks, null) }.keyManagers
        val context = SSLContext.getInstance("TLSv1.3").apply { init(keyManagers, null, null) }
        val server = context.serverSocketFactory.createServerSocket(port) as SSLServerSocket
        server.enabledProtocols = arrayOf("TLSv1.3")
        server.reuseAddress = true
        return server
    }

    /**
     * Completes TLS and negotiates `OPA2` or `OPA1` pairing on [socket].
     *
     * Saves and restores the caller's `socket.soTimeout` (`EXTRA-09`) and persists
     * newly enrolled `OPA2` tokens per `client_id`.
     */
    fun authenticate(socket: SSLSocket): ServerPairingResult =
        PairingV2Protocol.authenticateSocketWithTimeoutRestore(socket, AUTH_TIMEOUT_MS) {
            socket.startHandshake()
            val candidateTokens = buildList {
                addAll(storedClientTokens())
                add(token)
            }
            val result = PairingV2Protocol.acceptPairing(
                input = socket.inputStream,
                output = socket.outputStream,
                channelBinding = fingerprint,
                pinTracker = pinTracker,
                storedTokens = candidateTokens,
                allowLegacyPairing = allowLegacyPairing,
            )
            if (result.protocol == PairingProtocolVersion.V2 && result.clientId != null) {
                storeClientToken(result.clientId, result.token)
            }
            sessionToken = result.token.copyOf()
            result
        }

    companion object {
        private const val PREFS_NAME = "orchard_pairing"
        private const val ALIAS = "orchardpane-host-identity-v2"
        private const val OLD_ALIAS = "orchardpane-host-identity"
        private const val SECRET_ALIAS = "orchardpane-pairing-vault-v2"
        private const val AES_GCM_TRANSFORMATION = "AES/GCM/NoPadding"
        private const val GCM_TAG_BITS = 128
        private const val KEY_TOKEN_ENC = "token_enc_v2"
        private const val KEY_TOKEN_LEGACY = "token"
        private const val KEY_CLIENT_ID = "client_id"
        private const val KEY_ALLOW_LEGACY_PAIRING = "allow_legacy_pairing"
        private const val PREFIX_CLIENT_TOKEN = "client_token:"
        private const val PREFIX_HOST_CREDENTIAL = "host_cred:"
        internal const val AUTH_TIMEOUT_MS = 10_000
        private val AAD_HOST_TOKEN = "orchardpane-host-token-v2".toByteArray(Charsets.UTF_8)

        internal fun ensureClientId(preferences: SharedPreferences): String {
            val existing = preferences.getString(KEY_CLIENT_ID, null)
            if (existing != null && PairingV2Protocol.isValidClientId(existing)) {
                return existing
            }
            val fresh = PairingV2Protocol.generateClientId()
            preferences.edit().putString(KEY_CLIENT_ID, fresh).apply()
            return fresh
        }
    }
}

/**
 * Pure JVM in-memory fallback for [SharedPreferences] used in unit tests.
 */
internal class InMemorySharedPreferences : SharedPreferences {
    private val data = ConcurrentHashMap<String, Any>()
    private val listeners = CopyOnWriteArrayList<SharedPreferences.OnSharedPreferenceChangeListener>()

    override fun getAll(): MutableMap<String, *> = HashMap(data)

    override fun getString(key: String?, defValue: String?): String? =
        (data[key] as? String) ?: defValue

    @Suppress("UNCHECKED_CAST")
    override fun getStringSet(key: String?, defValues: MutableSet<String>?): MutableSet<String>? =
        (data[key] as? Set<String>)?.toMutableSet() ?: defValues

    override fun getInt(key: String?, defValue: Int): Int =
        (data[key] as? Int) ?: defValue

    override fun getLong(key: String?, defValue: Long): Long =
        (data[key] as? Long) ?: defValue

    override fun getFloat(key: String?, defValue: Float): Float =
        (data[key] as? Float) ?: defValue

    override fun getBoolean(key: String?, defValue: Boolean): Boolean =
        (data[key] as? Boolean) ?: defValue

    override fun contains(key: String?): Boolean = data.containsKey(key)

    override fun edit(): SharedPreferences.Editor = EditorImpl()

    override fun registerOnSharedPreferenceChangeListener(
        listener: SharedPreferences.OnSharedPreferenceChangeListener?,
    ) {
        if (listener != null) listeners.add(listener)
    }

    override fun unregisterOnSharedPreferenceChangeListener(
        listener: SharedPreferences.OnSharedPreferenceChangeListener?,
    ) {
        listeners.remove(listener)
    }

    private inner class EditorImpl : SharedPreferences.Editor {
        private val staged = HashMap<String, Any?>()
        private var clear = false

        override fun putString(key: String?, value: String?): SharedPreferences.Editor = apply {
            if (key != null) staged[key] = value
        }

        override fun putStringSet(key: String?, values: MutableSet<String>?): SharedPreferences.Editor = apply {
            if (key != null) staged[key] = values?.toSet()
        }

        override fun putInt(key: String?, value: Int): SharedPreferences.Editor = apply {
            if (key != null) staged[key] = value
        }

        override fun putLong(key: String?, value: Long): SharedPreferences.Editor = apply {
            if (key != null) staged[key] = value
        }

        override fun putFloat(key: String?, value: Float): SharedPreferences.Editor = apply {
            if (key != null) staged[key] = value
        }

        override fun putBoolean(key: String?, value: Boolean): SharedPreferences.Editor = apply {
            if (key != null) staged[key] = value
        }

        override fun remove(key: String?): SharedPreferences.Editor = apply {
            if (key != null) staged[key] = this
        }

        override fun clear(): SharedPreferences.Editor = apply {
            clear = true
        }

        override fun commit(): Boolean {
            apply()
            return true
        }

        override fun apply() {
            if (clear) data.clear()
            for ((k, v) in staged) {
                if (v === this) {
                    data.remove(k)
                } else if (v != null) {
                    data[k] = v
                } else {
                    data.remove(k)
                }
            }
            staged.clear()
        }
    }
}
