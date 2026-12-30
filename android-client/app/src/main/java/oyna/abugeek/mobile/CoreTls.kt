package oyna.abugeek.mobile

import java.io.EOFException
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.Socket
import uniffi.oyna_core_ffi.Confirmation
import uniffi.oyna_core_ffi.Core
import uniffi.oyna_core_ffi.CoreException
import uniffi.oyna_core_ffi.PairingChoice as FfiPairingChoice
import uniffi.oyna_core_ffi.Platform
import uniffi.oyna_core_ffi.TlsSession
import uniffi.oyna_core_ffi.UpgradeRole

/** What the person chose after comparing the code. */
sealed class PairingChoice {
    /** The codes match: let in for this visit, save, or add to My Devices. */
    data class Accept(val tier: FfiPairingChoice) : PairingChoice()
    object Reject : PairingChoice()
    object ShowOnly : PairingChoice()
    data class EnterCode(val digits: String) : PairingChoice()
}

/** How a pairing ended. */
enum class PairResult {
    /** Someone said no; nothing was kept. */
    DECLINED,
    /** Someone chose "Just this once": trusted for this visit only, not listed. */
    ONCE,
    /** Saved one-to-one (remembered, never in My Devices). */
    SAVED,
    /** Added to My Devices. */
    MINE;

    val isStored: Boolean get() = this == SAVED || this == MINE
}

/** Result and authenticated peer name from pairing. */
data class PairOutcome(
    val result: PairResult,
    val peerName: String? = null,
    val tier: FfiPairingChoice? = null,
    val localTier: FfiPairingChoice? = null,
    val peerTier: FfiPairingChoice? = null,
) {
    val downgradedFromMine: Boolean
        get() = localTier == FfiPairingChoice.MINE &&
            peerTier != null &&
            peerTier != FfiPairingChoice.MINE
}

/** The code and emblem the person compares on both screens. */
data class PairingComparison(
    val digits: String,
    val shapes: ByteArray,
    val colors: ByteArray,
    val peerName: String,
    val myDevicesCount: Int = 0,
    val myDevicesSoftCap: Int = 8,
)

/**
 * Runs the core's sans-IO TLS session over an Android socket.
 *
 * The app keeps owning the socket: the session produces records, the socket
 * carries them. This is the only way to get the TLS exporter media keys on
 * Android, because `SSLSocket` does not expose RFC 5705 exporters.
 */
internal object CoreTls {
    private const val BUFFER = 16 * 1024
    private const val SCAN_ANSWER_TIMEOUT_MS = 120_000

    fun connect(core: Core, socket: Socket, pairing: Boolean): TlsSession {
        val session = core.startClientSession(pairing)
        try {
            pump(socket, session)
        } catch (error: Exception) {
            throw IOException("TLS handshake: ${error.message}", error)
        }
        return session
    }

    /** Opens a one-off session with a host outside the trusted group. */
    fun connectOnce(core: Core, socket: Socket): TlsSession {
        val session = core.startOneOffSession()
        try {
            pump(socket, session)
        } catch (error: Exception) {
            throw IOException("TLS handshake: ${error.message}", error)
        }
        return session
    }

    fun connectLegacy(core: Core, socket: Socket, code: String): TlsSession {
        val session = core.startLegacySession(code)
        pump(socket, session)
        return session
    }

    /** Send the pairing token and upgrade only after the viewer owns the connection. */
    fun upgradeLegacy(
        session: TlsSession,
        core: Core,
        socket: Socket,
        code: String,
        token: ByteArray,
    ): TlsSession {
        val input = TlsInput(socket, session)
        val output = TlsOutput(socket, session)
        val magic = byteArrayOf('O'.code.toByte(), 'P'.code.toByte(), 'A'.code.toByte(), '2'.code.toByte())
        output.write(magic + token)
        output.flush()
        val reply = ByteArray(5)
        readFully(input, reply)
        if (!reply.copyOfRange(0, 4).contentEquals(magic) || reply[4].toInt() != 1) {
            throw IOException("the host refused the pairing token")
        }
        val binding = session.upgradeBinding()
        val fingerprint = core.legacyFingerprint(code)
        val hello = core.createUpgradeHello(UpgradeRole.VIEWER, fingerprint, binding)
        writeFrame(output, hello)
        val hostHello = readFrame(input)
        core.completeUpgrade(UpgradeRole.HOST, fingerprint, binding, hostHello)
        return session
    }

    private fun readFully(input: InputStream, buffer: ByteArray) {
        var offset = 0
        while (offset < buffer.size) {
            val read = input.read(buffer, offset, buffer.size - offset)
            if (read < 0) throw EOFException("connection closed")
            offset += read
        }
    }

