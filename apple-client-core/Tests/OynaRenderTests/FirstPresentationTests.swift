#if os(macOS)
import AppKit
import OynaStreamCore
import QuartzCore
import XCTest
import os
@testable import OynaRender

/// Opt-in because a Metal drawable must reach a real, visible window.
final class FirstPresentationTests: XCTestCase {
    @MainActor
    func testFirstPresentation() async throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["OYNA_METAL_STARTUP"] == "1")
        let app = NSApplication.shared
        let previous = app.activationPolicy()
        app.setActivationPolicy(.accessory)
        defer { app.setActivationPolicy(previous) }
        let panel = NSPanel(contentRect: NSRect(x: 20, y: 30, width: 320, height: 240),
                            styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.ignoresMouseEvents = true
        panel.isReleasedWhenClosed = false
        panel.level = .floating
        panel.orderFrontRegardless()
        defer { panel.close() }
        let view = try XCTUnwrap(panel.contentView)
        view.wantsLayer = true
        MetalPresenter.prepareDefaultPipeline()
        for (name, ext, codec) in [("red", "h264", VideoCodec.h264), ("green", "hevc", .hevc)] {
            let url = try XCTUnwrap(Bundle.module.url(forResource: name, withExtension: ext, subdirectory: "Fixtures"))
            let units = AccessUnits.split(try Data(contentsOf: url), codec: codec)
            let first = try XCTUnwrap(units.first)
            XCTAssertTrue(first.isKeyframe)
            let layer = CAMetalLayer()
            layer.frame = view.bounds
            view.layer?.addSublayer(layer)
            defer { layer.removeFromSuperlayer() }
            let surface = try MetalPresenter()
            surface.attach(layer)
            layer.drawableSize = view.bounds.size
            CATransaction.flush()
            try await Task.sleep(for: .milliseconds(50))
            for _ in 0..<20 {
                // No network here. Include renderer setup and hardware decode.
                let trace = FirstFrameTrace(fromCard: false)
                trace.mark(.open)
                let renderer = try OynaRenderer()
                renderer.attach(to: layer)
                renderer.configure(codec: codec, width: 320, height: 240)
                trace.mark(.stream)
                trace.mark(.video)
                let retry = OSAllocatedUnfairLock(initialState: false)
                let result = OSAllocatedUnfairLock<String?>(initialState: nil)
                let report: @Sendable (String) -> Void = { line in result.withLock { $0 = line } }
                let skipped: @Sendable () -> Void = { retry.withLock { $0 = true } }
                renderer.push(first, startup: trace, onFirstSkipped: skipped, report: report)
                CATransaction.flush()
                let deadline = CACurrentMediaTime() + 2
                while result.withLock({ $0 == nil }) && CACurrentMediaTime() < deadline {
                    try await Task.sleep(for: .milliseconds(5))
                    let needsRetry = retry.withLock { requested in
                        defer { requested = false }
                        return requested
                    }
                    if needsRetry {
                        try await Task.sleep(for: .milliseconds(16))
                        renderer.redrawFirstPicture(trace, onFirstSkipped: skipped, report: report)
                    }
                }
                let line = try XCTUnwrap(result.withLock { $0 })
                print(line.replacingOccurrences(of: "origin=connect", with: "origin=fixture_\(ext)"))
                XCTAssertEqual(renderer.counters.frames, 1)
                withExtendedLifetime(renderer) {}
            }
        }
    }
}
#endif
