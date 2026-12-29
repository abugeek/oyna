import SwiftUI
import UniformTypeIdentifiers
#if os(macOS)
@preconcurrency import ScreenCaptureKit
import AppKit
#endif

private struct SharedFile: Identifiable, Decodable, Equatable {
    let id: String
    let name: String
    let size: Int
}

private struct ShareIndex: Decodable, Equatable {
    let files: [SharedFile]
    let event: String
    let idle: Bool
    let window: Bool
    let frameId: String?
}

/// A revision is reusable only while its image is still displayed. A missing
/// revision describes a peer using the original snapshot protocol.
struct SharedPreview {
    private var displayed: String?
    private(set) var image: CGImage?

    func needsFrame(_ revision: String?) -> Bool {
        image == nil || revision == nil || displayed != revision
    }

    mutating func update(_ bytes: Data?, revision: String?) {
        guard let bytes, bytes.count == 640 * 360 * 4,
              let provider = CGDataProvider(data: bytes as CFData) else {
            self = SharedPreview()
            return
        }
        image = CGImage(width: 640, height: 360, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: 2560,
            space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: .byteOrder32Little.union(CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipFirst.rawValue)),
            provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
        displayed = revision
    }
}

private struct Download: FileDocument {
    static var readableContentTypes: [UTType] { [.data] }
    let bytes: Data
    init(_ bytes: Data) { self.bytes = bytes }
    init(configuration: ReadConfiguration) throws {
        guard let data = configuration.file.regularFileContents else { throw CocoaError(.fileReadUnknown) }
        bytes = data
    }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper {
        FileWrapper(regularFileWithContents: bytes)
    }
}

/// The sharing lifetime is tied to this panel. Imports are immutable and bounded.
public struct SharedItems: View {
    let center: DropCenter
    let device: DropDevice
    @Environment(\.dismiss) private var dismiss
    @State private var index: ShareIndex?
    @State private var viewing = false
    @State private var preview = SharedPreview()
    @State private var folder = false
    @State private var picking = false
    @State private var saving = false
    @State private var filename = ""
    @State private var download: Download?
    @State private var busy = false
    @State private var names: [String] = []
    @State private var message = ""
    @State private var generation = UUID()
    @State private var event = ""
    @State private var alert = ""
    #if os(macOS)
    @State private var windows: [SCWindow] = []
    @State private var selected: CGWindowID = 0
    @State private var region = 0
    @State private var capture: Task<Void, Never>?
    @State private var active: UInt8 = 0
    #endif

    public init(center: DropCenter, device: DropDevice) {
        self.center = center
        self.device = device
    }

    public var body: some View {
        VStack(spacing: 14) {
            HStack {
                Text(device.name).font(.headline)
                Spacer()
                Button("sharebox.close") { dismiss() }
            }
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    if !alert.isEmpty {
                        Label(alert, systemImage: "bell.fill").font(.headline).foregroundStyle(.orange)
                    }
                    if let index {
                        if index.files.isEmpty { Text("sharebox.empty").foregroundStyle(.secondary) }
                        ForEach(index.files) { file in
                            Button { fetch(file) } label: {
                                HStack {
                                    Image(systemName: "arrow.down.circle")
                                    Text(file.name).lineLimit(2)
                                    Spacer()
                                    Text(Int64(file.size), format: .byteCount(style: .file)).foregroundStyle(.secondary)
                                }
                            }.disabled(busy)
                        }
                        if index.window {
                            Button(viewing ? "sharebox.hide" : "sharebox.view") {
                                preview = SharedPreview()
                                viewing.toggle()
                            }
                            if viewing, let frame = preview.image {
                                Image(decorative: frame, scale: 1).resizable().scaledToFit()
                            }
                        }
                    } else { Text("sharebox.offline").foregroundStyle(.secondary) }
                    Divider()
                    Text("sharebox.limit").font(.callout).foregroundStyle(.secondary)
                    Button("sharebox.add") { folder = false; picking = true }.disabled(busy)
                    Button("sharebox.folder") { folder = true; picking = true }.disabled(busy)
                    Text("sharebox.folderHint").font(.caption).foregroundStyle(.secondary)
                    ForEach(names.indices, id: \.self) { n in
                        Label(names[n], systemImage: "doc")
                    }
                    #if os(macOS)
                    if #available(macOS 14, *) { windowControls }
                    #endif
                    if busy { ProgressView() }
                    if !message.isEmpty { Text(message).font(.callout) }
                    Button("sharebox.stop", role: .destructive) { stop(0) }
                }.frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(20)
        #if os(macOS)
        .frame(width: 620, height: 580)
        #endif
        .fileImporter(isPresented: $picking, allowedContentTypes: folder ? [.folder] : [.data], allowsMultipleSelection: !folder) { result in
            if case .success(let urls) = result {
                if folder, let root = urls.first { addFolder(root) } else { add(urls) }
            }
        }
        .fileExporter(isPresented: $saving, document: download, contentType: .data, defaultFilename: filename) { result in
            if case .failure = result { message = say("sharebox.error") }
            download = nil
        }
        .task(id: viewing) { await poll() }
        .onDisappear {
            preview = SharedPreview()
            viewing = false
            stop(7)
        }
    }

