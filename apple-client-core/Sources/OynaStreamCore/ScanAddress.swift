import Foundation

/// The address a scanned pairing link points at.
///
/// A scan link lists the host's addresses as `host:port`, with IPv6 in
/// brackets (`[fe80::1]:5901`). Splitting on every `:` cut an IPv6 address
/// into pieces, so the app tried to reach "[fe80" and never paired.
public enum ScanAddress {
    /// True for an `oyna://p#…` link or an `https://…/p#…` one.
    public static func isScanLink(_ raw: String) -> Bool {
        raw.hasPrefix("oyna://p#") || raw.contains("/p#")
    }

    /// The host and port in `address`, or `nil` when it is not one.
    public static func split(_ address: String, defaultPort: Int) -> (host: String, port: Int)? {
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        if trimmed.hasPrefix("[") {
            guard let close = trimmed.firstIndex(of: "]") else { return nil }
            let host = String(trimmed[trimmed.index(after: trimmed.startIndex)..<close])
            guard !host.isEmpty else { return nil }
            let rest = trimmed[trimmed.index(after: close)...]
            let port: Int
            if rest.isEmpty {
                port = defaultPort
            } else if rest.hasPrefix(":"), let value = Int(rest.dropFirst()) {
                port = value
            } else {
                return nil
            }
            return (1...65535).contains(port) ? (host, port) : nil
        }
        if trimmed.filter({ $0 == ":" }).count > 1 {
            // A bare IPv6 address with no port.
            return (trimmed, defaultPort)
        }
        let parts = trimmed.split(separator: ":", omittingEmptySubsequences: false)
        let host = String(parts[0])
        guard !host.isEmpty else { return nil }
        var port = defaultPort
        if parts.count > 1 {
            guard let value = Int(parts[1]) else { return nil }
            port = value
        }
        return (1...65535).contains(port) ? (host, port) : nil
    }
}
