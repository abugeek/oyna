import QuartzCore
import SwiftUI

/// SwiftUI has no Metal-layer host; keep this bridge limited to layout.
struct VideoSurface: UIViewRepresentable {
    let presenter: VideoPresenter

    func makeUIView(context: Context) -> VideoLayerView {
        let view = VideoLayerView(metalLayer: presenter.layer)
        presenter.attach(view)
        return view
    }

    func updateUIView(_ uiView: VideoLayerView, context: Context) {}
}
