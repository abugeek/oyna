import SwiftUI
#if os(iOS)
import UIKit
#else
import IOKit.ps
#endif

struct LowPowerWarning {
    private var armed: Bool?

    mutating func update(_ value: UInt16) -> Bool {
        let level = value & 255
        guard level <= 100 else { armed = nil; return false }
        if level <= 20 {
            defer { armed = false }
            return armed == true && value >> 8 == 2
        }
        if armed == nil || level >= 25 { armed = true }
        return false
    }
}

enum LocalPower {
    @MainActor static func sample() -> UInt16 {
        #if os(iOS)
        let device = UIDevice.current
        device.isBatteryMonitoringEnabled = true
        let level = device.batteryLevel
        let percent = (0...1).contains(level) ? UInt16((level * 100).rounded()) : 255
        switch device.batteryState {
        case .charging: return 0x300 | percent
        case .full: return 0x464
        case .unplugged: return 0x200 | percent
        default: return 255
        }
        #else
        guard let source = IOPSCopyPowerSourcesInfo()?.takeRetainedValue(),
              let list = IOPSCopyPowerSourcesList(source)?.takeRetainedValue() as? [CFTypeRef] else { return 255 }
        for item in list {
            guard let info = IOPSGetPowerSourceDescription(source, item)?.takeUnretainedValue() as? [String: Any],
                  info[kIOPSTypeKey] as? String == kIOPSInternalBatteryType else { continue }
            guard let value = info[kIOPSCurrentCapacityKey] as? Int,
                  let max = info[kIOPSMaxCapacityKey] as? Int, max > 0, (0...max).contains(value) else { return 255 }
            let percent = UInt16(value * 100 / max)
            if info[kIOPSIsChargingKey] as? Bool == true { return 0x300 | percent }
            if info[kIOPSPowerSourceStateKey] as? String == kIOPSACPowerValue {
                return (percent == 100 ? 0x400 : 0x500) | percent
            }
            return 0x200 | percent
        }
        return 0x1ff
        #endif
    }
}

/// Fetch only while the card is on screen and the peer advertises Drop.
public struct DeviceBattery: View {
    @ObservedObject private var center: DropCenter
    private let key: Data
    @State private var value: UInt16?
    @State private var warn = false
    @State private var age: Int?
    @Binding private var spoken: String
    @Environment(\.scenePhase) private var phase

    public init(center: DropCenter, key: Data, spoken: Binding<String>) {
        self._spoken = spoken
        self.center = center
        self.key = key
    }

    public var body: some View {
        let device = center.nearby.first { $0.key == key }
        HStack(spacing: 3) {
            if let value, value > 255 {
                let state = value >> 8
                let level = Int(value & 255)
                if let age {
                    if level <= 100 { Text("\(level)% · ◷ \(age)m").foregroundStyle(.secondary) }
                } else if state == 1 {
                    Image(systemName: "powerplug")
                } else {
                    Image(systemName: state == 3 ? "battery.100percent.bolt" :
                            "battery.\(level > 100 ? 0 : ((level + 12) / 25) * 25)percent")
                    if level <= 100 { Text("\(level)%").monospacedDigit() }
                    if state == 5 { Image(systemName: "powerplug") }
                }
            }
        }
        .font(.caption)
        .foregroundStyle(value.map { $0 >> 8 == 2 && $0 & 255 <= 20 } == true ? Color.red : Color.secondary)
        .fixedSize()
        .alert(say("Low battery on %@", device?.name ?? ""), isPresented: $warn) {
            Button("OK", role: .cancel) {}
        }
        .task(id: phase == .active ? device : nil) {
            guard phase == .active else { return }
            while !Task.isCancelled {
                var next: (UInt16, Bool)?
                if let device { next = await center.power(of: device) }
                if Task.isCancelled { return }
                let cached = center.lastPower(key)
                value = next?.0 ?? cached?.0
                age = next == nil ? cached?.1 : nil
                if let value, value & 255 <= 100 {
                    spoken = " · \(value & 255)%" + (age.map { " · \($0)m" } ?? "")
                } else { spoken = "" }
                if next?.1 == true { warn = true }
                if device == nil && cached == nil { return }
                try? await Task.sleep(for: .seconds(device == nil ? 60 : 120))
            }
        }
    }
}
