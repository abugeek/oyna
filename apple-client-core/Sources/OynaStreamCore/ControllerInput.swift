import CoreHaptics
import Foundation
import GameController

// MARK: - Buttons

/// The protocol's button bits, in the pad's own layout.
///
/// These are the wire's bits, not Apple's: a platform reads its own API and
/// fills these in, and the shared mapper turns them into what the host injects.
/// Keeping the raw values here means a report crosses the FFI without a
/// translation table in between.
public struct PadButtons: OptionSet, Sendable, Hashable {
    public let rawValue: UInt32

    public init(rawValue: UInt32) {
        self.rawValue = rawValue
    }

    public static let dpadUp = PadButtons(rawValue: 0x0001)
    public static let dpadDown = PadButtons(rawValue: 0x0002)
    public static let dpadLeft = PadButtons(rawValue: 0x0004)
    public static let dpadRight = PadButtons(rawValue: 0x0008)
    public static let start = PadButtons(rawValue: 0x0010)
    public static let back = PadButtons(rawValue: 0x0020)
    public static let leftThumb = PadButtons(rawValue: 0x0040)
    public static let rightThumb = PadButtons(rawValue: 0x0080)
    public static let leftShoulder = PadButtons(rawValue: 0x0100)
    public static let rightShoulder = PadButtons(rawValue: 0x0200)
    public static let a = PadButtons(rawValue: 0x1000)
    public static let b = PadButtons(rawValue: 0x2000)
    public static let x = PadButtons(rawValue: 0x4000)
    public static let y = PadButtons(rawValue: 0x8000)
    public static let guide = PadButtons(rawValue: 1 << 16)
    public static let share = PadButtons(rawValue: 1 << 17)
}

// MARK: - One reading

/// One reading from a physical pad, in the units the shared mapper expects.
///
/// Sticks are `-1...1` with Y up, triggers `0...1`, and the buttons are in the
/// pad's own layout — the mapper applies the Nintendo A/B swap, so a platform
/// must not.
public struct GamepadReading: Sendable, Equatable {
    public var buttons: PadButtons
    public var leftTrigger: Float
    public var rightTrigger: Float
    public var leftStickX: Float
    public var leftStickY: Float
    public var rightStickX: Float
    public var rightStickY: Float

    public init(
        buttons: PadButtons = [],
        leftTrigger: Float = 0,
        rightTrigger: Float = 0,
        leftStickX: Float = 0,
        leftStickY: Float = 0,
        rightStickX: Float = 0,
        rightStickY: Float = 0
    ) {
        self.buttons = buttons
        self.leftTrigger = leftTrigger
        self.rightTrigger = rightTrigger
        self.leftStickX = leftStickX
        self.leftStickY = leftStickY
        self.rightStickX = rightStickX
        self.rightStickY = rightStickY
    }

    /// The face-button bits for a pad whose bottom, right, left and top buttons
    /// are pressed, in the pad's own layout.
    ///
    /// Apple labels the face buttons by *position*: `buttonA` is always the
    /// bottom button, whichever pad it is. The protocol wants the pad's own
    /// labels, because the mapper swaps a Switch pad's A and B back to Xbox
    /// positions. A Switch pad's bottom button is B, so it is reported as B and
    /// the mapper turns it into A; doing the swap here instead would be the
    /// fourth place the rule lives, and the one that would drift.
    public static func faceButtons(
        bottom: Bool,
        right: Bool,
        left: Bool,
        top: Bool,
        kind: PadKindFfi
    ) -> PadButtons {
        let (bottomBit, rightBit, leftBit, topBit): (PadButtons, PadButtons, PadButtons, PadButtons)
        switch kind {
        case .switch:
            (bottomBit, rightBit, leftBit, topBit) = (.b, .a, .y, .x)
        case .xbox, .playStation, .generic, .touch:
            (bottomBit, rightBit, leftBit, topBit) = (.a, .b, .x, .y)
        }
        var buttons: PadButtons = []
        if bottom { buttons.insert(bottomBit) }
        if right { buttons.insert(rightBit) }
        if left { buttons.insert(leftBit) }
        if top { buttons.insert(topBit) }
        return buttons
    }
}

// MARK: - Apple's API

