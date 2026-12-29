import SwiftUI

/// The viewer owns coordinate conversion, including letterboxing and zoom.
public struct MarkCanvas: View {
    let send: (UInt8, CGPoint, CGSize) -> Void
    @State private var strokes: [[CGPoint]] = []
    @State private var began = false
    @State private var visible = true
    @State private var fade: Task<Void, Never>?

    public init(send: @escaping (UInt8, CGPoint, CGSize) -> Void) { self.send = send }

    public var body: some View {
        GeometryReader { geo in
            Canvas { context, _ in
                for stroke in strokes {
                    guard let first = stroke.first else { continue }
                    var path = Path()
                    path.move(to: first)
                    path.addLine(to: CGPoint(x: first.x + 0.2, y: first.y))
                    for point in stroke.dropFirst() { path.addLine(to: point) }
                    context.stroke(path, with: .color(.orange), style: StrokeStyle(lineWidth: 5, lineCap: .round, lineJoin: .round))
                }
            }
            .opacity(visible ? 1 : 0)
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .local)
                .onChanged { event in
                    fade?.cancel()
                    if !visible { strokes.removeAll(); visible = true }
                    if !began {
                        if strokes.count >= 32 { strokes.removeFirst() }
                        strokes.append([])
                    }
                    guard let last = strokes.indices.last, strokes[last].count < 512 else { return }
                    strokes[last].append(event.location)
                    send(began ? 34 : 33, event.location, geo.size)
                    began = true
                }
                .onEnded { _ in
                    began = false
                    fade = Task { @MainActor in
                        do { try await Task.sleep(for: .milliseconds(1800)) } catch { return }
                        withAnimation(.easeOut(duration: 0.6)) { visible = false }
                    }
                })
            .onChange(of: geo.size) { _ in clear() }
        }
        .onDisappear { clear() }
    }
    private func clear() {
        fade?.cancel()
        strokes.removeAll()
        began = false
        send(35, .zero, .zero)
    }
}

/// Detached from session input. Only the frozen video and local paths are exported.
public struct MarkedStill: View {
    private let image: CGImage?
    @State private var lines: [[CGPoint]] = []
    @State private var started = false
    @State private var output: Image?

    public init(image: CGImage?) { self.image = image }

    private func picture(_ frame: CGImage) -> some View {
        Image(decorative: frame, scale: 1).resizable().scaledToFit()
            .overlay {
                Canvas { context, size in
                    for line in lines {
                        var path = Path()
                        path.addLines(line.map { CGPoint(x: $0.x * size.width, y: $0.y * size.height) })
                        context.stroke(path, with: .color(.orange), style: StrokeStyle(
                            lineWidth: max(size.width, size.height) / 130, lineCap: .round, lineJoin: .round))
                    }
                }
            }
    }

    public var body: some View {
        if let image {
            VStack {
                picture(image).overlay {
                    GeometryReader { geo in
                        Color.clear.contentShape(Rectangle()).gesture(DragGesture(minimumDistance: 0)
                            .onChanged { event in
                                let p = CGPoint(x: min(1, max(0, event.location.x / max(1, geo.size.width))),
                                                y: min(1, max(0, event.location.y / max(1, geo.size.height))))
                                if !started {
                                    output = nil
                                    if lines.count >= 64 { lines.removeFirst() }
                                    lines.append([CGPoint(x: p.x - 0.001, y: p.y)])
                                    started = true
                                }
                                if let last = lines.indices.last, lines[last].count < 1024 { lines[last].append(p) }
                            }
                            .onEnded { _ in
                                started = false
                                let scale = min(1, 1920 / CGFloat(max(image.width, image.height)))
                                let render = ImageRenderer(content: picture(image).frame(
                                    width: CGFloat(image.width) * scale, height: CGFloat(image.height) * scale))
                                if let result = render.cgImage { output = Image(decorative: result, scale: 1) }
                            })
                    }
                }
                HStack {
                    Button("quick.clear") { lines.removeAll(); output = nil; started = false }
                    if let output {
                        ShareLink(item: output, preview: SharePreview("Oyna", image: output)) {
                            Label("quick.share", systemImage: "square.and.arrow.up")
                        }
                    }
                }
            }.padding()
        } else { Text("Couldn’t read this picture.") }
    }
}