    fun accept(
        core: Core,
        socket: Socket,
        input: InputStream = socket.getInputStream(),
    ): TlsSession {
        val hello = ByteArray(BUFFER)
        var length = 0
        while (true) {
            if (length == hello.size) {
                throw IOException("TLS ClientHello is too large")
            }
            val read = input.read(hello, length, hello.size - length)
            if (read < 0) {
                throw EOFException("connection closed before the TLS ClientHello")
            }
            length += read
            val session = try {
                core.startServerSession(hello.copyOf(length))
            } catch (_: CoreException.Incomplete) {
                continue
            }
            try {
                pump(socket, session, input)
            } catch (error: Exception) {
                throw IOException("TLS handshake: ${error.message}", error)
            }
            return session
        }
    }

    fun pump(
        socket: Socket,
        session: TlsSession,
        input: InputStream = socket.getInputStream(),
    ) {
        val output = socket.getOutputStream()
        var pending = session.takeOutgoing()
        val buffer = ByteArray(BUFFER)
        while (true) {
            if (pending.isNotEmpty()) {
                output.write(pending)
                output.flush()
            }
            if (!session.isHandshaking()) {
                return
            }
            val read = input.read(buffer)
            if (read < 0) {
                throw EOFException("TLS handshake closed")
            }
            pending = session.receive(if (read == buffer.size) buffer else buffer.copyOf(read))
        }
    }

    /**
     * Pairs this Android device with a host that has an offer open. The caller
     * shows [PairingComparison] and returns the person's answer.
     */
    suspend fun pair(
        core: Core,
        socket: Socket,
        peerName: String,
        confirm: suspend (PairingComparison) -> PairingChoice,
    ): PairOutcome {
        val session = connect(core, socket, pairing = true)
        val input = TlsInput(socket, session)
        val output = TlsOutput(socket, session)
        val binding = session.pairingBinding()
        val initiator = core.beginPairingInitiator(binding)

        writeFrame(output, initiator.message)
        val response = readFrame(input)
        val reveal = initiator.session.handleMessage(response)
            ?: throw IOException("the host did not send a pairing response")
        writeFrame(output, reveal)

        return completePairingExchange(
            core = core,
            pairingSession = initiator.session,
            input = input,
            output = output,
            peerName = peerName,
            missingNonceMessage = "the host did not reveal its pairing nonce",
            confirm = confirm,
        )
    }

    /**
     * Pairs with the computer whose code this phone scanned. The code carries
     * the proof, so nobody compares digits here; the person at the computer
     * still says yes, and that is what the last read waits for.
     */
    fun pairScan(core: Core, socket: Socket, payload: String): PairOutcome {
        val session = connect(core, socket, pairing = true)
        val input = TlsInput(socket, session)
        val output = TlsOutput(socket, session)
        val start = core.beginPairingScanInitiator(session.pairingBinding(), payload)
        writeFrame(output, start.message)
        val reveal = start.session.handleMessage(readFrame(input))
            ?: throw IOException("the host did not send a pairing response")
        writeFrame(output, reveal)
        writeFrame(output, start.session.scanProofMessage() ?: throw IOException("no scan proof"))
        socket.soTimeout = SCAN_ANSWER_TIMEOUT_MS
        val confirm = start.session.handleMessage(readFrame(input))
            ?: throw IOException("the host did not add this device")
        writeFrame(output, confirm)
        val peer = start.session.pairedPeer()
        if (peer == null || !peer.publicKey.contentEquals(session.peerPublicKey())) {
            throw IOException("the scanned code belongs to another device")
        }
        return finishPairing(core, start.session)
    }

    /**
     * Answers a viewer's pairing request on this device's host. The caller
     * shows [PairingComparison] and returns the person's answer.
     */
    suspend fun pairAccept(
        core: Core,
        socket: Socket,
        session: TlsSession,
        confirm: suspend (PairingComparison) -> PairingChoice,
    ): PairOutcome {
        val input = TlsInput(socket, session)
        val output = TlsOutput(socket, session)
        val commit = readFrame(input)
        val responder = core.beginPairingResponder(session.pairingBinding(), commit)
        writeFrame(output, responder.message)
        val reveal = readFrame(input)
        responder.session.handleMessage(reveal)

        return completePairingExchange(
            core = core,
            pairingSession = responder.session,
            input = input,
            output = output,
            // The responder learns the name only when pairing finishes.
            peerName = "",
            missingNonceMessage = "the viewer did not reveal its pairing nonce",
            confirm = confirm,
        )
    }

