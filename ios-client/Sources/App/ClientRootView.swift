import OynaStreamCore
import SwiftUI
import UIKit

struct ClientRootView: View {
    @ObservedObject private var share = ScreenShare.shared
    @State private var session = ClientSession()
    @State private var onboarding = OnboardingStore()
    @State private var whatsNewEntry: WhatsNewEntry?
    @State private var showsAddressFromOnboarding = false
    @State private var showsScannerFromOnboarding = false
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            if session.isForgotten {
                ForgottenView()
            } else if session.hasShownPicture {
                SessionView(session: session, onboarding: onboarding)
                    .transition(.opacity)
            } else {
                DevicesHome(session: session, onboarding: onboarding)
                    .transition(.opacity)
            }
        }
        // The first presented drawable must be fully visible. Keep the
        // transition back to the library when the session closes.
        .animation(session.hasShownPicture ? nil : OynaMotion.pick(OynaMotion.glide, reduceMotion: reduceMotion),
                   value: session.hasShownPicture)
        .sheet(isPresented: $onboarding.isPresentingOnboarding) {
            OnboardingView(session: session, store: onboarding,
                           onOpenByAddress: { showsAddressFromOnboarding = true },
                           onScan: { showsScannerFromOnboarding = true })
        }
        .sheet(isPresented: $showsAddressFromOnboarding) {
            AddressSheet(session: session)
        }
        .fullScreenCover(isPresented: $showsScannerFromOnboarding) {
            ScanSheet { url in session.handleOpenUrl(url, scanned: true) }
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
        .modifier(ScreenShareAlerts())
        .alert("Add \(pairingLinkAddress)?", isPresented: Binding(get: { session.pairingLink != nil },
                                                                 set: { if !$0 { session.pairingLink = nil } }),
               presenting: session.pairingLink) { link in
            Button("Add") { session.handleOpenUrl(link, scanned: true) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in
            Text("Add it only if you just scanned this code yourself.")
        }
        .task {
            PhoneDrop.center.openScreen = { session.openShown(host: $0, port: $1, name: $2.name) }
            if onboarding.shouldPresentOnLaunch {
                onboarding.isPresentingOnboarding = true
            } else if let pending = onboarding.pendingWhatsNew {
                whatsNewEntry = pending
            }
            session.autoConnect()
        }
        .onChange(of: session.isForgotten) { PhoneDrop.center.stop() }
        .onChange(of: session.deviceRefreshToken) { PhoneDrop.center.refresh() }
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
        .onChange(of: session.isConnecting || session.isConnected || share.isOn) {
            PhoneDrop.clipboard.update()
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.protectedDataWillBecomeUnavailableNotification)) { _ in
            PhoneDrop.clipboard.update(unlocked: false)
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.protectedDataDidBecomeAvailableNotification)) { _ in
            PhoneDrop.clipboard.update()
        }
        .onChange(of: scenePhase, initial: true) { old, _ in
            PhoneDrop.clipboard.scene(scenePhase, session: session)
            guard old != scenePhase else { return }
            switch scenePhase {
            case .background:
                session.suspend()
                PhoneDrop.center.stop()
            case .active:
                session.resume()
                if !session.isForgotten { PhoneDrop.start() }
            default: session.releaseInput()
            }
        }
        .onOpenURL { url in
            if url.isFileURL { PhoneDrop.take(url) } else { session.handleOpenUrl(url) }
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
    /// The only thing an outside link says about its device. The core checked
    /// that it parses before it got here.
    fileprivate var pairingLinkAddress: String {
        session.pairingLink.flatMap { try? parseScanPayload(url: $0.absoluteString).addresses.first } ?? ""
    }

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
