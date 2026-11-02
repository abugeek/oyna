import Foundation
import CoreGraphics
import ApplicationServices
import Carbon.HIToolbox
import OynaStreamCore

/// Injects remote mouse and keyboard events into the local session.
///
/// Coordinates in the wire protocol are framebuffer pixels; CGEvent wants
/// display points, so the injector scales by `pointSize / frameSize`.
/// Mouse button state is the full bitmask of buttons currently held, so the
/// injector derives press/release transitions by diffing against its own state.
public final class InputInjector {
    private let pointSize: CGSize
    private let frameSize: CGSize
    private let origin: CGPoint
    /// `--log-input`: say an event arrived and whether CoreGraphics accepted it.
    /// Never the key, never the character. The login window can be typing a
    /// password while this is on.
    private let verbose: Bool

    private var pressedButtons: UInt8 = 0
    private var modifiers: Set<CGKeyCode> = []
    private var pressedKeys: Set<CGKeyCode> = []
    private var lastPoint: CGPoint = .zero

    init(pointSize: CGSize, frameSize: CGSize, origin: CGPoint = .zero, verbose: Bool = false) {
        self.pointSize = pointSize
        self.frameSize = frameSize
        self.origin = origin
        self.verbose = verbose
        log("input injector: \(Int(frameSize.width))x\(Int(frameSize.height)) px -> \(Int(pointSize.width))x\(Int(pointSize.height)) pt")
    }

    /// True while a secure text field (a password prompt, or the login
    /// window's password field) owns the keyboard. Synthetic events posted from
    /// another process are discarded in that state, which is why input can be
    /// authorised and still do nothing.
    public static func secureEventInputEnabled() -> Bool {
        IsSecureEventInputEnabled()
    }


    public static func ensureAccessibility() -> Bool {
        if CGPreflightPostEventAccess() {
            return true
        }
        let granted = CGRequestPostEventAccess()
        return granted
    }

    func postMouse(_ event: MouseEvent) {
        let point = VideoGeometry.hostPoint(x: event.x, y: event.y, frameSize: frameSize,
            displayBounds: CGRect(origin: origin, size: pointSize))
        lastPoint = point

        switch event.action {
        case .move:
            let type: CGEventType
            if pressedButtons & MouseButton.left.rawValue != 0 {
                type = .leftMouseDragged
            } else if pressedButtons & MouseButton.right.rawValue != 0 {
                type = .rightMouseDragged
            } else if pressedButtons & MouseButton.middle.rawValue != 0 {
                type = .otherMouseDragged
            } else {
                type = .mouseMoved
            }
            postMouseEvent(type: type, point: point, button: .left)

        case .down:
            let added = event.buttons & ~pressedButtons
            pressedButtons = event.buttons
            if let bit = Self.firstButton(added) {
                postMouseEvent(type: Self.downType(bit), point: point, button: Self.cgButton(bit))
            }

        case .up:
            let removed = pressedButtons & ~event.buttons
            pressedButtons = event.buttons
            if let bit = Self.firstButton(removed) {
                postMouseEvent(type: Self.upType(bit), point: point, button: Self.cgButton(bit))
            }

        case .scroll:
            postScroll(dx: event.scrollX, dy: event.scrollY, point: point)

        case .relative:
            postRelative(event: event)
        }
    }

