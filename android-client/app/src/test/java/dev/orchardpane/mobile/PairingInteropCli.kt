package dev.orchardpane.mobile

import java.io.ByteArrayInputStream
import java.io.EOFException
import java.io.File
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.security.KeyFactory
import java.security.KeyStore
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.SecureRandom
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.spec.PKCS8EncodedKeySpec
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SNIHostName
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLException
import javax.net.ssl.SSLSocket
import javax.net.ssl.TrustManager
import kotlin.system.exitProcess

/**
 * Command-line participant for `scripts/pairing-interop.py` speaking the
 * JSON-line contract over stdout.
 *
 * Never logs or prints the PIN or confirmation MACs; prints `token_hex` only
 * when `--print-token` is explicitly passed by the test harness.
 */
object PairingInteropCli {
    private const val HANDSHAKE_TIMEOUT_MS = 20_000
    private const val SERVER_NAME = "orchardpane-paired-host"

    @JvmStatic
    fun main(args: Array<String>) {
        if (args.isEmpty()) {
            System.err.println("Usage: PairingInteropCli <host|client> [options]")
            exitProcess(2)
        }
        val code = when (val mode = args[0]) {
            "host" -> InteropHostRunner.run(args.drop(1))
            "client" -> InteropClientRunner.run(args.drop(1))
            else -> {
                System.err.println("Unknown subcommand: $mode")
                2
            }
        }
        exitProcess(code)
    }

    internal fun toHex(bytes: ByteArray): String =
        bytes.joinToString("") { "%02x".format(it.toInt() and 0xFF) }

    internal fun fromHex(hex: String): ByteArray {
        val clean = hex.trim()
        val out = ByteArray(clean.length / 2)
        for (i in out.indices) {
            val index = i * 2
            out[i] = clean.substring(index, index + 2).toInt(16).toByte()
        }
        return out
    }

    internal fun jsonString(value: String): String {
        val sb = StringBuilder(value.length + 2)
        sb.append('"')
        for (ch in value) {
            when (ch) {
                '"' -> sb.append("\\\"")
                '\\' -> sb.append("\\\\")
                '\n' -> sb.append("\\n")
                '\r' -> sb.append("\\r")
                '\t' -> sb.append("\\t")
                else -> sb.append(ch)
            }
        }
        sb.append('"')
        return sb.toString()
    }

    internal fun errorKind(error: Throwable): String =
        when (error) {
            is PairingConfirmMismatchException -> "confirm_mismatch"
            is PairingPinExpiredException -> "pin_expired"
            is PairingTooManyAttemptsException -> "too_many_attempts"
            is LegacyPairingRequiredException -> "legacy_rejected"
            is PairingInvalidInputException -> "invalid_pin"
            is PairingUnsupportedVersionException -> "unsupported_version"
            is PairingMalformedException -> "malformed_message"
            is PairingUnexpectedProtocolException -> "unexpected_protocol"
            is SecurityException -> "authentication_rejected"
            is SSLException -> "tls"
            is EOFException -> "io"
            else -> "io"
        }

    internal fun emitLine(json: String) {
        println(json)
        System.out.flush()
    }

    internal fun drainPeerClose(socket: SSLSocket) {
        runCatching {
            socket.soTimeout = 500
            socket.inputStream.read()
        }
    }

    internal const val TIMEOUT_MS = HANDSHAKE_TIMEOUT_MS
    internal const val SNI_HOST = SERVER_NAME
}

private object InteropHostRunner {
    private data class HostOptions(
        val port: Int,
        val pin: String,
        val keyFile: File,
        val clientsFile: File?,
        val printToken: Boolean,
        val allowLegacy: Boolean,
    )

    fun run(args: List<String>): Int {
        val options = parseArgs(args) ?: return 2
        return runCatching { execute(options) }.getOrElse { error ->
            PairingInteropCli.emitLine(
                """{"event":"result","ok":false,"error":"${PairingInteropCli.errorKind(error)}"}""",
            )
            System.err.println("kotlin-interop host: ${error.message}")
            1
        }
    }

