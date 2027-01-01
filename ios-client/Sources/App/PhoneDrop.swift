import CoreTransferable
import OynaDrop
import OynaStreamCore
import Photos
import SwiftUI
import UIKit
import UniformTypeIdentifiers

/// Drop on this iPhone or iPad: where received files go, and the photo to send.
@MainActor
enum PhoneDrop {
    static let clipboard = UniversalClipboard()
    static let center = DropCenter(core: CoreDevice.shared.core, folder: inbox,
                                   platformWord: UIDevice.current.userInterfaceIdiom == .pad ? "iPad" : "iPhone",
                                   deliver: deliver)

    /// Finished files wait here for a moment on their way to Photos.
    private static let inbox = URL.applicationSupportDirectory.appending(path: "Oyna/received", directoryHint: .isDirectory)

    static func start() {
        center.onClipboardReceiver = clipboard.attach
        center.start()
        // The app was closed between saving a file and handing it on.
        let left = (try? FileManager.default.contentsOfDirectory(at: inbox, includingPropertiesForKeys: nil,
                                                                 options: .skipsHiddenFiles)) ?? []
        let old = left.filter { (try? $0.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate)
            .map { $0.timeIntervalSinceNow < -60 } ?? false }
        if !old.isEmpty { Task { _ = await deliver(old) } }
    }

    /// A photo opened with Oyna from another app: it's for the nearest device.
    static func take(_ shared: URL) {
        let opened = shared.startAccessingSecurityScopedResource()
        defer { if opened { shared.stopAccessingSecurityScopedResource() } }
        guard let photo = try? PickedPhoto(copyOf: shared) else { return }
        // iOS leaves its own copy for the app to clear.
        if shared.path.contains("/Documents/Inbox/") { try? FileManager.default.removeItem(at: shared) }
        center.send(photo.file, to: nil)
    }

    /// Photos and videos go to Photos, everything else to the Oyna folder in Files.
    private static func deliver(_ files: [URL]) async -> String {
        var inPhotos = 0
        for file in files {
            let type = UTType(filenameExtension: file.pathExtension)
            let isPhoto = type?.conforms(to: .image) == true, isVideo = type?.conforms(to: .movie) == true
            if isPhoto || isVideo, await addToPhotos(file, as: isPhoto ? .photo : .video) {
                try? FileManager.default.removeItem(at: file)
                inPhotos += 1
            } else {
                keepInFiles(file)
            }
        }
        return inPhotos == files.count ? String(localized: "Saved to Photos") : String(localized: "Saved to Files")
    }

    private static func addToPhotos(_ file: URL, as type: PHAssetResourceType) async -> Bool {
        guard await PHPhotoLibrary.requestAuthorization(for: .addOnly) == .authorized else { return false }
        // Photos runs this on its own queue.
        let add: @Sendable () -> Void = {
            PHAssetCreationRequest.forAsset().addResource(with: type, fileURL: file, options: nil)
        }
        return (try? await PHPhotoLibrary.shared().performChanges(add)) != nil
    }

    private static func keepInFiles(_ file: URL) {
        let name = file.deletingPathExtension().lastPathComponent, ending = file.pathExtension
        for number in 1...999 {
            let next = number == 1 ? file.lastPathComponent : "\(name) \(number)" + (ending.isEmpty ? "" : ".\(ending)")
            let target = URL.documentsDirectory.appending(path: next)
            // Moving never replaces a file that is there.
            if (try? FileManager.default.moveItem(at: file, to: target)) != nil { return }
        }
    }
}

/// The chosen photo as the file it is, in its own format.
struct PickedPhoto: Transferable {
    let file: URL

    /// The original goes away as soon as whoever gave it is done.
    init(copyOf original: URL) throws {
        let folder = URL.temporaryDirectory.appending(path: "drop", directoryHint: .isDirectory)
        try? FileManager.default.removeItem(at: folder)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        file = folder.appending(path: original.lastPathComponent)
        try FileManager.default.copyItem(at: original, to: file)
    }

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .image) { try PickedPhoto(copyOf: $0.file) }
    }
}
