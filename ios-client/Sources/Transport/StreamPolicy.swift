import CPolicy
import CoreMedia
import Foundation
import OynaStreamCore
import UIKit
import VideoToolbox

/// User-facing intent. The Rust policy resolves these to concrete modes.
enum StreamIntent: UInt8, CaseIterable, Identifiable, Sendable, Codable {
    case saver = 0
    case balanced = 1
    case quality = 2
    case latency = 3

    var id: UInt8 { rawValue }

    var name: String {
        switch self {
        case .saver: String(localized: "Saver")
        case .balanced: String(localized: "Balanced")
        case .quality: String(localized: "Quality")
        case .latency: String(localized: "Latency")
        }
    }
}

/// Runtime decoder limits, kept free of platform types so it can cross into
/// the stream actor.
struct PolicyCodecCapability: Sendable {
    let available: Bool
    let hardware: Bool
    let maxWidth: UInt16
    let maxHeight: UInt16
    let maxFPS: UInt16

    /// The platform APIs report hardware support, not a device name. The
    /// maximum size is a generic upper bound; measured decode time corrects it
    /// if the decoder cannot sustain a mode.
    static func hardware(_ codec: CMVideoCodecType) -> Self {
        let supported = VTIsHardwareDecodeSupported(codec)
        return Self(available: supported, hardware: supported,
                    maxWidth: supported ? 4096 : 0, maxHeight: supported ? 2304 : 0,
                    maxFPS: supported ? 120 : 0)
    }

    var cValue: OpPolicyCapability {
        var value = OpPolicyCapability()
        value.available = available ? 1 : 0
        value.hardware = hardware ? 1 : 0
        value.max_width = maxWidth
        value.max_height = maxHeight
        value.max_fps = maxFPS
        return value
    }
}

struct PolicyCapabilities: Sendable {
    let displayHz: UInt16
    let h264: PolicyCodecCapability
    let hevc: PolicyCodecCapability

    @MainActor
    static func current() -> Self {
        let display = UInt16(clamping: UIScreen.main.maximumFramesPerSecond)
        return Self(displayHz: max(30, display),
                    h264: .hardware(kCMVideoCodecType_H264),
                    hevc: .hardware(kCMVideoCodecType_HEVC))
    }

    var cValue: OpPolicyCapabilities {
        var value = OpPolicyCapabilities()
        value.display_hz = displayHz
        value.h264 = h264.cValue
        value.hevc = hevc.cValue
        return value
    }
}

struct PolicyMode: Equatable, Sendable {
    let width: Int
    let height: Int
    let fps: Int
    let codecRaw: UInt8
    let cq: Int
    let bitrateCapBPS: Int

    init(_ value: OpPolicyMode) {
        width = Int(value.width)
        height = Int(value.height)
        fps = Int(value.fps)
        codecRaw = value.codec
        cq = Int(value.cq)
        bitrateCapBPS = Int(value.bitrate_cap_bps)
    }

    var videoCodec: VideoCodec { VideoCodec(rawValue: codecRaw) ?? .h264 }

    var summary: String {
        "\(width)x\(height)@\(fps) \(videoCodec.name) CQ\(cq) \(bitrateCapBPS / 1_000)kbps"
    }

    var cValue: OpPolicyMode {
        var value = OpPolicyMode()
        value.width = UInt16(clamping: width)
        value.height = UInt16(clamping: height)
        value.fps = UInt16(clamping: fps)
        value.codec = codecRaw
        value.cq = UInt8(clamping: cq)
        value.bitrate_cap_bps = UInt32(clamping: bitrateCapBPS)
        return value
    }
}

/// Raised when a live policy decision requires a new encoded geometry. The
/// session applies the mode and reconnects; fps-only changes stay in-session.
struct PolicyReconnect: Error, Sendable {
    let mode: PolicyMode
}

struct PolicyDecision: Equatable, Sendable {
    let mode: PolicyMode
    let changed: Bool
    let reason: String

    init(_ value: OpPolicyDecision) {
        mode = PolicyMode(value.mode)
        changed = value.changed != 0
        reason = switch value.reason {
        case 1: "decode"
        case 2: "thermal"
        case 3: "low-power"
        case 4: "network"
        case 5: "recover"
        case 6: "intent"
        case 7: "capabilities"
        default: "hold"
        }
    }
}

