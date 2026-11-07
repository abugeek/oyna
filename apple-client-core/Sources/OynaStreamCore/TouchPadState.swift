import Foundation

/// The on-screen gamepad's pointer bookkeeping, with no SwiftUI in it.
///
/// The overlay view draws and forwards touches; this decides which control owns
/// which pointer and what the pad is reading. Keeping it out of the view is what
/// makes the ownership rule testable, which is the plan's check for 06-M3.
///
/// Each control owns the pointer that started on it until it lifts, so a stick,
/// a button and a trigger work at once. The layout, its defaults and its
/// validation are Rust; this only reads them.
public struct TouchPadState: Sendable {
    /// One point in view points.
    public struct Point: Sendable, Equatable {
        public var x: Float
        public var y: Float

        public init(x: Float, y: Float) {
            self.x = x
            self.y = y
        }
    }

    /// A control's rectangle in view points.
    private struct Rect {
        var left: Float
        var top: Float
        var right: Float
        var bottom: Float

        var width: Float { right - left }
        var height: Float { bottom - top }
        var area: Float { width * height }
        var centreX: Float { (left + right) / 2 }
        var centreY: Float { (top + bottom) / 2 }

        func contains(_ x: Float, _ y: Float) -> Bool {
            x >= left && x <= right && y >= top && y <= bottom
        }
    }

    private let entries: [TouchEntryFfi]
    private let byControl: [TouchControlFfi: TouchEntryFfi]
    private let leftStickMode: LeftStickModeFfi
    private let rightSideMode: RightSideModeFfi

    /// Which control owns each pointer.
    private var owners: [Int: TouchControlFfi] = [:]
    /// Where each pointer is now.
    private var points: [Int: Point] = [:]
    /// The controls a pointer is holding down.
    private var held: Set<TouchControlFfi> = []
    /// The look area's movement since the last read, in view points.
    private var lookAccumX: Float = 0
    private var lookAccumY: Float = 0
    private var lastLookPoint: Point?

    /// Where a floating left stick started, or `nil` when it is not floating.
    public private(set) var floatingOrigin: Point?

    private var width: Float = 1
    private var height: Float = 1

    public init(
        entries: [TouchEntryFfi],
        leftStickMode: LeftStickModeFfi = .floating,
        rightSideMode: RightSideModeFfi = .rightStick
    ) {
        self.entries = entries.filter(\.placement.visible)
        self.byControl = Dictionary(
            self.entries.map { ($0.control, $0) },
            uniquingKeysWith: { first, _ in first }
        )
        self.leftStickMode = leftStickMode
        self.rightSideMode = rightSideMode
    }

    /// The viewport the placements are fractions of.
    public mutating func setViewport(width: Int, height: Int) {
        self.width = Float(max(1, width))
        self.height = Float(max(1, height))
    }

    /// How many pointers are down.
    public var pointerCount: Int { owners.count }

    /// The controls currently held, for the view to draw as pressed.
    public var heldControls: Set<TouchControlFfi> { held }

    /// The control a pointer owns, if any.
    public func owner(of pointerId: Int) -> TouchControlFfi? { owners[pointerId] }

    /// A pointer went down. Returns whether a control took it.
    ///
    /// A pointer that lands on nothing is not claimed, so the view can pass it
    /// to the video surface as a tap.
    public mutating func down(_ pointerId: Int, x: Float, y: Float) -> Bool {
        guard owners[pointerId] == nil else { return false }
        guard let control = control(at: x, y: y) else { return false }
        owners[pointerId] = control
        points[pointerId] = Point(x: x, y: y)
        if control == .leftStick, leftStickMode == .floating {
            floatingOrigin = Point(x: x, y: y)
        }
        if control == .lookArea {
            lastLookPoint = Point(x: x, y: y)
        }
        held.insert(control)
        return true
    }

    /// A pointer moved. Returns whether it was owned.
    public mutating func move(_ pointerId: Int, x: Float, y: Float) -> Bool {
        guard let control = owners[pointerId] else { return false }
        points[pointerId] = Point(x: x, y: y)
        if control == .lookArea, rightSideMode == .relativeMouse {
            // A running total, not a per-event delta: a frame that arrives late
            // must still move the pointer by everything the thumb did, or a
            // fast flick would lose part of its travel.
            if let previous = lastLookPoint {
                lookAccumX += x - previous.x
                lookAccumY += y - previous.y
            }
            lastLookPoint = Point(x: x, y: y)
        }
        return true
    }

    /// A pointer lifted. Returns whether it was owned.
    public mutating func up(_ pointerId: Int) -> Bool {
        guard let control = owners.removeValue(forKey: pointerId) else { return false }
        points.removeValue(forKey: pointerId)
        // A control stays held while any other pointer is on it, which is what
        // makes a two-thumb press on one button behave.
        if !owners.values.contains(control) {
            held.remove(control)
            if control == .leftStick { floatingOrigin = nil }
            if control == .lookArea { lastLookPoint = nil }
        }
        return true
    }

    /// Releases every pointer, for a session ending or the overlay hiding.
    public mutating func releaseAll() {
        owners.removeAll()
        points.removeAll()
        held.removeAll()
        floatingOrigin = nil
        lastLookPoint = nil
        lookAccumX = 0
        lookAccumY = 0
    }

    /// The look area's movement since the last call, in view points, or `nil`.
    ///
    /// Only in relative-mouse mode: in right-stick mode the look area feeds the
    /// stick instead, and a caller that read both would move the pointer and the
    /// view at once.
    public mutating func takeLookDelta() -> Point? {
        guard lookAccumX != 0 || lookAccumY != 0 else { return nil }
        let delta = Point(x: lookAccumX, y: lookAccumY)
        lookAccumX = 0
        lookAccumY = 0
        return delta
    }

