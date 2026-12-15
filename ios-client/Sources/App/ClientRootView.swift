import OynaStreamCore
import SwiftUI
import UIKit

struct ClientRootView: View {
    @State private var session = ClientSession()
    @State private var onboarding = OnboardingStore()
    @State private var whatsNewEntry: WhatsNewEntry?
    @State private var showsAddressFromOnboarding = false
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            if session.hasShownPicture {
                SessionView(session: session, onboarding: onboarding)
                    .transition(.scale(scale: 0.92).combined(with: .opacity))
            } else {
                DevicesHome(session: session, onboarding: onboarding)
                    .transition(.opacity)
            }
        }
        .animation(OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion), value: session.hasShownPicture)
        .sheet(isPresented: $onboarding.isPresentingOnboarding) {
            OnboardingView(session: session, store: onboarding) {
                showsAddressFromOnboarding = true
            }
        }
        .sheet(isPresented: $showsAddressFromOnboarding) {
            AddressSheet(session: session)
        }
        .sheet(item: $whatsNewEntry) { entry in
            WhatsNewCardView(entry: entry) {
                onboarding.dismissWhatsNew(entry.id)
                whatsNewEntry = nil
            }
        }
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
        .task {
            if onboarding.shouldPresentOnLaunch {
                onboarding.isPresentingOnboarding = true
            } else if let pending = onboarding.pendingWhatsNew {
                whatsNewEntry = pending
            }
            session.autoConnect()
        }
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
        .onChange(of: DeviceOpenRequests.shared.pendingID, initial: true) {
            openRequestedDevice()
        }
    }
}

extension ClientRootView {
    /// A device Siri, Spotlight or a shortcut asked for (OpenDeviceIntent).
    fileprivate func openRequestedDevice() {
        guard let id = DeviceOpenRequests.shared.pendingID else { return }
        DeviceOpenRequests.shared.pendingID = nil
        guard let host = session.library.hosts.first(where: { $0.id == id }) else { return }
        session.selectHost(host)
        session.connect()
    }
}
