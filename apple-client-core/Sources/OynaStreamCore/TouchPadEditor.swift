import Foundation

/// The layout operations the editor needs.
///
/// A protocol rather than the handle itself so the editor's own logic — the
/// grip, the eye's hit test, the pinch's factor — can be tested without the
/// native library. The clamping and the schema stay in Rust, behind
/// `TouchLayoutHandle`'s conformance.
public protocol TouchLayoutEdits: AnyObject {
    func entries() -> [TouchEntryFfi]
    func placement(control: TouchControlFfi) -> TouchPlacementFfi?
    func moveControl(control: TouchControlFfi, x: Float, y: Float) -> Bool
    func resizeControl(control: TouchControlFfi, percent: UInt16) -> Bool
    func setVisible(control: TouchControlFfi, visible: Bool) -> Bool
    func reset()
}

/// The real layout, which is Rust.
extension TouchLayoutHandle: TouchLayoutEdits {}

/// What a touch in the editor landed on.
public enum EditHit: Equatable, Sendable {
    /// The eye badge of the selected control: show or hide it.
    case eye(TouchControlFfi)
    /// The control itself: select it, drag it, or pinch it with a second finger.
    case body(TouchControlFfi)

    public var control: TouchControlFfi {
        switch self {
        case let .eye(control), let .body(control): control
        }
    }
}

/// The on-screen gamepad's editor, with no UIKit in it (plan 06 M4).
///
/// The overlay draws and forwards touches; this decides what a drag, a pinch
/// and a tap on the eye do to the layout. Keeping it out of the view is what
/// makes the editor testable, which is the plan's check for 06-M4.
///
/// The layout itself is Rust: this only calls `moveControl`, `resizeControl`,
/// `setVisible` and `reset`, so the clamping and the schema stay in one place.
///
/// One control is selected at a time, and only the selected control has an eye
/// badge. A badge on every control would be a badge on top of every other
/// control: the defaults put the face buttons a thumb apart, and a badge big
/// enough to hit is bigger than the gap.
public struct TouchPadEditor {
    private let layout: TouchLayoutEdits
    private let width: Float
    private let height: Float

    /// The control the person is working on, or `nil`.
    public private(set) var selected: TouchControlFfi?
    /// The control a finger is dragging, or `nil`.
    public private(set) var grabbed: TouchControlFfi?
    /// The control a pinch is resizing, or `nil`.
    public private(set) var pinching: TouchControlFfi?

    /// Where the finger sat inside the control when it grabbed it, in fractions.
    private var gripX: Float = 0
    private var gripY: Float = 0
    /// The scale a pinch started from, so the pinch is relative to it.
    private var pinchStart = 0

    public init(layout: TouchLayoutEdits, width: Float, height: Float) {
        self.layout = layout
        self.width = width
        self.height = height
    }

    /// Selects a control, which is what a tap on it does.
    @discardableResult
    public mutating func select(_ control: TouchControlFfi) -> Bool {
        guard layout.placement(control: control) != nil else { return false }
        selected = control
        return true
    }

    /// Forgets the selection, for leaving the editor.
    public mutating func clearSelection() {
        selected = nil
    }

    /// What is under a point.
    ///
    /// The selected control's eye is checked first, because it is drawn on top
    /// and a person aiming at it means it. Then the smallest control, as a
    /// finger would find it. A hidden control is still hittable, because its
    /// ghost is how it is shown again.
    public func hit(x: Float, _ y: Float) -> EditHit? {
        guard width > 0, height > 0 else { return nil }
        if let current = selected, let eye = eyeRect(current), eye.contains(x, y) {
            return .eye(current)
        }
        let body = layout.entries()
            .compactMap { entry -> (TouchControlFfi, TouchRect)? in
                guard let rect = touchRect(entry, width: width, height: height) else { return nil }
                return (entry.control, rect)
            }
            .filter { $0.1.contains(x, y) }
            .min { $0.1.area < $1.1.area }
        return body.map { .body($0.0) }
    }

    /// The eye badge's rectangle for a control.
    ///
    /// Outside the control's top-right corner rather than on it: a badge drawn
    /// over the body would be a badge over the thing it hides. A fixed size in
    /// the shorter side's units, so it is the same target on any screen.
    public func eyeRect(_ control: TouchControlFfi) -> TouchRect? {
        guard
            let entry = layout.entries().first(where: { $0.control == control }),
            let body = touchRect(entry, width: width, height: height)
        else { return nil }
        let unit = min(width, height)
        let radius = Self.eyeRadius * unit
        guard radius > 0 else { return nil }
        // Up and to the right of the corner, pulled inside the screen for a
        // control that sits against the edge.
        let cx = min(max(body.right + radius * 0.5, radius), width - radius)
        let cy = min(max(body.top - radius * 0.5, radius), height - radius)
        return TouchRect(left: cx - radius, top: cy - radius, right: cx + radius, bottom: cy + radius)
    }

    /// A finger grabbed a control.
    ///
    /// The grip is kept: the control moves by the drag, not to the finger, so a
    /// thumb that lands on the edge of a button does not jump it under itself.
    @discardableResult
    public mutating func grab(_ control: TouchControlFfi, x: Float, y: Float) -> Bool {
        guard let placement = layout.placement(control: control), width > 0, height > 0 else { return false }
        grabbed = control
        selected = control
        gripX = placement.x - x / width
        gripY = placement.y - y / height
        return true
    }

    /// The grabbed control follows the finger.
    @discardableResult
    public func dragTo(x: Float, _ y: Float) -> Bool {
        guard let control = grabbed else { return false }
        return layout.moveControl(control: control, x: x / width + gripX, y: y / height + gripY)
    }

    /// The finger lifted.
    public mutating func release() {
        grabbed = nil
    }

    /// A second finger landed, starting a pinch on a control.
    ///
    /// The scale it starts from is remembered, so the pinch is relative: a
    /// person who pinches out and back returns to the size they had.
    @discardableResult
    public mutating func beginPinch(_ control: TouchControlFfi) -> Bool {
        guard let placement = layout.placement(control: control) else { return false }
        pinching = control
        selected = control
        pinchStart = Int(placement.scalePercent)
        return true
    }

    /// The pinch has moved by `factor`, where 1.0 is no change.
    ///
    /// Clamped by Rust, so a pinch past the range stops at the range rather
    /// than being silently dropped.
    @discardableResult
    public func pinch(factor: Float) -> Bool {
        guard let control = pinching else { return false }
        let percent = UInt16(clamping: Int(Float(pinchStart) * factor))
        return layout.resizeControl(control: control, percent: percent)
    }

    /// The pinch ended.
    public mutating func endPinch() {
        pinching = nil
    }

    /// Shows or hides a control, which is what the eye does.
    @discardableResult
    public func toggleVisible(_ control: TouchControlFfi) -> Bool {
        guard let placement = layout.placement(control: control) else { return false }
        return layout.setVisible(control: control, visible: !placement.visible)
    }

    /// Puts every control back where the defaults put it.
    public mutating func reset() {
        layout.reset()
        grabbed = nil
        pinching = nil
        selected = nil
    }

    /// The eye badge's radius, as a fraction of the shorter side.
    static let eyeRadius: Float = 0.03
}