    /// The control at a point, or `nil`.
    ///
    /// The smallest control wins, so a face button drawn over the look area is
    /// still a button. The look area is the fallback: it only takes a pointer
    /// nothing else wanted, which is what makes "drag anywhere on the right half
    /// to aim" work without swallowing the buttons.
    public func control(at x: Float, y: Float) -> TouchControlFfi? {
        let candidates = entries
            .filter { $0.control != .lookArea }
            .compactMap { entry in rect(of: entry).map { (entry.control, $0) } }
            .filter { $0.1.contains(x, y) }
            .sorted { $0.1.area < $1.1.area }
        if let first = candidates.first { return first.0 }
        guard let look = byControl[.lookArea], let box = rect(of: look) else { return nil }
        return box.contains(x, y) ? .lookArea : nil
    }

    /// The pad reading these pointers describe.
    ///
    /// Sticks are `-1...1` with Y up and triggers `0...1`, which is what the
    /// shared mapper wants; the deadzone is the mapper's, not this type's.
    public func reading() -> GamepadReading {
        var buttons: PadButtons = []
        for control in held {
            switch control {
            case .a: buttons.insert(.a)
            case .b: buttons.insert(.b)
            case .x: buttons.insert(.x)
            case .y: buttons.insert(.y)
            case .leftBumper: buttons.insert(.leftShoulder)
            case .rightBumper: buttons.insert(.rightShoulder)
            case .view: buttons.insert(.back)
            case .menu: buttons.insert(.start)
            case .guide: buttons.insert(.guide)
            case .dpad: buttons.formUnion(dpadButtons())
            default: break
            }
        }
        let left = stick(.leftStick)
        // The dedicated right stick wins when it is held; otherwise the look
        // area feeds it, which is what makes "drag anywhere on the right half"
        // work. In relative-mouse mode the look area drives the pointer instead
        // (plan 06 M5), so it does not also move the stick.
        let right: (Float, Float)
        if owners.values.contains(.rightStick) {
            right = stick(.rightStick)
        } else if rightSideMode == .rightStick {
            right = stick(.lookArea)
        } else {
            right = (0, 0)
        }
        return GamepadReading(
            buttons: buttons,
            leftTrigger: held.contains(.leftTrigger) ? 1 : 0,
            rightTrigger: held.contains(.rightTrigger) ? 1 : 0,
            leftStickX: left.0,
            leftStickY: left.1,
            rightStickX: right.0,
            rightStickY: right.1
        )
    }

    // MARK: Geometry

    /// A control's rectangle in view points.
    ///
    /// The centre is a fraction of each axis, but the size is a fraction of the
    /// *shorter* side, so a control with equal width and height is a circle on
    /// any screen. Sizing each axis separately would draw the sticks as ellipses
    /// on a 20:9 phone; the rule is stated on `TouchPlacement` in
    /// `crates/viewer/src/touch_pad.rs`, which is where the schema lives.
    private func rect(of entry: TouchEntryFfi) -> Rect? {
        let placement = entry.placement
        let unit = min(width, height)
        let w = placement.width * unit
        let h = placement.height * unit
        guard w > 0, h > 0 else { return nil }
        let cx = placement.x * width
        let cy = placement.y * height
        return Rect(left: cx - w / 2, top: cy - h / 2, right: cx + w / 2, bottom: cy + h / 2)
    }

    /// A stick's `-1...1` reading from the pointer holding it.
    ///
    /// The offset is normalised by the stick's own radius and clamped to the unit
    /// circle, so a thumb that slides past the edge reads as fully deflected
    /// rather than as a value the mapper would have to clamp.
    private func stick(_ control: TouchControlFfi) -> (Float, Float) {
        guard
            let pointer = owners.first(where: { $0.value == control })?.key,
            let point = points[pointer],
            let entry = byControl[control],
            let box = rect(of: entry)
        else { return (0, 0) }
        let origin = control == .leftStick
            ? (floatingOrigin ?? Point(x: box.centreX, y: box.centreY))
            : Point(x: box.centreX, y: box.centreY)
        let radius = min(box.width, box.height) / 2
        guard radius > 0 else { return (0, 0) }
        var dx = (point.x - origin.x) / radius
        // Screen Y points down; the mapper wants Y up.
        var dy = -(point.y - origin.y) / radius
        let length = (dx * dx + dy * dy).squareRoot()
        if length > 1 {
            dx /= length
            dy /= length
        }
        return (dx, dy)
    }

    /// The D-pad's bits from the pointer's offset.
    ///
    /// Eight-way, with a deadzone in the middle so a thumb resting on the pad
    /// does not read as a direction.
    private func dpadButtons() -> PadButtons {
        guard
            let pointer = owners.first(where: { $0.value == .dpad })?.key,
            let point = points[pointer],
            let entry = byControl[.dpad],
            let box = rect(of: entry)
        else { return [] }
        let radius = min(box.width, box.height) / 2
        guard radius > 0 else { return [] }
        let dx = (point.x - box.centreX) / radius
        let dy = -(point.y - box.centreY) / radius
        guard abs(dx) >= Self.dpadDeadzone || abs(dy) >= Self.dpadDeadzone else { return [] }
        var buttons: PadButtons = []
        if dx > Self.dpadDeadzone { buttons.insert(.dpadRight) }
        if dx < -Self.dpadDeadzone { buttons.insert(.dpadLeft) }
        if dy > Self.dpadDeadzone { buttons.insert(.dpadUp) }
        if dy < -Self.dpadDeadzone { buttons.insert(.dpadDown) }
        return buttons
    }

    /// How far from the D-pad's centre a direction starts.
    static let dpadDeadzone: Float = 0.35
}
