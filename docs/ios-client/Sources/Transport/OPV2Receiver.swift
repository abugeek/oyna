import COPV2Receiver
import Foundation
import OrchardStreamCore

/// Confined to StreamEngine's actor; the Rust handle is never shared.
final class OPV2Receiver {
    private let handle: UnsafeMutableRawPointer
    private var previousPTS: UInt32 = 0
    private var epoch: UInt64 = 0

    init(sessionID: UInt32, token: Data? = nil, nonce: Data? = nil) throws {
        if let token, token.count == 32, let nonce, nonce.count == 16 {
            let handle = token.withUnsafeBytes { tokenBytes -> UnsafeMutableRawPointer? in
                guard let base = tokenBytes.bindMemory(to: UInt8.self).baseAddress else { return nil }
                return nonce.withUnsafeBytes { nonceBytes -> UnsafeMutableRawPointer? in
                    guard let nonceBase = nonceBytes.bindMemory(to: UInt8.self).baseAddress else { return nil }
                    return opv2_receiver_new_authenticated_session(
                        sessionID, base, tokenBytes.count, nonceBase, nonceBytes.count
                    )
                }
            }
            guard let handle else { throw ClientError.message("Could not create authenticated UDP receiver.") }
            self.handle = handle
        } else if let token, token.count == 32 {
            let handle = token.withUnsafeBytes { bytes -> UnsafeMutableRawPointer? in
                guard let base = bytes.bindMemory(to: UInt8.self).baseAddress else { return nil }
                return opv2_receiver_new_authenticated(sessionID, base, bytes.count)
            }
            guard let handle else { throw ClientError.message("Could not create authenticated UDP receiver.") }
            self.handle = handle
        } else {
            guard let handle = opv2_receiver_new(sessionID) else { throw ClientError.message("Could not create UDP receiver.") }
            self.handle = handle
        }
    }
    deinit { opv2_receiver_free(handle) }

    func ingest(_ data: Data) {
        data.withUnsafeBytes { bytes in
            // Malformed or foreign datagrams are discarded by the shared core.
            if let base = bytes.bindMemory(to: UInt8.self).baseAddress {
                let result = opv2_receiver_ingest(handle, base, bytes.count)
                if result != 0 { return }
            }
        }
    }

    func frames() -> [VideoAccessUnit] {
        var frames: [VideoAccessUnit] = []
        var raw = Opv2ReceivedFrame()
        while opv2_receiver_pop(handle, &raw) == 1, let data = raw.data {
            if raw.pts_us < previousPTS, previousPTS - raw.pts_us > UInt32.max / 2 { epoch += 1 << 32 }
            previousPTS = raw.pts_us
            frames.append(VideoAccessUnit(ptsMicroseconds: epoch + UInt64(raw.pts_us),
                isKeyframe: raw.keyframe != 0, data: Data(bytes: data, count: raw.len)))
        }
        return frames
    }

    /// Opus frames released in sequence order by the shared jitter buffer.
    func audio() -> [OpusFrame] {
        var frames: [OpusFrame] = []
        var raw = Opv2ReceivedAudio()
        while frames.count < 64, opv2_receiver_pop_audio(handle, &raw) == 1, let data = raw.data {
            guard raw.encoding == AudioEncoding.opus.rawValue, [1, 2].contains(raw.channels) else { continue }
            frames.append(OpusFrame(ptsMicroseconds: raw.pts_us, sampleRate: raw.sample_rate, channels: raw.channels,
                data: Data(bytes: data, count: raw.len), lostBefore: raw.lost_before))
        }
        return frames
    }

    func audioStats() -> Opv2AudioStats? {
        var stats = Opv2AudioStats()
        return opv2_receiver_audio_stats(handle, &stats) == 0 ? stats : nil
    }

    func poll() -> (Bool, [OPV1Packet]) {
        let keyframe = opv2_receiver_poll(handle) != 0
        var controls: [OPV1Packet] = []
        var pointer: UnsafePointer<UInt8>?
        var length = 0
        while opv2_receiver_control(handle, &pointer, &length) == 1, let pointer {
            controls.append(OPV1Packet(kind: 9, payload: Data(bytes: pointer, count: length)))
        }
        return (keyframe, controls)
    }

    /// Seals an encoded NACK (a kind-9 payload from `poll`) for the host's UDP
    /// sender port. Returns nil when it must go over TCP: the session is
    /// unpaired or the UDP uplink stopped getting answers.
    func sealNack(_ control: Data) -> Data? {
        var out = [UInt8](repeating: 0, count: 1500)
        let length = control.withUnsafeBytes { bytes -> Int in
            guard let base = bytes.bindMemory(to: UInt8.self).baseAddress else { return -1 }
            return opv2_receiver_seal_nack(handle, base, bytes.count, &out, out.count)
        }
        guard length > 0 else { return nil }
        return Data(out.prefix(length))
    }

    func report(rtt: UInt32, fps: UInt16) -> OPV1Packet {
        var bytes = [UInt8](repeating: 0, count: 28)
        let status = opv2_receiver_report(handle, &bytes, rtt, UInt32(1000 / max(1, fps)))
        if status != 0 { return OPV1Packet(kind: 10, payload: Data(repeating: 0, count: 28)) }
        return OPV1Packet(kind: 10, payload: Data(bytes))
    }
}