    private func stop(_ mode: UInt8) {
        generation = UUID()
        #if os(macOS)
        capture?.cancel()
        capture = nil
        active = 0
        #endif
        center.publish(device, mode: mode)
        names.removeAll()
        message = ""
        busy = false
    }

    private func addFolder(_ url: URL) {
        let version = generation
        busy = true
        Task {
            let files = await Task.detached { try? SharedFolder.load(url) }.value
            guard version == generation else { return }
            defer { busy = false }
            guard let files else { message = say("sharebox.error"); return }
            for (name, bytes) in files {
                guard center.publish(device, mode: 1, name: name, data: bytes) != nil else {
                    message = say("sharebox.error")
                    return
                }
                names.append(name)
            }
        }
    }

    private func add(_ urls: [URL]) {
        let version = generation
        busy = true
        Task {
            for url in urls.prefix(32) {
                let data = await Task.detached {
                    let scoped = url.startAccessingSecurityScopedResource()
                    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                    guard let values = try? url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey]),
                          values.isRegularFile == true, values.isSymbolicLink != true,
                          let length = values.fileSize, length <= 8_388_608,
                          let handle = try? FileHandle(forReadingFrom: url) else { return Data?.none }
                    defer { try? handle.close() }
                    guard let contents = try? handle.read(upToCount: 8_388_609), contents.count == length else {
                        return length == 0 ? Data() : nil
                    }
                    return contents
                }.value
                guard version == generation else { return }
                guard let data, center.publish(device, mode: 1, name: url.lastPathComponent, data: data) != nil else {
                    message = say("sharebox.error")
                    break
                }
                names.append(url.lastPathComponent)
            }
            busy = false
        }
    }

    private func fetch(_ file: SharedFile) {
        busy = true
        let version = generation
        Task {
            let bytes = await center.shared(device, item: file.id)
            guard version == generation else { return }
            busy = false
            guard let bytes, bytes.count == file.size else { message = say("sharebox.error"); return }
            filename = file.name
            download = Download(bytes)
            saving = true
        }
    }

    private func poll() async {
        while !Task.isCancelled {
            let data = await center.shared(device, item: "index")
            guard !Task.isCancelled else { break }
            let next = data.flatMap { try? JSONDecoder().decode(ShareIndex.self, from: $0) }
            if next != index { index = next }
            if let index, !index.event.isEmpty, event != index.event {
                event = index.event
                alert = say(index.idle ? "sharebox.still" : "sharebox.changed")
                #if os(macOS)
                NSApp.requestUserAttention(.informationalRequest)
                #endif
            }
            if viewing, index?.window != true {
                preview = SharedPreview()
                viewing = false
            } else if viewing, let index, preview.needsFrame(index.frameId) {
                let bytes = await center.shared(device, item: "frame")
                guard !Task.isCancelled, viewing else { return }
                preview.update(bytes, revision: index.frameId)
            }
            try? await Task.sleep(for: .milliseconds(viewing ? 700 : 3000))
        }
    }

    #if os(macOS)
    @available(macOS 14, *)
    @ViewBuilder private var windowControls: some View {
        Divider()
        if active != 0 {
            Label(active == 2 ? "sharebox.active" : "sharebox.watch", systemImage: "record.circle")
        } else {
            Button("sharebox.window") {
                Task {
                    windows = (try? await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true).windows.filter {
                        $0.windowLayer == 0 && $0.owningApplication?.processID != getpid() && !($0.title ?? "").isEmpty
                    }) ?? []
                    if windows.isEmpty { message = say("sharebox.error") }
                    selected = 0
                }
            }
            if !windows.isEmpty {
                Picker("sharebox.window", selection: $selected) {
                    Text("—").tag(CGWindowID(0))
                    ForEach(windows, id: \.windowID) { win in
                        Text((win.owningApplication?.applicationName ?? "") + " · " + (win.title ?? "")).tag(win.windowID)
                    }
                }
                if let win = windows.first(where: { $0.windowID == selected }) {
                    Button("sharebox.choose") { start(win, 2) }
                    Picker("sharebox.watch", selection: $region) {
                        Text("sharebox.all").tag(0)
                        Text("sharebox.top").tag(1)
                        Text("sharebox.center").tag(2)
                        Text("sharebox.bottom").tag(3)
                    }
                    Button("sharebox.change") { start(win, 3) }
                    Button("sharebox.idle") { start(win, 4) }
                }
            }
        }
    }

    @available(macOS 14, *)
    private func start(_ win: SCWindow, _ mode: UInt8) {
        guard let pid = win.owningApplication?.processID,
              center.publish(device, mode: 6) != nil else { message = say("sharebox.error"); return }
        active = mode
        message = ""
        let filter = SCContentFilter(desktopIndependentWindow: win)
        let watch = mode != 2
        capture = Task { @MainActor in
            defer {
                if !Task.isCancelled {
                    center.publish(device, mode: 5)
                    active = 0
                }
            }
            do {
                guard let context = Self.samplingContext(watch: watch) else { throw CocoaError(.fileReadUnknown) }
                let config = SCStreamConfiguration()
                config.showsCursor = false
                while !Task.isCancelled {
                    guard let state = CGSessionCopyCurrentDictionary() as? [String: Any],
                          state["CGSSessionScreenIsLocked"] as? Bool != true,
                          state["kCGSessionOnConsoleKey"] as? Bool != false,
                          let current = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
                            .windows.first(where: { $0.windowID == win.windowID && $0.owningApplication?.processID == pid })
                    else { throw CocoaError(.userCancelled) }
                    let size = current.frame.size
                    let scale = min(640 / max(1, size.width), 360 / max(1, size.height))
                    config.width = max(1, Int(size.width * scale))
                    config.height = max(1, Int(size.height * scale))
                    let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
                    try Task.checkCancellation()
                    guard let data = Self.pixels(image, in: context, watch: watch, region: region),
                          let result = center.publish(device, mode: mode, data: data) else { throw CocoaError(.fileReadUnknown) }
                    if result == 2 {
                        message = say(mode == 4 ? "sharebox.still" : "sharebox.changed")
                        break
                    }
                    try await Task.sleep(for: .milliseconds(mode == 2 ? 650 : 1500))
                }
            } catch { if !Task.isCancelled { message = say("sharebox.error") } }
        }
    }

    private static func samplingContext(watch: Bool) -> CGContext? {
        let width = watch ? 32 : 640, height = watch ? 32 : 360, stride = width * (watch ? 1 : 4)
        let flags = watch ? CGImageAlphaInfo.none.rawValue :
            CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue
        return CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: stride,
                         space: watch ? CGColorSpaceCreateDeviceGray() : CGColorSpaceCreateDeviceRGB(), bitmapInfo: flags)
    }

    private static func pixels(_ image: CGImage, in context: CGContext, watch: Bool, region: Int) -> Data? {
        guard let pixels = context.data else { return nil }
        let width = context.width, height = context.height
        // Clear the old margins when the selected window changes shape.
        context.setFillColor(gray: 0, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: width, height: height))
        if watch {
            let part = region == 0 ? image : image.cropping(to: CGRect(x: 0, y: (region-1)*image.height/3,
                                                                        width: image.width, height: max(1, image.height/3)))
            guard let part else { return nil }
            context.draw(part, in: CGRect(x: 0, y: 0, width: 32, height: 32))
        } else {
            context.draw(image, in: CGRect(x: (640-image.width)/2, y: (360-image.height)/2, width: image.width, height: image.height))
        }
        return Data(bytes: pixels, count: height * context.bytesPerRow)
    }
    #endif
}
