package dev.orchardpane.mobile

import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.io.File
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import java.security.SecureRandom

/** Base exception for `OPA2` pairing protocol failures. */
open class PairingV2Exception(message: String, cause: Throwable? = null) : IOException(message, cause)

/**
 * Thrown when a v2 client connects to a v1-only host (EOF on `OPA2` hello,
 * `"OPA1"` reply, or `"OPAE"` abort reason 4) or when a host with
 * `allowLegacyPairing = false` rejects an `OPA1` PIN attempt.
 *
 * The client must NEVER silently downgrade to `OPA1`; callers surface this
 * typed exception so the UI can ask for explicit user consent.
 */
class LegacyPairingRequiredException(message: String) : PairingV2Exception(message)

/** Peer confirmation MAC mismatch (wrong PIN or MITM certificate mismatch). */
class PairingConfirmMismatchException(message: String) : PairingV2Exception(message)

/** PIN expired (120 s) or already consumed (single-use). */
class PairingPinExpiredException(message: String) : PairingV2Exception(message)

/** Five failed PIN confirmation attempts; the host has rotated its PIN. */
class PairingTooManyAttemptsException(message: String) : PairingV2Exception(message)

/** Unsupported `OPA2` wire version. */
class PairingUnsupportedVersionException(val version: Int) :
    PairingV2Exception("unsupported pairing protocol version $version")

/** Peer sent a malformed or truncated frame or invalid PAKE point. */
class PairingMalformedException(message: String) : PairingV2Exception(message)

/** Protocol state machine or message sequence error. */
class PairingUnexpectedProtocolException(message: String) : PairingV2Exception(message)

/** Caller passed an invalid PIN or invalid `client_id`. */
class PairingInvalidInputException(message: String) : PairingV2Exception(message)

/** Output of the deterministic key-schedule test vector helper (`docs/design/pairing-v2.md` §2.7). */
class GoldenVectorOutput(
    val context: ByteArray,
    val transcript: ByteArray,
    val kClient: ByteArray,
    val kServer: ByteArray,
    val token: ByteArray,
    val confirmC: ByteArray,
    val confirmS: ByteArray,
)

/** Protocol negotiated on a host pairing connection. */
enum class PairingProtocolVersion {
    V1,
    V2,
}

/** Result of the host half of a pairing handshake. */
class ServerPairingResult(
    val protocol: PairingProtocolVersion,
    val clientId: String?,
    val token: ByteArray,
) {
    override fun toString(): String =
        "ServerPairingResult(protocol=$protocol, clientId=$clientId, token=<redacted>)"
}

/**
 * Ephemeral 6-digit PIN lifecycle tracker (`docs/design/pairing-v2.md` §2.6):
 * single-use, 120-second lifetime, and rotation after 5 failed attempts.
 */
class PinTracker(
    initialPin: String? = null,
    val lifetimeMs: Long = DEFAULT_PIN_LIFETIME_MS,
    val maxAttempts: Int = DEFAULT_MAX_ATTEMPTS,
    private val clockMs: () -> Long = { System.nanoTime() / 1_000_000L },
) {
    private val rng = SecureRandom()
    private var currentPin: String
    private var issuedAtMs: Long
    private var attempts: Int = 0
    private var used: Boolean = false
    private var regenerationCount: Int = 0

    init {
        val candidate = initialPin?.trim()
        if (candidate != null) {
            require(isValidPin(candidate)) { "pairing PIN must be 6 ASCII digits" }
            currentPin = candidate
        } else {
            currentPin = generatePin()
        }
        issuedAtMs = clockMs()
    }

    @Synchronized
    fun pin(): String = currentPin

    @Synchronized
    fun attemptsRemaining(): Int = (maxAttempts.coerceAtLeast(1) - attempts).coerceAtLeast(0)

    @Synchronized
    fun regenerations(): Int = regenerationCount

    @Synchronized
    fun beginAttempt() {
        if (used || clockMs() - issuedAtMs >= lifetimeMs) {
            throw PairingPinExpiredException("pairing PIN expired or already used")
        }
        if (attempts >= maxAttempts.coerceAtLeast(1)) {
            throw PairingTooManyAttemptsException("too many pairing attempts")
        }
    }

    @Synchronized
    fun recordSuccess() {
        used = true
        attempts = 0
    }

    @Synchronized
    fun recordFailure() {
        attempts += 1
        if (attempts >= maxAttempts.coerceAtLeast(1)) {
            regenerate()
            throw PairingTooManyAttemptsException("too many pairing attempts")
        }
        throw PairingConfirmMismatchException("pairing confirmation mismatch")
    }

    @Synchronized
    fun regenerate() {
        currentPin = generatePin()
        issuedAtMs = clockMs()
        attempts = 0
        used = false
        regenerationCount += 1
    }

    private fun generatePin(): String = "%06d".format(rng.nextInt(1_000_000))

    override fun toString(): String =
        "PinTracker(pin=<redacted>, attempts=$attempts, used=$used, regenerations=$regenerationCount)"

    companion object {
        const val DEFAULT_PIN_LIFETIME_MS = 120_000L
        const val DEFAULT_MAX_ATTEMPTS = 5

        fun isValidPin(pin: String): Boolean =
            pin.length == 6 && pin.all { it in '0'..'9' }
    }
}

