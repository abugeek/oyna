import CoreVideo
import Foundation
import OynaRender
import OynaStreamCore
import UIKit
import VideoToolbox

/// Fetches one still picture of a paired device's screen (wire command 30).
///
/// Only over a trusted-device TLS session: a pinned one-off code or a
/// transport without session keys is refused before anything is sent, so a
/// picture of a screen never travels in the clear or to a visitor.
enum ThumbnailFetcher {
    static func fetch(settings base: ConnectionSettings) async throws -> ThumbnailPicture {
        guard base.paired else { throw ClientError.insecureHost }
        var settings = base
        settings.udp = false
        settings.codec = .h264
        let transport = try HostTransport(settings: settings)
        defer { Task { await transport.close() } }
        return try await withThrowingTaskGroup(of: ThumbnailPicture.self) { group in
            group.addTask {
                try await read(from: transport)
            }
            group.addTask {
                try await Task.sleep(for: ThumbnailWire.timeout)
                await transport.expire()
                throw ClientError.message("The device did not send a picture in time.")
            }
            guard let picture = try await group.next() else { throw CancellationError() }
            group.cancelAll()
            return picture
        }
    }

    private static func read(from transport: HostTransport) async throws -> ThumbnailPicture {
        try await transport.open()
        guard await transport.legacyToken() == nil, await transport.sessionSecrets() != nil else {
            throw ClientError.insecureHost
        }
        try await transport.send([ThumbnailWire.hello()])
        var framer = OYN1Framer()
        var reader = ThumbnailReader()
        while !Task.isCancelled {
            let data = try await transport.receive()
            for packet in try framer.append(data) {
                switch try reader.handle(packet) {
                case .wait: continue
                case .sendRequest: try await transport.send([ThumbnailWire.request])
                case .done(let picture): return picture
                }
            }
        }
        throw CancellationError()
    }

    /// Decodes the keyframe with the stream's own decoder. AV1 is skipped:
    /// `OynaRender.VideoDecoder` builds its format from Annex-B parameter sets.
    static func image(from picture: ThumbnailPicture) -> UIImage? {
        guard picture.codec != .av1 else { return nil }
        let decoder = OynaRender.VideoDecoder(codec: picture.codec)
        defer { decoder.invalidate() }
        guard let pixels = try? decoder.decode(picture.keyframe) else { return nil }
        var cgImage: CGImage?
        guard VTCreateCGImageFromCVPixelBuffer(pixels, options: nil, imageOut: &cgImage) == noErr,
              let cgImage else { return nil }
        return UIImage(cgImage: cgImage)
    }
}

/// Live pictures on the cards of the person's own nearby devices.
///
/// Same limits as the Mac: only "My devices" that are saved, paired and
/// nearby; one fetch per card at a time; each card at most every
/// `ThumbnailWire.refreshInterval`; nothing while a session is open or opening.
@MainActor @Observable
final class CardPreviews {
    private(set) var images: [String: UIImage] = [:]
    @ObservationIgnored private var lastAsked: [String: Date] = [:]
    @ObservationIgnored private var inFlight: Set<String> = []

    func refresh(_ cards: [DeviceCardModel], busy: Bool) {
        guard !busy else { return }
        let now = Date()
        for card in cards where card.isMine && card.isNearby && !card.isLoginWindow {
            guard case .saved(let host, _) = card.kind, host.settings.paired, host.publicKey != nil else { continue }
            guard !inFlight.contains(card.id) else { continue }
            if let last = lastAsked[card.id], now.timeIntervalSince(last) < ThumbnailWire.refreshInterval { continue }
            lastAsked[card.id] = now
            inFlight.insert(card.id)
            let id = card.id
            let settings = host.settings
            Task { @concurrent in
                let image: UIImage?
                do {
                    image = ThumbnailFetcher.image(from: try await ThumbnailFetcher.fetch(settings: settings))
                } catch {
                    DebugLog.write("thumbnail \(id) failed: \(error)")
                    image = nil
                }
                await MainActor.run {
                    self.inFlight.remove(id)
                    if let image { self.images[id] = image }
                }
            }
        }
    }

    func forget(_ id: String) {
        images[id] = nil
        lastAsked[id] = nil
    }
}
