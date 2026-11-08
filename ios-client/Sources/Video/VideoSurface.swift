import QuartzCore
import SwiftUI

/// SwiftUI has no Metal-layer host; keep this bridge limited to layout.
struct VideoSurface: UIViewRepresentable {
    let presenter: VideoPresenter

    func makeUIView(context: Context) -> VideoLayerView {
        VideoLayerView(metalLayer: presenter.layer)
    }

    func updateUIView(_ uiView: VideoLayerView, context: Context) {}
}
