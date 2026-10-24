import OrchardStreamCore

struct StreamCallbacks: Sendable {
    let onStream: @MainActor @Sendable (StreamDescription) -> Void
    let onFrame: @MainActor @Sendable (DecodedFrame) throws -> Void
    let onFeatures: @MainActor @Sendable (HostFeatures) -> Void
    let onAudio: @MainActor @Sendable (ReceivedAudio) async -> Void
    let onMetrics: @MainActor @Sendable (StreamMetrics) -> Void
    let onClipboard: @MainActor @Sendable (String) -> Void
    let onNotice: @MainActor @Sendable (String) -> Void
}
