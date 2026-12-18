package oyna.abugeek.mobile

/**
 * Reads the address a scanned pairing link points at.
 *
 * A scan link lists the host's addresses as `host:port`, with IPv6 in
 * brackets (`[fe80::1]:5901`). Splitting on every `:` cut an IPv6 address
 * into pieces, so the app connected to "[fe80" and never paired.
 */
object ScanLink {
    /** True for an `oyna://p#…` link or an `https://…/p#…` one. */
    fun isScanLink(raw: String): Boolean = raw.startsWith("oyna://p#") || raw.contains("/p#")

    /** The host and port in [address], or `null` when it is not one. */
    fun splitAddress(address: String, defaultPort: Int): Pair<String, Int>? {
        val trimmed = address.trim()
        if (trimmed.isEmpty()) return null
        if (trimmed.startsWith("[")) {
            val close = trimmed.indexOf(']')
            if (close <= 1) return null
            val host = trimmed.substring(1, close)
            val rest = trimmed.substring(close + 1)
            val port = when {
                rest.isEmpty() -> defaultPort
                rest.startsWith(":") -> rest.substring(1).toIntOrNull() ?: return null
                else -> return null
            }
            return if (port in 1..65535) host to port else null
        }
        val colons = trimmed.count { it == ':' }
        if (colons > 1) {
            // A bare IPv6 address with no port.
            return trimmed to defaultPort
        }
        val parts = trimmed.split(':')
        val host = parts[0]
        if (host.isEmpty()) return null
        val port = if (parts.size > 1) parts[1].toIntOrNull() ?: return null else defaultPort
        return if (port in 1..65535) host to port else null
    }
}