extension GamepadReading {
    /// Reads one `GCExtendedGamepad` in Apple's units.
    ///
    /// Apple already gives sticks as `-1...1` with Y up and triggers as
    /// `0...1`, which is what the mapper wants, so this only has to name the
    /// buttons and pick the face-button layout.
    public init(_ pad: GCExtendedGamepad, kind: PadKindFfi) {
        var buttons = GamepadReading.faceButtons(
            bottom: pad.buttonA.isPressed,
            right: pad.buttonB.isPressed,
            left: pad.buttonX.isPressed,
            top: pad.buttonY.isPressed,
            kind: kind
        )
        if pad.leftShoulder.isPressed { buttons.insert(.leftShoulder) }
        if pad.rightShoulder.isPressed { buttons.insert(.rightShoulder) }
        if pad.leftThumbstickButton?.isPressed == true { buttons.insert(.leftThumb) }
        if pad.rightThumbstickButton?.isPressed == true { buttons.insert(.rightThumb) }
        if pad.buttonMenu.isPressed { buttons.insert(.start) }
        if pad.buttonOptions?.isPressed == true { buttons.insert(.back) }
        if pad.buttonHome?.isPressed == true { buttons.insert(.guide) }
        // Apple has no Share button; a DualSense's create button arrives as
        // `buttonOptions`, which is the same thing a person means by Back.
        if pad.dpad.up.isPressed { buttons.insert(.dpadUp) }
        if pad.dpad.down.isPressed { buttons.insert(.dpadDown) }
        if pad.dpad.left.isPressed { buttons.insert(.dpadLeft) }
        if pad.dpad.right.isPressed { buttons.insert(.dpadRight) }

        self.init(
            buttons: buttons,
            leftTrigger: pad.leftTrigger.value,
            rightTrigger: pad.rightTrigger.value,
            leftStickX: pad.leftThumbstick.xAxis.value,
            leftStickY: pad.leftThumbstick.yAxis.value,
            rightStickX: pad.rightThumbstick.xAxis.value,
            rightStickY: pad.rightThumbstick.yAxis.value
        )
    }
}

extension PadKindFfi {
    /// What kind of pad this is, from the strings Apple gives us.
    ///
    /// `productCategory` is the documented one and is what a DualSense, a
    /// DualShock and an Xbox pad report; `vendorName` is the fallback for a pad
    /// Apple has no category for. Anything unrecognised is `.generic`, which
    /// the host still injects as an Xbox pad — the kind only decides the
    /// face-button layout and what the host's device list calls it.
    public init(productCategory: String?, vendorName: String?) {
        let haystack = [productCategory, vendorName]
            .compactMap { $0?.lowercased() }
            .joined(separator: " ")
        if haystack.contains("switch") || haystack.contains("joy-con") {
            self = .switch
        } else if haystack.contains("dualsense")
            || haystack.contains("dualshock")
            || haystack.contains("playstation")
        {
            self = .playStation
        } else if haystack.contains("xbox") || haystack.contains("xinput") {
            self = .xbox
        } else {
            self = .generic
        }
    }

    /// What kind of pad this controller is.
    public init(controller: GCController) {
        self.init(
            productCategory: controller.productCategory,
            vendorName: controller.vendorName
        )
    }
}

// MARK: - What the host sends back

/// One rumble command from the host (OYN1 type 41).
public struct RumbleCommand: Sendable, Equatable {
    public let pad: UInt8
    public let low: UInt16
    public let high: UInt16
    public let ttlMilliseconds: UInt16

    public init(pad: UInt8, low: UInt16, high: UInt16, ttlMilliseconds: UInt16) {
        self.pad = pad
        self.low = low
        self.high = high
        self.ttlMilliseconds = ttlMilliseconds
    }

    /// Whether both motors are off.
    public var isStop: Bool { low == 0 && high == 0 }
}

/// Which player slot the host gave a pad (OYN1 type 40).
public struct PadAssignCommand: Sendable, Equatable {
    /// All four slots are in use.
    public static let slotRefused: UInt8 = 255

    public let pad: UInt8
    public let slot: UInt8
    public let reason: UInt8

    public init(pad: UInt8, slot: UInt8, reason: UInt8) {
        self.pad = pad
        self.slot = slot
        self.reason = reason
    }