    private fun execute(options: HostOptions): Int {
        val identityDir = File("${options.keyFile.path}.identity")
        val certDer = File(identityDir, "host.cert.der").readBytes()
        val keyDer = File(identityDir, "private-key.der").readBytes()
        val fingerprint = MessageDigest.getInstance("SHA-256").digest(certDer)
        val sslContext = buildServerSslContext(certDer, keyDer)
        val storedClients = readClients(options.clientsFile)
        val storedTokens = storedClients.map { it.second }
        val tracker = PinTracker(initialPin = options.pin)

        ServerSocket().use { listener ->
            listener.reuseAddress = true
            listener.bind(InetSocketAddress("127.0.0.1", options.port))
            listener.soTimeout = PairingInteropCli.TIMEOUT_MS
            val boundPort = listener.localPort
            val fpHex = PairingInteropCli.toHex(fingerprint)
            PairingInteropCli.emitLine(
                """{"event":"listening","port":$boundPort,"fingerprint_hex":"$fpHex"}""",
            )

            listener.accept().use { raw ->
                raw.soTimeout = PairingInteropCli.TIMEOUT_MS
                raw.tcpNoDelay = true
                val ssl = sslContext.socketFactory.createSocket(
                    raw,
                    raw.inetAddress.hostAddress,
                    raw.port,
                    true,
                ) as SSLSocket
                ssl.useClientMode = false
                ssl.enabledProtocols = arrayOf("TLSv1.3")
                ssl.soTimeout = PairingInteropCli.TIMEOUT_MS
                ssl.startHandshake()

                val result = try {
                    PairingV2Protocol.acceptPairing(
                        input = ssl.inputStream,
                        output = ssl.outputStream,
                        channelBinding = fingerprint,
                        pinTracker = tracker,
                        storedTokens = storedTokens,
                        allowLegacyPairing = options.allowLegacy,
                    )
                } finally {
                    PairingInteropCli.drainPeerClose(ssl)
                }

                persistClientToken(options.clientsFile, storedClients, result)
                val protocol = if (result.protocol == PairingProtocolVersion.V2) "v2" else "v1"
                val clientJson = result.clientId?.let { PairingInteropCli.jsonString(it) } ?: "null"
                val tokenSuffix = if (options.printToken) {
                    ""","token_hex":"${PairingInteropCli.toHex(result.token)}""""
                } else {
                    ""
                }
                PairingInteropCli.emitLine(
                    """{"event":"result","ok":true,"protocol":"$protocol","client_id":$clientJson$tokenSuffix}""",
                )
            }
        }
        return 0
    }

    private fun buildServerSslContext(certDer: ByteArray, keyDer: ByteArray): SSLContext {
        val cert = CertificateFactory.getInstance("X.509")
            .generateCertificate(ByteArrayInputStream(certDer)) as X509Certificate
        val privateKey = decodePrivateKey(keyDer)
        val keyStore = KeyStore.getInstance(KeyStore.getDefaultType()).apply {
            load(null, null)
            setKeyEntry("host", privateKey, CharArray(0), arrayOf(cert))
        }
        val kmf = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm()).apply {
            init(keyStore, CharArray(0))
        }
        return SSLContext.getInstance("TLSv1.3").apply {
            init(kmf.keyManagers, null, SecureRandom())
        }
    }

    private fun decodePrivateKey(keyDer: ByteArray): PrivateKey {
        val spec = PKCS8EncodedKeySpec(keyDer)
        for (alg in listOf("EC", "RSA", "Ed25519")) {
            val parsed = runCatching { KeyFactory.getInstance(alg).generatePrivate(spec) }.getOrNull()
            if (parsed != null) return parsed
        }
        error("Unsupported PKCS#8 private key algorithm")
    }

    private fun readClients(path: File?): MutableList<Pair<String, ByteArray>> {
        if (path == null || !path.isFile) return mutableListOf()
        val list = mutableListOf<Pair<String, ByteArray>>()
        for (line in path.readLines(Charsets.UTF_8)) {
            val trimmed = line.trim()
            if (trimmed.isEmpty()) continue
            val parts = trimmed.split('\t', limit = 2)
            if (parts.size == 2 && parts[1].length == 64) {
                list.add(parts[0] to PairingInteropCli.fromHex(parts[1]))
            }
        }
        return list
    }

    private fun persistClientToken(
        path: File?,
        clients: MutableList<Pair<String, ByteArray>>,
        result: ServerPairingResult,
    ) {
        val clientId = result.clientId ?: return
        if (path == null) return
        clients.removeAll { it.first == clientId }
        clients.add(clientId to result.token.copyOf())
        val content = clients.joinToString("\n", postfix = "\n") { (id, token) ->
            "$id\t${PairingInteropCli.toHex(token)}"
        }
        path.writeText(content, Charsets.UTF_8)
    }

    private fun parseArgs(args: List<String>): HostOptions? {
        var port = 0
        var pin: String? = null
        var keyFile: File? = null
        var clientsFile: File? = null
        var printToken = false
        var allowLegacy = true
        var i = 0
        while (i < args.size) {
            when (val flag = args[i]) {
                "--port" -> port = args.getOrNull(++i)?.toIntOrNull() ?: return null
                "--pin" -> pin = args.getOrNull(++i) ?: return null
                "--key-file" -> keyFile = args.getOrNull(++i)?.let(::File) ?: return null
                "--clients-file" -> clientsFile = args.getOrNull(++i)?.let(::File) ?: return null
                "--print-token" -> printToken = true
                "--allow-legacy" -> allowLegacy = true
                "--no-legacy" -> allowLegacy = false
                else -> {
                    System.err.println("Unknown host arg: $flag")
                    return null
                }
            }
            i++
        }
        val resolvedPin = pin ?: return null
        val resolvedKeyFile = keyFile ?: return null
        return HostOptions(
            port = port,
            pin = resolvedPin,
            keyFile = resolvedKeyFile,
            clientsFile = clientsFile,
            printToken = printToken,
            allowLegacy = allowLegacy,
        )
    }
}