/**
 * JNI bridge to `crates/pairing/src/jni.rs` (`liborchardpane_pairing`).
 *
 * On Android, loads `liborchardpane_pairing.so` (or falls back to
 * `liborchardpane_transport.so` if linked into a single cdylib). On macOS/Windows
 * JVM unit and interop tests, locates the host Cargo build artifact in `target/`
 * via `System.load` so unit tests never require an Android `.so`.
 */
private object PairingV2NativeSupport {
    fun loadNativeLibrary(): Boolean {
        val explicit = System.getProperty("orchardpane.pairing.lib")?.takeIf { it.isNotBlank() }
            ?: System.getenv("ORCHARDPANE_PAIRING_LIB")?.takeIf { it.isNotBlank() }
        if (explicit != null) {
            val file = File(explicit)
            if (file.isFile && runCatching { System.load(file.absolutePath) }.isSuccess) {
                return true
            }
        }
        val userDir = File(System.getProperty("user.dir") ?: ".")
        val searchRoots = listOfNotNull(
            userDir,
            userDir.parentFile,
            userDir.parentFile?.parentFile,
        )
        val relativeCandidates = listOf(
            "target/release/liborchardpane_pairing.dylib",
            "target/debug/liborchardpane_pairing.dylib",
            "target/release/orchardpane_pairing.dll",
            "target/debug/orchardpane_pairing.dll",
            "target/release/liborchardpane_pairing.so",
            "target/debug/liborchardpane_pairing.so",
        )
        for (root in searchRoots) {
            for (rel in relativeCandidates) {
                val candidate = File(root, rel)
                if (candidate.isFile && runCatching { System.load(candidate.absolutePath) }.isSuccess) {
                    return true
                }
            }
        }
        if (runCatching { System.loadLibrary("orchardpane_pairing") }.isSuccess) {
            return true
        }
        return runCatching { System.loadLibrary("orchardpane_transport") }.isSuccess
    }

    fun exceptionForStatus(status: Int, defaultMessage: String): PairingV2Exception =
        when (status) {
            PairingV2Native.STATUS_INVALID -> PairingInvalidInputException(defaultMessage)
            PairingV2Native.STATUS_STATE -> PairingUnexpectedProtocolException(defaultMessage)
            PairingV2Native.STATUS_CONFIRM -> PairingConfirmMismatchException("pairing confirmation mismatch")
            PairingV2Native.STATUS_MALFORMED -> PairingMalformedException(defaultMessage)
            PairingV2Native.STATUS_INCOMPATIBLE ->
                LegacyPairingRequiredException("incompatible or legacy pairing protocol")
            PairingV2Native.STATUS_PIN_POLICY ->
                PairingPinExpiredException("PIN expired or attempt limit reached")
            else -> PairingV2Exception(defaultMessage)
        }
}

/**
 * JNI bridge to `crates/pairing/src/jni.rs` (`liborchardpane_pairing`).
 *
 * On Android, loads `liborchardpane_pairing.so` (or falls back to
 * `liborchardpane_transport.so` if linked into a single cdylib). On macOS/Windows
 * JVM unit and interop tests, locates the host Cargo build artifact in `target/`
 * via `System.load` so unit tests never require an Android `.so`.
 */
object PairingV2Native {
    const val STATUS_OK = 0
    const val STATUS_INVALID = -1
    const val STATUS_STATE = -2
    const val STATUS_CONFIRM = -3
    const val STATUS_MALFORMED = -4
    const val STATUS_INCOMPATIBLE = -5
    const val STATUS_INTERNAL = -6
    const val STATUS_PIN_POLICY = -7

    val available: Boolean by lazy { PairingV2NativeSupport.loadNativeLibrary() }

