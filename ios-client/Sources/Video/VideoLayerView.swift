import AVFoundation
import QuartzCore
import UIKit

/// Hosts the presenter's `CAMetalLayer`.
///
/// A sublayer of a plain view, not the view's own backing layer: the presenter
/// creates and configures the layer, so it cannot also be the one UIKit makes.
final class VideoLayerView: UIView {
    private let metalLayer: CAMetalLayer
    private var videoSize: CGSize = .zero
    var onReady: (() -> Void)?

    var readyForVideo: Bool {
        window != nil && metalLayer.superlayer === layer && !bounds.isEmpty &&
            !metalLayer.bounds.isEmpty
    }

    init(metalLayer: CAMetalLayer) {
        self.metalLayer = metalLayer
        super.init(frame: .zero)
        backgroundColor = .black
        isUserInteractionEnabled = false
        layer.addSublayer(metalLayer)
    }

    required init?(coder: NSCoder) { fatalError("Use init(metalLayer:).") }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { setNeedsLayout() }
    }

    func setVideoSize(_ size: CGSize) {
        guard size != videoSize else { return }
        videoSize = size
        setNeedsLayout()
        layoutIfNeeded()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        // SwiftUI can attach the same layer to a replacement view before
        // finishing layout of the old one.
        guard metalLayer.superlayer === layer else { return }
        let targetFrame: CGRect
        if videoSize.width > 0, videoSize.height > 0, bounds.width > 0, bounds.height > 0 {
            targetFrame = AVMakeRect(aspectRatio: videoSize, insideRect: bounds)
        } else {
            targetFrame = bounds
        }
        let scale = window?.screen.scale ?? traitCollection.displayScale
        let effectiveScale = scale > 0 ? scale : 1
        // Implicit animations would make the picture lag a rotation.
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        metalLayer.contentsScale = effectiveScale
        metalLayer.frame = targetFrame
        metalLayer.drawableSize = CGSize(
            width: max(1, (targetFrame.width * effectiveScale).rounded()),
            height: max(1, (targetFrame.height * effectiveScale).rounded())
        )
        CATransaction.commit()
        if readyForVideo { onReady?() }
    }
}
