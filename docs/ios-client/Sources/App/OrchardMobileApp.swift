import SwiftUI

@main
struct OrchardMobileApp: App {

    var body: some Scene {
        WindowGroup {
            ClientRootView()
                .tint(Color.orchardAccent)
        }
    }
}
