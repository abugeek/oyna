import Foundation

/// Version reported by `--help` and in the host's hello message.
public let hostVersion = "0.3.5"

private let logFormatter: DateFormatter = {
    let formatter = DateFormatter()
    formatter.dateFormat = "HH:mm:ss.SSS"
    return formatter
}()

/// Salt for peer pseudonyms, made once per process.
///
/// Plan 14 C: a log is private, so an address or a device name must never be
/// written in the clear. A per-process salt means two runs cannot be correlated
/// by the same pseudonym, which is the point.
private let peerSalt = UInt32.random(in: .min ... .max)

/// Replaces anything that looks like an IPv4 address with `peer#xxxx`.
///
/// Deliberately a text transform rather than a parameter on every call site:
/// the logs that leak addresses are written from a dozen places, and a rule that
/// depends on each caller remembering it leaks the first time someone adds one.
public func redactAddresses(_ message: String) -> String {
    guard message.contains(".") else { return message }
    var result = ""
    result.reserveCapacity(message.count)
    var index = message.startIndex
    while index < message.endIndex {
        if let (address, end) = ipv4(in: message, from: index) {
            result += pseudonym(for: address)
            index = end
        } else {
            result.append(message[index])
            index = message.index(after: index)
        }
    }
    return result
}

/// `peer#3f9a`: stable within this process, useless in the next one.
public func pseudonym(for address: String) -> String {
    var hash: UInt32 = 2_166_136_261
    for byte in (address + "|" + String(peerSalt)).utf8 {
        hash = (hash ^ UInt32(byte)) &* 16_777_619
    }
    return String(format: "peer#%04x", hash & 0xFFFF)
}

/// Scans one dotted quad starting at `start`. Returns the address text and the
/// index just past it, or nil when this position does not begin a valid quad.
private func ipv4(in text: String, from start: String.Index) -> (String, String.Index)? {
    var index = start
    var octets: [Int] = []
    var current = 0
    var digits = 0

    while index < text.endIndex {
        let character = text[index]
        if character.isNumber, let value = character.wholeNumberValue {
            current = current * 10 + value
            digits += 1
            if digits > 3 { return nil }
            index = text.index(after: index)
            continue
        }
        if character == ".", digits > 0, octets.count < 3, current <= 255 {
            octets.append(current)
            current = 0
            digits = 0
            index = text.index(after: index)
            continue
        }
        break
    }
    guard octets.count == 3, digits > 0, current <= 255 else { return nil }
    octets.append(current)
    // Reject "1.2.3.4.5" and "v1.2.3.4" style matches: an address must not be
    // part of a longer dotted or alphanumeric run.
    if index < text.endIndex {
        let next = text[index]
        if next == "." || next.isNumber || next.isLetter { return nil }
    }
    if start > text.startIndex {
        let previous = text[text.index(before: start)]
        // A dot before the match means this is the tail of a longer dotted run
        // ("1.2.3.4.5"), not an address.
        if previous.isNumber || previous.isLetter || previous == "." { return nil }
    }
    let address = octets.map(String.init).joined(separator: ".")
    return (address, index)
}

/// A short, stable tag for a trusted device: `dev#a1b2c3`.
///
/// Plan 13 rule 8 and plan 14 C: a log may say *which* device connected, but
/// not its name. People call devices things like "Abdullah's iPhone", and a log
/// that is attached to a bug report should not carry that. The tag is a hash of
/// the identity key, so the same device is recognisable across lines and across
/// days without naming it.
public func deviceTag(_ publicKey: Data) -> String {
    var hash: UInt32 = 2_166_136_261
    for byte in publicKey {
        hash = (hash ^ UInt32(byte)) &* 16_777_619
    }
    return String(format: "dev#%06x", hash & 0xFF_FFFF)
}

/// Timestamped line on stdout, flushed so a piped log stays ordered.
public func log(_ message: String) {
    print("[\(logFormatter.string(from: Date()))] \(redactAddresses(message))")
    fflush(stdout)
}
