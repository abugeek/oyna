import BackgroundTasks
import SwiftUI

// Throwaway test: does an iPhone receive files, and finish after you leave the app? See ../README.md.

@_silgen_name("drop_spike_start") func dropSpikeStart() -> Int32

private let taskID = "oyna.abugeek.dropspike.receive"
private let folder = URL.documentsDirectory
private let results = folder.appending(path: "results.txt")
/// Launch with `plain` to see what happens without the system's continued task.
private let plain = ProcessInfo.processInfo.arguments.contains("plain")

private func lines() -> [Substring] {
    ((try? String(contentsOf: results, encoding: .utf8)) ?? "").split(separator: "\n")
}

private func note(_ text: String) {
    guard let file = try? FileHandle(forWritingTo: results) else { return }
    _ = try? file.seekToEnd()
    try? file.write(contentsOf: Data("\(Int(Date().timeIntervalSince1970)) \(text)\n".utf8))
    try? file.close()
}

private func bytesSoFar() -> Int64 {
    let inbox = folder.appending(path: "inbox").path
    let names = (try? FileManager.default.contentsOfDirectory(atPath: inbox)) ?? []
    return names.compactMap {
        (try? FileManager.default.attributesOfItem(atPath: "\(inbox)/\($0)"))?[.size] as? Int64
    }.max() ?? 0
}

/// Keeps the app running until the current transfer ends.
private func keepGoing(_ task: BGContinuedProcessingTask) {
    note("TASK started")
    task.expirationHandler = { note("TASK expired by the system") }
    task.progress.totalUnitCount = 1_000_000_000
    Task.detached {
        while let last = lines().last(where: { !$0.contains(" TASK ") }), last.hasSuffix(" CONNECTED") {
            task.progress.completedUnitCount = bytesSoFar()
            try? await Task.sleep(for: .milliseconds(500))
        }
        note("TASK finished")
        task.setTaskCompleted(success: true)
    }
}

@main
struct DropSpike: App {
    @Environment(\.scenePhase) private var phase
    @State private var shown: [Substring] = []
    @State private var handled = ""

    init() {
        setenv("DROP_SPIKE_DIR", folder.path, 1)
        BGTaskScheduler.shared.register(forTaskWithIdentifier: taskID, using: nil) { task in
            if let task = task as? BGContinuedProcessingTask { keepGoing(task) }
        }
    }

    var body: some Scene {
        WindowGroup {
            ScrollView {
                Text(shown.suffix(20).joined(separator: "\n\n")).font(.footnote.monospaced())
                    .frame(maxWidth: .infinity, alignment: .leading).padding()
            }
            .task {
                UIApplication.shared.isIdleTimerDisabled = true
                while !Task.isCancelled {
                    shown = lines()
                    if let last = shown.last.map(String.init), last.hasSuffix(" CONNECTED"), last != handled {
                        handled = last
                        if !plain { submit() }
                    }
                    try? await Task.sleep(for: .milliseconds(300))
                }
            }
            .onChange(of: phase, initial: true) { _, now in
                // iOS may close the listener while the app is suspended, so open it again each time.
                if now == .active { _ = dropSpikeStart() }
                note("TASK app is \(now)")
            }
        }
    }

    private func submit() {
        let request = BGContinuedProcessingTaskRequest(
            identifier: taskID, title: "Receiving a file", subtitle: "From your Mac")
        request.strategy = .fail
        do { try BGTaskScheduler.shared.submit(request) } catch { note("TASK refused: \(error)") }
    }
}