    /// Whether the pad got a slot.
    public var isAssigned: Bool { slot != Self.slotRefused }
}

/// One `SET_MODE` command (control 28, Phase 3 plan 02).
///
/// Either side may send it. The mode and the source ride the ordinary control
/// payload packed into its value, so no new control shape was needed.
public struct ModeCommand: Sendable, Equatable {
    /// The mode being asked for.
    public let mode: SessionModeFfi
    /// Why.
    public let source: ModeSourceFfi

    public init(mode: SessionModeFfi, source: ModeSourceFfi) {
        self.mode = mode
        self.source = source
    }

    /// The control value the wire carries: mode in the low byte, source above.
    public var controlValue: UInt32 {
        let mode: UInt32 = switch self.mode {
        case .desk: 0
        case .game: 1
        }
        let source: UInt32 = switch self.source {
        case .manual: 0
        case .controllerConnected: 1
        case .hostFullscreen: 2
        case .auto: 3
        }
        return mode | (source << 8)
    }

    /// The packet that carries this command.
    public var packet: OYN1Packet {
        .control(28, value: controlValue)
    }
}

extension OYN1Packet {
    /// The Desk/Game command this packet carries, if it is one.
    public var setMode: ModeCommand? {
        guard kind == 6, payload.count >= 5 else { return nil }
        let bytes = [UInt8](payload)
        guard bytes[0] == 28 else { return nil }
        let value = UInt32(bytes[1]) << 24 | UInt32(bytes[2]) << 16
            | UInt32(bytes[3]) << 8 | UInt32(bytes[4])
        // An unknown mode or source is ignored rather than guessed at: a
        // viewer that invented one would disagree with the host's table.
        let mode: SessionModeFfi
        switch value & 0xff {
        case 0: mode = .desk
        case 1: mode = .game
        default: return nil
        }
        let source: ModeSourceFfi
        switch (value >> 8) & 0xff {
        case 0: source = .manual
        case 1: source = .controllerConnected
        case 2: source = .hostFullscreen
        case 3: source = .auto
        default: return nil
        }
        return ModeCommand(mode: mode, source: source)
    }

    /// The rumble command this packet carries, if it is one.
    public var rumble: RumbleCommand? {
        guard kind == 41, payload.count >= 7 else { return nil }
        let bytes = [UInt8](payload)
        return RumbleCommand(
            pad: bytes[0],
            low: UInt16(bytes[1]) << 8 | UInt16(bytes[2]),
            high: UInt16(bytes[3]) << 8 | UInt16(bytes[4]),
            ttlMilliseconds: UInt16(bytes[5]) << 8 | UInt16(bytes[6])
        )
    }

    /// The slot assignment this packet carries, if it is one.
    public var padAssign: PadAssignCommand? {
        guard kind == 40, payload.count >= 3 else { return nil }
        let bytes = [UInt8](payload)
        return PadAssignCommand(pad: bytes[0], slot: bytes[1], reason: bytes[2])
    }
}

// MARK: - Pad indices

/// Hands out the viewer-local pad indices the wire carries.
///
/// The index is this viewer's own, 0-7; the host maps it to a player slot. A
/// pad that goes away frees its index, so a person who unplugs one controller
/// and plugs in another does not run out after eight.
public struct PadIndexAllocator: Sendable {
    /// The most pads one viewer may attach.
    public static let limit: UInt8 = 8

    private var used: Set<UInt8> = []

    public init() {}

    /// The lowest free index, or `nil` when all eight are taken.
    public mutating func allocate() -> UInt8? {
        for index in 0..<Self.limit where !used.contains(index) {
            used.insert(index)
            return index
        }
        return nil
    }

    /// Frees an index. Returns whether it was in use.
    @discardableResult
    public mutating func release(_ index: UInt8) -> Bool {
        used.remove(index) != nil
    }

    /// How many indices are in use.
    public var count: Int { used.count }
}

// MARK: - The pads this viewer holds

/// The physical pads connected to this device, wired to the shared mapping.
///
/// This is the only part of controller input that is Apple-specific: it reads
/// `GCController`, fills a `GamepadReading`, and hands the report to the Rust
/// `PadSessionHandle`, which decides when a snapshot goes out and what the wire
/// bytes are. Nothing here reimplements the deadzone, the Nintendo swap or the
/// keep-alive.
///
/// Main-actor bound because `GCController`'s handlers run on the main thread and
/// its objects are not `Sendable`.
@MainActor
public final class ControllerInput {
    /// Where the frames go: the session's TCP writer.
    public typealias Sink = (Data) -> Void

