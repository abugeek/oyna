import QuartzCore
import UIKit

/// Hosts the presenter's `CAMetalLayer`.
///
/// A sublayer of a plain view, not the view's own backing layer: the presenter
/// creates and configures the layer, so it cannot also be the one UIKit makes.
final class VideoLayerView: UIView {
    private let metalLayer: CAMetalLayer

    init(metalLayer: CAMetalLayer) {
        self.metalLayer = metalLayer
        super.init(frame: .zero)
        backgroundColor = .black
        isUserInteractionEnabled = false
        layer.addSublayer(metalLayer)
    }

    required init?(coder: NSCoder) { fatalError("Use init(metalLayer:).") }

    override func layoutSubviews() {
        super.layoutSubviews()
        // Implicit animations would make the picture lag a rotation.
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        metalLayer.frame = bounds
        CATransaction.commit()
    }
}
