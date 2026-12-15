import OynaStreamCore
import SwiftUI
import UIKit

@main
struct OynaApp: App {
    init() {
        Self.useOnestForTitles()
    }

    var body: some Scene {
        WindowGroup {
            ClientRootView()
                .tint(Color.oynaAccent)
        }
    }

    /// Page titles in Onest, scaled with Dynamic Type. Only the title font
    /// changes; the bar keeps its system background and glass.
    private static func useOnestForTitles() {
        guard OynaFont.isAvailable,
              let large = UIFont(name: OynaFont.semiBoldName, size: 34),
              let inline = UIFont(name: OynaFont.semiBoldName, size: 17)
        else { return }
        let bar = UINavigationBar.appearance()
        bar.largeTitleTextAttributes = [.font: UIFontMetrics(forTextStyle: .largeTitle).scaledFont(for: large)]
        bar.titleTextAttributes = [.font: UIFontMetrics(forTextStyle: .headline).scaledFont(for: inline)]
    }
}