    private let session: PadSessionHandle
    private let send: Sink
    private let onFirstPad: (@MainActor () -> Void)?
    private var allocator = PadIndexAllocator()
    private var pads: [ObjectIdentifier: UInt8] = [:]
    private var controllers: [UInt8: GCController] = [:]
    private var haptics: [UInt8: PadHaptics] = [:]
    private var pump: Timer?
    private var started = false

    /// The on-screen gamepad's viewer-local index, when it is attached.
    private var touchPad: UInt8?

    /// - Parameters:
    ///   - send: called with each complete OYN1 frame to write to the session.
    ///   - onFirstPad: called when the first pad attaches, which is the
    ///     `ControllerConnected` game-mode source (plan 02 M4). A second pad
    ///     changes nothing, so the mode does not flap.
    public init(send: @escaping Sink, onFirstPad: (@MainActor () -> Void)? = nil) {
        self.session = PadSessionHandle()
        self.send = send
        self.onFirstPad = onFirstPad
    }

    /// How many pads are attached.
    public var attachedCount: UInt8 { session.count() }

    /// How many physical pads are attached, which is what hides the overlay.
    public var physicalCount: Int { pads.count }

    // MARK: The on-screen gamepad

    /// Attaches the on-screen gamepad as a pad of kind `touch`.
    ///
    /// It is a pad like any other: the same mapper, the same scheduler, the same
    /// wire frames. Returns its viewer-local index, or `nil` when all eight are
    /// taken or the host refused the name.
    @discardableResult
    public func attachTouchPad(name: String = "On-screen gamepad") -> UInt8? {
        guard let pad = allocator.allocate() else { return nil }
        guard let frame = session.attach(pad: pad, kind: .touch, name: name) else {
            allocator.release(pad)
            return nil
        }
        touchPad = pad
        send(frame)
        if session.count() == 1 {
            onFirstPad?()
        }
        return pad
    }

    /// Forgets the on-screen gamepad.
    public func detachTouchPad() {
        guard let pad = touchPad else { return }
        touchPad = nil
        allocator.release(pad)
        if let frame = session.detach(pad: pad) { send(frame) }
    }

    /// Applies one reading from the on-screen gamepad.
    ///
    /// The overlay computes the reading from its pointers; this only hands it to
    /// the shared mapping, so the deadzone and the wire format are the same as a
    /// physical pad's.
    public func updateTouchPad(_ reading: GamepadReading) {
        guard let pad = touchPad else { return }
        _ = session.update(
            raw: RawPadReport(
                pad: pad,
                kind: .touch,
                buttons: reading.buttons.rawValue,
                leftTrigger: reading.leftTrigger,
                rightTrigger: reading.rightTrigger,
                leftStickX: reading.leftStickX,
                leftStickY: reading.leftStickY,
                rightStickX: reading.rightStickX,
                rightStickY: reading.rightStickY
            )
        )
        flush()
    }

    /// Starts watching for controllers, and attaches the ones already there.
    public func start() {
        guard !started else { return }
        started = true
        // Input only while the session window is key: a background window that
        // keeps reading a pad would fight the game the person switched to.
        #if os(macOS)
            GCController.shouldMonitorBackgroundEvents = false
        #endif
        // Selector-based rather than block-based: a block observer is
        // `@Sendable`, and a `Notification` carrying a `GCController` is not.
        // GameController posts these on the main thread, which is where this
        // class lives.
        let centre = NotificationCenter.default
        centre.addObserver(
            self,
            selector: #selector(controllerConnected(_:)),
            name: .GCControllerDidConnect,
            object: nil
        )
        centre.addObserver(
            self,
            selector: #selector(controllerDisconnected(_:)),
            name: .GCControllerDidDisconnect,
            object: nil
        )
        for controller in GCController.controllers() {
            attach(controller)
        }
        startPump()
    }