struct PolicyMeasurements: Sendable {
    let decodeP50MS: UInt32
    let decodeP95MS: UInt32
    let arrivedFPS: UInt16
    let presentedFPS: UInt16
    let droppedFrames: UInt32
    let lateFrames: UInt32
    let decodeQueue: UInt16
    let rttMS: UInt32
    let lossPPM: UInt32
    let nackPPM: UInt32
    let arrivalGapP95MS: UInt32
    let thermal: UInt8
    let lowPower: Bool

    static func current(
        metrics: StreamMetrics,
        droppedDelta: UInt32,
        respectLowPowerMode: Bool = true
    ) -> Self {
        Self(
            decodeP50MS: UInt32(clamping: Int(metrics.decodeP50Milliseconds.rounded())),
            decodeP95MS: UInt32(clamping: Int(metrics.decodeP95Milliseconds.rounded())),
            arrivedFPS: UInt16(clamping: Int(metrics.fps.rounded())),
            presentedFPS: UInt16(clamping: Int(metrics.presentedFPS.rounded())),
            droppedFrames: droppedDelta,
            lateFrames: 0,
            decodeQueue: UInt16(clamping: metrics.decodeQueue),
            rttMS: UInt32(clamping: Int(metrics.rttMilliseconds.rounded())),
            lossPPM: 0,
            nackPPM: 0,
            arrivalGapP95MS: 0,
            thermal: thermalCode,
            lowPower: respectLowPowerMode && ProcessInfo.processInfo.isLowPowerModeEnabled
        )
    }

    private static var thermalCode: UInt8 {
        switch ProcessInfo.processInfo.thermalState {
        case .nominal: 0
        case .fair: 1
        case .serious: 2
        case .critical: 3
        @unknown default: 0
        }
    }

    var cValue: OpPolicyMeasurements {
        var value = OpPolicyMeasurements()
        value.decode_p50_ms = decodeP50MS
        value.decode_p95_ms = decodeP95MS
        value.arrived_fps = arrivedFPS
        value.presented_fps = presentedFPS
        value.dropped_frames = droppedFrames
        value.late_frames = lateFrames
        value.decode_queue = decodeQueue
        value.rtt_ms = rttMS
        value.loss_ppm = lossPPM
        value.nack_ppm = nackPPM
        value.arrival_gap_p95_ms = arrivalGapP95MS
        value.thermal = thermal
        value.low_power = lowPower ? 1 : 0
        return value
    }
}

/// Confined to StreamEngine's actor; the Rust handle is never shared.
final class StreamPolicyBridge {
    private var handle: UnsafeMutableRawPointer?

    init?(capabilities: PolicyCapabilities, intent: StreamIntent,
          startMode: PolicyMode? = nil, nowMS: UInt64 = 0) {
        var status: Int32 = -1
        let handle: UnsafeMutableRawPointer?
        if let startMode {
            handle = op_policy_new_at(capabilities.cValue, intent.rawValue,
                                      startMode.cValue, nowMS, &status)
        } else {
            handle = op_policy_new(capabilities.cValue, intent.rawValue, &status)
        }
        guard status == 0, let handle else { return nil }
        self.handle = handle
    }

    deinit {
        if let handle { op_policy_free(handle) }
    }

    var mode: PolicyMode? {
        guard let handle else { return nil }
        return PolicyMode(op_policy_mode(handle))
    }

    func update(measurements: PolicyMeasurements, nowMS: UInt64) -> PolicyDecision? {
        guard let handle else { return nil }
        var decision = OpPolicyDecision()
        guard op_policy_update(handle, measurements.cValue, nowMS, &decision) == 0 else { return nil }
        return PolicyDecision(decision)
    }

    func setIntent(_ intent: StreamIntent) -> PolicyDecision? {
        guard let handle else { return nil }
        var decision = OpPolicyDecision()
        guard op_policy_set_intent(handle, intent.rawValue, &decision) == 0 else { return nil }
        return PolicyDecision(decision)
    }

    func setCapabilities(_ capabilities: PolicyCapabilities) -> PolicyDecision? {
        guard let handle else { return nil }
        var decision = OpPolicyDecision()
        guard op_policy_set_capabilities(handle, capabilities.cValue, &decision) == 0 else { return nil }
        return PolicyDecision(decision)
    }
}
