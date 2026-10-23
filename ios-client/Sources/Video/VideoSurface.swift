import AVFoundation
import SwiftUI

/// SwiftUI has no sample-buffer layer host; keep this bridge limited to layout.
struct VideoSurface: UIViewRepresentable {
    let presenter: VideoPresenter

    func makeUIView(context: Context) -> VideoLayerView {
        VideoLayerView(displayLayer: presenter.layer)
    }

    func updateUIView(_ uiView: VideoLayerView, context: Context) {}
}
