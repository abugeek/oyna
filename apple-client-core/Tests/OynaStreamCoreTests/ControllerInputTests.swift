import Foundation
import Testing
@testable import OynaStreamCore

/// Physical controllers on the Apple viewers (Phase 3 plan 05 M2).
///
/// Two things are proved here. The first is that the *vectors* — the file the
/// Rust, Swift, Kotlin and C# tests all read — produce the same snapshots
/// through the Swift bindings, so the four platforms cannot drift apart. The
/// second is the part that is Apple's alone: which button is which on a Switch
/// pad, what kind of pad a `GCController` is, and that a pad's index is reused
/// when it goes away.
struct ControllerInputTests {
    // MARK: The shared vectors

    /// One case from `crates/viewer/tests/gamepad_vectors.json`.
    private struct Vector: Decodable {
        struct Raw: Decodable {
            let pad: UInt8
            let buttons: UInt32
            let leftTrigger: Float
            let rightTrigger: Float
            let leftStick: [Float]
            let rightStick: [Float]
        }

        struct Expected: Decodable {
            let buttons: UInt32
            let leftTrigger: UInt16
            let rightTrigger: UInt16
            let leftStickX: Int16
            let leftStickY: Int16
            let rightStickX: Int16
            let rightStickY: Int16
        }

        let name: String
        let kind: String
        let raw: Raw
        let expected: Expected
    }

    private struct Vectors: Decodable {
        let stickTolerance: Int
        let triggerTolerance: Int
        let cases: [Vector]
    }

    /// The vectors file, found from this source file so the test reads the one
    /// copy the Rust tests read rather than a snapshot of it.
    private static func vectors() throws -> Vectors {
        let root = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()  // OynaStreamCoreTests
            .deletingLastPathComponent()  // Tests
            .deletingLastPathComponent()  // apple-client-core
            .deletingLastPathComponent()  // the repository
        let url = root.appendingPathComponent("crates/viewer/tests/gamepad_vectors.json")
        return try JSONDecoder().decode(Vectors.self, from: Data(contentsOf: url))
    }

    /// The one packet a frame carries, read the way the session reads it.
    private func packet(_ frame: Data) throws -> OYN1Packet {
        var framer = OYN1Framer()
        let packets = try framer.append(frame)
        return try #require(packets.first)
    }

    private static func kind(_ name: String) -> PadKindFfi {
        switch name {
        case "xbox": .xbox
        case "playstation": .playStation
        case "switch": .switch
        case "touch": .touch
        default: .generic
        }
    }

