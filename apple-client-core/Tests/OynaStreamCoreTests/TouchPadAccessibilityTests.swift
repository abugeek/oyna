import XCTest

@testable import OynaStreamCore

/// The on-screen gamepad as a screen reader sees it, which is the plan's check
/// for 06-M6.
///
/// The overlay draws everything itself, so VoiceOver would otherwise find one
/// anonymous view. These tests hold the tree to the same rules the finger
/// follows: the same rectangles, the smallest control wins, and a hidden
/// control is not announced.
final class TouchPadAccessibilityTests: XCTestCase {
    private func placement(
        _ x: Float,
        _ y: Float,
        _ width: Float,
        _ height: Float,
        visible: Bool = true,
        scalePercent: UInt16 = 100
    ) -> TouchPlacementFfi {
        TouchPlacementFfi(
            x: x,
            y: y,
            width: width,
            height: height,
            scalePercent: scalePercent,
            opacityPercent: 45,
            visible: visible
        )
    }

    private func entry(
        _ control: TouchControlFfi,
        _ x: Float,
        _ y: Float,
        _ w: Float,
        _ h: Float,
        visible: Bool = true,
        scalePercent: UInt16 = 100
    ) -> TouchEntryFfi {
        TouchEntryFfi(
            control: control,
            placement: placement(x, y, w, h, visible: visible, scalePercent: scalePercent)
        )
    }

    /// A 1000×1000 viewport with the controls at known places.
    private func entries() -> [TouchEntryFfi] {
        [
            entry(.leftStick, 0.15, 0.75, 0.2, 0.2),
            entry(.rightStick, 0.85, 0.75, 0.2, 0.2),
            entry(.lookArea, 0.75, 0.5, 0.5, 1.0),
            entry(.dpad, 0.15, 0.25, 0.16, 0.16),
            entry(.a, 0.86, 0.30, 0.08, 0.08),
            entry(.b, 0.78, 0.38, 0.08, 0.08),
            entry(.leftBumper, 0.2, 0.1, 0.1, 0.06),
            entry(.rightTrigger, 0.8, 0.03, 0.1, 0.06),
        ]
    }

    func testEveryControlHasItsOwnName() {
        let labels = TouchPadAccessibility.order.map { TouchPadAccessibility.label(of: $0) }
        XCTAssertEqual(labels.count, Set(labels).count)
        XCTAssertTrue(labels.allSatisfy { !$0.isEmpty })
    }

    func testTheOrderCoversEveryControl() {
        // A control added to the Rust enum without a place here would have no
        // id and no name.
        XCTAssertEqual(TouchPadAccessibility.order.count, 15)
        XCTAssertEqual(Set(TouchPadAccessibility.order).count, 15)
    }

    func testEveryVisibleControlBecomesANode() {
        let nodes = TouchPadAccessibility.nodes(entries(), width: 1000, height: 1000)
        XCTAssertEqual(nodes.count, entries().count)
        XCTAssertEqual(Set(nodes.map(\.control)), Set(entries().map(\.control)))
    }

    func testAHiddenControlIsNotAnnounced() {
        let entries = entries() + [entry(.guide, 0.5, 0.5, 0.1, 0.1, visible: false)]
        let nodes = TouchPadAccessibility.nodes(entries, width: 1000, height: 1000)
        XCTAssertFalse(nodes.contains { $0.control == .guide })
    }

    func testTheLookAreaComesLast() {
        let nodes = TouchPadAccessibility.nodes(entries(), width: 1000, height: 1000)
        // The look area covers the right half; a swipe must reach the buttons
        // inside it before the region that contains them.
        XCTAssertEqual(nodes.last?.control, .lookArea)
    }

    func testANodeSitsWhereTheFingerWouldHit() {
        let nodes = TouchPadAccessibility.nodes(entries(), width: 1000, height: 1000)
        guard let a = nodes.first(where: { $0.control == .a }) else {
            return XCTFail("the A button has no node")
        }
        // Centre 0.86, 0.30 of a 1000×1000 view, 0.08 of the shorter side.
        XCTAssertEqual(a.rect.centreX, 860, accuracy: 0.001)
        XCTAssertEqual(a.rect.centreY, 300, accuracy: 0.001)
        XCTAssertEqual(a.rect.width, 80, accuracy: 0.001)
        XCTAssertEqual(a.rect.height, 80, accuracy: 0.001)
    }

    func testTheSmallestControlUnderAPointWins() {
        let nodes = TouchPadAccessibility.nodes(entries(), width: 1000, height: 1000)
        // The A button is drawn over the look area; a screen reader must find
        // the button, not the region behind it.
        let hit = TouchPadAccessibility.node(at: 860, 300, in: nodes)
        XCTAssertEqual(hit?.control, .a)
    }

    func testAPointOnNothingIsNoNode() {
        let nodes = TouchPadAccessibility.nodes(entries(), width: 1000, height: 1000)
        // The left half above the stick: no control is there.
        XCTAssertNil(TouchPadAccessibility.node(at: 100, 500, in: nodes))
    }

    func testTheLargerControlsPresetGrowsTheNodesToo() {
        let plain = TouchPadAccessibility.nodes(entries(), width: 1000, height: 1000)
        let bigger = TouchPadAccessibility.nodes(
            entries().map {
                TouchEntryFfi(
                    control: $0.control,
                    placement: placement(
                        $0.placement.x,
                        $0.placement.y,
                        $0.placement.width,
                        $0.placement.height,
                        scalePercent: 150
                    )
                )
            },
            width: 1000,
            height: 1000
        )
        guard
            let plainA = plain.first(where: { $0.control == .a }),
            let biggerA = bigger.first(where: { $0.control == .a })
        else {
            return XCTFail("the A button has no node")
        }
        XCTAssertEqual(biggerA.rect.width, plainA.rect.width * 1.5, accuracy: 0.001)
        // Bigger, not moved: the centre is the same.
        XCTAssertEqual(biggerA.rect.centreX, plainA.rect.centreX, accuracy: 0.001)
    }

    func testAViewWithNoSizeHasNoNodes() {
        XCTAssertTrue(TouchPadAccessibility.nodes(entries(), width: 0, height: 0).isEmpty)
    }

    func testAScreenReaderPressHoldsTheButtonAndThenLetsItGo() {
        var pad = TouchPadState(entries: entries())
        pad.setViewport(width: 1000, height: 1000)
        XCTAssertTrue(pad.press(.a))
        XCTAssertTrue(pad.reading().buttons.contains(.a))
        XCTAssertTrue(pad.releasePress())
        XCTAssertFalse(pad.reading().buttons.contains(.a))
    }

    func testAPressOnAHiddenControlIsRefused() {
        var pad = TouchPadState(entries: [entry(.guide, 0.5, 0.5, 0.1, 0.1, visible: false)])
        pad.setViewport(width: 1000, height: 1000)
        XCTAssertFalse(pad.press(.guide))
        XCTAssertTrue(pad.reading().buttons.isEmpty)
    }

    func testAPressDoesNotDisturbAFinger() {
        var pad = TouchPadState(entries: entries())
        pad.setViewport(width: 1000, height: 1000)
        XCTAssertTrue(pad.down(0, x: 860, y: 300))
        XCTAssertTrue(pad.press(.b))
        // Both are held: the screen reader's press is its own pointer.
        XCTAssertEqual(pad.reading().buttons, [.a, .b])
        pad.releasePress()
        XCTAssertEqual(pad.reading().buttons, [.a])
        XCTAssertEqual(pad.owner(of: 0), .a)
    }
}