    /** Client `OPA2` state machine backed by a native Rust `JniPairV2Context`. */
    class ClientSession(
        pin: String,
        clientId: String,
        channelBinding: ByteArray,
    ) : AutoCloseable {
        private var handle: Long = 0L

        init {
            check(available) { "PairingV2Native JNI library is not loaded" }
            if (channelBinding.size != 32) {
                throw PairingInvalidInputException("channel binding must be 32 bytes")
            }
            val pinBytes = pin.trim().toByteArray(Charsets.UTF_8)
            val clientIdBytes = clientId.toByteArray(Charsets.UTF_8)
            val statusOut = IntArray(1) { STATUS_INTERNAL }
            try {
                handle = nativeClientNew(pinBytes, clientIdBytes, channelBinding, statusOut)
                if (handle == 0L || statusOut[0] != STATUS_OK) {
                    throw PairingV2NativeSupport.exceptionForStatus(statusOut[0], "invalid PIN or client_id")
                }
            } finally {
                pinBytes.fill(0)
            }
        }

        @Synchronized
        fun helloFrame(): ByteArray {
            val current = handle
            if (current == 0L) throw PairingUnexpectedProtocolException("client context closed")
            val statusOut = IntArray(1) { STATUS_INTERNAL }
            val frame = nativeClientHello(current, statusOut)
            if (frame == null || statusOut[0] != STATUS_OK) {
                throw PairingV2NativeSupport.exceptionForStatus(statusOut[0], "failed to build client hello frame")
            }
            return frame
        }

        @Synchronized
        fun finish(serverReply: ByteArray): Pair<ByteArray, ByteArray> {
            val current = handle
            if (current == 0L) throw PairingUnexpectedProtocolException("client context closed")
            val tokenOut = ByteArray(32)
            val statusOut = IntArray(1) { STATUS_INTERNAL }
            val confirmFrame = nativeClientFinish(current, serverReply, tokenOut, statusOut)
            if (confirmFrame == null || statusOut[0] != STATUS_OK) {
                tokenOut.fill(0)
                throw PairingV2NativeSupport.exceptionForStatus(statusOut[0], "failed to process server PAKE reply")
            }
            return confirmFrame to tokenOut
        }

        @Synchronized
        fun verify(serverConfirm: ByteArray) {
            val current = handle
            if (current == 0L) throw PairingUnexpectedProtocolException("client context closed")
            val status = nativeClientVerify(current, serverConfirm)
            if (status != STATUS_OK) {
                throw PairingV2NativeSupport.exceptionForStatus(status, "server confirmation verification failed")
            }
        }

        @Synchronized
        override fun close() {
            val current = handle
            handle = 0L
            if (current != 0L) {
                nativeCtxFree(current)
            }
        }
    }

    /** Server `OPA2` state machine backed by a native Rust `JniPairV2Context`. */
    class ServerSession(
        pin: String,
        channelBinding: ByteArray,
    ) : AutoCloseable {
        data class VerifiedOutput(
            val serverConfirmFrame: ByteArray,
            val token: ByteArray,
            val clientId: String,
        )

        private var handle: Long = 0L

        init {
            check(available) { "PairingV2Native JNI library is not loaded" }
            if (channelBinding.size != 32) {
                throw PairingInvalidInputException("channel binding must be 32 bytes")
            }
            val pinBytes = pin.trim().toByteArray(Charsets.UTF_8)
            val statusOut = IntArray(1) { STATUS_INTERNAL }
            try {
                handle = nativeServerNew(pinBytes, channelBinding, statusOut)
                if (handle == 0L || statusOut[0] != STATUS_OK) {
                    throw PairingV2NativeSupport.exceptionForStatus(
                        statusOut[0],
                        "invalid server PIN or channel binding",
                    )
                }
            } finally {
                pinBytes.fill(0)
            }
        }

        @Synchronized
        fun reply(clientHello: ByteArray): ByteArray {
            val current = handle
            if (current == 0L) throw PairingUnexpectedProtocolException("server context closed")
            val statusOut = IntArray(1) { STATUS_INTERNAL }
            val replyFrame = nativeServerReply(current, clientHello, statusOut)
            if (replyFrame == null || statusOut[0] != STATUS_OK) {
                throw PairingV2NativeSupport.exceptionForStatus(statusOut[0], "invalid client OPA2 hello")
            }
            return replyFrame
        }

        @Synchronized
        fun verify(clientConfirm: ByteArray): VerifiedOutput {
            val current = handle
            if (current == 0L) throw PairingUnexpectedProtocolException("server context closed")
            val tokenOut = ByteArray(32)
            val clientIdOut = ByteArray(PairingV2Protocol.MAX_CLIENT_ID_LEN)
            val clientIdLenOut = IntArray(1)
            val statusOut = IntArray(1) { STATUS_INTERNAL }
            val serverConfirm = nativeServerVerify(
                current,
                clientConfirm,
                tokenOut,
                clientIdOut,
                clientIdLenOut,
                statusOut,
            )
            if (serverConfirm == null || statusOut[0] != STATUS_OK) {
                tokenOut.fill(0)
                throw PairingV2NativeSupport.exceptionForStatus(
                    statusOut[0],
                    "client confirmation verification failed",
                )
            }
            val idLen = clientIdLenOut[0].coerceIn(0, PairingV2Protocol.MAX_CLIENT_ID_LEN)
            val clientId = String(clientIdOut, 0, idLen, Charsets.UTF_8)
            return VerifiedOutput(
                serverConfirmFrame = serverConfirm,
                token = tokenOut,
                clientId = clientId,
            )
        }

        @Synchronized
        override fun close() {
            val current = handle
            handle = 0L
            if (current != 0L) {
                nativeCtxFree(current)
            }
        }
    }

