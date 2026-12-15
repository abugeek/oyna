import Foundation

/// One still picture of a paired device's screen for its card (wire command 30).
///
/// The viewer opens a pre-connected session (hello flag `PRECONNECT`), waits
/// for the hello-ack, sends `CONTROL_THUMBNAIL` and keeps the first keyframe.
/// The session never activates, so the other device shows no banner. The host
/// answers only a paired device with control, at most once every two seconds.
public enum ThumbnailWire {
    /// `HelloFlags::PRECONNECT` in the protocol crate.
    public static let preconnectFlag: UInt8 = 0x40
    /// `CONTROL_THUMBNAIL` in the protocol crate.
    public static let controlThumbnail: UInt8 = 30
    public static let width: UInt16 = 480
    public static let height: UInt16 = 270
    /// A larger keyframe at 480×270 is not a thumbnail; refuse it.
    public static let maximumKeyframeBytes = 1 << 20
    /// Packets read before giving up on a picture.
    public static let maximumPackets = 64
    /// How long one fetch may take, connection included.
    public static let timeout: Duration = .seconds(4)
    /// How often one card is asked again.
    public static let refreshInterval: TimeInterval = 30

    /// The hello for a thumbnail: small, TCP only, pre-connected.
    public static func hello(codec: VideoCodec = .h264) -> OYN1Packet {
        .hello(codec: codec, width: width, height: height, fps: 10, bitrate: 1_500,
               quality: 60, flags: preconnectFlag)
    }

    /// The request, sent once the hello-ack has arrived.
    public static var request: OYN1Packet { .control(controlThumbnail) }
}

/// The picture a thumbnail fetch returns: one keyframe, still encoded.
public struct ThumbnailPicture: Sendable {
    public let codec: VideoCodec
    public let width: UInt16
    public let height: UInt16
    public let keyframe: VideoAccessUnit
}

/// Reads a thumbnail session's packets in order and says what to do next.
/// Pure, so the rules are tested without a network.
public struct ThumbnailReader: Sendable {
    public enum Step: Sendable {
        /// Keep reading.
        case wait
        /// The hello-ack arrived: send `ThumbnailWire.request` now.
        case sendRequest
        /// The picture arrived: close the connection.
        case done(ThumbnailPicture)
    }

    private var stream: StreamDescription?
    private var packets = 0

    public init() {}

    public mutating func handle(_ packet: OYN1Packet) throws -> Step {
        packets += 1
        guard packets <= ThumbnailWire.maximumPackets else {
            throw WireError.malformed("no thumbnail after \(ThumbnailWire.maximumPackets) packets")
        }
        switch packet.kind {
        case 2:
            guard stream == nil else { throw WireError.malformed("second helloAck in a thumbnail") }
            stream = try StreamDescription(ack: packet.payload)
            return .sendRequest
        case 3:
            guard let stream else { throw WireError.malformed("video before helloAck") }
            let unit = try VideoAccessUnit(payload: packet.payload, flags: packet.flags)
            guard unit.isKeyframe else { return .wait }
            guard unit.data.count <= ThumbnailWire.maximumKeyframeBytes else {
                throw WireError.malformed("thumbnail keyframe too large")
            }
            return .done(ThumbnailPicture(codec: stream.codec, width: stream.width,
                                          height: stream.height, keyframe: unit))
        default:
            return .wait
        }
    }
}
