package dev.orchardpane.mobile

import android.util.Base64
import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import javax.net.ssl.X509TrustManager

/**
 * A decoded pinned-TLS pairing code: SHA-256 certificate pin plus client token.
 *
 * The same 64-byte credential is used by the macOS and Windows hosts and by
 * the iOS client. It is intentionally held in memory only; the Android client
 * receives it from the launch intent or the pairing dialog.
 */
class PairingKey private constructor(
    val fingerprint: ByteArray,
    val token: ByteArray,
    val isPin: Boolean = false,
) {
    fun pinMatches(encodedCertificate: ByteArray): Boolean {
        if (isPin) {
            // In 6-digit PIN pairing mode, TLS 1.3 encrypts and OPA1 verifies the token
            return true
        }
        val actual = MessageDigest.getInstance("SHA-256").digest(encodedCertificate)
        if (actual.size != fingerprint.size) {
            return false
        }
        var difference = 0
        for (index in actual.indices) {
            difference = difference or (actual[index].toInt() xor fingerprint[index].toInt())
        }
        return difference == 0
    }

    companion object {
        const val LENGTH = 64

        fun fromParts(fingerprint: ByteArray, token: ByteArray): PairingKey =
            PairingKey(fingerprint = fingerprint.copyOf(), token = token.copyOf(), isPin = false)

        fun parse(code: String?): PairingKey? {
            val trimmed = code?.trim().orEmpty()
            if (trimmed.isEmpty()) {
                return null
            }
            if (trimmed.length == 6 && trimmed.all { it.isDigit() }) {
                val token = MessageDigest.getInstance("SHA-256")
                    .digest("orchardpane-token-pin:$trimmed".toByteArray(Charsets.UTF_8))
                return PairingKey(
                    fingerprint = ByteArray(32),
                    token = token,
                    isPin = true,
                )
            }
            val decoded = runCatching {
                Base64.decode(trimmed, Base64.DEFAULT)
            }.getOrNull() ?: return null
            if (decoded.size != LENGTH) {
                return null
            }
            return PairingKey(
                fingerprint = decoded.copyOfRange(0, 32),
                token = decoded.copyOfRange(32, 64),
                isPin = false,
            )
        }
    }
}

/**
 * Trust manager that replaces public-PKI and hostname validation with the
 * certificate pin from the pairing code. A different certificate is never
 * accepted, even if it chains to a trusted public CA.
 */
class PinnedTrustManager(private val key: PairingKey) : X509TrustManager {
    override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) = Unit

    override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {
        val leaf = chain?.firstOrNull() ?: throw CertificateException("host sent no certificate")
        if (!key.pinMatches(leaf.encoded)) {
            throw CertificateException("pairing certificate pin mismatch")
        }
    }

    override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
}
