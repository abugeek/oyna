import SwiftUI
import OynaRender

// Compile/link-only synthetic probe. Not a remote viewer or a distributable app.
@main struct StoreBuildProbe: App {
    let sample = FrameRateRange(fps: 60, displayMaximum: 120)
    var body: some Scene {
        WindowGroup {
            Text("Local rendering build probe: \(Int(sample.preferred)) Hz")
        }
    }
}
