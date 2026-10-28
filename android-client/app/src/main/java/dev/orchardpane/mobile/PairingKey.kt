package dev.orchardpane.mobile

import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.util.Base64
import javax.net.ssl.X509TrustManager

/**
 * A decoded pinned-TLS pairing credential: SHA-256 certificate pin plus client token.
 *
 * When constructed from a 6-digit PIN ([isPin] == true), [pinCode] carries the
 * 6-digit ASCII PIN for `OPA2` CPace negotiation and [token] holds the legacy
 * `OPA1` PIN token for backward compatibility when the user explicitly consents.
 * Once `OPA2` completes, a full 64-byte [PairingKey] (`isPin == false`) with
 * the observed certificate fingerprint and PAKE-derived token replaces the PIN.
 */
class PairingKey private constructor(
    val fingerprint: ByteArray,
    val token: ByteArray,
    val isPin: Boolean = false,
    internal val pinCode: String? = null,
) {
    fun pinMatches(encodedCertificate: ByteArray): Boolean {
        if (isPin) {
            // In 6-digit PIN pairing mode, TLS 1.3 encrypts the link while OPA2
            // binds the PAKE transcript to SHA-256(encodedCertificate).
            return true
        }
        val actual = MessageDigest.getInstance("SHA-256").digest(encodedCertificate)
        return MessageDigest.isEqual(actual, fingerprint)
    }

    /** Encodes this 64-byte credential (`fingerprint || token`) as Base64. */
    fun encode(): String {
        val combined = ByteArray(LENGTH)
        fingerprint.copyInto(combined, 0, 0, 32)
        token.copyInto(combined, 32, 0, 32)
        return Base64.getEncoder().encodeToString(combined)
    }

    override fun toString(): String {
        val prefix = fingerprint.take(8).joinToString("") { "%02x".format(it.toInt() and 0xFF) }
        return "PairingKey(fingerprint=$prefix, isPin=$isPin, token=<redacted>)"
    }

    companion object {
        const val LENGTH = 64

        fun fromParts(fingerprint: ByteArray, token: ByteArray): PairingKey {
            require(fingerprint.size == 32 && token.size == 32) {
                "fingerprint and token must each be 32 bytes"
            }
            return PairingKey(
                fingerprint = fingerprint.copyOf(),
                token = token.copyOf(),
                isPin = false,
                pinCode = null,
            )
        }

        fun fromPin(pin: String): PairingKey {
            val trimmed = pin.trim()
            val token = MessageDigest.getInstance("SHA-256")
                .digest("orchardpane-token-pin:$trimmed".toByteArray(Charsets.UTF_8))
            return PairingKey(
                fingerprint = ByteArray(32),
                token = token,
                isPin = true,
                pinCode = trimmed,
            )
        }

        fun parse(code: String?): PairingKey? {
            val trimmed = code?.trim().orEmpty()
            if (trimmed.isEmpty()) {
                return null
            }
            if (trimmed.length == 6 && trimmed.all { it in '0'..'9' }) {
                return fromPin(trimmed)
            }
            val decoded = runCatching {
                Base64.getMimeDecoder().decode(trimmed)
            }.getOrNull() ?: return null
            if (decoded.size != LENGTH) {
                return null
            }
            return PairingKey(
                fingerprint = decoded.copyOfRange(0, 32),
                token = decoded.copyOfRange(32, 64),
                isPin = false,
                pinCode = null,
            )
        }
    }
}

/**
 * Thrown when the host presents a TLS certificate whose SHA-256 fingerprint does
 * not match the enrolled [PairingKey].
 *
 * This failure is terminal (`EXTRA-18`): reconnecting is stopped and re-pairing
 * requires an explicit user action with a fresh PIN.
 */
class HostIdentityChangedException(
    message: String = "host identity changed: pairing certificate pin mismatch",
) : CertificateException(message)

/**
 * Trust manager that replaces public-PKI and hostname validation with the
 * certificate pin from the pairing code. A different certificate is never
 * accepted once paired (`isPin == false`), even if it chains to a trusted CA.
 *
 * TODO(EXTRA-08): While 6-digit PIN enrolment (`isPin == true`) and legacy
 * `OPA1` pairing exist, the initial TLS handshake accepts the host's
 * self-signed leaf certificate before `OPA2` verifies the certificate hash via
 * CPace channel binding (`SSLSession.peerCertificates[0].encoded`). Keep the
 * `CustomX509TrustManager` entry in `app/lint-baseline.xml` until legacy
 * pairing is removed; when legacy `OPA1` PIN mode is retired, restrict
 * unpinned handshakes strictly to `OPA2` enrolment sockets and fail closed if
 * `OPA2` channel binding does not complete before any `OPV1` traffic.
 */
class PinnedTrustManager(private val key: PairingKey) : X509TrustManager {
    override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) = Unit

    override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) {
        val leaf = chain?.firstOrNull() ?: throw CertificateException("host sent no certificate")
        if (!key.pinMatches(leaf.encoded)) {
            throw HostIdentityChangedException()
        }
    }

    override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
}
