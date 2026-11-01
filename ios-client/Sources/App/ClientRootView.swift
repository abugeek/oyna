import SwiftUI
import UIKit

struct ClientRootView: View {
    @State private var session = ClientSession()
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        ClientView(session: session)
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
    }
}
