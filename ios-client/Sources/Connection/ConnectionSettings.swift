import Foundation
import OynaStreamCore

enum AudioOutputRoute: String, Codable, CaseIterable, Identifiable, Sendable {
    case client
    case host
    case both

    var id: String { rawValue }

    var label: String {
        switch self {
        case .client: String(localized: "This device")
        case .host: String(localized: "Host")
        case .both: String(localized: "Both")
        }
    }

    var playsOnClient: Bool { self != .host }
    var mutesHost: Bool { self == .client }
}

struct ConnectionSettings: Sendable, Codable, Equatable {
    static let defaultPort = 5901

    var id = UUID()
    var host = "127.0.0.1"
    var port = Self.defaultPort
    var codec = VideoCodec.hevc
    var width = 1280
    var height = 720
    var fps = 60
    var bitrate = 20_000
    /// Constant-quality target passed in hello. The host uses the bitrate as a
    /// ceiling and spends up to that ceiling where the eye notices detail.
    var quality = 72
    /// Legacy saved-host flag. New connections are always authenticated; a
    /// stored `false` still refuses with the "old, insecure version" message,
    /// and `--legacy` exists only to exercise that refusal (plan 13 SEC1).
    var paired = true
    var udp = false
    var automaticReconnect = true
    var audio = true
    var audioOutput: AudioOutputRoute = .client
    /// True by default: the shared policy chooses resolution, frame rate,
    /// codec, and bitrate from runtime capabilities and measurements.
    var automaticQuality = true
    var intent = StreamIntent.balanced
    var adaptiveQuality = true
    var respectLowPowerMode = true
    var displayID: UInt32 = 0
    var serviceName: String?
    var serviceDomain: String?

    private enum CodingKeys: String, CodingKey {
        case id, host, port, codec, width, height, fps, bitrate, quality, paired, udp
        case automaticReconnect, audio, audioOutput, automaticQuality, intent, adaptiveQuality, respectLowPowerMode
        case displayID, serviceName, serviceDomain
    }

