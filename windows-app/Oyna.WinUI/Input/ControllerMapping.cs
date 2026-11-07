// The one controller mapping's Windows half (Phase 3 plan 05 M4).
//
// This file is deliberately free of Windows SDK types: it takes plain numbers
// and returns plain numbers, so the test project can compile it on any machine
// and the rules can be checked without a controller. `ControllerInput` is the
// only place that touches `Windows.Gaming.Input`.
//
// The mapping itself is not here. The DLL applies the radial deadzone, the
// trigger threshold and the Nintendo A/B swap (Phase 3 plan 05 M1), so this
// file only normalises what Windows reports into the shape the DLL expects:
// sticks -1..=1 with Y up, triggers 0..=1, buttons in the protocol's bit layout.

namespace Oyna.WinUI.Input;

/// One controller report, in the shape the DLL's `update_pad_raw` takes.
internal readonly record struct ControllerReading(
    uint Buttons,
    float LeftTrigger,
    float RightTrigger,
    float LeftStickX,
    float LeftStickY,
    float RightStickX,
    float RightStickY);

/// The protocol's button bits, as `crates/protocol/src/gamepad.rs` defines them.
internal static class PadButtons
{
    public const uint DpadUp = 0x0001;
    public const uint DpadDown = 0x0002;
    public const uint DpadLeft = 0x0004;
    public const uint DpadRight = 0x0008;
    public const uint Start = 0x0010;
    public const uint Back = 0x0020;
    public const uint LeftThumb = 0x0040;
    public const uint RightThumb = 0x0080;
    public const uint LeftShoulder = 0x0100;
    public const uint RightShoulder = 0x0200;
    public const uint A = 0x1000;
    public const uint B = 0x2000;
    public const uint X = 0x4000;
    public const uint Y = 0x8000;
    public const uint Guide = 1u << 16;
    public const uint Share = 1u << 17;
    public const uint Paddle1 = 1u << 18;
    public const uint Paddle2 = 1u << 19;
    public const uint Paddle3 = 1u << 20;
    public const uint Paddle4 = 1u << 21;
}

/// The pad kinds, as the DLL's `OYNA_PAD_KIND_*` values define them.
internal static class PadKinds
{
    public const byte Xbox = 0;
    public const byte PlayStation = 1;
    public const byte Switch = 2;
    public const byte Generic = 3;
    public const byte Touch = 4;
}

/// The Windows half of the shared controller mapping.
internal static class ControllerMapping
{
    /// Clamps a stick axis into `-1..=1`.
    ///
    /// Windows reports a hair past the range on some pads, and a NaN would make
    /// the DLL's deadzone produce a NaN total.
    public static float Axis(double value)
    {
        if (double.IsNaN(value))
        {
            return 0f;
        }
        return (float)Math.Clamp(value, -1.0, 1.0);
    }

    /// Clamps a trigger into `0..=1`.
    public static float Trigger(double value)
    {
        if (double.IsNaN(value))
        {
            return 0f;
        }
        return (float)Math.Clamp(value, 0.0, 1.0);
    }

    /// Builds the reading the DLL takes from the values Windows reports.
    ///
    /// `buttons` is the protocol's bit layout already; `ControllerInput` is what
    /// turns `GamepadButtons` into it, because that enum lives in the Windows
    /// SDK and this file must not.
    public static ControllerReading Reading(
        uint buttons,
        double leftTrigger,
        double rightTrigger,
        double leftStickX,
        double leftStickY,
        double rightStickX,
        double rightStickY) =>
        new(
            buttons,
            Trigger(leftTrigger),
            Trigger(rightTrigger),
            Axis(leftStickX),
            Axis(leftStickY),
            Axis(rightStickX),
            Axis(rightStickY));
}
