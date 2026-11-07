import Foundation
import Testing
@testable import OynaStreamCore

/// The Desk/Game command and the capability that gates it (Phase 3 plan 02).
///
/// The rule table itself is pinned in `crates/viewer-ffi` and exercised through
/// the bindings in `ViewerFfiTests`; what is here is the wire: the two bytes
/// packed into a control value, and the capability that decides whether the
/// switch is shown at all.
struct ModeCommandTests {
    @Test func aModeCommandPacksItsTwoBytesIntoTheControlValue() {
        // Mode in the low byte, source above, which is what the Rust
        // `SetMode::to_control` writes.
        #expect(ModeCommand(mode: .desk, source: .manual).controlValue == 0x0000)
        #expect(ModeCommand(mode: .game, source: .manual).controlValue == 0x0001)
        #expect(ModeCommand(mode: .game, source: .controllerConnected).controlValue == 0x0101)
        #expect(ModeCommand(mode: .game, source: .hostFullscreen).controlValue == 0x0201)
        #expect(ModeCommand(mode: .desk, source: .auto).controlValue == 0x0300)
    }

    @Test func aModeCommandRoundTripsThroughItsPacket() throws {
        let command = ModeCommand(mode: .game, source: .controllerConnected)
        let packet = command.packet
        #expect(packet.kind == 6)
        #expect(packet.payload.count == 5)
        let decoded = try #require(packet.setMode)
        #expect(decoded == command)
    }

    @Test func aControlThatIsNotASetModeIsNotOne() {
        // Control 20 is the viewer's "ready" answer; it must not be read as a
        // mode command with mode desk and source manual.
        #expect(OYN1Packet.control(20).setMode == nil)
        // A different packet type carrying the same bytes is not a control.
        #expect(OYN1Packet(kind: 5, payload: Data([28, 0, 0, 0, 1])).setMode == nil)
        // A short payload is not a command.
        #expect(OYN1Packet(kind: 6, payload: Data([28, 0])).setMode == nil)
    }

    @Test func anUnknownModeOrSourceIsIgnored() {
        // A viewer that guessed at a value it does not know would disagree with
        // the host's table, so the command is dropped instead.
        #expect(OYN1Packet(kind: 6, payload: Data([28, 0, 0, 0, 7])).setMode == nil)
        #expect(OYN1Packet(kind: 6, payload: Data([28, 0, 0, 9, 1])).setMode == nil)
    }

    @Test func theHostCapabilityGatesTheSwitch() throws {
        // Without `game` the viewer hides the switch and sends nothing.
        let without = try JSONDecoder().decode(
            HostFeatures.self,
            from: Data(#"{"version":1,"audio":false,"clipboard":false,"displays":[]}"#.utf8)
        )
        #expect(without.game == nil)

        let with = try JSONDecoder().decode(
            HostFeatures.self,
            from: Data(
                #"{"version":1,"audio":false,"clipboard":false,"displays":[],"game":{"version":1}}"#
                    .utf8
            )
        )
        #expect(with.game?.version == 1)
    }
}