    /// Relative input arrives from pointer-locked gamepad/trackpad clients. The
    /// deltas are in framebuffer pixels, so scale them into display points and
    /// apply button transitions atomically with the move.
    private func postRelative(event: MouseEvent) {
        let dx = CGFloat(Int16(bitPattern: event.x)) * (pointSize.width / max(1, frameSize.width))
        let dy = CGFloat(Int16(bitPattern: event.y)) * (pointSize.height / max(1, frameSize.height))
        let current = CGEvent(source: nil)?.location ?? lastPoint
        let target = CGPoint(
            x: min(max(0, current.x + dx), max(0, pointSize.width - 1)),
            y: min(max(0, current.y + dy), max(0, pointSize.height - 1))
        )
        lastPoint = target

        let added = event.buttons & ~pressedButtons
        let removed = pressedButtons & ~event.buttons
        pressedButtons = event.buttons

        let type: CGEventType
        if pressedButtons & MouseButton.left.rawValue != 0 {
            type = .leftMouseDragged
        } else if pressedButtons & MouseButton.right.rawValue != 0 {
            type = .rightMouseDragged
        } else if pressedButtons & MouseButton.middle.rawValue != 0 {
            type = .otherMouseDragged
        } else {
            type = .mouseMoved
        }
        postMouseEvent(type: type, point: target, button: .left)

        if let bit = Self.firstButton(added) {
            postMouseEvent(type: Self.downType(bit), point: target, button: Self.cgButton(bit))
        }
        if let bit = Self.firstButton(removed) {
            postMouseEvent(type: Self.upType(bit), point: target, button: Self.cgButton(bit))
        }
        if event.scrollX != 0 || event.scrollY != 0 {
            postScroll(dx: event.scrollX, dy: event.scrollY, point: target)
        }
    }

    func postKey(_ event: KeyEvent) {
        guard let mapping = Self.keyMap[event.keysym] else {
            if let scalar = Self.unicodeScalar(for: event.keysym) {
                postUnicode(scalar, down: event.down)
            }
            return
        }

        let code = mapping.code
        if Self.modifierCodes.contains(code) {
            if event.down {
                modifiers.insert(code)
            } else {
                modifiers.remove(code)
            }
        } else if event.down {
            pressedKeys.insert(code)
        } else {
            pressedKeys.remove(code)
        }

        var flags = currentFlags()
        if mapping.shift {
            flags.insert(.maskShift)
        }
        postKeyEvent(code: code, down: event.down, flags: flags)
    }

    /// Best-effort release of every key and button this session is holding.
    /// Called when the stream ends so a closed viewer can never leave Command,
    /// Shift, or a mouse button stuck down on the host.
    public func releaseAll() {
        if pressedButtons != 0 {
            for bit in [MouseButton.left.rawValue, MouseButton.right.rawValue, MouseButton.middle.rawValue]
            where pressedButtons & bit != 0 {
                postMouseEvent(type: Self.upType(bit), point: lastPoint, button: Self.cgButton(bit))
            }
            pressedButtons = 0
        }

        for code in pressedKeys {
            postKeyEvent(code: code, down: false, flags: currentFlags())
        }
        pressedKeys.removeAll()

        for code in modifiers {
            var flags = currentFlags()
            if code == 56 || code == 60 { flags.remove(.maskShift) }
            if code == 59 || code == 62 { flags.remove(.maskControl) }
            if code == 58 || code == 61 { flags.remove(.maskAlternate) }
            if code == 55 || code == 54 { flags.remove(.maskCommand) }
            postKeyEvent(code: code, down: false, flags: flags)
        }
        modifiers.removeAll()
    }

    private func postKeyEvent(code: CGKeyCode, down: Bool, flags: CGEventFlags) {
        if verbose { log("input: posting key down=\(down)") }
        guard let cgEvent = CGEvent(keyboardEventSource: CGEventSource(stateID: .hidSystemState),
                                    virtualKey: code,
                                    keyDown: down)
        else {
            if verbose { log("input: key down=\(down) could not create a CGEvent") }
            return
        }
        cgEvent.flags = flags
        cgEvent.post(tap: .cghidEventTap)
        if verbose { log("input: posted key down=\(down) secure=\(Self.secureEventInputEnabled())") }
    }

