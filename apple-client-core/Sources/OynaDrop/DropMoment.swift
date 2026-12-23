import Combine
import OynaStreamCore
import SwiftUI

/// The words for a key, from the app's own tables. The key is the English text.
func say(_ key: String, _ arguments: CVarArg...) -> String {
    String(format: NSLocalizedString(key, bundle: .main, comment: ""), arguments: arguments)
}

/// One Drop on this screen, from the first light to the last word.
@MainActor
final class DropMoment: ObservableObject {
    let side: DropSide
    let scene: DropScene
    @Published var peer: String
    @Published private(set) var phase = DropPhase.apart
    @Published private(set) var letGoSends = false
    @Published var title = ""
    @Published var detail = ""
    /// The person has to say yes first.
    @Published var asks = false
    /// Nothing more will happen, except that it goes away.
    @Published var isOver = false
    @Published var share = 0.0

    var onCue: ((DropCue) -> Void)?
    var onMotion: ((DropMovement) -> Void)?
    private(set) var stage: DropStage?
    private let feel = DropFeel()
    private var picture: CGImage?
    private var backdrop: CGImage?

    init(side: DropSide, peer: String, calm: Bool) {
        self.side = side
        self.peer = peer
        // The real size arrives with the first layout.
        scene = DropScene(side: side, width: 400, height: 800, unit: 400, calm: calm)
        let feel = feel
        Task { await feel.prepare(side) }
        Task { [weak self] in
            guard let shader = await DropShader.shared.value else { return }
            self?.open(shader)
        }
    }

    private func open(_ shader: DropShader) {
        let stage = DropStage(scene: scene, shader: shader)
        if let backdrop { stage.show(backdrop: backdrop) }
        if let picture { stage.show(photo: picture) }
        stage.onFrame = { [weak self] frame in self?.follow(frame) }
        self.stage = stage
        objectWillChange.send()
    }

    private func follow(_ frame: DropFrame) {
        if phase != frame.phase { phase = frame.phase }
        if letGoSends != frame.wouldSend { letGoSends = frame.wouldSend }
        feel.humming(frame.hum * 0.5, rate: frame.humRate)
        for cue in frame.cues {
            feel.play(cue)
            onCue?(cue)
        }
        if let motion = frame.motion { onMotion?(motion) }
    }

    func show(photo image: CGImage) {
        picture = image
        stage?.show(photo: image)
        stage?.wake()
    }

    func show(backdrop image: CGImage?) {
        backdrop = image
        if let image { stage?.show(backdrop: image) }
        stage?.wake()
    }

    /// Changes the scene and lets it move again.
    func change(_ change: (DropScene) -> Void) {
        change(scene)
        stage?.wake()
    }

    func end() {
        stage?.isPaused = true
        stage?.onFrame = nil
        feel.stop()
    }
}

/// The picture, and over it the few words and buttons.
struct DropMomentView: View {
    @ObservedObject var moment: DropMoment
    @ObservedObject var center: DropCenter

    var body: some View {
        GeometryReader { room in
            ZStack(alignment: .top) {
                if let stage = moment.stage { StageView(stage: stage).ignoresSafeArea() }
                words
                    .frame(maxWidth: 420)
                    .padding(.horizontal, 24)
                    .padding(.top, top(in: room.size))
                    .frame(maxWidth: .infinity)
                if moment.side == .sender { leave }
            }
        }
        .ignoresSafeArea()
        .environment(\.colorScheme, .dark)
        .animation(.easeInOut(duration: 0.2), value: moment.title)
        .animation(.easeInOut(duration: 0.2), value: moment.phase)
    }

    /// Under the photo, wherever it is on this side.
    private func top(in size: CGSize) -> CGFloat {
        let unit = min(moment.stage?.pointsPerUnit ?? size.width, size.width, size.height * 0.6)
        if moment.side == .sender { return min(unit * 1.42, size.height * 0.72) }
        if moment.phase != .landed && !moment.asks { return size.height * 0.12 }
        return size.width > size.height ? size.height * 0.83 + 20 : size.height * 0.53 + unit * 0.5 + 24
    }

    @ViewBuilder private var words: some View {
        VStack(spacing: 14) {
            if !moment.title.isEmpty {
                VStack(spacing: 4) {
                    Text(moment.letGoSends && moment.phase == .held ? say("Let go to send") : moment.title)
                        .font(OynaFont.title2)
                        .multilineTextAlignment(.center)
                    if !moment.detail.isEmpty {
                        Text(moment.detail).font(.callout).foregroundStyle(.secondary).multilineTextAlignment(.center)
                    }
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 12)
                // On its own the light can pass behind the words.
                .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
                .accessibilityElement(children: .combine)
                .transition(.opacity)
            }
            if moment.asks {
                HStack(spacing: 12) {
                    Button(say("Decline"), role: .cancel) { center.answer(false) }.buttonStyle(.bordered)
                    Button(say("Accept")) { center.answer(true) }.buttonStyle(.borderedProminent)
                        .keyboardShortcut(.defaultAction)
                }
                .controlSize(.large)
            }
            if moment.side == .sender, !moment.isOver, moment.phase != .flying, moment.phase != .landed {
                choice
            }
        }
    }

    /// The same as the gesture, for a keyboard, VoiceOver or one hand.
    private var choice: some View {
        HStack(spacing: 12) {
            // No name yet: the nearest device is still looked for.
            if !moment.peer.isEmpty {
                Button(say("Send to %@", moment.peer)) { moment.change { $0.send() } }
                    .buttonStyle(.borderedProminent)
                    .keyboardShortcut(.defaultAction)
                    .disabled(moment.phase == .apart)
                    .accessibilityIdentifier("dropSend")
            }
            if center.nearby.count > 1 {
                Menu {
                    ForEach(center.nearby) { device in
                        Button(device.name) { center.choose(device) }
                    }
                } label: {
                    if moment.peer.isEmpty { Text(say("Choose a device")) }
                    else { Image(systemName: "chevron.down").frame(minWidth: 24, minHeight: 24) }
                }
                .menuIndicator(.hidden)
                .fixedSize()
                .buttonStyle(.bordered)
                .accessibilityLabel(say("Another device"))
            }
        }
        .controlSize(.large)
    }

    private var leave: some View {
        VStack {
            Spacer()
            Button(moment.isOver || moment.phase == .landed ? say("Done") : say("Cancel"), role: .cancel) { center.leave() }
                .buttonStyle(.bordered)
                .controlSize(.large)
                .keyboardShortcut(.cancelAction)
                .accessibilityIdentifier("dropLeave")
                .padding(.bottom, 44)
        }
        .frame(maxWidth: .infinity)
    }
}

#if os(iOS)
private struct StageView: UIViewRepresentable {
    let stage: DropStage
    func makeUIView(context: Context) -> DropStage { stage }
    func updateUIView(_ view: DropStage, context: Context) {}
}
#else
private struct StageView: NSViewRepresentable {
    let stage: DropStage
    func makeNSView(context: Context) -> DropStage { stage }
    func updateNSView(_ view: DropStage, context: Context) {}
}
#endif
