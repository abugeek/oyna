# WS-14 — Decompose God Files & Apply Formatters

**Wave:** 3 · **Precondition:** no open branches touching the area being split or
formatted. Run it area by area: one PR per area, merged fast.

## Why last

Splitting a 2,947-line file or running a formatter rewrites nearly every line. Any
open branch in that area would get conflicts it can't reasonably resolve. Doing this
last, area by area, keeps the cost near zero.

## Part A: Decompose large files (one PR each, behavior-preserving)

| File | Lines | Split into (suggested; read the code first) |
| :--- | ---: | :--- |
| `ui/src/components/StreamView.tsx` | 2,947 | `useStreamSession` (connect and lifecycle), `useAudioPlayback`, `useInputCapture`, `StreamToolbar`, `StreamHud`, and a container component |
| `src-tauri/src/stream_client.rs` | 2,396 | `connect`/`handshake`, `reader`, `writer`, `audio`, `metrics` modules |
| `android-client/.../MainActivity.kt` | 2,205 | a ViewModel for session state, separate UI composables or fragments, a pairing flow |
| `crates/windows-host/src/capture.rs` | 2,188 | `dxgi_loop`, `wgc`, `pipeline`, `encoder_select`, `convert` (D3D11 converter) |
| `crates/rfb-protocol/src/server.rs` | 1,755 | `handshake`, `client_messages`, `encoders/{zrle,xor}`, `session` |
| `crates/oyna-transport/src/sender.rs` | 1,573 | `pacing`, `fec_send`, `socket` |
| `src-tauri/native-video/OynaNativeVideo.mm` | 1,483 | decoder, presenter, FFI shim |
| `ui/src/components/MacViewport.tsx` | 1,384 | `useWebGpuRenderer`, `useRfbInput`, file drop |

Rules:
- **Move code only**, with no logic changes in the same PR, so reviewers can check it
  with `git diff --color-moved`.
- Each PR leaves the tests and gates green. Add a characterization test first where
  coverage is thin.
- Target: no source file over about 800 lines, and no function over about 100 lines
  (warn level). Add `max-lines` to ESLint, and `too_many_lines` from clippy pedantic
  (already enabled through pedantic) stays on.

## Part B: Formatters (one commit per language, each added to `.git-blame-ignore-revs`)

| Language | Tool | Notes |
| :--- | :--- | :--- |
| TS/TSX/CSS/JSON | Prettier or Biome (pick one; Biome formats faster, Prettier has more editor support) | Width 100, matching `rustfmt` |
| Swift | `swift-format` (bundled with recent toolchains) | `.swift-format` from WS-09 |
| Kotlin | ktlint (via Spotless or the ktlint Gradle plugin) | |
| C++/ObjC++ | clang-format | `.clang-format` from WS-07 |
| Python | ruff format | already done for `scripts/` in WS-01 |

After each formatting commit, append its SHA to `.git-blame-ignore-revs`, and switch
the CI formatting check for that language to blocking. Run
`git config blame.ignoreRevsFile .git-blame-ignore-revs` locally.

## Part C: Final ratchet

- SwiftLint `force_unwrapping` and `force_try` → error (WS-09 left them as warnings).
- detekt and Android Lint baselines: delete the fixed entries, and aim for an empty baseline.
- ESLint `exactOptionalPropertyTypes` if WS-08 deferred it.
- Update `CLAUDE.md` and `.agent/rules/engineering-standards.md` with the final command
  list (including `swift test`, `./gradlew check` and `npm --prefix ui run test`) and
  the new rules from AGENT_BRIEF §3.