    /// Decodes saved hosts written before quality presets or later settings
    /// existed. Missing keys keep the same defaults as a new connection
    /// instead of discarding the entire saved-host list.
    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decodeIfPresent(UUID.self, forKey: .id) ?? UUID()
        host = try container.decodeIfPresent(String.self, forKey: .host) ?? "127.0.0.1"
        port = try container.decodeIfPresent(Int.self, forKey: .port) ?? Self.defaultPort
        codec = try container.decodeIfPresent(VideoCodec.self, forKey: .codec) ?? .hevc
        width = try container.decodeIfPresent(Int.self, forKey: .width) ?? 1280
        height = try container.decodeIfPresent(Int.self, forKey: .height) ?? 720
        fps = try container.decodeIfPresent(Int.self, forKey: .fps) ?? 60
        bitrate = try container.decodeIfPresent(Int.self, forKey: .bitrate) ?? 20_000
        quality = try container.decodeIfPresent(Int.self, forKey: .quality) ?? 72
        paired = try container.decodeIfPresent(Bool.self, forKey: .paired) ?? true
        udp = try container.decodeIfPresent(Bool.self, forKey: .udp) ?? false
        automaticReconnect = try container.decodeIfPresent(Bool.self, forKey: .automaticReconnect) ?? true
        let decodedAudio = try container.decodeIfPresent(Bool.self, forKey: .audio) ?? true
        audioOutput = try container.decodeIfPresent(AudioOutputRoute.self, forKey: .audioOutput)
            ?? (decodedAudio ? .client : .host)
        audio = audioOutput.playsOnClient
        automaticQuality = try container.decodeIfPresent(Bool.self, forKey: .automaticQuality) ?? true
        intent = try container.decodeIfPresent(StreamIntent.self, forKey: .intent) ?? .balanced
        adaptiveQuality = try container.decodeIfPresent(Bool.self, forKey: .adaptiveQuality) ?? true
        respectLowPowerMode = try container.decodeIfPresent(Bool.self, forKey: .respectLowPowerMode) ?? true
        displayID = try container.decodeIfPresent(UInt32.self, forKey: .displayID) ?? 0
        serviceName = try container.decodeIfPresent(String.self, forKey: .serviceName)
        serviceDomain = try container.decodeIfPresent(String.self, forKey: .serviceDomain)
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(id, forKey: .id)
        try container.encode(host, forKey: .host)
        try container.encode(port, forKey: .port)
        try container.encode(codec, forKey: .codec)
        try container.encode(width, forKey: .width)
        try container.encode(height, forKey: .height)
        try container.encode(fps, forKey: .fps)
        try container.encode(bitrate, forKey: .bitrate)
        try container.encode(quality, forKey: .quality)
        try container.encode(paired, forKey: .paired)
        try container.encode(udp, forKey: .udp)
        try container.encode(automaticReconnect, forKey: .automaticReconnect)
        try container.encode(audioOutput.playsOnClient, forKey: .audio)
        try container.encode(audioOutput, forKey: .audioOutput)
        try container.encode(automaticQuality, forKey: .automaticQuality)
        try container.encode(intent, forKey: .intent)
        try container.encode(adaptiveQuality, forKey: .adaptiveQuality)
        try container.encode(respectLowPowerMode, forKey: .respectLowPowerMode)
        try container.encode(displayID, forKey: .displayID)
        try container.encodeIfPresent(serviceName, forKey: .serviceName)
        try container.encodeIfPresent(serviceDomain, forKey: .serviceDomain)
    }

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
        if value("--codec") == "hevc" { codec = .hevc }
        if value("--codec") == "av1" { codec = .av1 }
        let widthArgument = value("--width").flatMap(Int.init)
        let heightArgument = value("--height").flatMap(Int.init)
        if let widthArgument, let heightArgument {
            width = widthArgument
            height = heightArgument
        } else if let widthArgument {
            width = widthArgument
            height = widthArgument * 9 / 16
        } else if let heightArgument {
            height = heightArgument
            width = heightArgument * 16 / 9
        }
        if let value = value("--fps"), let number = Int(value), (1...240).contains(number) { fps = number }
        if let value = value("--bitrate"), let number = Int(value), (1000...100_000).contains(number) {
            bitrate = number
        }
        if let value = value("--quality"), let number = Int(value), (50...95).contains(number) {
            quality = number
        }
        if arguments.contains("--legacy") { paired = false }
        if arguments.contains("--udp") { udp = true }
        if arguments.contains("--no-reconnect") { automaticReconnect = false }
        if arguments.contains("--no-adaptive-quality") { adaptiveQuality = false }
        let intentNames: [String: StreamIntent] = [
            "saver": .saver, "balanced": .balanced, "quality": .quality, "latency": .latency,
        ]
        if let name = value("--intent"), let selected = intentNames[name] { intent = selected }
        // Explicit stream-size arguments mean a test or a manual override.
        // Shadow-only runs must not silently apply the policy either.
        let manualFlags = ["--width", "--height", "--fps", "--bitrate", "--quality"]
        if manualFlags.contains(where: arguments.contains) || arguments.contains("--legacy-quality") {
            automaticQuality = false
        }
        if arguments.contains("--policy-shadow") && !arguments.contains("--policy-active") {
            automaticQuality = false
        }
        if arguments.contains("--policy-active") { automaticQuality = true }
        let document = value("--pairing-document").flatMap { name -> URL? in
            guard name == URL(fileURLWithPath: name).lastPathComponent else { return nil }
            return URL.documentsDirectory.appending(path: name)
        }
        if let code = document?.path ?? value("--pairing-file"), let data = FileManager.default.contents(atPath: code),
           let text = String(data: data, encoding: .utf8), OynaStreamCore.PairingCode.key(from: text) != nil {
            // Test harness and the device helper supply a file, never a key in
            // command-line arguments. Keep the code (not just the pin) so the
            // next connection can run the OPA2 upgrade; after that succeeds the
            // stored copy is deleted and later launches use the device identity.
            let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
            do {
                try PairingStore.save(Data(trimmed.utf8), id: id)
                if let document { try FileManager.default.removeItem(at: document) }
            }
            catch { NSLog("Pairing key could not be imported: %@", error.localizedDescription) }
        }
    }

    var isValid: Bool {
        !host.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && (1...65535).contains(port)
            && (2...7680).contains(width) && (2...4320).contains(height)
            && (1...240).contains(fps) && (1000...100_000).contains(bitrate)
            && (50...95).contains(quality)
    }
}
