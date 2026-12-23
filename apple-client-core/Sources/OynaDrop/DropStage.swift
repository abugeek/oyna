import MetalKit
import OynaStreamCore
#if os(iOS)
import UIKit
#else
import AppKit
#endif

/// The compiled shader. It takes a moment to make, so it is made before the
/// first Drop.
final class DropShader: @unchecked Sendable { // Metal devices and pipelines are thread safe.
    static let shared = Task.detached(priority: .utility) { DropShader() }

    let device: MTLDevice
    let queue: MTLCommandQueue
    let pipeline: MTLRenderPipelineState

    init?() {
        guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue(),
              let library = try? device.makeLibrary(source: dropMetalShader(), options: nil) else { return nil }
        let description = MTLRenderPipelineDescriptor()
        description.vertexFunction = library.makeFunction(name: "drop_vertex")
        description.fragmentFunction = library.makeFunction(name: "drop_fragment")
        description.colorAttachments[0].pixelFormat = .bgra8Unorm
        guard let pipeline = try? device.makeRenderPipelineState(descriptor: description) else { return nil }
        self.device = device
        self.queue = queue
        self.pipeline = pipeline
    }

    func texture(_ image: CGImage) -> MTLTexture? {
        let options: [MTKTextureLoader.Option: Any] = [
            // Light is added to the numbers the screen gets, as in the prototype.
            .SRGB: false,
            .generateMipmaps: image.width > DropPicture.gridSide,
            .allocateMipmaps: image.width > DropPicture.gridSide,
        ]
        // The loader mixes up the colours of some orders and ignores wide colour
        // spaces, so it only gets one kind.
        guard let plain = DropPicture.draw(image, image.width, image.height)?.makeImage() else { return nil }
        return try? MTKTextureLoader(device: device).newTexture(cgImage: plain, options: options)
    }

    /// One pixel of nothing: where there is no picture, or not yet.
    func clear() -> MTLTexture? {
        let description = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 1, height: 1, mipmapped: false)
        let texture = device.makeTexture(descriptor: description)
        texture?.replace(region: MTLRegionMake2D(0, 0, 1, 1), mipmapLevel: 0, withBytes: [UInt8](repeating: 0, count: 4), bytesPerRow: 4)
        return texture
    }

    func draw(_ uniforms: [Float], backdrop: MTLTexture?, photo: MTLTexture?, with encoder: MTLRenderCommandEncoder) {
        encoder.setRenderPipelineState(pipeline)
        encoder.setFragmentBytes(uniforms, length: uniforms.count * MemoryLayout<Float>.stride, index: 0)
        encoder.setFragmentTexture(backdrop, index: 0)
        encoder.setFragmentTexture(photo, index: 1)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        encoder.endEncoding()
    }
}

/// Draws one device's half of the moment and passes the finger on.
@MainActor
final class DropStage: MTKView, MTKViewDelegate {
    let scene: DropScene
    var onFrame: ((DropFrame) -> Void)?
    private let shader: DropShader
    private var backdrop: MTLTexture?
    private var picture: MTLTexture?
    private var before: CFTimeInterval?

    init(scene: DropScene, shader: DropShader) {
        self.scene = scene
        self.shader = shader
        super.init(frame: .zero, device: shader.device)
        backdrop = shader.clear()
        picture = backdrop
        colorPixelFormat = .bgra8Unorm
        clearColor = MTLClearColorMake(0, 0, 0, 0)
        preferredFramesPerSecond = 120
        delegate = self
        #if os(iOS)
        isOpaque = false
        isMultipleTouchEnabled = false
        isAccessibilityElement = false
        #else
        layer?.isOpaque = false
        setAccessibilityElement(false)
        #endif
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("not from a nib") }

    func show(photo image: CGImage) {
        guard let texture = shader.texture(image) else { return }
        picture = texture
        // Sixteen colours say nothing about the shape.
        if image.width > DropPicture.gridSide {
            scene.setAspect(aspect: Float(image.width) / Float(image.height))
        }
    }

