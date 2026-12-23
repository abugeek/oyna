import AppKit
import CoreVideo
import OynaHostFfi
import OynaHostKit
import OynaRender
import OynaStreamCore
import VideoToolbox

/// Live pictures on the cards of the person's own devices.
///
/// A picture is one keyframe fetched over a pre-connected session that never
/// activates (`CONTROL_THUMBNAIL`, wire command 30): the other device shows no
/// banner and starts no stream. Only devices in "My devices" are asked, only
/// while the Devices window is open, and each one at most every
/// `refreshInterval`, so a sleeping laptop is not kept awake by its own card.
@MainActor
final class CardPreviews {
    static let refreshInterval: TimeInterval = 30

    private(set) var images: [String: NSImage] = [:]
    private var lastAsked: [String: Date] = [:]
    private var inFlight: Set<String> = []
    var onChange: (() -> Void)?

    /// Avoid opening the Keychain for a name unless a preview is actually due.
    func refresh(cards: [DeviceCard], openCardID: String?, deviceDir: String,
                 instanceName: @autoclosure () -> String) {
        let now = Date()
        let known = Set(cards.filter { $0.isMine && $0.stored != nil }.map(\.id))
        lastAsked = lastAsked.filter { known.contains($0.key) }
        if !images.keys.allSatisfy(known.contains) {
            images = images.filter { known.contains($0.key) }
            onChange?()
        }
        lazy var name = instanceName()
        for card in cards where Self.isEligible(card) && card.id != openCardID {
            guard !inFlight.contains(card.id) else { continue }
            if let last = lastAsked[card.id], now.timeIntervalSince(last) < Self.refreshInterval { continue }
            lastAsked[card.id] = now
            inFlight.insert(card.id)
            let id = card.id
            let config = ViewerConfig(
                host: card.host, port: card.port, deviceDir: deviceDir, instanceName: name,
                auth: .device, width: 480, height: 270, fps: 10, bitrateKbps: 1_500,
                codec: OynaStreamCore.VideoCodec.h264.rawValue, udp: false
            )
            Task.detached {
                let image: NSImage?
                do {
                    image = Self.decode(try fetchThumbnail(config: config))
                } catch {
                    log("viewer: thumbnail for \(id) failed: \(error)")
                    image = nil
                }
                await MainActor.run { [weak self] in
                    guard let self else { return }
                    self.inFlight.remove(id)
                    if let image, self.onChange != nil, self.lastAsked[id] == now {
                        self.images[id] = image
                        self.onChange?()
                    }
                }
            }
        }
    }

    /// Late results from a closed window must not repopulate its image cache.
    func clear() {
        // Keep the per-device cooldown across quick closes and reopens.
        defer { onChange = nil }
        guard !images.isEmpty else { return }
        images.removeAll()
        onChange?()
    }

    /// Drops the picture of a device that was removed or forgotten.
    func forget(_ id: String) {
        images[id] = nil
        lastAsked[id] = nil
        onChange?()
    }

    /// Only the person's own, known, nearby devices that are not busy.
    static func isEligible(_ card: DeviceCard) -> Bool {
        card.isMine && card.isNearby && card.stored != nil && card.phase == .idle && !card.isFilesOnly
    }

    /// Decodes the keyframe with the same decoder a stream uses. AV1 is skipped
    /// for now: `VideoDecoder` builds its format from Annex-B parameter sets.
    nonisolated static func decode(_ thumbnail: ViewerThumbnail) -> NSImage? {
        guard let codec = OynaStreamCore.VideoCodec(rawValue: thumbnail.codec), codec != .av1 else { return nil }
        let decoder = VideoDecoder(codec: codec)
        defer { decoder.invalidate() }
        let unit = VideoAccessUnit(ptsMicroseconds: 0, isKeyframe: true, data: Data(thumbnail.keyframe))
        guard let pixels = try? decoder.decode(unit) else { return nil }
        var cgImage: CGImage?
        guard VTCreateCGImageFromCVPixelBuffer(pixels, options: nil, imageOut: &cgImage) == noErr,
              let cgImage else { return nil }
        return NSImage(cgImage: cgImage, size: NSSize(width: cgImage.width, height: cgImage.height))
    }
}
