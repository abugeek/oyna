import OynaStreamCore
import SwiftUI
import UIKit

struct ClientRootView: View {
    @State private var session = ClientSession()
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            if session.hasShownPicture {
                SessionView(session: session)
                    .transition(.scale(scale: 0.92).combined(with: .opacity))
            } else {
                DevicesHome(session: session)
                    .transition(.opacity)
            }
        }
        .animation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion), value: session.hasShownPicture)
        .sheet(item: Binding(get: { session.pairingPrompt },
                             set: { if $0 == nil { session.answerPairing(.reject) } })) { prompt in
            PairingSheet(prompt: prompt) { session.answerPairing($0) }
        }
        .alert("Couldn't open it", isPresented: Binding(get: { session.errorMessage != nil },
                                                        set: { if !$0 { session.errorMessage = nil } })) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(session.errorMessage ?? "")
        }
        .task { session.autoConnect() }
        .onChange(of: session.isConnected) {
            UIApplication.shared.isIdleTimerDisabled = session.isConnected
        }
        .task {
            for await _ in NotificationCenter.default.notifications(named: ProcessInfo.thermalStateDidChangeNotification) {
                session.updateConstraints()
            }
        }
        .task {
            for await _ in NotificationCenter.default.notifications(named: .NSProcessInfoPowerStateDidChange) {
                session.updateConstraints()
            }
        }
        .onChange(of: scenePhase) {
            switch scenePhase {
            case .background: session.suspend()
            case .active: session.resume()
            default: session.releaseInput()
            }
        }
        .onOpenURL { url in
            session.handleOpenUrl(url)
        }
    }
}
