import XCTest

@testable import OynaStreamCore

/// The on-screen gamepad's editor, which is the plan's check for 06-M4.
///
/// These run without a view because the editor's own logic is not about UIKit:
/// a drag keeps the grip, only the selected control has an eye, and a pinch is
/// relative to the size it started from. The clamping and the schema are Rust
/// and are tested there; this fake stands in for the handle so the editor can
/// be exercised without the native library.
final class TouchPadEditorTests: XCTestCase {
    /// A layout that stores what it is told, without Rust's clamping.
    private final class FakeLayout: TouchLayoutEdits {
        private var stored: [TouchEntryFfi]
        let defaults: [TouchEntryFfi]

        init(_ entries: [TouchEntryFfi]) {
            stored = entries
            defaults = entries
        }

        func entries() -> [TouchEntryFfi] { stored }

        func placement(control: TouchControlFfi) -> TouchPlacementFfi? {
            stored.first { $0.control == control }?.placement
        }

        func moveControl(control: TouchControlFfi, x: Float, y: Float) -> Bool {
            guard let index = stored.firstIndex(where: { $0.control == control }) else { return false }
            var placement = stored[index].placement
            placement.x = x
            placement.y = y
            stored[index] = TouchEntryFfi(control: control, placement: placement)
            return true
        }

        func resizeControl(control: TouchControlFfi, percent: UInt16) -> Bool {
            guard let index = stored.firstIndex(where: { $0.control == control }) else { return false }
            var placement = stored[index].placement
            placement.scalePercent = percent
            stored[index] = TouchEntryFfi(control: control, placement: placement)
            return true
        }

        func setVisible(control: TouchControlFfi, visible: Bool) -> Bool {
            guard let index = stored.firstIndex(where: { $0.control == control }) else { return false }
            var placement = stored[index].placement
            placement.visible = visible
            stored[index] = TouchEntryFfi(control: control, placement: placement)
            return true
        }