    private func postUnicode(_ scalar: Unicode.Scalar, down: Bool) {
        guard let cgEvent = CGEvent(keyboardEventSource: CGEventSource(stateID: .hidSystemState),
                                    virtualKey: 0,
                                    keyDown: down)
        else {
            if verbose { log("input: unicode down=\(down) could not create a CGEvent") }
            return
        }
        var units = Array(String(scalar).utf16)
        if !units.isEmpty {
            cgEvent.keyboardSetUnicodeString(stringLength: units.count, unicodeString: &units)
        }
        cgEvent.flags = currentFlags()
        cgEvent.post(tap: .cghidEventTap)
        if verbose { log("input: posted unicode down=\(down) secure=\(Self.secureEventInputEnabled())") }
    }

    private func currentFlags() -> CGEventFlags {
        var flags: CGEventFlags = []
        if modifiers.contains(56) || modifiers.contains(60) { flags.insert(.maskShift) }
        if modifiers.contains(59) || modifiers.contains(62) { flags.insert(.maskControl) }
        if modifiers.contains(58) || modifiers.contains(61) { flags.insert(.maskAlternate) }
        if modifiers.contains(55) || modifiers.contains(54) { flags.insert(.maskCommand) }
        return flags
    }

    private func postMouseEvent(type: CGEventType, point: CGPoint, button: CGMouseButton) {
        if verbose { log("input: posting mouse type=\(type.rawValue)") }
        guard let cgEvent = CGEvent(mouseEventSource: CGEventSource(stateID: .hidSystemState),
                                    mouseType: type,
                                    mouseCursorPosition: point,
                                    mouseButton: button)
        else {
            if verbose { log("input: mouse type=\(type.rawValue) could not create a CGEvent") }
            return
        }
        if type == .otherMouseDown || type == .otherMouseUp || type == .otherMouseDragged {
            cgEvent.setIntegerValueField(.mouseEventButtonNumber, value: Int64(button.rawValue))
        }
        cgEvent.post(tap: .cghidEventTap)
        if verbose { log("input: posted mouse type=\(type.rawValue) at \(Int(point.x)),\(Int(point.y))") }
    }

    private func postScroll(dx: Int16, dy: Int16, point: CGPoint) {
        postMouseEvent(type: .mouseMoved, point: point, button: .left)
        guard let cgEvent = CGEvent(scrollWheelEvent2Source: CGEventSource(stateID: .hidSystemState),
                                    units: .pixel,
                                    wheelCount: 1,
                                    wheel1: Int32(dy),
                                    wheel2: Int32(dx),
                                    wheel3: 0)
        else {
            return
        }
        cgEvent.post(tap: .cghidEventTap)
    }

    private static func firstButton(_ bits: UInt8) -> UInt8? {
        if bits & MouseButton.left.rawValue != 0 { return MouseButton.left.rawValue }
        if bits & MouseButton.right.rawValue != 0 { return MouseButton.right.rawValue }
        if bits & MouseButton.middle.rawValue != 0 { return MouseButton.middle.rawValue }
        return nil
    }

    private static func cgButton(_ bit: UInt8) -> CGMouseButton {
        if bit == MouseButton.right.rawValue { return .right }
        if bit == MouseButton.middle.rawValue { return .center }
        return .left
    }

    private static func downType(_ bit: UInt8) -> CGEventType {
        if bit == MouseButton.right.rawValue { return .rightMouseDown }
        if bit == MouseButton.middle.rawValue { return .otherMouseDown }
        return .leftMouseDown
    }

    private static func upType(_ bit: UInt8) -> CGEventType {
        if bit == MouseButton.right.rawValue { return .rightMouseUp }
        if bit == MouseButton.middle.rawValue { return .otherMouseUp }
        return .leftMouseUp
    }

    private static func unicodeScalar(for keysym: UInt32) -> Unicode.Scalar? {
        var value = keysym
        if value & 0xFF00_0000 == 0x0100_0000 {
            value &= 0x00FF_FFFF
        }
        guard value >= 0x20, value <= 0x10FFFF else { return nil }
        return Unicode.Scalar(value)
    }

    private struct KeyMapping {
        let code: CGKeyCode
        let shift: Bool
    }