    /**
     * Calls the Rust HKDF/HMAC key schedule over JNI to verify the golden vector
     * in `docs/design/pairing-v2.md` §2.7.
     */
    fun keyScheduleVector(
        binding: ByteArray,
        clientId: String,
        pakeMsgC: ByteArray,
        pakeMsgS: ByteArray,
        k1: ByteArray,
        k2: ByteArray,
    ): GoldenVectorOutput? {
        if (!available) return null
        val packed = nativeKeyScheduleVector(
            binding,
            clientId.toByteArray(Charsets.UTF_8),
            pakeMsgC,
            pakeMsgS,
            k1,
            k2,
        ) ?: return null
        if (packed.size < 4 + 32 * 5) return null
        val buf = ByteBuffer.wrap(packed).order(ByteOrder.BIG_ENDIAN)
        val ctxLen = buf.short.toInt() and 0xFFFF
        if (2 + ctxLen + 2 > packed.size) return null
        val ctx = packed.copyOfRange(2, 2 + ctxLen)
        val trOffset = 2 + ctxLen
        val trLen = ((packed[trOffset].toInt() and 0xFF) shl 8) or (packed[trOffset + 1].toInt() and 0xFF)
        val keysOffset = trOffset + 2 + trLen
        if (keysOffset + 160 != packed.size) return null
        val transcript = packed.copyOfRange(trOffset + 2, keysOffset)
        return GoldenVectorOutput(
            context = ctx,
            transcript = transcript,
            kClient = packed.copyOfRange(keysOffset, keysOffset + 32),
            kServer = packed.copyOfRange(keysOffset + 32, keysOffset + 64),
            token = packed.copyOfRange(keysOffset + 64, keysOffset + 96),
            confirmC = packed.copyOfRange(keysOffset + 96, keysOffset + 128),
            confirmS = packed.copyOfRange(keysOffset + 128, keysOffset + 160),
        )
    }

    @JvmStatic
    private external fun nativeClientNew(
        pin: ByteArray,
        clientId: ByteArray,
        binding: ByteArray,
        statusOut: IntArray,
    ): Long

    @JvmStatic
    private external fun nativeClientHello(
        context: Long,
        statusOut: IntArray,
    ): ByteArray?

    @JvmStatic
    private external fun nativeClientFinish(
        context: Long,
        serverReply: ByteArray,
        tokenOut: ByteArray,
        statusOut: IntArray,
    ): ByteArray?

    @JvmStatic
    private external fun nativeClientVerify(
        context: Long,
        serverConfirm: ByteArray,
    ): Int

    @JvmStatic
    private external fun nativeServerNew(
        pin: ByteArray,
        binding: ByteArray,
        statusOut: IntArray,
    ): Long

    @JvmStatic
    private external fun nativeServerReply(
        context: Long,
        clientHello: ByteArray,
        statusOut: IntArray,
    ): ByteArray?

    @JvmStatic
    private external fun nativeServerVerify(
        context: Long,
        clientConfirm: ByteArray,
        tokenOut: ByteArray,
        clientIdOut: ByteArray,
        clientIdLenOut: IntArray,
        statusOut: IntArray,
    ): ByteArray?

