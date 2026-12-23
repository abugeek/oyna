#if os(macOS)
import AppKit
import Metal
@testable import OynaDrop
import OynaStreamCore
import SwiftUI
import XCTest

/// The hand on the photo, through the same window, words and buttons as in the app.
@MainActor
final class DropGestureTests: XCTestCase {
    private let size = CGSize(width: 1512, height: 945)

    private func sent(by hand: @MainActor (_ from: NSPoint, _ mouse: @escaping @MainActor (NSEvent.EventType, NSPoint, TimeInterval) -> Void) async throws -> Void) async throws -> Bool {
        try XCTSkipIf(MTLCreateSystemDefaultDevice() == nil, "needs a graphics chip")
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let device = try CoreDevice(dataDir: folder, deviceName: "Test", forceFileKeyStore: true)
        let center = DropCenter(core: device.core, folder: folder, platformWord: "Mac") { _ in "" }
        let moment = DropMoment(side: .sender, peer: "iPhone", calm: false)
        moment.title = "Push"
        var cues: [DropCue] = []
        moment.onCue = { cues.append($0) }
        let window = NSWindow(contentRect: CGRect(origin: .zero, size: size), styleMask: .borderless, backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: DropMomentView(moment: moment, center: center))
        window.orderFrontRegardless()
        defer { moment.end(); window.close() }
        for _ in 0..<60 where moment.stage?.window == nil { try await Task.sleep(nanoseconds: 50_000_000) }
        let stage = try XCTUnwrap(moment.stage)
        moment.change { $0.setNear(near: true) }
        for _ in 0..<60 where moment.phase != .together { try await Task.sleep(nanoseconds: 50_000_000) }
        XCTAssertEqual(moment.phase, .together)
        try await Task.sleep(nanoseconds: 700_000_000)

        // The middle of the photo, from the same numbers the shader gets.
        let card = stage.scene.frame(dt: 0).uniforms
        let from = NSPoint(x: Double(card[12]), y: size.height - Double(card[13]))
        let hit = window.contentView?.hitTest(from)
        XCTAssertTrue(hit === stage, "the photo is under \(String(describing: hit))")
        try await hand(from) { type, at, time in
            guard let event = NSEvent.mouseEvent(with: type, location: at, modifierFlags: [], timestamp: time, windowNumber: window.windowNumber,
                                                 context: nil, eventNumber: 0, clickCount: 1, pressure: 1) else { return }
            window.sendEvent(event)
        }
        try await Task.sleep(nanoseconds: 100_000_000)
        return cues.contains(.send)
    }

    private func drag(up distance: Double, over seconds: Double, restingFor rest: Double = 0) async throws -> Bool {
        try await sent { from, mouse in
            let began = ProcessInfo.processInfo.systemUptime
            mouse(.leftMouseDown, from, began)
            let steps = max(3, Int(seconds * 60))
            for step in 1...steps {
                try await Task.sleep(nanoseconds: 16_000_000)
                let part = Double(step) / Double(steps)
                mouse(.leftMouseDragged, NSPoint(x: from.x, y: from.y + distance * part), began + seconds * part)
            }
            mouse(.leftMouseUp, NSPoint(x: from.x, y: from.y + distance), began + seconds + rest)
        }
    }

    func testAFlickSends() async throws {
        let sends = try await drag(up: 110, over: 0.12)
        XCTAssertTrue(sends)
    }

    func testASlowPushIntoTheRingSends() async throws {
        let sends = try await drag(up: 170, over: 0.8, restingFor: 0.3)
        XCTAssertTrue(sends)
    }

    func testATouchThatGoesNowhereDoesNot() async throws {
        let sends = try await drag(up: 15, over: 0.3, restingFor: 0.3)
        XCTAssertFalse(sends)
    }
}
#endif