    private suspend fun completePairingExchange(
        core: Core,
        pairingSession: uniffi.oyna_core_ffi.PairingHandle,
        input: InputStream,
        output: OutputStream,
        peerName: String,
        missingNonceMessage: String,
        confirm: suspend (PairingComparison) -> PairingChoice,
    ): PairOutcome {
        val confirmation = pairingSession.confirmation()
            ?: throw IOException(missingNonceMessage)
        val myCount = runCatching { core.myDevices().size }.getOrDefault(0)
        val softCap = core.myDevicesSoftCap().toInt()
        val choice = confirm(
            PairingComparison(
                digits = confirmation.digits,
                shapes = confirmation.emblemShapes,
                colors = confirmation.emblemColors,
                peerName = peerName,
                myDevicesCount = myCount,
                myDevicesSoftCap = softCap,
            ),
        )
        when (choice) {
            PairingChoice.Reject -> {
                writeFrame(output, pairingSession.reject())
                return PairOutcome(PairResult.DECLINED)
            }
            is PairingChoice.Accept -> {
                writeFrame(output, pairingSession.accept(choice.tier))
                val peerConfirm = readFrame(input)
                pairingSession.handleMessage(peerConfirm)
            }
            is PairingChoice.EnterCode -> {
                val accept = try {
                    pairingSession.enterCode(choice.digits)
                } catch (error: Exception) {
                    runCatching { pairingSession.reject() }.getOrNull()?.let {
                        writeFrame(output, it)
                    }
                    throw IOException("the typed code did not match", error)
                }
                writeFrame(output, accept)
                val peerConfirm = readFrame(input)
                pairingSession.handleMessage(peerConfirm)
            }
            PairingChoice.ShowOnly -> {
                pairingSession.showOnly()?.let { writeFrame(output, it) }
                while (pairingSession.pairedPeer() == null) {
                    val reply = readFrame(input)
                    pairingSession.handleMessage(reply)?.let { writeFrame(output, it) }
                }
            }
        }
        return finishPairing(core, pairingSession)
    }

    private fun finishPairing(core: Core, pairingSession: uniffi.oyna_core_ffi.PairingHandle): PairOutcome {
        val tier = pairingSession.tier()
        val localTier = pairingSession.localTier()
        val peerTier = pairingSession.peerTier()
        val peer = pairingSession.pairedPeer()
        core.finishPairing(pairingSession, peer?.platform ?: Platform.UNKNOWN)
        val result = when (tier) {
            FfiPairingChoice.ONCE -> PairResult.ONCE
            FfiPairingChoice.SAVE -> PairResult.SAVED
            FfiPairingChoice.MINE -> PairResult.MINE
        }
        return PairOutcome(result, peer?.name, tier, localTier, peerTier)
    }

    fun writeFrame(output: OutputStream, message: ByteArray) {
        if (message.size > 0xFFFF) {
            throw IOException("pairing message is too large")
        }
        output.write(byteArrayOf((message.size ushr 8).toByte(), message.size.toByte()))
        output.write(message)
        output.flush()
    }

    fun readFrame(input: InputStream): ByteArray {
        val length = ByteArray(2)
        var offset = 0
        while (offset < 2) {
            val read = input.read(length, offset, 2 - offset)
            if (read < 0) throw EOFException("pairing connection closed")
            offset += read
        }
        val size = ((length[0].toInt() and 0xFF) shl 8) or (length[1].toInt() and 0xFF)
        if (size == 0 || size > 512) throw IOException("bad pairing frame length $size")
        val message = ByteArray(size)
        offset = 0
        while (offset < size) {
            val read = input.read(message, offset, size - offset)
            if (read < 0) throw EOFException("pairing connection closed")
            offset += read
        }
        return message
    }
}

/** Reads decrypted application bytes, feeding records through the core. */
internal class TlsInput(
    private val socket: Socket,
    private val session: TlsSession,
    private val encrypted: InputStream = socket.getInputStream(),
) : InputStream() {
    private val encryptedOut = socket.getOutputStream()
    private val record = ByteArray(16 * 1024)

    override fun read(): Int {
        val one = ByteArray(1)
        return if (read(one, 0, 1) <= 0) -1 else one[0].toInt() and 0xFF
    }

    override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
        if (length == 0) return 0
        while (true) {
            val plain = session.read(length.toUInt())
            if (plain.isNotEmpty()) {
                plain.copyInto(buffer, offset)
                return plain.size
            }
            val read = encrypted.read(record)
            if (read < 0) return -1
            val outgoing = try {
                session.receive(if (read == record.size) record else record.copyOf(read))
            } catch (error: Exception) {
                throw IOException("TLS receive: ${error.message}", error)
            }
            if (outgoing.isNotEmpty()) {
                encryptedOut.write(outgoing)
                encryptedOut.flush()
            }
        }
    }
}

/** Encrypts application writes through the core. */
internal class TlsOutput(
    private val socket: Socket,
    private val session: TlsSession,
) : OutputStream() {
    private val encrypted = socket.getOutputStream()

    override fun write(value: Int) {
        write(byteArrayOf(value.toByte()), 0, 1)
    }

    override fun write(buffer: ByteArray, offset: Int, length: Int) {
        val outgoing = try {
            session.send(if (offset == 0 && length == buffer.size) buffer else buffer.copyOfRange(offset, offset + length))
        } catch (error: Exception) {
            throw IOException("TLS send: ${error.message}", error)
        }
        if (outgoing.isNotEmpty()) {
            encrypted.write(outgoing)
            encrypted.flush()
        }
    }

    override fun flush() {
        encrypted.flush()
    }
}
