import SwiftUI
import Vision
import VideoToolbox

/// Keep one decoder surface. Only convert pixels when the viewer asks for text.
public final class PictureSnapshot: @unchecked Sendable {
    private let lock = NSLock()
    private var latest: CVPixelBuffer?

    public init() {}

    public func update(_ buffer: CVPixelBuffer?) {
        lock.withLock { latest = buffer }
    }

    var current: CVPixelBuffer? { lock.withLock { latest } }

    public func image() -> CGImage? {
        guard let buffer = current else { return nil }
        var image: CGImage?
        guard VTCreateCGImageFromCVPixelBuffer(buffer, options: nil, imageOut: &image) == noErr else { return nil }
        return image
    }
}

/// A frozen picture and selectable transcript. Vision runs locally off the render queue.
public struct PictureText: View {
    private let image: CGImage?
    @State private var transcript: String?
    @State private var failed = false

    public init(image: CGImage?) { self.image = image }

    nonisolated static func recognize(_ image: CGImage) throws -> String {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.automaticallyDetectsLanguage = true
        request.usesLanguageCorrection = false
        try VNImageRequestHandler(cgImage: image).perform([request])
        return (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
            .joined(separator: "\n")
    }

    public var body: some View {
        VStack(spacing: 12) {
            if let image {
                Image(decorative: image, scale: 1).resizable().scaledToFit()
                    .frame(maxHeight: 280)
            }
            if failed {
                Text("Couldn’t read this picture.")
            } else if let transcript {
                if transcript.isEmpty {
                    Text("No text found.")
                } else {
                    #if os(iOS)
                    SelectableTranscript(text: transcript)
                    #else
                    ScrollView {
                        Text(verbatim: transcript).textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    #endif
                }
            } else {
                ProgressView()
            }
        }
        .padding()
        .task {
            guard let image else { failed = true; return }
            do {
                let result = try await Task.detached(priority: .userInitiated) {
                    try Self.recognize(image)
                }.value
                if !Task.isCancelled { transcript = result }
            } catch { failed = true }
        }
    }
}

#if os(iOS)
private struct SelectableTranscript: UIViewRepresentable {
    let text: String
    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.isEditable = false
        view.isSelectable = true
        view.backgroundColor = .clear
        view.font = .preferredFont(forTextStyle: .body)
        view.adjustsFontForContentSizeCategory = true
        return view
    }
    func updateUIView(_ view: UITextView, context: Context) {
        if view.text != text { view.text = text }
    }
}
#endif