    @JvmStatic
    private external fun nativeCtxFree(context: Long)

    @JvmStatic
    private external fun nativeKeyScheduleVector(
        binding: ByteArray,
        clientId: ByteArray,
        pakeClient: ByteArray,
        pakeServer: ByteArray,
        k1: ByteArray,
        k2: ByteArray,
    ): ByteArray?
}

/**
 * Wire framing and version negotiation for `OPA2` and `OPA1` (`docs/design/pairing-v2.md` §2.4, §2.8).
 */
object PairingV2Protocol {
    const val OPA2_VERSION: Int = 1
    const val MAX_CLIENT_ID_LEN: Int = 64
    const val PAKE_STEP1_LEN: Int = 48
    const val PAKE_STEP2_LEN: Int = 32
    const val MAX_CLIENT_HELLO_LEN: Int = 6 + MAX_CLIENT_ID_LEN + PAKE_STEP1_LEN
    const val SERVER_REPLY_LEN: Int = 5 + PAKE_STEP2_LEN
    const val CONFIRM_FRAME_LEN: Int = 4 + 32
    const val ABORT_FRAME_LEN: Int = 4 + 2

    internal val MAGIC_OPA1 = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte())
    internal val MAGIC_OPA2 = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '2'.code.toByte())
    internal val MAGIC_OPC2 = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'C'.code.toByte(), '2'.code.toByte())
    internal val MAGIC_OPS2 = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'S'.code.toByte(), '2'.code.toByte())
    internal val MAGIC_OPAE = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), 'E'.code.toByte())

    /** Generates a printable ASCII installation identifier (`client-` + 16 random hex bytes). */
    fun generateClientId(): String {
        val bytes = ByteArray(16).also { SecureRandom().nextBytes(it) }
        val sb = StringBuilder(7 + bytes.size * 2)
        sb.append("client-")
        for (b in bytes) {
            sb.append("%02x".format(b.toInt() and 0xFF))
        }
        return sb.toString()
    }

    /** Validates that [clientId] is 1..=64 printable ASCII graphic characters (`0x21..0x7E`). */
    fun isValidClientId(clientId: String): Boolean {
        val bytes = clientId.toByteArray(Charsets.UTF_8)
        if (bytes.isEmpty() || bytes.size > MAX_CLIENT_ID_LEN || bytes.size != clientId.length) {
            return false
        }
        return bytes.all { (it.toInt() and 0xFF) in 0x21..0x7E }
    }

    /**
     * Runs the client half of `OPA2` over [input] and [output], bound to the
     * 32-byte SHA-256 [channelBinding] of the server's leaf certificate on this
     * TLS connection.
     */
    fun pairClient(
        input: InputStream,
        output: OutputStream,
        pin: String,
        clientId: String,
        channelBinding: ByteArray,
    ): PairingKey {
        if (channelBinding.size != 32 || !isValidClientId(clientId)) {
            throw PairingInvalidInputException("invalid channel binding or client_id")
        }
        PairingV2Native.ClientSession(pin, clientId, channelBinding).use { client ->
            val hello = client.helloFrame()
            output.write(hello)
            output.flush()

            val reply = PairingV2ClientWire.readServerFrame(input, expectPake = true)
            val (confirmFrame, token) = client.finish(reply)
            try {
                output.write(confirmFrame)
                output.flush()

                val serverConfirm = PairingV2ClientWire.readServerFrame(input, expectPake = false)
                client.verify(serverConfirm)
                return PairingKey.fromParts(channelBinding.copyOf(), token)
            } finally {
                token.fill(0)
            }
        }
    }

    /**
     * Host-side version negotiation and handshake for `OPA2` and `OPA1`.
     */
    fun acceptPairing(
        input: InputStream,
        output: OutputStream,
        channelBinding: ByteArray,
        pinTracker: PinTracker? = null,
        storedTokens: List<ByteArray> = emptyList(),
        allowLegacyPairing: Boolean = true,
    ): ServerPairingResult {
        if (channelBinding.size != 32) {
            throw PairingInvalidInputException("channel binding must be 32 bytes")
        }
        val magic = ByteArray(4)
        PairingV2ClientWire.readExact(input, magic)
        return PairingV2ServerWire.dispatchAfterMagic(
            magic = magic,
            input = input,
            output = output,
            channelBinding = channelBinding,
            pinTracker = pinTracker,
            storedTokens = storedTokens,
            allowLegacyPairing = allowLegacyPairing,
        )
    }

    /**
     * Saves the caller's `socket.soTimeout` before setting [authTimeoutMs] and
     * restores it in `finally` (`EXTRA-09`).
     */
    fun <T> authenticateSocketWithTimeoutRestore(
        socket: Socket,
        authTimeoutMs: Int = 10_000,
        block: () -> T,
    ): T {
        val previousTimeout = socket.soTimeout
        socket.soTimeout = authTimeoutMs
        return try {
            block()
        } finally {
            runCatching { socket.soTimeout = previousTimeout }
        }
    }
}