    func show(backdrop image: CGImage) {
        backdrop = shader.texture(image) ?? backdrop
    }

    /// Something changed, so a still picture has to move again.
    func wake() {
        if isPaused {
            before = nil
            isPaused = false
        }
    }

    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        resize()
    }

    private func resize() {
        guard bounds.width > 0, bounds.height > 0 else { return }
        scene.resize(width: Float(bounds.width), height: Float(bounds.height), unit: Float(pointsPerUnit))
        wake()
    }

    func draw(in view: MTKView) {
        let now = CACurrentMediaTime()
        let frame = scene.frame(dt: Float(now - (before ?? now - 1 / 120)))
        before = now
        if let pass = currentRenderPassDescriptor, let drawable = currentDrawable,
           let commands = shader.queue.makeCommandBuffer(),
           let encoder = commands.makeRenderCommandEncoder(descriptor: pass) {
            shader.draw(frame.uniforms, backdrop: backdrop, photo: picture, with: encoder)
            commands.present(drawable)
            commands.commit()
        }
        onFrame?(frame)
        if frame.still { isPaused = true }
    }

    #if os(iOS)
    override func didMoveToWindow() {
        super.didMoveToWindow()
        resize()
    }

    /// Apple gives no size in millimetres. Every iPhone with Oyna's iOS has
    /// about 153 points an inch, and every iPad about 132.
    var pointsPerUnit: CGFloat {
        CGFloat(dropUnitMm()) / 25.4 * (traitCollection.userInterfaceIdiom == .pad ? 132 : 153)
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch = touches.first else { return }
        let at = touch.location(in: self)
        if scene.touchDown(x: Float(at.x), y: Float(at.y), time: seconds(touch.timestamp)) { wake() }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch = touches.first else { return }
        let at = touch.location(in: self)
        scene.touchMove(x: Float(at.x), y: Float(at.y), time: seconds(touch.timestamp))
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch = touches.first else { return }
        scene.touchUp(time: seconds(touch.timestamp), cancelled: false)
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let touch = touches.first else { return }
        scene.touchUp(time: seconds(touch.timestamp), cancelled: true)
    }
    #else
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        resize()
    }

    var pointsPerUnit: CGFloat {
        guard let screen = window?.screen,
              let number = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? CGDirectDisplayID
        else { return 340 }
        let millimetres = CGDisplayScreenSize(number).width
        // A television or projector says nothing, or nothing true.
        guard millimetres > 100 else { return 340 }
        return (screen.frame.width / millimetres * CGFloat(dropUnitMm())).clamped(to: 240...520)
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    private func place(_ event: NSEvent) -> (x: Float, y: Float) {
        let at = convert(event.locationInWindow, from: nil)
        return (Float(at.x), Float(bounds.height - at.y))
    }

    override func mouseDown(with event: NSEvent) {
        let at = place(event)
        if scene.touchDown(x: at.x, y: at.y, time: seconds(event.timestamp)) { wake() }
    }

    override func mouseDragged(with event: NSEvent) {
        let at = place(event)
        scene.touchMove(x: at.x, y: at.y, time: seconds(event.timestamp))
    }

    override func mouseUp(with event: NSEvent) {
        scene.touchUp(time: seconds(event.timestamp), cancelled: false)
    }
    #endif

    /// A clock that starts with the stage: a phone's own would be too long for
    /// the scene's 32-bit numbers after a few days.
    private let began = ProcessInfo.processInfo.systemUptime
    private func seconds(_ timestamp: TimeInterval) -> Float { Float(timestamp - began) }
}

#if os(macOS)
private extension CGFloat {
    func clamped(to range: ClosedRange<CGFloat>) -> CGFloat {
        Swift.min(Swift.max(self, range.lowerBound), range.upperBound)
    }
}
#endif
