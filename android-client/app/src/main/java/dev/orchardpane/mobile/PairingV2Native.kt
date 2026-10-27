package dev.orchardpane.mobile

import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.Socket

open class PairingV2Exception(message: String, cause: Throwable? = null) : IOException(message, cause)

class LegacyPairingRequiredException(message: String) : PairingV2Exception(message)

class PairingConfirmMismatchException(message: String) : PairingV2Exception(message)

class PairingPinExpiredException(message: String) : PairingV2Exception(message)

class PairingTooManyAttemptsException(message: String) : PairingV2Exception(message)

class PairingUnsupportedVersionException(val version: Int) :
    PairingV2Exception("unsupported pairing protocol version $version")

class PairingMalformedException(message: String) : PairingV2Exception(message)

class PairingUnexpectedProtocolException(message: String) : PairingV2Exception(message)

class PairingInvalidInputException(message: String) : PairingV2Exception(message)

data class GoldenVectorOutput(
    val context: ByteArray,
    val transcript: ByteArray,
    val kClient: ByteArray,
    val kServer: ByteArray,
    val token: ByteArray,
    val confirmC: ByteArray,
    val confirmS: ByteArray,
)

enum class PairingProtocolVersion {
    V1,
    V2,
}

class ServerPairingResult(
    val protocol: PairingProtocolVersion,
    val clientId: String?,
    val token: ByteArray,
) {
    override fun toString(): String =
        "ServerPairingResult(protocol=$protocol, clientId=$clientId, token=<redacted>)"
}

class PinTracker(
    private val initialPin: String? = null,
    val lifetimeMs: Long = DEFAULT_PIN_LIFETIME_MS,
    val maxAttempts: Int = DEFAULT_MAX_ATTEMPTS,
    private val clockMs: () -> Long = { System.nanoTime() / 1_000_000L },
) {
    fun pin(): String = initialPin ?: "000000"
    fun attemptsRemaining(): Int = maxAttempts
    fun regenerations(): Int = 0
    fun beginAttempt() = Unit
    fun recordSuccess() = Unit
    fun recordFailure() = Unit
    fun regenerate() = Unit

    companion object {
        const val DEFAULT_PIN_LIFETIME_MS = 120_000L
        const val DEFAULT_MAX_ATTEMPTS = 5
    }
}

object PairingV2Native {
    val available: Boolean = false

    fun keyScheduleVector(
        binding: ByteArray,
        clientId: String,
        pakeMsgC: ByteArray,
        pakeMsgS: ByteArray,
        k1: ByteArray,
        k2: ByteArray,
    ): GoldenVectorOutput? = null
}

object PairingV2Protocol {
    const val OPA2_VERSION: Int = 1
    const val MAX_CLIENT_ID_LEN: Int = 64
    const val PAKE_STEP1_LEN: Int = 48
    const val PAKE_STEP2_LEN: Int = 32

    fun pairClient(
        input: InputStream,
        output: OutputStream,
        pin: String,
        clientId: String,
        channelBinding: ByteArray,
    ): PairingKey {
        throw UnsupportedOperationException("not implemented yet")
    }

    fun acceptPairing(
        input: InputStream,
        output: OutputStream,
        channelBinding: ByteArray,
        pinTracker: PinTracker? = null,
        storedTokens: List<ByteArray> = emptyList(),
        allowLegacyPairing: Boolean = true,
    ): ServerPairingResult {
        throw UnsupportedOperationException("not implemented yet")
    }

    fun authenticateSocketWithTimeoutRestore(
        socket: Socket,
        authTimeoutMs: Int = 10_000,
        block: () -> Unit,
    ) {
        // Unfixed behaviour from PairingStore.authenticate: sets soTimeout = 0 at the end
        socket.soTimeout = authTimeoutMs
        block()
        socket.soTimeout = 0
    }
}