private object PairingV2ServerWire {
    const val ABORT_CONFIRM_MISMATCH = 1
    const val ABORT_PIN_EXPIRED = 2
    const val ABORT_TOO_MANY_ATTEMPTS = 3
    const val ABORT_LEGACY_REJECTED = 4
    const val ABORT_UNSUPPORTED_VERSION = 5
    const val ABORT_MALFORMED = 6
    const val ABORT_UNEXPECTED_PROTOCOL = 7

    private val OPA1_ACK = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '1'.code.toByte(), 1)

    fun dispatchAfterMagic(
        magic: ByteArray,
        input: InputStream,
        output: OutputStream,
        channelBinding: ByteArray,
        pinTracker: PinTracker?,
        storedTokens: List<ByteArray>,
        allowLegacyPairing: Boolean,
    ): ServerPairingResult =
        when {
            magic.contentEquals(PairingV2Protocol.MAGIC_OPA2) -> {
                val activeTracker = pinTracker ?: run {
                    sendAbort(output, ABORT_UNEXPECTED_PROTOCOL, 0)
                    throw PairingUnexpectedProtocolException("PIN pairing not active on host")
                }
                acceptOpa2AfterMagic(input, output, channelBinding, activeTracker)
            }
            magic.contentEquals(PairingV2Protocol.MAGIC_OPA1) ->
                acceptLegacyAfterMagic(input, output, pinTracker, storedTokens, allowLegacyPairing)
            else -> {
                sendAbort(output, ABORT_MALFORMED, 0)
                throw PairingMalformedException("unexpected pairing magic")
            }
        }

    private fun acceptOpa2AfterMagic(
        input: InputStream,
        output: OutputStream,
        channelBinding: ByteArray,
        pinTracker: PinTracker,
    ): ServerPairingResult {
        val hello = readOpa2HelloAfterMagic(input, output)
        runWithAbortOnError(output) { pinTracker.beginAttempt() }

        PairingV2Native.ServerSession(pinTracker.pin(), channelBinding).use { server ->
            val reply = runWithAbortOnError(output) { server.reply(hello) }
            output.write(reply)
            output.flush()

            val confirmFrame = readClientConfirmFrame(input, output)
            val verified = verifyClientConfirmOnServer(server, confirmFrame, pinTracker, output)
            pinTracker.recordSuccess()
            output.write(verified.serverConfirmFrame)
            output.flush()
            return ServerPairingResult(
                protocol = PairingProtocolVersion.V2,
                clientId = verified.clientId,
                token = verified.token,
            )
        }
    }

    private fun readOpa2HelloAfterMagic(input: InputStream, output: OutputStream): ByteArray {
        val header = ByteArray(2)
        PairingV2ClientWire.readExact(input, header)
        val version = header[0].toInt() and 0xFF
        if (version != PairingV2Protocol.OPA2_VERSION) {
            sendAbort(output, ABORT_UNSUPPORTED_VERSION, version)
            throw PairingUnsupportedVersionException(version)
        }
        val idLen = header[1].toInt() and 0xFF
        if (idLen == 0 || idLen > PairingV2Protocol.MAX_CLIENT_ID_LEN) {
            sendAbort(output, ABORT_MALFORMED, 0)
            throw PairingMalformedException("invalid client id length $idLen")
        }
        val rest = ByteArray(idLen + PairingV2Protocol.PAKE_STEP1_LEN)
        PairingV2ClientWire.readExact(input, rest)
        val hello = ByteArray(6 + rest.size)
        PairingV2Protocol.MAGIC_OPA2.copyInto(hello, 0)
        hello[4] = header[0]
        hello[5] = header[1]
        rest.copyInto(hello, 6)
        return hello
    }

    private fun readClientConfirmFrame(input: InputStream, output: OutputStream): ByteArray {
        val confirmHead = ByteArray(4)
        PairingV2ClientWire.readExact(input, confirmHead)
        if (!confirmHead.contentEquals(PairingV2Protocol.MAGIC_OPC2)) {
            sendAbort(output, ABORT_MALFORMED, 0)
            throw PairingMalformedException("unexpected client confirm magic")
        }
        val confirmMac = ByteArray(32)
        PairingV2ClientWire.readExact(input, confirmMac)
        val confirmFrame = ByteArray(PairingV2Protocol.CONFIRM_FRAME_LEN)
        confirmHead.copyInto(confirmFrame, 0)
        confirmMac.copyInto(confirmFrame, 4)
        return confirmFrame
    }

    private fun verifyClientConfirmOnServer(
        server: PairingV2Native.ServerSession,
        confirmFrame: ByteArray,
        pinTracker: PinTracker,
        output: OutputStream,
    ): PairingV2Native.ServerSession.VerifiedOutput =
        try {
            server.verify(confirmFrame)
        } catch (error: PairingConfirmMismatchException) {
            val failureError = runCatching { pinTracker.recordFailure() }.exceptionOrNull()
            val toThrow = (failureError as? PairingV2Exception) ?: error
            sendAbortForException(output, toThrow)
            throw toThrow
        } catch (error: PairingV2Exception) {
            sendAbortForException(output, error)
            throw error
        }

    private inline fun <T> runWithAbortOnError(output: OutputStream, block: () -> T): T =
        try {
            block()
        } catch (error: PairingV2Exception) {
            sendAbortForException(output, error)
            throw error
        }

    private fun acceptLegacyAfterMagic(
        input: InputStream,
        output: OutputStream,
        pinTracker: PinTracker?,
        storedTokens: List<ByteArray>,
        allowLegacyPairing: Boolean,
    ): ServerPairingResult {
        val candidateToken = ByteArray(32)
        PairingV2ClientWire.readExact(input, candidateToken)

        // Check stored tokens (including v2-enrolled client tokens) in constant time
        // without early exit across the token list, matching crates/pairing/src/v2.rs.
        var matchedToken: ByteArray? = null
        for (expected in storedTokens) {
            if (expected.size == 32 && MessageDigest.isEqual(candidateToken, expected)) {
                matchedToken = expected.copyOf()
            }
        }
        if (matchedToken != null) {
            output.write(OPA1_ACK)
            output.flush()
            return ServerPairingResult(
                protocol = PairingProtocolVersion.V1,
                clientId = null,
                token = matchedToken,
            )
        }

        val activeTracker = requireLegacyPinAllowed(pinTracker, allowLegacyPairing)
        activeTracker.beginAttempt()
        val expectedPinKey = PairingKey.fromPin(activeTracker.pin())
        if (!MessageDigest.isEqual(candidateToken, expectedPinKey.token)) {
            activeTracker.recordFailure()
            throw SecurityException("wrong pairing token")
        }
        activeTracker.recordSuccess()
        output.write(OPA1_ACK)
        output.flush()
        return ServerPairingResult(
            protocol = PairingProtocolVersion.V1,
            clientId = null,
            token = expectedPinKey.token.copyOf(),
        )
    }

    private fun requireLegacyPinAllowed(
        pinTracker: PinTracker?,
        allowLegacyPairing: Boolean,
    ): PinTracker {
        if (pinTracker == null) {
            throw SecurityException("wrong pairing token")
        }
        if (!allowLegacyPairing) {
            throw LegacyPairingRequiredException("legacy OPA1 pairing rejected by policy")
        }
        return pinTracker
    }

    private fun sendAbort(output: OutputStream, reason: Int, detail: Int) {
        val frame = byteArrayOf(
            PairingV2Protocol.MAGIC_OPAE[0],
            PairingV2Protocol.MAGIC_OPAE[1],
            PairingV2Protocol.MAGIC_OPAE[2],
            PairingV2Protocol.MAGIC_OPAE[3],
            reason.toByte(),
            detail.toByte(),
        )
        runCatching {
            output.write(frame)
            output.flush()
        }
    }

    private fun sendAbortForException(output: OutputStream, error: PairingV2Exception) {
        when (error) {
            is PairingConfirmMismatchException -> sendAbort(output, ABORT_CONFIRM_MISMATCH, 0)
            is PairingPinExpiredException -> sendAbort(output, ABORT_PIN_EXPIRED, 0)
            is PairingTooManyAttemptsException -> sendAbort(output, ABORT_TOO_MANY_ATTEMPTS, 0)
            is LegacyPairingRequiredException -> sendAbort(output, ABORT_LEGACY_REJECTED, 0)
            is PairingUnsupportedVersionException -> sendAbort(output, ABORT_UNSUPPORTED_VERSION, error.version)
            is PairingUnexpectedProtocolException -> sendAbort(output, ABORT_UNEXPECTED_PROTOCOL, 0)
            else -> sendAbort(output, ABORT_MALFORMED, 0)
        }
    }
}

