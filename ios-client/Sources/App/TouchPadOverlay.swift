import OynaStreamCore
import SwiftUI
import UIKit

/// The on-screen Xbox gamepad, drawn over the video (plan 06 M3).
///
/// It is a separate layer above the video view, never composited into the
/// decode path: the picture is presented straight to the layer, and drawing
/// into it would cost a copy per frame.
///
/// The layout, its defaults and its validation are Rust; the pointer ownership
/// and the reading are `TouchPadState`; this only draws and forwards.
struct TouchPadOverlay: UIViewRepresentable {
    let layout: TouchLayoutHandle
    /// Called with each reading the pointers describe.
    let onReading: (GamepadReading) -> Void
    /// Called with the look area's movement in view points, in relative-mouse
    /// mode only.
    var onLook: ((Float, Float) -> Void)?
    /// Whether the person is arranging the controls (plan 06 M4).
    var isEditing = false
    /// Called when the editor changed the layout, so the caller can store it.
    var onLayoutChanged: (() -> Void)?

    func makeUIView(context: Context) -> TouchPadUIView {
        let view = TouchPadUIView()
        view.onReading = onReading
        view.onLook = onLook
        view.onLayoutChanged = onLayoutChanged
        view.setLayout(layout)
        view.setEditing(isEditing)
        return view
    }

    func updateUIView(_ view: TouchPadUIView, context: Context) {
        view.onReading = onReading
        view.onLook = onLook
        view.onLayoutChanged = onLayoutChanged
        view.setLayout(layout)
        view.setEditing(isEditing)
    }
}

/// The view that draws the controls and forwards touches.
///
/// A `UIView` rather than SwiftUI gestures because each control must own the
/// `UITouch` that started on it until it lifts: a stick, a button and a trigger
/// at once is the whole point, and a SwiftUI gesture does not carry that
/// identity.
final class TouchPadUIView: UIView {
    var onReading: ((GamepadReading) -> Void)?
    var onLook: ((Float, Float) -> Void)?

    private var layout: TouchLayoutHandle?
    /// The layout as it was last drawn, so a redraw that changes nothing does
    /// not throw away the pointers that are down.
    private var layoutJson: String?
    private var state: TouchPadState?
    private var entries: [TouchEntryFfi] = []
    private var opacity: CGFloat = 0.45

    /// The controls as VoiceOver sees them, rebuilt with the layout.
    private var nodes: [TouchPadNode] = []
    /// The elements handed to VoiceOver, one per node.
    private var elements: [TouchPadAccessibilityElement] = []

    /// Called when the editor changed the layout, so the caller can store it.
    var onLayoutChanged: (() -> Void)?

    /// The editor, while the person is arranging the controls (plan 06 M4).
    private var editor: TouchPadEditor?
    /// Whether the overlay is in edit mode.
    private(set) var isEditing = false
    /// The touch dragging a control.
    private var editTouch: UITouch?
    /// The second touch of a pinch.
    private var pinchTouch: UITouch?
    /// How far apart the pinch's fingers were when it started.
    private var pinchStartDistance: CGFloat = 0

    override init(frame: CGRect) {
        super.init(frame: frame)
        isMultipleTouchEnabled = true
        isOpaque = false
        backgroundColor = .clear
        // The view itself is not the thing to announce: its controls are.
        isAccessibilityElement = false
        // The overlay is above the video, so it must not steal the touches that
        // are meant for the picture: only a pointer that lands on a control is
        // consumed.
        isUserInteractionEnabled = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not used")
    }

    /// Draws a layout, replacing whatever was there.
    ///
    /// A layout that is the same as the one on screen is left alone: SwiftUI
    /// re-renders this view whenever anything in the session changes, and
    /// rebuilding the state each time would drop the fingers that are down.
    func setLayout(_ next: TouchLayoutHandle) {
        let json = next.toJson()
        if json == layoutJson { return }
        layoutJson = json
        layout = next
        entries = next.entries()
        opacity = CGFloat(min(80, max(20, Int(entries.first?.placement.opacityPercent ?? 45)))) / 100
        var fresh = TouchPadState(
            entries: entries,
            leftStickMode: next.leftStick(),
            rightSideMode: next.rightSide()
        )
        fresh.setViewport(width: Int(bounds.width), height: Int(bounds.height))
        state = fresh
        rebuildAccessibility()
        setNeedsDisplay()
    }