        func reset() {
            stored = defaults
        }
    }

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
        visible: Bool = true
    ) -> TouchEntryFfi {
        TouchEntryFfi(control: control, placement: placement(x, y, w, h, visible: visible))
    }

    private func entries() -> [TouchEntryFfi] {
        [
            entry(.leftStick, 0.15, 0.75, 0.2, 0.2),
            entry(.rightStick, 0.85, 0.75, 0.2, 0.2),
            entry(.dpad, 0.15, 0.25, 0.16, 0.16),
            entry(.a, 0.86, 0.30, 0.08, 0.08),
            entry(.b, 0.78, 0.38, 0.08, 0.08),
            entry(.guide, 0.5, 0.5, 0.1, 0.1, visible: false),
        ]
    }

    private func editor() -> (TouchPadEditor, FakeLayout) {
        let layout = FakeLayout(entries())
        return (TouchPadEditor(layout: layout, width: 1000, height: 1000), layout)
    }

    func testADragMovesTheControlByTheDragNotToTheFinger() {
        var (editor, layout) = editor()
        // Grab the A button off-centre, at its left edge, and drag 100 points
        // right and 100 points down.
        XCTAssertTrue(editor.grab(.a, x: 830, y: 300))
        XCTAssertTrue(editor.dragTo(x: 930, 400))
        // The grip is kept: the button moved by the drag, so its centre is 0.10
        // right and 0.10 down of where it was, not under the finger.
        let moved = layout.placement(control: .a)!
        XCTAssertEqual(moved.x, 0.96, accuracy: 0.001)
        XCTAssertEqual(moved.y, 0.40, accuracy: 0.001)
    }

    func testADragWithoutAGrabDoesNothing() {
        var (editor, _) = editor()
        XCTAssertFalse(editor.dragTo(x: 500, 500))
        XCTAssertNil(editor.grabbed)
    }

    func testReleasingLetsGoOfTheControl() {
        var (editor, _) = editor()
        editor.grab(.a, x: 860, y: 300)
        editor.release()
        XCTAssertNil(editor.grabbed)
        XCTAssertFalse(editor.dragTo(x: 500, 500))
    }

    func testTheSelectedControlsEyeWinsOverItsBody() {
        var (editor, _) = editor()
        XCTAssertTrue(editor.select(.a))
        let eye = editor.eyeRect(.a)!
        XCTAssertEqual(editor.hit(x: eye.centreX, eye.centreY), .eye(.a))
    }

    func testAnUnselectedControlHasNoEyeToHit() {
        let (editor, _) = editor()
        // Nothing is selected, so the badge's place is just empty screen.
        let eye = editor.eyeRect(.a)!
        XCTAssertNil(editor.hit(x: eye.centreX, eye.centreY))
    }

    func testTheBodyIsHitAwayFromTheEye() {
        var (editor, _) = editor()
        XCTAssertTrue(editor.select(.a))
        // The A button's lower-left, which is away from its top-right badge.
        XCTAssertEqual(editor.hit(x: 835, 325), .body(.a))
    }

    func testAHiddenControlIsStillHittable() {
        let (editor, _) = editor()
        // The Guide button is hidden; its ghost is how it is shown again.
        XCTAssertEqual(editor.hit(x: 500, 500), .body(.guide))
    }

    func testAPointOnNothingIsNoHit() {
        let (editor, _) = editor()
        XCTAssertNil(editor.hit(x: 400, 600))
    }

    func testATapSelectsTheControlItLandsOn() {
        var (editor, _) = editor()
        let hit = editor.hit(x: 860, 300)
        XCTAssertEqual(hit, .body(.a))
        XCTAssertTrue(editor.select(hit!.control))
        XCTAssertEqual(editor.selected, .a)
    }

    func testTheEyeTogglesVisibility() {
        let (editor, layout) = editor()
        XCTAssertTrue(editor.toggleVisible(.a))
        XCTAssertFalse(layout.placement(control: .a)!.visible)
        XCTAssertTrue(editor.toggleVisible(.a))
        XCTAssertTrue(layout.placement(control: .a)!.visible)
    }

    func testAPinchIsRelativeToTheSizeItStartedFrom() {
        var (editor, layout) = editor()
        XCTAssertTrue(editor.beginPinch(.a))
        XCTAssertTrue(editor.pinch(factor: 1.5))
        XCTAssertEqual(layout.placement(control: .a)!.scalePercent, 150)
        // Pinching back to where it started returns the size it had, not half
        // of the new one.
        XCTAssertTrue(editor.pinch(factor: 1.0))
        XCTAssertEqual(layout.placement(control: .a)!.scalePercent, 100)
        editor.endPinch()
        XCTAssertNil(editor.pinching)
    }

    func testAPinchWithoutAStartDoesNothing() {
        let (editor, _) = editor()
        XCTAssertFalse(editor.pinch(factor: 1.5))
    }

    func testResetPutsTheArrangementBack() {
        var (editor, layout) = editor()
        editor.grab(.a, x: 860, y: 300)
        editor.dragTo(x: 500, 500)
        editor.toggleVisible(.b)
        editor.reset()
        XCTAssertEqual(layout.entries().map(\.placement), layout.defaults.map(\.placement))
        XCTAssertNil(editor.grabbed)
        XCTAssertNil(editor.selected)
    }

    func testTheEyeBadgeIsBigEnoughForAThumb() {
        let (editor, _) = editor()
        let eye = editor.eyeRect(.a)!
        // 3 % of the shorter side each way: 60 points across on a 1000 point
        // screen.
        XCTAssertEqual(eye.width, 60, accuracy: 0.001)
        XCTAssertEqual(eye.height, 60, accuracy: 0.001)
    }

    func testTheEyeBadgeSitsOutsideTheControlItHides() {
        let (editor, _) = editor()
        let eye = editor.eyeRect(.a)!
        let body = touchRect(entries().first { $0.control == .a }!, width: 1000, height: 1000)!
        // A badge drawn over the body would be a badge over the thing it hides.
        XCTAssertLessThan(eye.top, body.top)
        XCTAssertGreaterThan(eye.left, body.left)
    }

    func testTheEyeBadgeStaysOnScreenForAControlInTheCorner() {
        let layout = FakeLayout([entry(.a, 0.99, 0.01, 0.08, 0.08)])
        let editor = TouchPadEditor(layout: layout, width: 1000, height: 1000)
        let eye = editor.eyeRect(.a)!
        XCTAssertGreaterThanOrEqual(eye.left, 0)
        XCTAssertGreaterThanOrEqual(eye.top, 0)
        XCTAssertLessThanOrEqual(eye.right, 1000)
        XCTAssertLessThanOrEqual(eye.bottom, 1000)
    }
}
