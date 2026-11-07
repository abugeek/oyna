// The Windows half of the shared controller mapping (Phase 3 plan 05 M4).
//
// What is tested here is the *conversion*: what Windows reports, normalised into
// the shape the DLL's `update_pad_raw` takes. The mapping itself — the radial
// deadzone, the trigger threshold, the Nintendo A/B swap — lives in the DLL and
// is pinned by `crates/viewer/tests/gamepad_vectors.json`, so it is not
// re-implemented here and cannot drift.

using Oyna.WinUI.Input;
using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class ControllerMappingTests
{
    [Fact]
    public void A_stick_axis_is_clamped_and_a_nan_becomes_centre()
    {
        Assert.Equal(0.5f, ControllerMapping.Axis(0.5));
        Assert.Equal(-1f, ControllerMapping.Axis(-1.5));
        Assert.Equal(1f, ControllerMapping.Axis(1.5));
        Assert.Equal(0f, ControllerMapping.Axis(double.NaN));
        // The exact bounds survive, which is what makes a full deflection a
        // full deflection after the DLL's deadzone rescale.
        Assert.Equal(1f, ControllerMapping.Axis(1.0));
        Assert.Equal(-1f, ControllerMapping.Axis(-1.0));
    }

    [Fact]
    public void A_trigger_is_clamped_and_a_nan_becomes_zero()
    {
        Assert.Equal(0.25f, ControllerMapping.Trigger(0.25));
        Assert.Equal(0f, ControllerMapping.Trigger(-0.5));
        Assert.Equal(1f, ControllerMapping.Trigger(1.5));
        Assert.Equal(0f, ControllerMapping.Trigger(double.NaN));
    }

    [Fact]
    public void A_reading_carries_every_axis_through_the_clamp()
    {
        var reading = ControllerMapping.Reading(
            PadButtons.A | PadButtons.DpadUp,
            0.5,
            1.5,
            0.25,
            -0.25,
            -2.0,
            2.0);

        Assert.Equal(PadButtons.A | PadButtons.DpadUp, reading.Buttons);
        Assert.Equal(0.5f, reading.LeftTrigger);
        Assert.Equal(1f, reading.RightTrigger);
        Assert.Equal(0.25f, reading.LeftStickX);
        Assert.Equal(-0.25f, reading.LeftStickY);
        Assert.Equal(-1f, reading.RightStickX);
        Assert.Equal(1f, reading.RightStickY);
    }

    [Fact]
    public void The_button_bits_are_the_protocols()
    {
        // Pinned against `crates/protocol/src/gamepad.rs`. A shell that sent a
        // different layout would press the wrong button on the host.
        Assert.Equal(0x0001u, PadButtons.DpadUp);
        Assert.Equal(0x0002u, PadButtons.DpadDown);
        Assert.Equal(0x0004u, PadButtons.DpadLeft);
        Assert.Equal(0x0008u, PadButtons.DpadRight);
        Assert.Equal(0x0010u, PadButtons.Start);
        Assert.Equal(0x0020u, PadButtons.Back);
        Assert.Equal(0x0040u, PadButtons.LeftThumb);
        Assert.Equal(0x0080u, PadButtons.RightThumb);
        Assert.Equal(0x0100u, PadButtons.LeftShoulder);
        Assert.Equal(0x0200u, PadButtons.RightShoulder);
        Assert.Equal(0x1000u, PadButtons.A);
        Assert.Equal(0x2000u, PadButtons.B);
        Assert.Equal(0x4000u, PadButtons.X);
        Assert.Equal(0x8000u, PadButtons.Y);
        Assert.Equal(1u << 16, PadButtons.Guide);
        Assert.Equal(1u << 17, PadButtons.Share);
        Assert.Equal(1u << 18, PadButtons.Paddle1);
        Assert.Equal(1u << 21, PadButtons.Paddle4);
    }

    [Fact]
    public void The_pad_kinds_are_the_dlls()
    {
        // Pinned against `OYNA_PAD_KIND_*` in `oyna_win_ffi.h`.
        Assert.Equal(0, PadKinds.Xbox);
        Assert.Equal(1, PadKinds.PlayStation);
        Assert.Equal(2, PadKinds.Switch);
        Assert.Equal(3, PadKinds.Generic);
        Assert.Equal(4, PadKinds.Touch);
    }

    [Fact]
    public void A_neutral_reading_is_all_zero()
    {
        var reading = ControllerMapping.Reading(0, 0, 0, 0, 0, 0, 0);
        Assert.Equal(0u, reading.Buttons);
        Assert.Equal(0f, reading.LeftTrigger);
        Assert.Equal(0f, reading.RightTrigger);
        Assert.Equal(0f, reading.LeftStickX);
        Assert.Equal(0f, reading.LeftStickY);
        Assert.Equal(0f, reading.RightStickX);
        Assert.Equal(0f, reading.RightStickY);
    }
}
