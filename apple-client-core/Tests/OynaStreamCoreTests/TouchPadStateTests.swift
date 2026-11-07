import XCTest

@testable import OynaStreamCore

/// The on-screen gamepad's pointer ownership, which is the plan's check for
/// 06-M3.
///
/// These run without a view because the rule is not about SwiftUI: a control
/// owns the pointer that started on it until it lifts, and the reading follows
/// from that. The view only draws and forwards.
final class TouchPadStateTests: XCTestCase {
    private func placement(
        _ x: Float,
        _ y: Float,
        _ width: Float,
        _ height: Float,
        visible: Bool = true
    ) -> TouchPlacementFfi {
        TouchPlacementFfi(
            x: x,
            y: y,
            width: width,
            height: height,
            scalePercent: 100,
            opacityPercent: 45,
            visible: visible
        )
    }

    private func entry(
        _ control: TouchControlFfi,
        _ x: Float,
        _ y: Float,
        _ w: Float,
        _ h: Float
    ) -> TouchEntryFfi {
        TouchEntryFfi(control: control, placement: placement(x, y, w, h))
    }

    /// A 1000×1000 viewport with the controls at known places.
    private func state(
        leftStickMode: LeftStickModeFfi = .fixed,
        rightSideMode: RightSideModeFfi = .rightStick
    ) -> TouchPadState {
        var state = TouchPadState(
            entries: [
                entry(.leftStick, 0.15, 0.75, 0.2, 0.2),
                entry(.rightStick, 0.85, 0.75, 0.2, 0.2),
                entry(.lookArea, 0.75, 0.5, 0.5, 1.0),
                entry(.dpad, 0.15, 0.25, 0.16, 0.16),
                entry(.a, 0.86, 0.30, 0.08, 0.08),
                entry(.b, 0.78, 0.38, 0.08, 0.08),
                entry(.leftBumper, 0.2, 0.1, 0.1, 0.06),
                entry(.rightTrigger, 0.8, 0.03, 0.1, 0.06),
            ],
            leftStickMode: leftStickMode,
            rightSideMode: rightSideMode
        )
        state.setViewport(width: 1000, height: 1000)
        return state
    }

    func testAPointerIsOwnedByTheControlItLandsOn() {
        var pad = state()
        XCTAssertTrue(pad.down(0, x: 860, y: 300))
        XCTAssertEqual(pad.owner(of: 0), .a)
        XCTAssertTrue(pad.reading().buttons.contains(.a))
    }

    func testAPointerKeepsItsControlWhileItSlidesOff() {
        var pad = state()
        pad.down(0, x: 860, y: 300)
        // A thumb that rolls off the button is still pressing it: releasing on
        // a slide would drop a held button mid-jump.
        XCTAssertTrue(pad.move(0, x: 100, y: 900))
        XCTAssertEqual(pad.owner(of: 0), .a)
        XCTAssertTrue(pad.reading().buttons.contains(.a))
    }

    func testASecondPointerTakesADifferentControl() {
        var pad = state()
        XCTAssertTrue(pad.down(0, x: 150, y: 750))
        XCTAssertTrue(pad.down(1, x: 860, y: 300))
        XCTAssertEqual(pad.owner(of: 0), .leftStick)
        XCTAssertEqual(pad.owner(of: 1), .a)
        XCTAssertEqual(pad.pointerCount, 2)
        XCTAssertTrue(pad.reading().buttons.contains(.a))
    }

    func testAButtonOverTheLookAreaWins() {
        let pad = state()
        // A sits inside the look area's rectangle; the smaller control wins, or
        // the buttons would be unreachable.
        XCTAssertEqual(pad.control(at: 860, y: 300), .a)
    }

    func testTheLookAreaOnlyTakesAPointerNothingElseWanted() {
        let pad = state()
        XCTAssertEqual(pad.control(at: 600, y: 500), .lookArea)
        // The look area is the right half, so it is a target even where the
        // right stick is drawn: a thumb that lands beside the stick still aims.
        XCTAssertEqual(pad.control(at: 600, y: 200), .lookArea)
    }

    func testAPointerThatLandsOnNothingIsNotClaimed() {
        var pad = state()
        // Left of the look area and clear of every control: the picture.
        XCTAssertFalse(pad.down(0, x: 400, y: 500))
        XCTAssertEqual(pad.pointerCount, 0)
    }

    func testAStickReadsItsOffsetWithYUp() {
        var pad = state()
        // The left stick is centred at (150, 750) with a 200 pt box, so a
        // radius of 100.
        pad.down(0, x: 150, y: 750)
        pad.move(0, x: 200, y: 700)
        let reading = pad.reading()
        XCTAssertEqual(reading.leftStickX, 0.5, accuracy: 0.001)
        // Screen Y points down, so moving up is a positive stick Y.
        XCTAssertEqual(reading.leftStickY, 0.5, accuracy: 0.001)
    }

    func testAStickIsClampedToTheUnitCircle() {
        var pad = state()
        pad.down(0, x: 150, y: 750)
        // Far outside the stick: the reading is a direction, not a distance.
        pad.move(0, x: 1150, y: 750)
        let reading = pad.reading()
        XCTAssertEqual(reading.leftStickX, 1, accuracy: 0.001)
        XCTAssertEqual(reading.leftStickY, 0, accuracy: 0.001)
    }

    func testAFloatingStickStartsWhereTheThumbLands() {
        var pad = state(leftStickMode: .floating)
        pad.down(0, x: 150, y: 750)
        XCTAssertEqual(pad.floatingOrigin, TouchPadState.Point(x: 150, y: 750))
        pad.move(0, x: 200, y: 750)
        XCTAssertEqual(pad.reading().leftStickX, 0.5, accuracy: 0.001)
        pad.up(0)
        XCTAssertNil(pad.floatingOrigin)
    }

