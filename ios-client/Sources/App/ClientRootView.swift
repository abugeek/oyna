import OynaStreamCore
import SwiftUI
import UIKit

struct ClientRootView: View {
    @State private var session = ClientSession()
    @State private var onboarding = OnboardingStore()
    @State private var whatsNewEntry: WhatsNewEntry?
    @State private var showsAddressFromOnboarding = false
    @State private var showsScannerFromOnboarding = false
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
            OnboardingView(session: session, store: onboarding,
                           onOpenByAddress: { showsAddressFromOnboarding = true },
                           onScan: { showsScannerFromOnboarding = true })
        }
        .sheet(isPresented: $showsAddressFromOnboarding) {
            AddressSheet(session: session)
        }
        .fullScreenCover(isPresented: $showsScannerFromOnboarding) {
            ScanSheet { url in session.handleOpenUrl(url) }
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
        .alert(
            session.approvalAsk.map { String(localized: "Let \($0.requester) use \($0.host)?") } ?? "",
            isPresented: Binding(get: { session.approvalAsk != nil },
                                 set: { if !$0 { session.answerApproval(false) } })
        ) {
            Button("Don't Allow", role: .cancel) { session.answerApproval(false) }
            Button("Allow") { session.answerApproval(true) }
        } message: {
            Text("It could see and control \(session.approvalAsk?.host ?? "that device") this time. Only allow a device you know.")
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
        .userActivity(DeviceHandoff.activityType, isActive: session.isConnected && openHost?.deviceID != nil) { activity in
            guard let host = openHost, let deviceID = host.deviceID else { return }
            activity.title = host.name
            activity.addUserInfoEntries(from: DeviceHandoff.userInfo(deviceID: deviceID, name: host.name))
            activity.isEligibleForHandoff = true
        }
        .onContinueUserActivity(DeviceHandoff.activityType) { activity in
            continueHandoff(activity)
        }
    }
}

extension ClientRootView {
    /// The saved device the open session belongs to, if it is one.
    fileprivate var openHost: SavedHost? {
        session.library.hosts.first { $0.id == session.settings.id }
    }

    /// A device handed over from the Mac: open it when this iPhone already has
    /// it saved, otherwise say it needs adding here first.
    fileprivate func continueHandoff(_ activity: NSUserActivity) {
        guard let handed = DeviceHandoff.read(type: activity.activityType, userInfo: activity.userInfo) else { return }
        if let host = session.library.hosts.first(where: { $0.deviceID == handed.deviceID }) {
            session.selectHost(host)
            session.connect()
        } else {
            let name = handed.name.isEmpty ? String(localized: "That device") : handed.name
            session.errorMessage = String(localized: "\(name) isn't saved on this iPhone yet. Add it here first.")
        }
    }

    /// A device Siri, Spotlight or a shortcut asked for (OpenDeviceIntent).
    fileprivate func openRequestedDevice() {
        guard let id = DeviceOpenRequests.shared.pendingID else { return }
        DeviceOpenRequests.shared.pendingID = nil
        guard let host = session.library.hosts.first(where: { $0.id == id }) else { return }
        session.selectHost(host)
        session.connect()
    }
}