    /// Stops watching, detaches every pad and stops the motors.
    public func stop() {
        guard started else { return }
        started = false
        NotificationCenter.default.removeObserver(self)
        pump?.invalidate()
        pump = nil
        for (pad, controller) in controllers {
            controller.extendedGamepad?.valueChangedHandler = nil
            if let frame = session.detach(pad: pad) { send(frame) }
            haptics[pad]?.stop()
        }
        detachTouchPad()
        controllers.removeAll()
        haptics.removeAll()
        pads.removeAll()
        allocator = PadIndexAllocator()
    }

    /// Applies one rumble command from the host.
    ///
    /// The ttl is the host's promise to repeat; a command that never arrives
    /// again stops the motors when it passes, so a dropout does not leave a pad
    /// buzzing.
    public func apply(_ command: RumbleCommand, nowMilliseconds: UInt64) {
        guard
            let level = session.rumble(
                pad: command.pad,
                low: command.low,
                high: command.high,
                ttlMs: command.ttlMilliseconds,
                nowMs: nowMilliseconds
            )
        else { return }
        drive(level)
    }

    /// Shows the host's player slot on the controller's own LEDs.
    ///
    /// Apple exposes four player indices, which is exactly the host's four
    /// slots; a refused pad keeps none, so a person can see that the fifth
    /// controller did not get in.
    public func apply(_ assign: PadAssignCommand) {
        guard let controller = controllers[assign.pad] else { return }
        switch assign.slot {
        case 0: controller.playerIndex = .index1
        case 1: controller.playerIndex = .index2
        case 2: controller.playerIndex = .index3
        case 3: controller.playerIndex = .index4
        default: controller.playerIndex = .indexUnset
        }
    }

    // MARK: Attach and detach

    @objc private func controllerConnected(_ note: Notification) {
        guard let controller = note.object as? GCController else { return }
        attach(controller)
    }

    @objc private func controllerDisconnected(_ note: Notification) {
        guard let controller = note.object as? GCController else { return }
        detach(controller)
    }

    private func attach(_ controller: GCController) {
        let key = ObjectIdentifier(controller)
        guard pads[key] == nil else { return }
        guard let pad = allocator.allocate() else {
            // All eight viewer indices are taken. The host has four slots, so
            // this is already past what it would accept.
            return
        }
        let kind = PadKindFfi(controller: controller)
        let name = controller.vendorName ?? controller.productCategory
        guard let frame = session.attach(pad: pad, kind: kind, name: name) else {
            allocator.release(pad)
            return
        }
        pads[key] = pad
        controllers[pad] = controller
        send(frame)
        if let haptics = PadHaptics(controller: controller) {
            self.haptics[pad] = haptics
        }
        if let extended = controller.extendedGamepad {
            extended.valueChangedHandler = { [weak self] pad, _ in
                MainActor.assumeIsolated {
                    self?.report(pad, kind: kind)
                }
            }
            // The first reading is the state the pad is in right now, so a
            // button already held when the session starts is not missed.
            report(extended, kind: kind)
        }
        if session.count() == 1 {
            onFirstPad?()
        }
    }

    private func detach(_ controller: GCController) {
        let key = ObjectIdentifier(controller)
        guard let pad = pads.removeValue(forKey: key) else { return }
        controller.extendedGamepad?.valueChangedHandler = nil
        controllers.removeValue(forKey: pad)
        haptics.removeValue(forKey: pad)?.stop()
        allocator.release(pad)
        if let frame = session.detach(pad: pad) { send(frame) }
    }

    // MARK: Reports and the pump

    private func report(_ pad: GCExtendedGamepad, kind: PadKindFfi) {
        guard
            let controller = pad.controller,
            let index = pads[ObjectIdentifier(controller)]
        else { return }
        let reading = GamepadReading(pad, kind: kind)
        _ = session.update(
            raw: RawPadReport(
                pad: index,
                kind: kind,
                buttons: reading.buttons.rawValue,
                leftTrigger: reading.leftTrigger,
                rightTrigger: reading.rightTrigger,
                leftStickX: reading.leftStickX,
                leftStickY: reading.leftStickY,
                rightStickX: reading.rightStickX,
                rightStickY: reading.rightStickY
            )
        )
        // A change is due after the coalesce window, so the pump is what
        // actually sends it; asking here only shortens the wait when the pump
        // is between ticks.
        flush()
    }

