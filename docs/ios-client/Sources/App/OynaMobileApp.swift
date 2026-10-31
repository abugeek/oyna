import SwiftUI

@main
struct OynaMobileApp: App {

    var body: some Scene {
        WindowGroup {
            ClientRootView()
                .tint(Color.oynaAccent)
        }
    }
}