    // MARK: Accessibility (plan 06 M6)

    /// The controls, as VoiceOver's children.
    ///
    /// The overlay draws everything itself, so without this VoiceOver finds one
    /// anonymous view and nothing to press. Each control becomes an element
    /// with its name and its rectangle, and activating a button is a real press
    /// and release, so a game sees the button go down.
    override var accessibilityElements: [Any]? {
        get { elements }
        set { _ = newValue }
    }

    /// Rebuilds the accessibility tree for the current layout and size.
    private func rebuildAccessibility() {
        nodes = TouchPadAccessibility.nodes(
            entries,
            width: Float(bounds.width),
            height: Float(bounds.height)
        )
        elements = nodes.map { node in
            let element = TouchPadAccessibilityElement(
                accessibilityContainer: self
            )
            element.accessibilityLabel = node.label
            element.accessibilityFrameInContainerSpace = CGRect(
                x: CGFloat(node.rect.left),
                y: CGFloat(node.rect.top),
                width: CGFloat(node.rect.width),
                height: CGFloat(node.rect.height)
            )
            // A stick, the D-pad and the look area are analog: a click on one
            // would be a deflection the person did not make, so they are
            // announced but not pressable.
            element.accessibilityTraits = TouchPadAccessibility.pressable.contains(node.control)
                ? .button
                : .none
            element.onActivate = { [weak self] in
                self?.press(node.control) ?? false
            }
            return element
        }
    }

