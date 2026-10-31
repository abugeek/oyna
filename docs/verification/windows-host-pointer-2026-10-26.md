# Pointer input: four bugs found by code review (2026-10-26)

Found while looking for the "pointer anomalies at some coordinates" noted earlier. All
were fixed and unit-tested. Neither was tried with real input: the owner asked that no
synthetic mouse input be sent to this PC's real desktop, so the effect on a live
desktop is unverified.

## 1. Right and middle buttons were swapped

The OynaStream mouse packet uses `1 left, 2 right, 4 middle`
(`macos-host/PROTOCOL.md`). `input-injector` follows the VNC convention
(`1 left, 2 middle, 4 right`) because the RFB host shares it. The Windows stream host
(`crates/windows-host/src/host.rs`) passed the mask through unchanged, so a right click
from any stream viewer arrived as a middle click and the reverse. `rfb_buttons` now
converts the mask on both the absolute and the relative (pointer-lock) path; a unit test
covers the mapping.

## 2. Absolute position could land one pixel off

`inject_pointer` normalised to the 0..65535 range with `pixel * 65535 / span`. Windows
turns that value back into a pixel by scaling with `span / 65536`, so some pixels came
back one short, most noticeably near the far edge of a wide or multi-monitor desktop.
`normalize_axis` (`crates/input-injector/src/lib.rs`) aims a quarter of the way into the
pixel, which lands on the intended pixel whether Windows floors or rounds. A test
sweeps every pixel of nine desktop widths (800 to 11520) under both conversions, and
another shows the old formula missed pixels at 3840 wide.

## 3. Android viewer sent the VNC order for a physical mouse

`MainActivity.hostButtonMask` mapped `BUTTON_TERTIARY` (middle) to 2 and
`BUTTON_SECONDARY` (right) to 4, the VNC order, though the stream protocol (and the macOS
host's `MouseButton`) uses 2 = right, 4 = middle. A mouse attached to an Android viewer
therefore swapped right and middle against the macOS host as well. Fixed to the protocol
order; the Kotlin compiles, but it was not run with a mouse attached. The desktop tile
and the iOS viewer (left button only) were already consistent with the protocol.

## 4. Wheel size was ignored

The Windows host sent one fixed 120-unit notch per scroll event whatever the delta, so
smooth (trackpad or touch) scrolling from any viewer was coarse and a large fling scrolled
no further than a click. `inject_scroll` and `wheel_units`
(`crates/input-injector/src/lib.rs`) now pass the stream's pixel delta through at one
wheel unit per pixel, capped at ten notches, on both the normal and the pointer-lock path.
The desktop tile's 120-pixel notch is still exactly one notch. Unit-tested; not tried
with real input. The RFB host keeps its fixed notch (the VNC protocol has no magnitude).

## Still open

- If the anomaly you saw was larger than one pixel, it has another cause (for example DPI
  virtualisation of `GetSystemMetrics`); reproduce it with `send_oyna_pointer` on a
  spare machine or a virtual desktop.