    private static let modifierCodes: Set<CGKeyCode> = [54, 55, 56, 57, 58, 59, 60, 61, 62]

    private static let keyMap: [UInt32: KeyMapping] = {
        var map: [UInt32: KeyMapping] = [:]
        func put(_ keysym: UInt32, _ code: CGKeyCode, shift: Bool = false) {
            map[keysym] = KeyMapping(code: code, shift: shift)
        }

        let letters: [(UInt32, CGKeyCode)] = [
            (0x61, 0), (0x73, 1), (0x64, 2), (0x66, 3), (0x68, 4), (0x67, 5),
            (0x7A, 6), (0x78, 7), (0x63, 8), (0x76, 9), (0x62, 11), (0x71, 12),
            (0x77, 13), (0x65, 14), (0x72, 15), (0x79, 16), (0x74, 17),
            (0x6F, 31), (0x75, 32), (0x69, 34), (0x70, 35), (0x6C, 37),
            (0x6A, 38), (0x6B, 40), (0x6E, 45), (0x6D, 46)
        ]
        for (lower, code) in letters {
            put(lower, code)
            put(lower - 0x20, code, shift: true)
        }

        let digits: [(UInt32, CGKeyCode)] = [
            (0x31, 18), (0x32, 19), (0x33, 20), (0x34, 21), (0x35, 23),
            (0x36, 22), (0x37, 26), (0x38, 28), (0x39, 25), (0x30, 29)
        ]
        for (keysym, code) in digits {
            put(keysym, code)
        }

        let shiftedDigits: [(UInt32, CGKeyCode)] = [
            (0x21, 18), (0x40, 19), (0x23, 20), (0x24, 21), (0x25, 23),
            (0x5E, 22), (0x26, 26), (0x2A, 28), (0x28, 25), (0x29, 29)
        ]
        for (keysym, code) in shiftedDigits {
            put(keysym, code, shift: true)
        }

        put(0x2D, 27); put(0x5F, 27, shift: true)
        put(0x3D, 24); put(0x2B, 24, shift: true)
        put(0x5B, 33); put(0x7B, 33, shift: true)
        put(0x5D, 30); put(0x7D, 30, shift: true)
        put(0x5C, 42); put(0x7C, 42, shift: true)
        put(0x3B, 41); put(0x3A, 41, shift: true)
        put(0x27, 39); put(0x22, 39, shift: true)
        put(0x2C, 43); put(0x3C, 43, shift: true)
        put(0x2E, 47); put(0x3E, 47, shift: true)
        put(0x2F, 44); put(0x3F, 44, shift: true)
        put(0x60, 50); put(0x7E, 50, shift: true)
        put(0x20, 49)

        put(0xFF08, 51)   // BackSpace
        put(0xFF09, 48)   // Tab
        put(0xFF0D, 36)   // Return
        put(0xFF1B, 53)   // Escape
        put(0xFF63, 114)  // Insert
        put(0xFFFF, 117)  // Delete
        put(0xFF50, 115)  // Home
        put(0xFF51, 123)  // Left
        put(0xFF52, 126)  // Up
        put(0xFF53, 124)  // Right
        put(0xFF54, 125)  // Down
        put(0xFF55, 116)  // Page_Up
        put(0xFF56, 121)  // Page_Down
        put(0xFF57, 119)  // End

        let functionKeys: [CGKeyCode] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111]
        for (index, code) in functionKeys.enumerated() {
            put(0xFFBE + UInt32(index), code)
        }

        put(0xFFE1, 56); put(0xFFE2, 60)   // Shift
        put(0xFFE3, 59); put(0xFFE4, 62)   // Control
        put(0xFFE7, 55); put(0xFFE8, 54)   // Command
        put(0xFFE9, 58); put(0xFFEA, 61)   // Option
        put(0xFFE5, 57)                    // Caps Lock
        put(0xFF7F, 71)                    // Num Lock / Clear

        return map
    }()
}
