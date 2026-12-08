import AVFAudio

/// Audio-session activation is shared across windows. Serialize asynchronous
/// system requests and deactivate only after the last player's lease is released.
actor AudioSessionController {
    static let shared = AudioSessionController()
    private var users: Set<UUID> = []
    private var operation: Task<Void, Error>?

    func acquire(_ id: UUID) async throws {
        users.insert(id)
        let previous = operation
        let next = Task { @concurrent in
            // An earlier failure must not prevent a later activation attempt.
            if let previous { _ = await previous.result }
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(.playback, mode: .default)
            try session.setPreferredIOBufferDuration(0.005)
            guard try await session.activate(options: []) else {
                throw ClientError.message("Audio output activation was declined.")
            }
        }
        operation = next
        try await next.value
    }

    func release(_ id: UUID) async {
        guard users.remove(id) != nil, users.isEmpty else { return }
        let previous = operation
        let next = Task { @concurrent in
            if let previous { _ = await previous.result }
            guard try await AVAudioSession.sharedInstance().deactivate(options: .notifyOthersOnDeactivation) else {
                throw ClientError.message("Audio output deactivation was declined.")
            }
        }
        operation = next
        do { try await next.value }
        catch { NSLog("Could not release audio session: %@", error.localizedDescription) }
    }
}
