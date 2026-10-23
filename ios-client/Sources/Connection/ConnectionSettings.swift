import Foundation
import OrchardStreamCore

struct ConnectionSettings: Sendable, Codable, Equatable {
    var id = UUID()
    var host = "127.0.0.1"
    var port = 5901
    var codec = VideoCodec.hevc
    var width = 1280
    var height = 720
    var fps = 60
    var bitrate = 20_000
    var paired = true
    var udp = false
    var automaticReconnect = true
    var audio = true
    var adaptiveQuality = true
    var displayID: UInt32 = 0
    var serviceName: String?
    var serviceDomain: String?

    init(arguments: [String] = ProcessInfo.processInfo.arguments) {
        func value(_ flag: String) -> String? {
            guard let index = arguments.firstIndex(of: flag), index + 1 < arguments.count else { return nil }
            return arguments[index + 1]
        }
        #if !targetEnvironment(simulator)
        host = "192.168.1.5"
        #endif
        if let value = value("--host") { host = value }
        if let value = value("--port"), let number = Int(value) { port = number }
        if value("--codec") == "h264" { codec = .h264 }
        if arguments.contains("--legacy") { paired = false }
        if arguments.contains("--udp") { udp = true }
        if arguments.contains("--no-reconnect") { automaticReconnect = false }
        let document = value("--pairing-document").flatMap { name -> URL? in
            guard name == URL(fileURLWithPath: name).lastPathComponent else { return nil }
            return URL.documentsDirectory.appending(path: name)
        }
        if let code = document?.path ?? value("--pairing-file"), let data = FileManager.default.contents(atPath: code),
           let text = String(data: data, encoding: .utf8), let key = OrchardStreamCore.PairingCode.key(from: text) {
            // Test harness supplies a file, never a key in command-line arguments.
            do {
                try PairingStore.save(key, id: id)
                if let document { try FileManager.default.removeItem(at: document) }
            }
            catch { NSLog("Pairing key could not be imported: %@", error.localizedDescription) }
        }
    }

    var isValid: Bool {
        !host.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && (1...65535).contains(port)
            && (2...7680).contains(width) && (2...4320).contains(height)
            && (1...120).contains(fps) && (1000...100_000).contains(bitrate)
    }
}
