# Pairing emblem

The six-digit code is the primary check. The emblem is four slots that both
screens must draw from the same seed; it helps when two codes look alike or the
person cannot read the digits.

## Derivation (Rust, `orchardpane_core::Emblem`)

`emblem_seed` is 16 bytes from the pairing transcript. Slot `i` (0..3) uses byte
`i`:

- `shape = byte & 7`
- `color = (byte >> 3) & 7`

The remaining bytes are reserved.

## Shape indices

| index | shape | Unicode stand-in |
|---|---|---|
| 0 | circle | ● |
| 1 | square | ■ |
| 2 | triangle | ▲ |
| 3 | diamond | ◆ |
| 4 | pentagon | ⬟ |
| 5 | hexagon | ⬢ |
| 6 | star | ★ |
| 7 | plus | ✚ |

## Color indices

| index | color | hex |
|---|---|---|
| 0 | orange | #f97316 |
| 1 | yellow | #eab308 |
| 2 | green | #22c55e |
| 3 | cyan | #06b6d4 |
| 4 | blue | #3b82f6 |
| 5 | violet | #a855f7 |
| 6 | pink | #ec4899 |
| 7 | red | #ef4444 |

The desktop component uses the shape paths and hex colors directly. Android and
macOS draw the Unicode stand-ins with the same colors. The Windows host prints
the shape and color names (`star violet · plus orange`) because its system dialog
is text-only; the full drawn emblem is Phase 1 UI work.

## Test vector

Seed `1f2e3d4c5b6a7988a1b2c3d4e5f60718`:

- byte `1f` -> shape 7 (plus), color 3 (cyan)
- byte `2e` -> shape 6 (star), color 5 (violet)
- byte `3d` -> shape 5 (hexagon), color 7 (red)
- byte `4c` -> shape 4 (pentagon), color 1 (yellow)

So `shapes = [7, 6, 5, 4]` and `colors = [3, 5, 7, 1]`.

See `docs/design/emblem-vectors.json` for the machine-readable copy and the
Rust, Kotlin and Swift tests that assert it.