    func testTheDpadIsEightWayWithADeadzone() {
        var pad = state()
        // The D-pad is centred at (150, 250) with a 160 pt box, so a radius of
        // 80 and a deadzone of 28 pt.
        pad.down(0, x: 150, y: 250)
        XCTAssertTrue(pad.reading().buttons.isEmpty)
        pad.move(0, x: 150, y: 200)
        XCTAssertEqual(pad.reading().buttons, [.dpadUp])
        pad.move(0, x: 200, y: 200)
        XCTAssertEqual(pad.reading().buttons, [.dpadUp, .dpadRight])
        pad.move(0, x: 100, y: 250)
        XCTAssertEqual(pad.reading().buttons, [.dpadLeft])
    }

    func testLiftingOneOfTwoPointersOnTheSameControlKeepsItHeld() {
        var pad = state()
        pad.down(0, x: 860, y: 300)
        pad.down(1, x: 855, y: 305)
        XCTAssertEqual(pad.owner(of: 1), .a)
        pad.up(0)
        XCTAssertTrue(pad.reading().buttons.contains(.a))
        pad.up(1)
        XCTAssertFalse(pad.reading().buttons.contains(.a))
    }

    func testReleaseAllDropsEveryPointer() {
        var pad = state()
        pad.down(0, x: 150, y: 750)
        pad.down(1, x: 860, y: 300)
        pad.releaseAll()
        XCTAssertEqual(pad.pointerCount, 0)
        XCTAssertTrue(pad.reading().buttons.isEmpty)
        XCTAssertEqual(pad.reading().leftStickX, 0, accuracy: 0.001)
    }

    func testAHiddenControlIsNotDrawnAndNotHit() {
        var pad = TouchPadState(entries: [
            TouchEntryFfi(
                control: .guide,
                placement: placement(0.5, 0.5, 0.1, 0.1, visible: false)
            ),
        ])
        pad.setViewport(width: 1000, height: 1000)
        XCTAssertNil(pad.control(at: 500, y: 500))
        XCTAssertFalse(pad.down(0, x: 500, y: 500))
    }

    func testTheTriggersAndBumpersAreDigital() {
        var pad = state()
        pad.down(0, x: 200, y: 100)
        XCTAssertEqual(pad.reading().buttons, [.leftShoulder])
        pad.down(1, x: 800, y: 30)
        XCTAssertEqual(pad.reading().rightTrigger, 1, accuracy: 0.001)
    }

    func testTheLookAreaReportsItsTravelInRelativeMouseMode() {
        var pad = state(rightSideMode: .relativeMouse)
        pad.down(0, x: 600, y: 500)
        pad.move(0, x: 640, y: 470)
        let delta = pad.takeLookDelta()
        XCTAssertEqual(delta?.x ?? 0, 40, accuracy: 0.001)
        XCTAssertEqual(delta?.y ?? 0, -30, accuracy: 0.001)
        // Reading it clears it, so a caller that polls twice does not move the
        // pointer twice for one drag.
        XCTAssertNil(pad.takeLookDelta())
    }

    func testTheLookAreaAccumulatesAcrossEvents() {
        var pad = state(rightSideMode: .relativeMouse)
        pad.down(0, x: 600, y: 500)
        // A fast flick arrives as several events; the total is what moves the
        // pointer, so a late frame does not lose part of the travel.
        pad.move(0, x: 610, y: 500)
        pad.move(0, x: 620, y: 500)
        pad.move(0, x: 630, y: 500)
        XCTAssertEqual(pad.takeLookDelta()?.x ?? 0, 30, accuracy: 0.001)
    }

    func testTheLookAreaReportsNothingInRightStickMode() {
        var pad = state(rightSideMode: .rightStick)
        pad.down(0, x: 600, y: 500)
        pad.move(0, x: 700, y: 500)
        XCTAssertNil(pad.takeLookDelta())
    }

    func testTheLookAreaFeedsTheRightStickUnlessTheRightSideIsRelativeMouse() {
        // The look area is the right half, centred at (750, 500) with a 250 pt
        // radius, so 125 pt right is half deflection.
        var pad = state()
        pad.down(0, x: 750, y: 500)
        pad.move(0, x: 875, y: 500)
        XCTAssertEqual(pad.reading().rightStickX, 0.5, accuracy: 0.001)

        // In relative-mouse mode the look area drives the pointer instead, so
        // it must not also move the stick (plan 06 M5).
        var mouse = state(rightSideMode: .relativeMouse)
        mouse.down(0, x: 750, y: 500)
        mouse.move(0, x: 875, y: 500)
        XCTAssertEqual(mouse.reading().rightStickX, 0, accuracy: 0.001)
    }

    func testTheDefaultLayoutHitTestsWhereItDraws() {
        // The defaults are Rust; this proves the Swift geometry reads them the
        // way they were written.
        let layout = TouchLayoutHandle.defaultFor(orientation: .landscape)
        var state = TouchPadState(
            entries: layout.entries(),
            leftStickMode: layout.leftStick(),
            rightSideMode: layout.rightSide()
        )
        state.setViewport(width: 2000, height: 1000)

        let a = layout.placement(control: .a)!
        XCTAssertTrue(state.down(0, x: a.x * 2000, y: a.y * 1000))
        XCTAssertEqual(state.owner(of: 0), .a)
        XCTAssertTrue(state.reading().buttons.contains(.a))

        let stick = layout.placement(control: .leftStick)!
        XCTAssertTrue(state.down(1, x: stick.x * 2000, y: stick.y * 1000))
        XCTAssertEqual(state.owner(of: 1), .leftStick)
    }
}
