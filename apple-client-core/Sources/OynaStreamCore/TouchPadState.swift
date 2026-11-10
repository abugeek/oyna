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

    /// Presses a control as a screen reader would, and leaves it held.
    ///
    /// A press and a release in one step would send no reading at all: the host
    /// needs to see the button go down and then up, which is what a game reads.
    /// The caller reads `reading()` between the two.
    ///
    /// Returns whether the control took the press. A control that is not on
    /// screen, or whose centre is covered by a smaller one, does not.
    public mutating func press(_ control: TouchControlFfi) -> Bool {
        guard let entry = byControl[control], let box = rect(of: entry) else { return false }
        guard down(Self.accessibilityPointer, x: box.centreX, y: box.centreY) else { return false }
        guard owner(of: Self.accessibilityPointer) == control else {
            _ = up(Self.accessibilityPointer)
            return false
        }
        return true
    }

    /// Releases a press made by `press`. Returns whether anything was held.
    public mutating func releasePress() -> Bool {
        up(Self.accessibilityPointer)
    }

    /// The pointer a screen reader's press uses.
    ///
    /// Negative, because a real `UITouch` hash is never negative, so a press
    /// from the accessibility tree cannot collide with a finger.
    static let accessibilityPointer = -1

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

    /// A control's rectangle in view points; the rule is `touchRect`.
    private func rect(of entry: TouchEntryFfi) -> TouchRect? {
        touchRect(entry, width: width, height: height)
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

/// A control's rectangle in view points.
///
/// The centre is a fraction of each axis, but the size is a fraction of the
/// *shorter* side, so a control with equal width and height is a circle on any
/// screen. Sizing each axis separately would draw the sticks as ellipses on a
/// 20:9 phone; the rule is stated on `TouchPlacement` in
/// `crates/viewer/src/touch_pad.rs`, which is where the schema lives.
///
/// Shared with the accessibility tree, so VoiceOver's idea of where a control
/// is cannot drift from the one the finger hits.
public struct TouchRect: Sendable, Equatable {
    public var left: Float
    public var top: Float
    public var right: Float
    public var bottom: Float

    public var width: Float { right - left }
    public var height: Float { bottom - top }
    public var area: Float { width * height }
    public var centreX: Float { (left + right) / 2 }
    public var centreY: Float { (top + bottom) / 2 }

    public func contains(_ x: Float, _ y: Float) -> Bool {
        x >= left && x <= right && y >= top && y <= bottom
    }
}

/// A control's rectangle in a view of `width` by `height` points.
public func touchRect(_ entry: TouchEntryFfi, width: Float, height: Float) -> TouchRect? {
    let placement = entry.placement
    let unit = min(width, height)
    // The scale is what the larger-controls preset and the editor's pinch
    // change, so a control can be made easier to hit without moving it.
    let scale = Float(placement.scalePercent) / 100
    let w = placement.width * scale * unit
    let h = placement.height * scale * unit
    guard w > 0, h > 0 else { return nil }
    let cx = placement.x * width
    let cy = placement.y * height
    return TouchRect(left: cx - w / 2, top: cy - h / 2, right: cx + w / 2, bottom: cy + h / 2)
}

/// One control as a screen reader sees it (plan 06 M6).
public struct TouchPadNode: Sendable, Equatable {
    /// Stable within one layout: the control's ordinal.
    public var id: Int
    public var control: TouchControlFfi
    public var rect: TouchRect
    /// The control's name, already translated.
    public var label: String
}

/// The accessibility tree of an on-screen gamepad.
///
/// The overlay is a single `UIView` that draws everything and reads raw
/// `UITouch`es, which is invisible to VoiceOver: there is nothing to focus and
/// nothing to announce. This turns the layout into a list of nodes with a name
/// and a rectangle, so a person using a screen reader can find the A button and
/// press it.
///
/// Hidden controls are left out: a control the person hid is not on the screen,
/// and announcing it would be a lie. The look area is included but sorted last,
/// because it is a region rather than a button and it covers the right half.
public enum TouchPadAccessibility {
    /// The nodes of a layout, in reading order.
    public static func nodes(
        _ entries: [TouchEntryFfi],
        width: Float,
        height: Float
    ) -> [TouchPadNode] {
        guard width > 0, height > 0 else { return [] }
        return entries
            .filter { $0.placement.visible }
            .compactMap { entry in
                guard let rect = touchRect(entry, width: width, height: height) else { return nil }
                return TouchPadNode(
                    id: order.firstIndex(of: entry.control) ?? 0,
                    control: entry.control,
                    rect: rect,
                    label: label(of: entry.control)
                )
            }
            // The look area is the fallback, not a wall: it comes last so a
            // swipe reaches the buttons before the region that contains them.
            .sorted { lhs, rhs in
                if (lhs.control == .lookArea) != (rhs.control == .lookArea) {
                    return rhs.control == .lookArea
                }
                return lhs.id < rhs.id
            }
    }

    /// The node under a point, or `nil`.
    ///
    /// The smallest control wins, which is the same rule the finger follows: a
    /// button drawn on top of a stick is reachable, and the stick is not
    /// unreachable because of it.
    public static func node(at x: Float, _ y: Float, in nodes: [TouchPadNode]) -> TouchPadNode? {
        nodes.filter { $0.rect.contains(x, y) }.min { $0.rect.area < $1.rect.area }
    }

    /// The control's name, for a screen reader.
    public static func label(of control: TouchControlFfi) -> String {
        switch control {
        case .leftStick: String(localized: "Left stick")
        case .rightStick: String(localized: "Right stick")
        case .lookArea: String(localized: "Look area")
        case .dpad: String(localized: "Directional pad")
        case .a: String(localized: "A button")
        case .b: String(localized: "B button")
        case .x: String(localized: "X button")
        case .y: String(localized: "Y button")
        case .leftBumper: String(localized: "Left bumper")
        case .rightBumper: String(localized: "Right bumper")
        case .leftTrigger: String(localized: "Left trigger")
        case .rightTrigger: String(localized: "Right trigger")
        case .view: String(localized: "View button")
        case .menu: String(localized: "Menu button")
        case .guide: String(localized: "Guide button")
        }
    }

    /// Every control, in the order the layout declares them.
    ///
    /// The index is the node's id, so a screen reader's focus survives a
    /// rebuild. The order is `TouchControl::ALL` in
    /// `crates/viewer/src/touch_pad.rs`.
    public static let order: [TouchControlFfi] = [
        .leftStick, .rightStick, .lookArea, .dpad,
        .a, .b, .x, .y,
        .leftBumper, .rightBumper, .leftTrigger, .rightTrigger,
        .view, .menu, .guide,
    ]

    /// The controls a click can press: the digital ones.
    ///
    /// A stick, the D-pad and the look area are analog: a click on one would be
    /// a deflection the person did not make, so they are announced but not
    /// pressable.
    public static let pressable: Set<TouchControlFfi> = [
        .a, .b, .x, .y,
        .leftBumper, .rightBumper, .leftTrigger, .rightTrigger,
        .view, .menu, .guide,
    ]
}
