# A pairing QR code: 01-M4

**Date:** 2026-11-07
**Plan:** [01 — Phase 2 close-out](../plans/phase-3/01-phase-2-close-out.md), 01-M4
**Commit:** `d72a5b8a`

The plan's check is "QR round-trip unit test (encode → decode → same URI)" and
the rig check is "phone camera pairs from the PC screen".

`QrMatrix::generate` already existed in `crates/core` and **nothing drew it**, so
pairing was always the six-digit comparison. Same shape of gap as `SET_DISPLAY`
and `CursorUpdate` were.

## The round trip

`rqrr` is a dev-dependency of `oyna-core`, so the test decodes what it encoded
rather than asserting on the encoder's own output:

1. Build a real `ScanPayload` — offer id, secret, key tag, one address.
2. `payload.qr(None)` → the matrix.
3. Render it the way a shell does: one module per `scale` pixels, a `quiet`-module
   light border, black on white.
4. `rqrr::PreparedImage::prepare_from_greyscale` → `detect_grids` → `decode`.
5. Assert the decoded string is the URI, and that parsing it gives back the same
   payload.

Two tests: one with a custom base URL (`https://oyna.app/p#…`) and one with the
default `oyna://p#…` scheme, because the two produce different lengths and
therefore different QR versions.

## One matrix, two shells

`ScanPayload::qr(base_url)` is the only place a matrix comes from, so the Mac and
the PC cannot draw different codes. A test pins that it equals
`QrMatrix::generate(&payload.encode(base_url))`.

## The offer is held, not created per draw

`HostEngine::open_scan_offer` creates the offer and returns the code;
`scan_offer_qr` redraws from the offer that is open. The distinction matters: the
offer's secret is what the host verifies a scanning phone's proof against, so an
offer created and dropped per draw would make every code already on screen
useless.

The offer rotates every 30 s, so `scan_offer_qr` calls `rotate_if_due` first. A
code that has rotated is a code a phone would refuse.

## The Mac sheet

`QrCodeView` draws the modules with `Canvas`, whole pixels per module so a module
is never a blurry half-pixel, and four modules of quiet zone, which is what the
specification asks for and what a camera needs to find the finder patterns
against a dark window.

It takes a `QrModules` value, not an FFI type: the engine's `QrCode` and the
core's `QrMatrixInfo` are the same thing, and a view that named one of them would
have to change when the other did.

`PairingWindow` shows the code when the host can make one and falls back to the
six-digit wording when it cannot. A host that cannot draw a code still pairs.

## Verification

| Check | Mac | Rig (`win-pc`) |
|---|---|---|
| `cargo fmt --all -- --check` | clean | — |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean | clean (`--exclude oyna-tauri`) |
| `cargo test --workspace --exclude oyna-tauri` | 1209 passed, 0 failed | 1124 passed, 0 failed |
| `swift build` (`macos-host`) | clean | — |
| `swiftc -typecheck` over `HostApp` + `Engine` | clean | — |

The Mac App is an Xcode project whose `OynaStreamCore` package dependency does
not resolve in this checkout (`Unable to resolve module dependency`), so the App
was typechecked directly with `swiftc` against the SwiftPM-built modules rather
than through `xcodebuild`. That is a pre-existing environment problem, not this
change: `swift build` in `macos-host/` compiles `OynaHostKit`, which is where the
Rust-facing code lives.

## Still open

- **The WinUI half is not done.** Its pairing sheet is the comparison flow
  ("Add this device?", six digits, four shapes); a scan flow there is a new sheet
  and an ABI bump for `oyna-win-ffi`, which has no QR export. The Rust side and
  the Mac side are ready for it.
- **The rig check is owed:** "phone camera pairs from the PC screen". It needs a
  phone and a running host.
- **The offer is not verified end to end.** `ScanOfferManager::verify_proof` is
  tested in `crates/core`, but nothing in the host calls it yet: the listener
  would have to accept a scan-initiated pairing. That is the other half of the
  scan flow.
