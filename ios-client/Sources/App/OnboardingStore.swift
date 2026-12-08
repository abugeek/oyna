import Foundation
import Observation
import OynaStreamCore

struct OnboardingStepSpec: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let platforms: [String]
    let required: Bool?
    let per_platform: Bool?
    let skippable: Bool?

    var isRequired: Bool { required == true }
    var isSkippable: Bool { skippable == true }
}

struct WhatsNewEntry: Codable, Identifiable, Equatable, Sendable {
    let id: String
    let min_version: String
}

struct OnboardingSpec: Codable, Equatable, Sendable {
    let version: Int
    let steps: [OnboardingStepSpec]
    let whats_new: [WhatsNewEntry]

    static let fallback = OnboardingSpec(
        version: 1,
        steps: [
            OnboardingStepSpec(id: "welcome", platforms: ["*"], required: nil, per_platform: nil, skippable: nil),
            OnboardingStepSpec(id: "name", platforms: ["*"], required: true, per_platform: nil, skippable: nil),
            OnboardingStepSpec(id: "role", platforms: ["windows", "macos", "linux", "android"], required: nil, per_platform: nil, skippable: nil),
            OnboardingStepSpec(id: "connections", platforms: ["*"], required: nil, per_platform: nil, skippable: nil),
            OnboardingStepSpec(id: "permissions", platforms: ["*"], required: nil, per_platform: true, skippable: nil),
            OnboardingStepSpec(id: "pair_first", platforms: ["*"], required: nil, per_platform: nil, skippable: true),
        ],
        whats_new: [
            WhatsNewEntry(id: "drop", min_version: "x.y.0")
        ]
    )

    static func load() -> OnboardingSpec {
        guard let url = Bundle.main.url(forResource: "steps", withExtension: "json"),
              let data = try? Data(contentsOf: url),
              let decoded = try? JSONDecoder().decode(OnboardingSpec.self, from: data) else {
            return .fallback
        }
        return decoded
    }
}

@MainActor @Observable
final class OnboardingStore {
    private enum Keys {
        static let versionDone = "onboarding_version_done"
        static let hintsSeen = "hints_seen"
        static let whatsNewShown = "whats_new_last_shown"
        static let staleSnoozed = "stale_my_devices_snoozed"
    }

    let spec: OnboardingSpec
    private let defaults: UserDefaults

    private(set) var onboardingVersionDone: Int
    private(set) var hintsSeen: Set<String>
    private(set) var whatsNewLastShown: String?
    private(set) var staleSnoozed: [String: Double]
    var isPresentingOnboarding: Bool = false

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        self.spec = OnboardingSpec.load()
        self.onboardingVersionDone = defaults.integer(forKey: Keys.versionDone)
        self.hintsSeen = Set(defaults.stringArray(forKey: Keys.hintsSeen) ?? [])
        self.whatsNewLastShown = defaults.string(forKey: Keys.whatsNewShown)
        self.staleSnoozed = defaults.dictionary(forKey: Keys.staleSnoozed) as? [String: Double] ?? [:]
    }

    var iosSteps: [OnboardingStepSpec] {
        spec.steps.filter { $0.platforms.contains("*") || $0.platforms.contains("ios") }
    }

    var shouldPresentOnLaunch: Bool {
        let args = ProcessInfo.processInfo.arguments
        if args.contains("--show-onboarding") {
            return true
        }
        let testSkipFlags = ["--skip-onboarding", "--autoconnect", "--pair-device", "--diagnostics"]
        if testSkipFlags.contains(where: args.contains) {
            return false
        }
        return onboardingVersionDone < spec.version || !CoreDevice.shared.hasChosenName()
    }

    func completeOnboarding() {
        onboardingVersionDone = spec.version
        defaults.set(spec.version, forKey: Keys.versionDone)
        isPresentingOnboarding = false
    }

    func replayOnboarding() {
        isPresentingOnboarding = true
    }

    func hasSeenHint(_ id: String) -> Bool {
        hintsSeen.contains(id)
    }

    func markHintSeen(_ id: String) {
        guard !hintsSeen.contains(id) else { return }
        hintsSeen.insert(id)
        defaults.set(Array(hintsSeen).sorted(), forKey: Keys.hintsSeen)
    }

    var pendingWhatsNew: WhatsNewEntry? {
        guard !shouldPresentOnLaunch, !isPresentingOnboarding else { return nil }
        let appVersion = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? "0.0.0"
        return spec.whats_new.first { entry in
            entry.id != whatsNewLastShown && Self.version(appVersion, isAtLeast: entry.min_version)
        }
    }

    func dismissWhatsNew(_ id: String) {
        whatsNewLastShown = id
        defaults.set(id, forKey: Keys.whatsNewShown)
    }

    func isStaleDeviceSnoozed(_ publicKey: Data, now: Date = .now) -> Bool {
        let key = publicKey.base64EncodedString()
        guard let until = staleSnoozed[key] else { return false }
        return until > now.timeIntervalSince1970
    }

    func snoozeStaleDevices(_ keys: [Data], now: Date = .now) {
        let until = now.timeIntervalSince1970 + 90 * 24 * 60 * 60
        for key in keys {
            staleSnoozed[key.base64EncodedString()] = until
        }
        defaults.set(staleSnoozed, forKey: Keys.staleSnoozed)
    }

    private static func version(_ current: String, isAtLeast minimum: String) -> Bool {
        let curParts = current.split(separator: ".").compactMap { Int($0) }
        let minParts = minimum.split(separator: ".").compactMap { Int($0) }
        guard minParts.count == 3, !curParts.isEmpty else { return false }
        for index in 0..<3 {
            let lhs = index < curParts.count ? curParts[index] : 0
            let rhs = minParts[index]
            if lhs != rhs { return lhs > rhs }
        }
        return true
    }
}
