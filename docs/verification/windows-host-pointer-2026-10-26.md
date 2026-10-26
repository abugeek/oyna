# Windows host pointer: two bugs found by code review (2026-10-26)

Found while looking for the "pointer anomalies at some coordinates" noted earlier. Both
were fixed and unit-tested. Neither was tried with real input: the owner asked that no
synthetic mouse input be sent to this PC's real desktop, so the effect on a live
desktop is unverified.

## 1. Right and middle buttons were swapped

The OrchardStream mouse packet uses `1 left, 2 right, 4 middle`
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

## Still open

- Mouse wheel: each scroll event sends one fixed 120-unit notch whatever the delta, so
  smooth trackpad scrolling is coarse.
- If the anomaly you saw was larger than one pixel, it has another cause (for example DPI
  virtualisation of `GetSystemMetrics`); reproduce it with `send_orchard_pointer` on a
  spare machine or a virtual desktop.
