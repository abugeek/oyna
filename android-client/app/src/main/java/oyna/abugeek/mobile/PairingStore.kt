package oyna.abugeek.mobile

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.io.InputStream
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.cert.X509Certificate
import java.security.spec.ECGenParameterSpec
import java.util.Date
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLServerSocket
import javax.net.ssl.SSLSocket
import javax.security.auth.x500.X500Principal

/**
 * This phone's pairing identity: a TLS certificate in the Android Keystore and
 * a random 256-bit token. The pairing code a viewer types is
 * `base64(SHA-256(certificate) || token)`, the same 64-byte credential the
 * desktop hosts use, so one client implementation covers every host.
 *
 * Viewers pin the certificate fingerprint, then prove they know the token
 * with the `OPA1` message before any stream bytes are exchanged. The token
 * also keys the OPV2 UDP datagrams.
 */
class PairingStore(context: Context) {
    private val preferences = context.getSharedPreferences("orchard_pairing", Context.MODE_PRIVATE)
    private val keyStore: KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    init {
        // The first prototype key could not sign for TLS; drop it.
        if (keyStore.containsAlias(OLD_ALIAS)) keyStore.deleteEntry(OLD_ALIAS)
        if (!keyStore.containsAlias(ALIAS)) generateIdentity()
        if (preferences.getString(KEY_TOKEN, null) == null) rotateToken()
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

    /** Replaces the token. Every viewer must be paired again with the new code. */
    fun rotateToken() {
        val token = ByteArray(32).also { SecureRandom().nextBytes(it) }
        preferences.edit().putString(KEY_TOKEN, Base64.encodeToString(token, Base64.NO_WRAP)).apply()
    }

    val token: ByteArray
        get() = Base64.decode(preferences.getString(KEY_TOKEN, "") ?: "", Base64.NO_WRAP)

    private val certificate: X509Certificate
        get() = keyStore.getCertificate(ALIAS) as X509Certificate

    val fingerprint: ByteArray
        get() = MessageDigest.getInstance("SHA-256").digest(certificate.encoded)

    /** The Base64 code a viewer enters to pair with this phone. */
    val pairingCode: String
        get() = Base64.encodeToString(fingerprint + token, Base64.NO_WRAP)

    /** TLS 1.3 server socket presenting the keystore certificate. */
    fun serverSocket(port: Int): SSLServerSocket {
        val keyManagers = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm())
            .apply { init(keyStore, null) }.keyManagers
        val context = SSLContext.getInstance("TLSv1.3").apply { init(keyManagers, null, null) }
        val server = context.serverSocketFactory.createServerSocket(port) as SSLServerSocket
        server.enabledProtocols = arrayOf("TLSv1.3")
        server.reuseAddress = true
        return server
    }

    /**
     * Finishes TLS and checks the viewer's `OPA1` token. Throws when the token is
     * wrong or the viewer is too slow; the caller closes the socket.
     */
    fun authenticate(socket: SSLSocket) {
        socket.soTimeout = AUTH_TIMEOUT_MS
        socket.startHandshake()
        val message = ByteArray(36)
        readFully(socket.inputStream, message)
        val expected = token
        var difference = if (message.copyOfRange(0, 4).contentEquals(MAGIC)) 0 else 1
        for (index in expected.indices) difference = difference or (message[4 + index].toInt() xor expected[index].toInt())
        if (difference != 0) throw SecurityException("wrong pairing token")
        socket.outputStream.write(byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte(), 1))
        socket.outputStream.flush()
        socket.soTimeout = 0
    }

    private fun readFully(input: InputStream, buffer: ByteArray) {
        var offset = 0
        while (offset < buffer.size) {
            val read = input.read(buffer, offset, buffer.size - offset)
            if (read < 0) throw java.io.EOFException("closed during pairing")
            offset += read
        }
    }

    private companion object {
        const val ALIAS = "orchardpane-host-identity-v2"
        const val OLD_ALIAS = "orchardpane-host-identity"
        const val KEY_TOKEN = "token"
        const val AUTH_TIMEOUT_MS = 10_000
        val MAGIC = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte())
    }
}
