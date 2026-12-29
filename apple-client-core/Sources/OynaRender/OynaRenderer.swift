import CoreVideo
import Foundation
import Metal
import OynaStreamCore
import QuartzCore
import os

/// Decode and present, wired together.
///
/// The viewer hands this one access unit at a time and gets a picture on screen;
/// everything between — parameter-set parsing, the decompression session, the
/// texture cache, the YUV pass — stays inside. `counters` is what the telemetry
/// overlay and the verification records read.
public final class OynaRenderer {
    public let snapshot = PictureSnapshot()
    public let presenter: MetalPresenter

    private var firstPictureRedraws = 0
    private var decoder: VideoDecoder?
    private var layer: CAMetalLayer?
    private var window = RenderWindow()
    private let lock = NSLock()
    private var state = RenderCounters()
    private let displayMS = OSAllocatedUnfairLock(initialState: 0.0)

    /// A picture that couldn't be decoded. The ones after it build on it, so
    /// nothing more shows until the sender starts a new key picture.
    public var onUndecodable: ((Error) -> Void)?

    public init(device: MTLDevice? = nil) throws {
        presenter = try MetalPresenter(device: device)
    }

    /// Sets the codec and the size the layer should draw at.
    ///
    /// The decoder learns the real geometry from the parameter sets; `width` and
    /// `height` only size the drawable until the first picture, which it then
    /// follows.
    public func configure(codec: VideoCodec, width: Int, height: Int) {
        if decoder?.codec != codec {
            decoder = VideoDecoder(codec: codec)
        }
        if let layer { resize(layer, to: CGSize(width: width, height: height)) }
    }

    /// The decoder queue has no display run loop to commit an implicit
    /// transaction. Publish the new size before requesting its first drawable.
    private func resize(_ layer: CAMetalLayer, to size: CGSize) {
        guard layer.drawableSize != size else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.drawableSize = size
        CATransaction.commit()
        if !Thread.isMainThread { CATransaction.flush() }
    }

    public func attach(to layer: CAMetalLayer) {
        presenter.attach(layer)
        self.layer = layer
    }

    /// Decodes one access unit and shows it on the attached layer.
    ///
    /// Presentation happens on arrival and the latest frame wins: there is no
    /// queue, so a frame that arrives while the previous one is still being
    /// composited replaces it rather than waiting.
    public func push(_ unit: VideoAccessUnit, startup: FirstFrameTrace? = nil,
                     onFirstSkipped: (@Sendable () -> Void)? = nil,
                     report: (@Sendable (String) -> Void)? = nil) {
        guard let decoder else { return }
        let start = DispatchTime.now().uptimeNanoseconds
        let picture: CVPixelBuffer
        do {
            picture = try decoder.decode(unit)
        } catch {
            noteDropped()
            onUndecodable?(error)
            return
        }
        let decoded = DispatchTime.now().uptimeNanoseconds

        startup?.mark(.decoded)
        var presented = decoded
        if let layer {
            // A turned phone changes shape mid-stream, and the pass fills the
            // whole drawable: one of the old shape would squash the picture.
            let size = CGSize(width: CVPixelBufferGetWidth(picture), height: CVPixelBufferGetHeight(picture))
            resize(layer, to: size)
            let submitted = draw(picture, on: layer, matrix: decoder.colourMatrix,
                                 startup: startup, onFirstSkipped: onFirstSkipped, report: report)
            if submitted {
                snapshot.update(picture)
                presented = DispatchTime.now().uptimeNanoseconds
            } else {
                noteDropped()
                if startup?.pending == true, let onFirstSkipped {
                    snapshot.update(picture)
                    onFirstSkipped()
                }
            }
        }
        record(unit, decode: milliseconds(decoded - start), present: milliseconds(presented - decoded))
    }

    /// Decodes one access unit and draws it into `texture` instead of the layer.
    ///
    /// Exists for the tests, which cannot rely on `CAMetalLayer.nextDrawable()`
    /// headless, and for any future offscreen consumer.
    @discardableResult
    public func render(_ unit: VideoAccessUnit, to texture: MTLTexture) -> Bool {
        guard let decoder else { return false }
        let start = DispatchTime.now().uptimeNanoseconds
        let picture: CVPixelBuffer
        do {
            picture = try decoder.decode(unit)
        } catch {
            noteDropped()
            return false
        }
        let decoded = DispatchTime.now().uptimeNanoseconds
        guard let buffer = presenter.render(
            pixelBuffer: picture,
            to: texture,
            matrix: decoder.colourMatrix
        ) else {
            noteDropped()
            return false
        }
        buffer.waitUntilCompleted()
        let presented = DispatchTime.now().uptimeNanoseconds
        record(unit, decode: milliseconds(decoded - start), present: milliseconds(presented - decoded))
        return true
    }

    public var counters: RenderCounters {
        lock.lock()
        defer { lock.unlock() }
        var snapshot = state
        snapshot.displayMilliseconds = displayMS.withLock { $0 }
        snapshot.decodeP95Milliseconds = window.decodeP95
        snapshot.presentP95Milliseconds = window.presentP95
        return snapshot
    }

    private func record(_ unit: VideoAccessUnit, decode: Double, present: Double) {
        lock.lock()
        defer { lock.unlock() }
        state.frames += 1
        if unit.isKeyframe {
            state.keyframes += 1
        }
        state.decodeMilliseconds = decode
        state.presentMilliseconds = present
        window.record(decodeMilliseconds: decode, presentMilliseconds: present)
    }

    private func noteDropped() {
        lock.lock()
        defer { lock.unlock() }
        state.dropped += 1
    }

    /// A newly attached layer can discard the only frame of a still screen.
    /// Retry at most three times, on the same queue as push. Never replay a
    /// frame once a newer picture has been decoded.
    public func redrawFirstPicture(_ startup: FirstFrameTrace,
                                   onFirstSkipped: @escaping @Sendable () -> Void,
                                   report: @escaping @Sendable (String) -> Void) {
        guard startup.pending, firstPictureRedraws < 3, counters.frames == 1,
              let picture = snapshot.current, let layer, let decoder else { return }
        firstPictureRedraws += 1
        let retry = firstPictureRedraws < 3 ? onFirstSkipped : nil
        if !draw(picture, on: layer, matrix: decoder.colourMatrix, startup: startup,
                 onFirstSkipped: retry, report: report) {
            retry?()
        }
    }

    private func draw(_ picture: CVPixelBuffer, on layer: CAMetalLayer, matrix: ColourMatrix,
                      startup: FirstFrameTrace?, onFirstSkipped: (@Sendable () -> Void)?,
                      report: (@Sendable (String) -> Void)?) -> Bool {
        let submitted = CACurrentMediaTime()
        return presenter.present(pixelBuffer: picture, on: layer, matrix: matrix) { [displayMS] displayed in
            guard displayed > 0 else {
                if startup?.pending == true { onFirstSkipped?() }
                return
            }
            displayMS.withLock { $0 = max(0, (displayed - submitted) * 1000) }
            if let line = startup?.finish(.metal, at: displayed) { report?(line) }
        }
    }

    private func milliseconds(_ nanoseconds: UInt64) -> Double {
        Double(nanoseconds) / 1_000_000
    }
}