    /// Presses a control from the accessibility tree, then releases it.
    ///
    /// The release is delayed rather than immediate so the host sees a button
    /// that is down for a frame: a down and an up in the same millisecond is a
    /// press no game reads.
    private func press(_ control: TouchControlFfi) -> Bool {
        guard var current = state, current.press(control) else { return false }
        state = current
        onReading?(current.reading())
        setNeedsDisplay()
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.pressSeconds) { [weak self] in
            guard let self, var after = self.state, after.releasePress() else { return }
            self.state = after
            self.onReading?(after.reading())
            self.setNeedsDisplay()
        }
        return true
    }

    /// How long a screen reader's press holds a button down.
    private static let pressSeconds = 0.06


    /// Enters or leaves edit mode (plan 06 M4).
    ///
    /// In edit mode the overlay stops being a gamepad and becomes an editor: a
    /// tap selects a control, a drag moves it, a pinch resizes it, and the eye
    /// badge on the selected control hides or shows it. The pad's own pointers
    /// are released first, so a button held when the editor opens is not left
    /// down on the host.
    func setEditing(_ on: Bool) {
        guard on != isEditing else { return }
        isEditing = on
        releaseAll()
        editTouch = nil
        pinchTouch = nil
        if on, let layout {
            editor = TouchPadEditor(
                layout: layout,
                width: Float(bounds.width),
                height: Float(bounds.height)
            )
        } else {
            editor = nil
        }
        rebuildAccessibility()
        setNeedsDisplay()
    }

    /// The control the editor has selected, or `nil`.
    var selectedControl: TouchControlFfi? { editor?.selected }

    /// Puts every control back where the defaults put it.
    func resetLayout() {
        if editor != nil {
            editor?.reset()
        } else {
            layout?.reset()
        }
        rebuildAccessibility()
        changed()
    }

    /// Whether a layout is loaded and the overlay has something to draw.
    var hasLayout: Bool { layout != nil }

    /// Releases every pointer, for a session ending or the overlay hiding.
    ///
    /// The neutral reading is sent, not just applied: a button released in this
    /// view but not on the host stays down there, and a game reads a stuck
    /// button as a held one.
    func releaseAll() {
        guard var current = state else { return }
        current.releaseAll()
        state = current
        onReading?(current.reading())
        setNeedsDisplay()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        state?.setViewport(width: Int(bounds.width), height: Int(bounds.height))
        // The editor works in points, so a rotation is a new editor.
        if isEditing, let layout {
            editor = TouchPadEditor(
                layout: layout,
                width: Float(bounds.width),
                height: Float(bounds.height)
            )
        }
        rebuildAccessibility()
    }

    // MARK: Drawing

    override func draw(_ rect: CGRect) {
        guard let context = UIGraphicsGetCurrentContext(), let current = state else { return }
        if isEditing {
            drawEditor(current, in: context)
            return
        }
        let held = current.heldControls
        for entry in entries where entry.placement.visible {
            draw(entry, pressed: held.contains(entry.control), state: current, in: context)
        }
    }

    /// Draws the editor: every control, including the hidden ones.
    ///
    /// A hidden control is drawn as a ghost, because its ghost is the only way
    /// to show it again: a control that is not on screen cannot be tapped.
    private func drawEditor(_ current: TouchPadState, in context: CGContext) {
        guard let editor else { return }
        for entry in entries {
            draw(
                entry,
                pressed: false,
                state: current,
                in: context,
                ghost: !entry.placement.visible
            )
        }
        guard
            let selected = editor.selected,
            let entry = entries.first(where: { $0.control == selected }),
            let body = touchRect(entry, width: Float(bounds.width), height: Float(bounds.height))
        else { return }
        context.setStrokeColor(UIColor.white.cgColor)
        context.setLineWidth(4)
        context.stroke(CGRect(
            x: CGFloat(body.left), y: CGFloat(body.top),
            width: CGFloat(body.width), height: CGFloat(body.height)
        ))
        guard let eye = editor.eyeRect(selected) else { return }
        context.setFillColor(UIColor.white.cgColor)
        context.fillEllipse(in: CGRect(
            x: CGFloat(eye.left), y: CGFloat(eye.top),
            width: CGFloat(eye.width), height: CGFloat(eye.height)
        ))
        if !entry.placement.visible {
            // A slash through the eye: the control is hidden.
            context.setStrokeColor(UIColor.black.cgColor)
            context.setLineWidth(3)
            context.move(to: CGPoint(x: CGFloat(eye.left), y: CGFloat(eye.bottom)))
            context.addLine(to: CGPoint(x: CGFloat(eye.right), y: CGFloat(eye.top)))
            context.strokePath()
        }
    }

    private func draw(
        _ entry: TouchEntryFfi,
        pressed: Bool,
        state current: TouchPadState,
        in context: CGContext,
        ghost: Bool = false
    ) {
        let placement = entry.placement
        let unit = min(bounds.width, bounds.height)
        let w = CGFloat(placement.width) * unit
        let h = CGFloat(placement.height) * unit
        guard w > 0, h > 0 else { return }
        let cx = CGFloat(placement.x) * bounds.width
        let cy = CGFloat(placement.y) * bounds.height
        // A floating left stick is drawn where the thumb landed, not where the
        // layout put it, so the person sees the stick they are actually using.
        let origin = entry.control == .leftStick ? current.floatingOrigin : nil
        let centreX = origin.map { CGFloat($0.x) } ?? cx
        let centreY = origin.map { CGFloat($0.y) } ?? cy

        // A ghost is a control the person hid: faint, so it reads as "not on
        // the pad" while still being something to tap.
        let base = ghost ? opacity * 0.35 : opacity
        let alpha = min(1, base + (pressed ? 0.25 : 0))
        let fill = UIColor.white.withAlphaComponent(alpha)
        let stroke = UIColor.white.withAlphaComponent(min(1, alpha + 0.25))
        let backdrop = UIColor.black.withAlphaComponent(min(0.65, alpha * 0.75))

        switch entry.control {
        case .leftStick, .rightStick:
            let radius = min(w, h) / 2
            let reading = current.reading()
            let (sx, sy): (CGFloat, CGFloat) = entry.control == .leftStick
                ? (CGFloat(reading.leftStickX), CGFloat(-reading.leftStickY))
                : (CGFloat(reading.rightStickX), CGFloat(-reading.rightStickY))
            context.setFillColor(backdrop.cgColor)
            context.fillEllipse(in: CGRect(
                x: centreX - radius, y: centreY - radius,
                width: radius * 2, height: radius * 2
            ))
            context.setStrokeColor(stroke.cgColor)
            context.setLineWidth(2)
            context.strokeEllipse(in: CGRect(
                x: centreX - radius, y: centreY - radius,
                width: radius * 2, height: radius * 2
            ))
            context.setFillColor(fill.cgColor)
            let knob = radius * 0.45
            let travel = max(0, radius - knob)
            let knobX = centreX + sx * travel
            let knobY = centreY + sy * travel
            context.fillEllipse(in: CGRect(
                x: knobX - knob, y: knobY - knob,
                width: knob * 2, height: knob * 2
            ))
        case .lookArea:
            // The look area is invisible: it is the whole right half, and a
            // drawn rectangle there would be a wall over the picture.
            break
        case .dpad:
            let radius = min(w, h) / 2
            context.setStrokeColor(stroke.cgColor)
            context.setLineWidth(2)
            context.strokeEllipse(in: CGRect(
                x: centreX - radius, y: centreY - radius,
                width: radius * 2, height: radius * 2
            ))
            context.setFillColor(fill.cgColor)
            let arm = radius * 0.55
            let thickness = radius * 0.32
            context.fill(CGRect(
                x: centreX - thickness / 2, y: centreY - arm,
                width: thickness, height: arm * 2
            ))
            context.fill(CGRect(
                x: centreX - arm, y: centreY - thickness / 2,
                width: arm * 2, height: thickness
            ))
        case .leftBumper, .rightBumper, .leftTrigger, .rightTrigger, .view, .menu, .guide:
            let box = CGRect(
                x: centreX - w / 2, y: centreY - h / 2, width: w, height: h
            )
            let path = UIBezierPath(roundedRect: box, cornerRadius: h / 2)
            backdrop.setFill()
            path.fill()
            stroke.setStroke()
            path.lineWidth = 1.5
            path.stroke()
            drawSymbol(Self.symbol(for: entry.control), at: centreX, centreY, size: min(w, h) * 0.42, alpha: min(1, alpha + 0.3))
        default:
            let radius = min(w, h) / 2
            let circle = CGRect(
                x: centreX - radius, y: centreY - radius,
                width: radius * 2, height: radius * 2
            )
            context.setFillColor(backdrop.cgColor)
            context.fillEllipse(in: circle)
            context.setStrokeColor(stroke.cgColor)
            context.setLineWidth(1.5)
            context.strokeEllipse(in: circle)
            drawSymbol(Self.symbol(for: entry.control), at: centreX, centreY, size: min(w, h) * 0.42, alpha: min(1, alpha + 0.3))
        }
    }

    private func drawSymbol(_ text: String, at x: CGFloat, _ y: CGFloat, size: CGFloat, alpha: CGFloat) {
        guard !text.isEmpty else { return }
        let attributes: [NSAttributedString.Key: Any] = [
            .font: UIFont.systemFont(ofSize: size, weight: .semibold),
            .foregroundColor: UIColor.white.withAlphaComponent(alpha),
        ]
        let measured = (text as NSString).size(withAttributes: attributes)
        (text as NSString).draw(
            at: CGPoint(x: x - measured.width / 2, y: y - measured.height / 2),
            withAttributes: attributes
        )
    }

    private static func symbol(for control: TouchControlFfi) -> String {
        switch control {
        case .a: "A"
        case .b: "B"
        case .x: "X"
        case .y: "Y"
        case .leftBumper: "LB"
        case .rightBumper: "RB"
        case .leftTrigger: "LT"
        case .rightTrigger: "RT"
        case .view: "⧉"
        case .menu: "☰"
        case .guide: "◎"
        default: ""
        }
    }

    // MARK: Touches

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        if isEditing {
            editBegan(touches)
            return
        }
        guard var current = state else { return }
        var consumed = false
        for touch in touches {
            let point = touch.location(in: self)
            if current.down(touch.hashValue, x: Float(point.x), y: Float(point.y)) {
                consumed = true
            }
        }
        state = current
        finish(consumed, current)
        flushLook()
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        if isEditing {
            editMoved(touches)
            return
        }
        guard var current = state else { return }
        var consumed = false
        for touch in touches {
            let point = touch.location(in: self)
            if current.move(touch.hashValue, x: Float(point.x), y: Float(point.y)) {
                consumed = true
            }
        }
        state = current
        finish(consumed, current)
        flushLook()
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        if isEditing {
            editEnded(touches)
            return
        }
        guard var current = state else { return }
        var consumed = false
        for touch in touches {
            if current.up(touch.hashValue) {
                consumed = true
            }
        }
        state = current
        finish(consumed, current)
        flushLook()
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        if isEditing {
            editEnded(touches)
            return
        }
        guard var current = state else { return }
        current.releaseAll()
        state = current
        finish(true, current)
        flushLook()
    }

    private func finish(_ consumed: Bool, _ current: TouchPadState) {
        guard consumed else { return }
        onReading?(current.reading())
        setNeedsDisplay()
    }

    // MARK: Editing (plan 06 M4)

    /// A touch in edit mode: a tap selects, a drag moves, a pinch resizes, and
    /// a tap on the eye hides or shows. Nothing here reaches the host.
    private func editBegan(_ touches: Set<UITouch>) {
        guard var editor else { return }
        for touch in touches {
            let point = touch.location(in: self)
            if editTouch == nil {
                switch editor.hit(x: Float(point.x), Float(point.y)) {
                case let .eye(control):
                    editor.toggleVisible(control)
                    self.editor = editor
                    changed()
                case let .body(control):
                    editor.grab(control, x: Float(point.x), y: Float(point.y))
                    self.editor = editor
                    editTouch = touch
                    setNeedsDisplay()
                case .none:
                    break
                }
            } else if pinchTouch == nil, let grabbed = editor.grabbed {
                guard let first = editTouch else { break }
                let start = first.location(in: self)
                pinchStartDistance = hypot(point.x - start.x, point.y - start.y)
                guard pinchStartDistance > 0 else { break }
                editor.beginPinch(grabbed)
                self.editor = editor
                pinchTouch = touch
            }
        }
    }

    /// The drag or the pinch, whichever is running.
    private func editMoved(_ touches: Set<UITouch>) {
        guard var editor else { return }
        if editor.pinching != nil {
            guard
                let first = editTouch,
                let second = pinchTouch,
                touches.contains(first) || touches.contains(second)
            else { return }
            let a = first.location(in: self)
            let b = second.location(in: self)
            let distance = hypot(b.x - a.x, b.y - a.y)
            editor.pinch(factor: Float(distance / pinchStartDistance))
        } else if let touch = editTouch, touches.contains(touch) {
            let point = touch.location(in: self)
            editor.dragTo(x: Float(point.x), Float(point.y))
        }
        self.editor = editor
        setNeedsDisplay()
    }

    /// The finger lifted.
    private func editEnded(_ touches: Set<UITouch>) {
        guard var editor else { return }
        if let pinch = pinchTouch, touches.contains(pinch) {
            editor.endPinch()
            pinchTouch = nil
        }
        if let drag = editTouch, touches.contains(drag) {
            editor.release()
            editTouch = nil
        }
        self.editor = editor
        changed()
    }

    /// Tells the caller the layout changed, and redraws.
    private func changed() {
        onLayoutChanged?()
        setNeedsDisplay()
    }

    /// Reads the look area's travel and hands it on.
    ///
    /// Separate from `finish` because reading the delta mutates the state, and
    /// the state is already stored by the time this runs.
    private func flushLook() {
        guard var current = state, let delta = current.takeLookDelta() else { return }
        state = current
        onLook?(delta.x, delta.y)
    }
}

/// One control, as VoiceOver sees it.
///
/// `UIAccessibilityElement` carries a label and a frame; the activation is the
/// only thing that needs code, and it is a press on the control the element
/// stands for.
private final class TouchPadAccessibilityElement: UIAccessibilityElement {
    var onActivate: (() -> Bool)?

    override func accessibilityActivate() -> Bool {
        onActivate?() ?? false
    }
}