private object PairingV2ClientWire {
    fun readServerFrame(input: InputStream, expectPake: Boolean): ByteArray {
        val head = readServerHeader(input, expectPake)
        val magic = head.copyOfRange(0, 4)
        return when {
            magic.contentEquals(PairingV2Protocol.MAGIC_OPA2) -> {
                val rest = ByteArray(PairingV2Protocol.PAKE_STEP2_LEN)
                readExact(input, rest)
                ByteArray(PairingV2Protocol.SERVER_REPLY_LEN).also { frame ->
                    head.copyInto(frame, 0)
                    rest.copyInto(frame, 5)
                }
            }
            magic.contentEquals(PairingV2Protocol.MAGIC_OPS2) ->
                readServerConfirmBody(input, head, expectPake)
            else -> throw exceptionForControlMagic(input, head, magic)
        }
    }

    private fun exceptionForControlMagic(
        input: InputStream,
        head: ByteArray,
        magic: ByteArray,
    ): Exception =
        when {
            magic.contentEquals(PairingV2Protocol.MAGIC_OPA1) ->
                LegacyPairingRequiredException("host replied with legacy OPA1")
            magic.contentEquals(PairingV2Protocol.MAGIC_OPAE) ->
                readServerAbortException(input, head[4].toInt() and 0xFF)
            else -> PairingMalformedException("unexpected server frame magic")
        }

