import CoreVideo
import Metal
import QuartzCore
import simd

public enum MetalPresenterError: Error, Equatable {
    case noDevice
    case noFunction(String)
    case pipeline(String)
    case textureCache(Int32)
}

/// Draws a decoded bi-planar frame onto a Metal texture in one pass.
///
/// Two `CVMetalTexture`s wrap the decoder's own planes — no upload, no copy —
/// and a full-screen triangle samples them through the YUV→RGB matrix. The
/// target is either a `CAMetalLayer` drawable or, for tests and offscreen use,
/// any texture the caller supplies.
public final class MetalPresenter {
    public let device: MTLDevice

    private let queue: MTLCommandQueue
    private let pipeline: MTLRenderPipelineState
    private var cache: CVMetalTextureCache?

    // Only immutable GPU state is shared. Queues and texture caches belong
    // to a single viewer. A custom GPU always gets its own compatible pipeline.
    private static let defaultPipeline: MTLRenderPipelineState? = {
        guard let device = MTLCreateSystemDefaultDevice() else { return nil }
        return try? buildPipeline(device)
    }()

    public static func prepareDefaultPipeline() {
        _ = defaultPipeline
    }

    private static func buildPipeline(_ device: MTLDevice) throws -> MTLRenderPipelineState {
        let library: MTLLibrary
        do {
            library = try device.makeLibrary(source: YUVShaders.source, options: nil)
        } catch {
            throw MetalPresenterError.pipeline("\(error)")
        }
        guard let vertex = library.makeFunction(name: "yuv_vertex") else {
            throw MetalPresenterError.noFunction("yuv_vertex")
        }
        guard let fragment = library.makeFunction(name: "yuv_fragment") else {
            throw MetalPresenterError.noFunction("yuv_fragment")
        }

        let descriptor = MTLRenderPipelineDescriptor()
        descriptor.label = "oyna.yuv"
        descriptor.vertexFunction = vertex
        descriptor.fragmentFunction = fragment
        descriptor.colorAttachments[0].pixelFormat = .bgra8Unorm
        do {
            return try device.makeRenderPipelineState(descriptor: descriptor)
        } catch {
            throw MetalPresenterError.pipeline("\(error)")
        }
    }

    public init(device: MTLDevice? = nil) throws {
        guard let device = device ?? MTLCreateSystemDefaultDevice() else {
            throw MetalPresenterError.noDevice
        }
        guard let queue = device.makeCommandQueue() else {
            throw MetalPresenterError.noDevice
        }
        let state: MTLRenderPipelineState
        if let cached = Self.defaultPipeline, cached.device === device {
            state = cached
        } else {
            state = try Self.buildPipeline(device)
        }

        var created: CVMetalTextureCache?
        let status = CVMetalTextureCacheCreate(
            kCFAllocatorDefault,
            nil,
            device,
            nil,
            &created
        )
        guard status == kCVReturnSuccess, let created else {
            throw MetalPresenterError.textureCache(status)
        }

        self.device = device
        self.queue = queue
        self.pipeline = state
        self.cache = created
    }

    /// Configures a layer to be drawn into.
    ///
    /// `maximumDrawableCount = 2` is the smallest pool that lets one frame be on
    /// screen while the next is drawn; on the Mac a third only adds latency. An
    /// iPhone's compositor holds one a refresh longer, so two draw only every
    /// other refresh: 30 fps of a 60 fps stream, against 50-55 with three
    /// (iPhone 15 Pro Max while mirrored, 2026-12-22). Sync is off
    /// because presentation happens on arrival and the latest frame wins — the
    /// display link is for telemetry, not for pacing.
    public func attach(_ layer: CAMetalLayer) {
        layer.device = device
        layer.pixelFormat = .bgra8Unorm
        layer.framebufferOnly = true
        #if os(iOS)
        layer.maximumDrawableCount = 3
        #else
        layer.maximumDrawableCount = 2
        #endif
        #if os(macOS)
        // macOS only. On iOS the display link owns the cadence and the layer
        // follows the screen.
        layer.displaySyncEnabled = false
        #endif
        layer.allowsNextDrawableTimeout = false
        layer.isOpaque = true
    }

    /// Draws `pixelBuffer` into the layer's next drawable and presents it.
    ///
    /// Returns false when no drawable was available, which is the normal way to
    /// drop a frame: the previous one has not been shown yet. `onPresented`
    /// receives the compositor's display time, the only honest measure of when
    /// the frame reached the screen.
    @discardableResult
    public func present(
        pixelBuffer: CVPixelBuffer,
        on layer: CAMetalLayer,
        matrix: ColourMatrix,
        onPresented: (@Sendable (CFTimeInterval) -> Void)? = nil
    ) -> Bool {
        guard let drawable = layer.nextDrawable() else { return false }
        #if !targetEnvironment(simulator)
        if let onPresented {
            drawable.addPresentedHandler { presented in
                onPresented(presented.presentedTime)
            }
        }
        #endif
        return render(
            pixelBuffer: pixelBuffer,
            to: drawable.texture,
            presenting: drawable,
            matrix: matrix
        ) != nil
    }

    /// Draws `pixelBuffer` into `target`.
    ///
    /// The command buffer is committed but not waited on; the caller decides
    /// whether to block. `retainedReferences` is on by default, so the command
    /// buffer keeps the two plane textures — and through them the IOSurface —
    /// alive until the GPU is done.
    @discardableResult
    public func render(
        pixelBuffer: CVPixelBuffer,
        to target: MTLTexture,
        presenting drawable: CAMetalDrawable? = nil,
        matrix: ColourMatrix = .bt709
    ) -> MTLCommandBuffer? {
        guard let luma = texture(from: pixelBuffer, plane: 0, format: .r8Unorm),
              let chroma = texture(from: pixelBuffer, plane: 1, format: .rg8Unorm),
              let buffer = queue.makeCommandBuffer()
        else {
            return nil
        }

        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].loadAction = .dontCare
        pass.colorAttachments[0].storeAction = .store
        guard let encoder = buffer.makeRenderCommandEncoder(descriptor: pass) else {
            return nil
        }
        encoder.label = "oyna.yuv"
        encoder.setRenderPipelineState(pipeline)
        encoder.setFragmentTexture(luma, index: 0)
        encoder.setFragmentTexture(chroma, index: 1)
        var coefficients = simd_float3x3(rows: matrix.rows)
        encoder.setFragmentBytes(
            &coefficients,
            length: MemoryLayout<simd_float3x3>.stride,
            index: 0
        )
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        encoder.endEncoding()

        if let drawable {
            buffer.present(drawable)
        }
        buffer.commit()
        return buffer
    }

    private func texture(
        from buffer: CVPixelBuffer,
        plane: Int,
        format: MTLPixelFormat
    ) -> MTLTexture? {
        guard let cache else { return nil }
        let width = CVPixelBufferGetWidthOfPlane(buffer, plane)
        let height = CVPixelBufferGetHeightOfPlane(buffer, plane)
        var wrapped: CVMetalTexture?
        let status = CVMetalTextureCacheCreateTextureFromImage(
            kCFAllocatorDefault,
            cache,
            buffer,
            nil,
            format,
            width,
            height,
            plane,
            &wrapped
        )
        guard status == kCVReturnSuccess, let wrapped else { return nil }
        return CVMetalTextureGetTexture(wrapped)
    }
}
