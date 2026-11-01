import SwiftUI

@main
struct OynaApp: App {

    var body: some Scene {
        WindowGroup {
            ClientRootView()
                .tint(Color.oynaAccent)
        }
    }
}
