import Foundation
import Testing
@testable import OynaStreamCore

/// The shared viewer logic across the FFI (Phase 3 plans 02, 05 and 06).
///
/// These are not a second copy of the Rust tests: they prove the *bindings*
/// work — that a Swift caller reaches the same rules the Rust viewer does, with
/// the values it expects. The rules themselves are pinned in
/// `crates/viewer-ffi/src/lib.rs` and `crates/viewer/tests/gamepad_vector
/// s.json`.
struct ViewerFfiTests {
    private func report(
        kind: PadKindFfi,
        buttons: UInt32,
        leftTrigger: Float = 0,
        leftStickX: Float = 0,
        leftStickY: Float = 0
    ) -> RawPadReport {
        RawPadReport(
            pad: 0,
            kind: kind,
            buttons: buttons,
            leftTrigger: leftTrigger,
            rightTrigger: 0,
            leftStickX: leftStickX,
            leftStickY: leftStickY,
            rightStickX: 0,
            rightStickY: 0
        )
    }

    @Test func theMapperAppliesTheNintendoSwap() {
        // A Switch pad's physical A is the protocol's B. A platform that did
        // this itself would be the fourth place the rule lives.
        let mapper = PadMapperHandle(kind: .switch)
        let snapshot = mapper.map(raw: report(kind: .switch, buttons: 0x1000))
        #expect(snapshot.buttons == 0x2000)
    }

    @Test func aStickInsideTheDeadzoneReadsAsCentred() {
        let mapper = PadMapperHandle(kind: .xbox)
        let snapshot = mapper.map(raw: report(kind: .xbox, buttons: 0, leftStickX: 0.02, leftStickY: 0.02))
        #expect(snapshot.leftStickX == 0)
        #expect(snapshot.leftStickY == 0)
    }

    @Test func aFullTriggerReachesTheTop() {
        let mapper = PadMapperHandle(kind: .xbox)
        let snapshot = mapper.map(raw: report(kind: .xbox, buttons: 0, leftTrigger: 1))
        #expect(snapshot.leftTrigger == UInt16.max)
    }

    @Test func theDefaultLayoutRoundTripsThroughJson() throws {
        let layout = TouchLayoutHandle.defaultFor(orientation: .landscape)
        let json = layout.toJson()
        let back = try TouchLayoutHandle.fromJson(text: json)
        #expect(back.entries().count == layout.entries().count)
        #expect(back.orientation() == .landscape)
    }

    @Test func aLayoutThatIsNotALayoutThrows() {
        #expect(throws: (any Error).self) {
            _ = try TouchLayoutHandle.fromJson(text: "not json")
        }
    }

    @Test func aPlacementIsClampedIntoTheSafeArea() {
        let layout = TouchLayoutHandle.defaultFor(orientation: .portrait)
        layout.setPlacement(
            control: .a,
            placement: TouchPlacementFfi(
                x: 5, y: -5, width: 0.1, height: 0.1,
                scalePercent: 9000, opacityPercent: 0, visible: true
            )
        )
        let placement = layout.placement(control: .a)
        #expect(placement != nil)
        #expect(placement!.x <= 1 && placement!.x >= 0)
        #expect(placement!.y <= 1 && placement!.y >= 0)
        #expect(placement!.scalePercent == 200)
        #expect(placement!.opacityPercent == 20)
    }

    @Test func aPadEntersGameModeAndAPersonCanPinDesk() {
        let policy = ModePolicyHandle()
        #expect(policy.mode() == .desk)

        let entered = policy.apply(mode: .game, source: .controllerConnected, nowMs: 1000)
        #expect(entered == .game)
        #expect(policy.mode() == .game)
        #expect(!policy.pinned())

        // A person pins desk; the pad is still attached but no longer decides.
        let pinned = policy.apply(mode: .desk, source: .manual, nowMs: 2000)
        #expect(pinned == .desk)
        #expect(policy.pinned())
        #expect(policy.apply(mode: .game, source: .controllerConnected, nowMs: 3000) == nil)
        #expect(policy.mode() == .desk)
    }

    @Test func theTenSecondRuleLeavesGameMode() {
        let policy = ModePolicyHandle()
        _ = policy.apply(mode: .game, source: .controllerConnected, nowMs: 1000)
        _ = policy.apply(mode: .desk, source: .controllerConnected, nowMs: 2000)
        #expect(policy.mode() == .game)
        #expect(policy.tick(nowMs: 11000) == nil)
        #expect(policy.tick(nowMs: 12001) == .desk)
    }
}
