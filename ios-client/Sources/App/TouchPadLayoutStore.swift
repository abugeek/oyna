import Foundation
import OynaStreamCore

/// Where the on-screen gamepad's layout is kept (plan 06 M3).
///
/// The schema, the defaults and the validation are Rust; this only stores the
/// JSON the shared layout writes and hands it back. A stored layout that this
/// build cannot read falls back to the default rather than leaving the person
/// with no gamepad, which is why `fromJson` is allowed to fail here.
enum TouchPadLayoutStore {
    private static let landscapeKey = "touchLayoutLandscape"
    private static let portraitKey = "touchLayoutPortrait"
    private static let rightSideKey = "touchRightSide"
    private static let scaleKey = "touchScale"

    /// The stored layout for an orientation, or the default when there is none.
    static func load(portrait: Bool) -> TouchLayoutHandle {
        let orientation: OrientationFfi = portrait ? .portrait : .landscape
        let key = portrait ? portraitKey : landscapeKey
        if let stored = UserDefaults.standard.string(forKey: key),
           let layout = try? TouchLayoutHandle.fromJson(text: stored) {
            return layout
        }
        return TouchLayoutHandle.defaultFor(orientation: orientation)
    }

    /// Stores a layout, so an edit survives the session.
    static func save(_ layout: TouchLayoutHandle) {
        let key = layout.orientation() == .portrait ? portraitKey : landscapeKey
        UserDefaults.standard.set(layout.toJson(), forKey: key)
    }

    /// The scale every control is drawn at, which is the larger-controls preset.
    ///
    /// One number rather than a second layout: a person who needs bigger targets
    /// should not lose the layout they arranged.
    static var scale: Int {
        get {
            let stored = UserDefaults.standard.integer(forKey: scaleKey)
            return stored == 0 ? 100 : stored
        }
        set { UserDefaults.standard.set(newValue, forKey: scaleKey) }
    }

    /// What the right half of the screen does.
    ///
    /// A right stick suits a game that reads one; relative mouse suits a
    /// mouse-look game, where a stick would be a second, worse pointer.
    static var rightSide: RightSideModeFfi {
        get {
            UserDefaults.standard.string(forKey: rightSideKey) == "mouse"
                ? .relativeMouse
                : .rightStick
        }
        set {
            UserDefaults.standard.set(newValue == .relativeMouse ? "mouse" : "stick", forKey: rightSideKey)
        }
    }
}

/// Whether the on-screen gamepad appears when no physical pad is attached.
///
/// On by default: a device with no controller is exactly the case the overlay
/// exists for. Turning it off is for a person who plays with a pad and does not
/// want the controls flashing up in the moment between detaching one and
/// attaching another.
enum TouchPadSetting {
    private static let key = "touchPadEnabled"

    static var isOn: Bool {
        get {
            // `object(forKey:)` rather than `bool(forKey:)`, so an unset key is
            // "off" rather than "on" — toggleable on demand from the toolbar.
            UserDefaults.standard.object(forKey: key) as? Bool ?? false
        }
        set { UserDefaults.standard.set(newValue, forKey: key) }
    }
}
