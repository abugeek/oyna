import Foundation

/// The energy settings plan 17 WK3 checks, read-only, plus the one value the
/// privileged daemon may change after an explicit click.
///
/// `pmset -g custom` prints one block per power source. "Wake for network
/// access" is `womp`; the Mac needs it to be woken by a magic packet. Reading
/// needs no privileges, so a person can see the state before deciding.
public struct EnergySettings: Equatable, Sendable {
    /// AC is the source a Mac mini lives on; the battery block is reported too
    /// but a desktop has none.
    public var wakeForNetworkOnAC: Bool?
    /// Whole-system sleep in minutes (`0` = never). `nil` when not reported.
    public var systemSleepMinutes: Int?
    /// Display sleep in minutes.
    public var displaySleepMinutes: Int?

    /// Reads the current settings. Never changes anything.
    public static func read(runner: any CommandRunning = ProcessCommandRunner()) -> EnergySettings? {
        let pmset = URL(fileURLWithPath: "/usr/bin/pmset")
        guard let output = try? runner.run(pmset, ["-g", "custom"]) else { return nil }
        return parse(output)
    }

    /// Parses `pmset -g custom`. Pure, so the rig format is pinned by tests.
    public static func parse(_ text: String) -> EnergySettings {
        var settings = EnergySettings()
        var inAC = false
        var sawAC = false
        for rawLine in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = rawLine.trimmingCharacters(in: .whitespaces)
            if line.hasSuffix(":") || line.hasSuffix(" Power:") {
                inAC = line.lowercased().hasPrefix("ac")
                if inAC { sawAC = true }
                continue
            }
            let parts = line.split(whereSeparator: { $0 == " " || $0 == "\t" })
            guard let key = parts.first else { continue }
            // Keys are lowercase in the output; `Sleep On Power Button` has
            // capitals and is not one of ours.
            switch key {
            case "womp":
                if let value = parts.last.flatMap({ Int($0) }) {
                    let enabled = value != 0
                    if inAC || !sawAC {
                        settings.wakeForNetworkOnAC = enabled
                    }
                }
            case "sleep" where inAC || !sawAC:
                settings.systemSleepMinutes = parts.last.flatMap { Int($0) }
            case "displaysleep" where inAC || !sawAC:
                settings.displaySleepMinutes = parts.last.flatMap { Int($0) }
            default:
                continue
            }
        }
        return settings
    }

    /// Whether the Mac can be woken from the network today.
    public var canWakeForNetwork: Bool {
        wakeForNetworkOnAC ?? false
    }

    /// One line for the menu.
    public var summary: String {
        guard let on = wakeForNetworkOnAC else { return "Energy settings unavailable" }
        return on
            ? "Wake for network access is on"
            : "Wake for network access is off; sleeping Macs cannot be woken"
    }
}

/// The privileged half of the energy setting (plan 17 WK3).
///
/// `pmset -a womp 1` needs root, so it is one more narrow daemon call. The
/// value is applied for every power source, which is what "a Mac mini on mains"
/// wants; a laptop would see its battery setting changed too, so the UI says so.
public struct EnergyChanger {
    private let runner: any CommandRunning

    public init(runner: any CommandRunning = ProcessCommandRunner()) {
        self.runner = runner
    }

    /// Applies `womp`; returns the value read back afterwards.
    @discardableResult
    public func setWakeForNetwork(_ enabled: Bool) throws -> Bool {
        let pmset = URL(fileURLWithPath: "/usr/bin/pmset")
        _ = try runner.run(pmset, ["-a", "womp", enabled ? "1" : "0"])
        let output = try runner.run(pmset, ["-g", "custom"])
        return EnergySettings.parse(output).canWakeForNetwork
    }
}