private object InteropClientRunner {
    private data class ClientOptions(
        val host: String,
        val port: Int,
        val pin: String,
        val clientId: String,
        val printToken: Boolean,
    )

    fun run(args: List<String>): Int {
        val options = parseArgs(args) ?: return 2
        return runCatching { execute(options) }.getOrElse { error ->
            PairingInteropCli.emitLine(
                """{"event":"result","ok":false,"error":"${PairingInteropCli.errorKind(error)}"}""",
            )
            System.err.println("kotlin-interop client: ${error.message}")
            1
        }
    }

    private fun execute(options: ClientOptions): Int {
        val pinKey = PairingKey.fromPin(options.pin)
        val sslContext = SSLContext.getInstance("TLSv1.3").apply {
            init(null, arrayOf<TrustManager>(PinnedTrustManager(pinKey)), SecureRandom())
        }
        Socket().use { raw ->
            raw.connect(InetSocketAddress(options.host, options.port), PairingInteropCli.TIMEOUT_MS)
            raw.soTimeout = PairingInteropCli.TIMEOUT_MS
            raw.tcpNoDelay = true
            val ssl = sslContext.socketFactory.createSocket(
                raw,
                options.host,
                options.port,
                true,
            ) as SSLSocket
            ssl.enabledProtocols = arrayOf("TLSv1.3")
            ssl.soTimeout = PairingInteropCli.TIMEOUT_MS
            ssl.sslParameters = ssl.sslParameters.apply {
                serverNames = listOf(SNIHostName(PairingInteropCli.SNI_HOST))
            }
            ssl.startHandshake()

            val leafCert = ssl.session.peerCertificates.firstOrNull()
                ?: throw SSLException("peer presented no certificate")
            val binding = MessageDigest.getInstance("SHA-256").digest(leafCert.encoded)
            val enrolled = PairingV2Protocol.pairClient(
                input = ssl.inputStream,
                output = ssl.outputStream,
                pin = options.pin,
                clientId = options.clientId,
                channelBinding = binding,
            )
            val fpHex = PairingInteropCli.toHex(enrolled.fingerprint)
            val tokenSuffix = if (options.printToken) {
                ""","token_hex":"${PairingInteropCli.toHex(enrolled.token)}""""
            } else {
                ""
            }
            PairingInteropCli.emitLine(
                """{"event":"result","ok":true,"protocol":"v2","fingerprint_hex":"$fpHex"$tokenSuffix}""",
            )
        }
        return 0
    }

    private fun parseArgs(args: List<String>): ClientOptions? {
        var host: String? = null
        var port: Int? = null
        var pin: String? = null
        var clientId: String? = null
        var printToken = false
        var i = 0
        while (i < args.size) {
            when (val flag = args[i]) {
                "--host" -> host = args.getOrNull(++i) ?: return null
                "--port" -> port = args.getOrNull(++i)?.toIntOrNull() ?: return null
                "--pin" -> pin = args.getOrNull(++i) ?: return null
                "--client-id" -> clientId = args.getOrNull(++i) ?: return null
                "--print-token" -> printToken = true
                else -> {
                    System.err.println("Unknown client arg: $flag")
                    return null
                }
            }
            i++
        }
        return ClientOptions(
            host = host ?: return null,
            port = port ?: return null,
            pin = pin ?: return null,
            clientId = clientId ?: return null,
            printToken = printToken,
        )
    }
}