    @Test func everySharedVectorProducesTheSameSnapshot() throws {
        let vectors = try Self.vectors()
        #expect(vectors.cases.count >= 14)
        for vector in vectors.cases {
            let kind = Self.kind(vector.kind)
            let mapper = PadMapperHandle(kind: kind)
            let snapshot = mapper.map(
                raw: RawPadReport(
                    pad: vector.raw.pad,
                    kind: kind,
                    buttons: vector.raw.buttons,
                    leftTrigger: vector.raw.leftTrigger,
                    rightTrigger: vector.raw.rightTrigger,
                    leftStickX: vector.raw.leftStick[0],
                    leftStickY: vector.raw.leftStick[1],
                    rightStickX: vector.raw.rightStick[0],
                    rightStickY: vector.raw.rightStick[1]
                )
            )
            let expected = vector.expected
            // Buttons are exact: a bit is pressed or it is not.
            #expect(snapshot.buttons == expected.buttons, "\(vector.name): buttons")
            #expect(
                abs(Int(snapshot.leftTrigger) - Int(expected.leftTrigger))
                    <= vectors.triggerTolerance,
                "\(vector.name): left trigger"
            )
            #expect(
                abs(Int(snapshot.rightTrigger) - Int(expected.rightTrigger))
                    <= vectors.triggerTolerance,
                "\(vector.name): right trigger"
            )
            // A stick is compared with a tolerance because a one-unit
            // difference is float rounding, not a rule.
            #expect(
                abs(Int(snapshot.leftStickX) - Int(expected.leftStickX))
                    <= vectors.stickTolerance,
                "\(vector.name): left stick X"
            )
            #expect(
                abs(Int(snapshot.leftStickY) - Int(expected.leftStickY))
                    <= vectors.stickTolerance,
                "\(vector.name): left stick Y"
            )
            #expect(
                abs(Int(snapshot.rightStickX) - Int(expected.rightStickX))
                    <= vectors.stickTolerance,
                "\(vector.name): right stick X"
            )
            #expect(
                abs(Int(snapshot.rightStickY) - Int(expected.rightStickY))
                    <= vectors.stickTolerance,
                "\(vector.name): right stick Y"
            )
        }
    }

    // MARK: Apple's face-button layout

    @Test func anXboxPadReportsItsOwnFaceButtons() {
        let buttons = GamepadReading.faceButtons(
            bottom: true, right: false, left: false, top: false, kind: .xbox
        )
        #expect(buttons == .a)
    }

    @Test func aSwitchPadsBottomButtonIsReportedAsB() {
        // Apple labels the face buttons by position, so a Switch pad's bottom
        // button arrives as `buttonA`. The pad's own label is B, and the shared
        // mapper swaps it back to A for the host. Reporting A here would be the
        // fourth place the rule lives, and the one that would drift.
        let bottom = GamepadReading.faceButtons(
            bottom: true, right: false, left: false, top: false, kind: .switch
        )
        #expect(bottom == .b)
        let right = GamepadReading.faceButtons(
            bottom: false, right: true, left: false, top: false, kind: .switch
        )
        #expect(right == .a)
        let left = GamepadReading.faceButtons(
            bottom: false, right: false, left: true, top: false, kind: .switch
        )
        #expect(left == .y)
        let top = GamepadReading.faceButtons(
            bottom: false, right: false, left: false, top: true, kind: .switch
        )
        #expect(top == .x)
    }

    @Test func aSwitchPadsBottomButtonReachesTheHostAsA() {
        // The two halves together: the adapter reports B, the mapper swaps it,
        // and the host sees A on the bottom button.
        let reported = GamepadReading.faceButtons(
            bottom: true, right: false, left: false, top: false, kind: .switch
        )
        let mapper = PadMapperHandle(kind: .switch)
        let snapshot = mapper.map(
            raw: RawPadReport(
                pad: 0,
                kind: .switch,
                buttons: reported.rawValue,
                leftTrigger: 0,
                rightTrigger: 0,
                leftStickX: 0,
                leftStickY: 0,
                rightStickX: 0,
                rightStickY: 0
            )
        )
        #expect(snapshot.buttons == PadButtons.a.rawValue)
    }

    @Test func aPlayStationPadKeepsItsOwnLayout() {
        // Apple maps a DualSense's cross to `buttonA`, which is the bottom
        // button and the one a game written for an Xbox pad calls A.
        let buttons = GamepadReading.faceButtons(
            bottom: true, right: false, left: false, top: false, kind: .playStation
        )
        #expect(buttons == .a)
    }

    // MARK: What kind of pad it is

    @Test func aPadIsRecognisedFromTheStringsAppleGives() {
        #expect(PadKindFfi(productCategory: "DualSense Wireless Controller", vendorName: nil) == .playStation)
        #expect(PadKindFfi(productCategory: "DualShock 4 Wireless Controller", vendorName: nil) == .playStation)
        #expect(PadKindFfi(productCategory: "Xbox One Wireless Controller", vendorName: nil) == .xbox)
        #expect(PadKindFfi(productCategory: "Switch Pro Controller", vendorName: nil) == .switch)
        // A Joy-Con pair reports a vendor name rather than a category.
        #expect(PadKindFfi(productCategory: nil, vendorName: "Joy-Con (L/R)") == .switch)
        // Anything unrecognised is still injected, as an Xbox pad.
        #expect(PadKindFfi(productCategory: "Generic HID Device", vendorName: "8BitDo") == .generic)
        #expect(PadKindFfi(productCategory: nil, vendorName: nil) == .generic)
    }

    // MARK: Pad indices

    @Test func aPadIndexIsReusedWhenThePadGoesAway() {
        var allocator = PadIndexAllocator()
        let first = allocator.allocate()
        let second = allocator.allocate()
        let third = allocator.allocate()
        #expect(first == 0)
        #expect(second == 1)
        #expect(third == 2)
        let released = allocator.release(1)
        #expect(released)
        // The lowest free index, so a person who swaps one controller for
        // another does not walk up the range.
        let reused = allocator.allocate()
        #expect(reused == 1)
        #expect(allocator.count == 3)
        let unknown = allocator.release(7)
        #expect(!unknown)
    }

    @Test func aNinthPadIsRefused() {
        var allocator = PadIndexAllocator()
        for expected in UInt8(0)..<PadIndexAllocator.limit {
            let index = allocator.allocate()
            #expect(index == expected)
        }
        let refused = allocator.allocate()
        #expect(refused == nil)
    }

    // MARK: The session the frames come from

    @Test func aPadAttachesAndItsSnapshotsGoOut() throws {
        let session = PadSessionHandle()
        let attach = try #require(session.attach(pad: 0, kind: .xbox, name: "Xbox Wireless Controller"))
        let frame = try packet(attach)
        #expect(frame.kind == 38)
        #expect(session.count() == 1)

        // The first snapshot is the neutral one, and it is due at once.
        let first = session.due(nowMs: 0)
        #expect(first.count == 1)
        let snapshot = try packet(first[0])
        #expect(snapshot.kind == 16)
        #expect(snapshot.payload.count == 13)

        // Nothing changed and the keep-alive has not elapsed.
        #expect(session.due(nowMs: 10).isEmpty)
        // The keep-alive repeats it, so a lost release heals.
        #expect(session.due(nowMs: 50).count == 1)

        // A change is due after the coalesce window.
        let pressed = RawPadReport(
            pad: 0,
            kind: .xbox,
            buttons: PadButtons.a.rawValue,
            leftTrigger: 0,
            rightTrigger: 0,
            leftStickX: 0,
            leftStickY: 0,
            rightStickX: 0,
            rightStickY: 0
        )
        #expect(session.update(raw: pressed))
        #expect(session.due(nowMs: 50).isEmpty)
        let changed = session.due(nowMs: 51)
        #expect(changed.count == 1)
        let bytes = [UInt8](try packet(changed[0]).payload)
        // The A button is the wire's 0x1000, big-endian.
        #expect(bytes[1] == 0x10)
        #expect(bytes[2] == 0x00)
    }

    @Test func aReportForAPadThatIsNotAttachedIsDropped() {
        let session = PadSessionHandle()
        let report = RawPadReport(
            pad: 3,
            kind: .xbox,
            buttons: 0,
            leftTrigger: 0,
            rightTrigger: 0,
            leftStickX: 0,
            leftStickY: 0,
            rightStickX: 0,
            rightStickY: 0
        )
        #expect(!session.update(raw: report))
        #expect(session.due(nowMs: 0).isEmpty)
    }

    @Test func aDetachAnnouncesThePadAndStopsItsMotors() throws {
        let session = PadSessionHandle()
        _ = session.attach(pad: 0, kind: .playStation, name: "DualSense")
        #expect(session.rumble(pad: 0, low: 40_000, high: 20_000, ttlMs: 250, nowMs: 0) != nil)
        let detach = try #require(session.detach(pad: 0))
        #expect(try packet(detach).kind == 39)
        #expect(session.count() == 0)
        // The motors went with the pad, so nothing is left to expire.
        #expect(session.expireRumble(nowMs: 1_000).isEmpty)
        // A duplicate detach sends nothing.
        #expect(session.detach(pad: 0) == nil)
    }

    @Test func aRumbleRepeatDoesNotRestartTheMotorsAndTheTtlEndsThem() throws {
        let session = PadSessionHandle()
        _ = session.attach(pad: 0, kind: .playStation, name: "DualSense")
        let first = try #require(
            session.rumble(pad: 0, low: 40_000, high: 20_000, ttlMs: 250, nowMs: 0)
        )
        #expect(first.low == 40_000)
        #expect(first.high == 20_000)
        // The host repeats the same level every 100 ms; the motors are already
        // there, so nothing is driven again.
        #expect(session.rumble(pad: 0, low: 40_000, high: 20_000, ttlMs: 250, nowMs: 100) == nil)
        // The ttl has not passed.
        #expect(session.expireRumble(nowMs: 300).isEmpty)
        // The host stopped repeating, so the motors stop on their own.
        let stopped = session.expireRumble(nowMs: 351)
        #expect(stopped.count == 1)
        #expect(stopped[0].low == 0)
        #expect(stopped[0].high == 0)
        #expect(session.expireRumble(nowMs: 400).isEmpty)
    }

    // MARK: What the host sends back

    @Test func aRumblePacketIsDecoded() throws {
        let packet = OYN1Packet(
            kind: 41,
            payload: Data([0, 0x9C, 0x40, 0x4E, 0x20, 0x00, 0xFA])
        )
        let rumble = try #require(packet.rumble)
        #expect(rumble.pad == 0)
        #expect(rumble.low == 40_000)
        #expect(rumble.high == 20_000)
        #expect(rumble.ttlMilliseconds == 250)
        #expect(!rumble.isStop)
        // A different packet type is not a rumble.
        #expect(OYN1Packet(kind: 6, payload: Data([0, 0, 0])).rumble == nil)
    }

    @Test func aPadAssignPacketIsDecoded() throws {
        let packet = OYN1Packet(kind: 40, payload: Data([1, 2, 0]))
        let assign = try #require(packet.padAssign)
        #expect(assign.pad == 1)
        #expect(assign.slot == 2)
        #expect(assign.isAssigned)
        // The fifth pad is refused, and the viewer says so rather than showing
        // a player number that does not exist.
        let refused = try #require(OYN1Packet(kind: 40, payload: Data([4, 255, 1])).padAssign)
        #expect(!refused.isAssigned)
    }
}
