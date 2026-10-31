import Foundation

/// Version reported by `--help` and in the host's hello message.
public let hostVersion = "0.1.0"

private let logFormatter: DateFormatter = {
    let formatter = DateFormatter()
    formatter.dateFormat = "HH:mm:ss.SSS"
    return formatter
}()

/// Timestamped line on stdout, flushed so a piped log stays ordered.
public func log(_ message: String) {
    print("[\(logFormatter.string(from: Date()))] \(message)")
    fflush(stdout)
}
