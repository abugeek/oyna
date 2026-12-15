import Foundation
import OynaStreamCore
import OSLog

/// Sending files from this iPhone or iPad to the host it is connected to.
///
/// The rules (offer, credit window, chunk order, names) are Rust, in
/// `PhoneFileSender`; this only reads the picked files and writes packets on
/// the session's own connection. A host that did not advertise `files` gets no
/// "Send files" button at all, because an older host disconnects on packet
/// types it does not know.
@MainActor
@Observable
final class PhoneFileTransfer {
    enum Phase: Equatable {
        case idle
        case waiting
        case sending(fraction: Double)
        case done(saved: Int)
        case failed(String)
    }

    private(set) var phase: Phase = .idle
    /// The names being sent, for the progress row.
    private(set) var title = ""

    @ObservationIgnored private var sender: PhoneFileSender?
    @ObservationIgnored private var files: [PickedURL] = []
    @ObservationIgnored private var pump: Task<Void, Never>?
    @ObservationIgnored private var transport: HostTransport?
    @ObservationIgnored private var nextTransferID = UInt32.random(in: 1...UInt32.max / 2)
    @ObservationIgnored private let logger = Logger(subsystem: "oyna.ios", category: "files")

    private struct PickedURL {
        let url: URL
        let size: UInt64
        let scoped: Bool
    }

    var isBusy: Bool {
        switch phase {
        case .waiting, .sending: true
        default: false
        }
    }

    /// Starts a transfer of the picked files. `limits` is `nil` when the host
    /// does not take files from this device.
    func send(_ urls: [URL], limits: PhoneFilesLimits?, transport: HostTransport?) {
        guard !isBusy else { return }
        guard let limits, let transport else {
            phase = .failed(String(localized: "This device can't send files to it."))
            return
        }
        var picked: [PickedURL] = []
        for url in urls {
            let scoped = url.startAccessingSecurityScopedResource()
            let size = (try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize).map(UInt64.init) ?? 0
            picked.append(PickedURL(url: url, size: size, scoped: scoped))
        }
        let offered = picked.map { PickedFile(name: $0.url.lastPathComponent, size: $0.size) }
        do {
            nextTransferID &+= 1
            let sender = try PhoneFileSender(transferId: nextTransferID, files: offered, limits: limits)
            self.sender = sender
            self.files = picked
            self.transport = transport
            title = picked.count == 1
                ? picked[0].url.lastPathComponent
                : String(localized: "\(picked.count) files")
            phase = .waiting
            let offer = Self.packet(sender.offerPacket())
            Task { [weak self] in
                do { try await transport.send(offer) }
                catch { self?.finish(.failed(String(localized: "The connection ended."))) }
            }
        } catch {
            release(picked)
            phase = .failed(String(localized: "These files can't be sent. Check their size and names."))
        }
    }

    /// Host packets of types 21, 23, 24 and 25.
    func receive(kind: UInt8, payload: Data) {
        guard let sender else { return }
        switch sender.onPacket(kind: kind, payload: payload) {
        case .accepted, .credit:
            if case .waiting = phase { phase = .sending(fraction: 0) }
            startPump()
        case .refused(let reason):
            finish(.failed(Self.words(for: reason)))
        case .hostCancelled:
            finish(.failed(String(localized: "The other device stopped the transfer.")))
        case .done(let complete, let saved):
            finish(complete
                ? .done(saved: Int(saved))
                : .failed(String(localized: "Only \(saved) of the files were saved.")))
        case .malformed:
            let cancel = sender.cancelPacket(error: true)
            send(cancel)
            finish(.failed(String(localized: "The transfer stopped.")))
        case .ignored:
            break
        }
    }

    func cancel() {
        guard let sender, !sender.isFinished() else { return }
        send(sender.cancelPacket(error: false))
        finish(.idle)
    }

    /// The session went away: nothing more can be sent on this connection.
    func connectionEnded() {
        guard sender != nil else { return }
        finish(.failed(String(localized: "The connection ended before the files were sent.")))
    }

    func dismiss() {
        if !isBusy { phase = .idle }
    }

    private func startPump() {
        guard pump == nil, let sender, let transport else { return }
        let files = self.files
        pump = Task.detached(priority: .utility) { [weak self] in
            var handles: [Int: FileHandle] = [:]
            defer { handles.values.forEach { try? $0.close() } }
            while let chunk = sender.nextChunk() {
                let index = Int(chunk.fileIndex)
                guard index < files.count else { break }
                do {
                    let handle: FileHandle
                    if let open = handles[index] {
                        handle = open
                    } else {
                        handles.values.forEach { try? $0.close() }
                        handles.removeAll()
                        handle = try FileHandle(forReadingFrom: files[index].url)
                        handles[index] = handle
                    }
                    try handle.seek(toOffset: chunk.offset)
                    let bytes = try handle.read(upToCount: Int(chunk.maxLen)) ?? Data()
                    guard !bytes.isEmpty else { throw CocoaError(.fileReadCorruptFile) }
                    let frame = try sender.dataPacket(fileIndex: chunk.fileIndex, offset: chunk.offset, bytes: bytes)
                    try await transport.send(Self.packet(frame))
                    let sent = sender.sentBytes(), total = max(1, sender.totalBytes())
                    await MainActor.run { [weak self] in
                        if case .sending = self?.phase {
                            self?.phase = .sending(fraction: Double(sent) / Double(total))
                        }
                    }
                } catch {
                    let cancel = sender.cancelPacket(error: true)
                    try? await transport.send(Self.packet(cancel))
                    await MainActor.run { [weak self] in
                        self?.finish(.failed(String(localized: "A file could not be read.")))
                    }
                    return
                }
            }
            await MainActor.run { [weak self] in
                self?.pump = nil
                // Credit that arrived while this loop was finishing starts it again.
                if sender.nextChunk() != nil { self?.startPump() }
            }
        }
    }

    private func send(_ frame: Data) {
        guard let transport else { return }
        let packets = Self.packet(frame)
        Task { try? await transport.send(packets) }
    }

    private func finish(_ next: Phase) {
        pump?.cancel()
        pump = nil
        release(files)
        files = []
        sender = nil
        transport = nil
        phase = next
        logger.info("file transfer finished: \(String(describing: next), privacy: .public)")
    }

    private func release(_ picked: [PickedURL]) {
        for file in picked where file.scoped { file.url.stopAccessingSecurityScopedResource() }
    }

    /// The Rust side frames whole OYN1 packets; the transport takes them parsed.
    nonisolated private static func packet(_ frame: Data) -> [OYN1Packet] {
        var framer = OYN1Framer()
        return (try? framer.append(frame)) ?? []
    }

    private static func words(for reason: PhoneFilesRefusal) -> String {
        switch reason {
        case .declined: String(localized: "The other device said no.")
        case .noPermission: String(localized: "This device isn't allowed to send files there.")
        case .tooLarge: String(localized: "These files are too large for the other device.")
        case .noSpace: String(localized: "The other device is out of space.")
        case .badName: String(localized: "A file name can't be used there.")
        case .busy: String(localized: "Another transfer is already running.")
        case .other: String(localized: "The other device didn't take the files.")
        }
    }
}