    private fun readServerHeader(input: InputStream, expectPake: Boolean): ByteArray {
        val first = input.read()
        if (first < 0) {
            if (expectPake) {
                throw LegacyPairingRequiredException("host closed connection on OPA2 hello (legacy v1 host)")
            }
            throw EOFException("connection closed waiting for server confirmation")
        }
        val head = ByteArray(5)
        head[0] = first.toByte()
        readExact(input, head, offset = 1, length = 4)
        return head
    }

    private fun readServerConfirmBody(
        input: InputStream,
        head: ByteArray,
        expectPake: Boolean,
    ): ByteArray {
        if (expectPake) {
            throw PairingUnexpectedProtocolException("received OPS2 before PAKE reply")
        }
        val rest = ByteArray(31)
        readExact(input, rest)
        return ByteArray(PairingV2Protocol.CONFIRM_FRAME_LEN).also { frame ->
            head.copyInto(frame, 0)
            rest.copyInto(frame, 5)
        }
    }

    private fun readServerAbortException(input: InputStream, reason: Int): Exception {
        val detail = input.read()
        if (detail < 0) {
            return EOFException("truncated OPAE abort frame")
        }
        return abortException(reason, detail and 0xFF)
    }

    private fun abortException(reason: Int, detail: Int): PairingV2Exception =
        when (reason) {
            PairingV2ServerWire.ABORT_CONFIRM_MISMATCH ->
                PairingConfirmMismatchException("pairing confirmation mismatch")
            PairingV2ServerWire.ABORT_PIN_EXPIRED ->
                PairingPinExpiredException("pairing PIN expired or already used")
            PairingV2ServerWire.ABORT_TOO_MANY_ATTEMPTS ->
                PairingTooManyAttemptsException("too many pairing attempts")
            PairingV2ServerWire.ABORT_LEGACY_REJECTED ->
                LegacyPairingRequiredException("legacy pairing rejected")
            PairingV2ServerWire.ABORT_UNSUPPORTED_VERSION ->
                PairingUnsupportedVersionException(detail)
            PairingV2ServerWire.ABORT_MALFORMED ->
                PairingMalformedException("peer rejected a malformed pairing frame")
            PairingV2ServerWire.ABORT_UNEXPECTED_PROTOCOL ->
                PairingUnexpectedProtocolException("unexpected pairing protocol")
            else -> PairingMalformedException("unknown pairing abort reason $reason")
        }

    fun readExact(
        input: InputStream,
        buffer: ByteArray,
        offset: Int = 0,
        length: Int = buffer.size - offset,
    ) {
        var pos = offset
        val end = offset + length
        while (pos < end) {
            val read = input.read(buffer, pos, end - pos)
            if (read < 0) throw EOFException("closed during pairing")
            pos += read
        }
    }
}