    /// Sends whatever the scheduler says is due.
    private func flush() {
        let now = DispatchTime.now().uptimeNanoseconds / 1_000_000
        for frame in session.due(nowMs: now) {
            send(frame)
        }
        for level in session.expireRumble(nowMs: now) {
            drive(level)
        }
    }

    /// Ticks faster than the 50 ms keep-alive so a change is not held back by
    /// a whole tick, and so an expired rumble stops promptly.
    private func startPump() {
        pump?.invalidate()
        let timer = Timer(
            timeInterval: 0.01,
            target: self,
            selector: #selector(tick),
            userInfo: nil,
            repeats: true
        )
        // Common mode, so the pump keeps running while a menu is tracking.
        RunLoop.main.add(timer, forMode: .common)
        pump = timer
    }

    @objc private func tick() {
        flush()
    }

    private func drive(_ level: RumbleLevel) {
        haptics[level.pad]?.drive(low: level.low, high: level.high)
    }
}

// MARK: - Haptics

/// Drives one pad's two motors.
///
/// Apple exposes rumble through `GCDeviceHaptics`, which is a Core Haptics
/// engine per locality: the left grip is the large motor and the right grip the
/// small one, which is the same split an Xbox pad has. A controller with no
/// haptics — an Xbox pad on macOS, where Apple does not expose it — gets no
/// engine and simply does not rumble; the host is told nothing, because the
/// wire has no per-pad rumble flag yet.
@MainActor
private final class PadHaptics {
    private let lowEngine: CHHapticEngine?
    private let highEngine: CHHapticEngine?
    private var lowPlayer: CHHapticAdvancedPatternPlayer?
    private var highPlayer: CHHapticAdvancedPatternPlayer?

    init?(controller: GCController) {
        guard let haptics = controller.haptics else { return nil }
        let localities = haptics.supportedLocalities
        let lowEngine = localities.contains(.leftHandle)
            ? haptics.createEngine(withLocality: .leftHandle)
            : haptics.createEngine(withLocality: .default)
        let highEngine = localities.contains(.rightHandle)
            ? haptics.createEngine(withLocality: .rightHandle)
            : nil
        guard lowEngine != nil || highEngine != nil else { return nil }
        self.lowEngine = lowEngine
        self.highEngine = highEngine
        try? self.lowEngine?.start()
        try? self.highEngine?.start()
    }

    /// Sets both motors. Zero stops them.
    func drive(low level: UInt16, high: UInt16) {
        lowPlayer = play(level, on: lowEngine, replacing: lowPlayer)
        highPlayer = play(level, on: highEngine, replacing: highPlayer)
    }

    /// Stops both motors.
    func stop() {
        drive(low: 0, high: 0)
        lowEngine?.stop()
        highEngine?.stop()
    }

    /// Starts a continuous haptic at `level`, or stops the running one.
    ///
    /// A continuous event with no duration runs until it is stopped, which is
    /// what a rumble command is: the host repeats it while the game wants it
    /// and stops it when it does not.
    private func play(
        _ level: UInt16,
        on engine: CHHapticEngine?,
        replacing player: CHHapticAdvancedPatternPlayer?
    ) -> CHHapticAdvancedPatternPlayer? {
        guard let engine else { return nil }
        if level == 0 {
            try? player?.stop(atTime: CHHapticTimeImmediate)
            return nil
        }
        let intensity = CHHapticEventParameter(
            parameterID: .hapticIntensity,
            value: Float(level) / Float(UInt16.max)
        )
        // A rumble motor is a low-frequency buzz, so the sharpness stays low;
        // a high sharpness would read as a click rather than a rumble.
        let sharpness = CHHapticEventParameter(parameterID: .hapticSharpness, value: 0.2)
        let event = CHHapticEvent(
            eventType: .hapticContinuous,
            parameters: [intensity, sharpness],
            relativeTime: 0,
            duration: 60
        )
        guard
            let pattern = try? CHHapticPattern(events: [event], parameters: []),
            let next = try? engine.makeAdvancedPlayer(with: pattern)
        else { return player }
        try? next.start(atTime: CHHapticTimeImmediate)
        try? player?.stop(atTime: CHHapticTimeImmediate)
        return next
    }
}
