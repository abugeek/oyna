# Task 26 — Codebase Quality Overhaul (A to Z)

This is the program plan for raising OrchardPane's code quality across every language
in the repo. It turns a long external audit (Gemini 4 Argon, 2026-10-27) into
**independent workstreams**. Each agent runs one workstream in its own git worktree
and branch, so several agents can work in parallel without touching the same files.

The plan has five parts:

| File | What it is |
| :--- | :--- |
| `README.md` (this file) | Overview, audit summary, workstream map, waves, worktree setup, merge order |
| [`AGENT_BRIEF.md`](./AGENT_BRIEF.md) | Shared rules every agent reads before starting |
| [`FINDINGS.md`](./FINDINGS.md) | Every audit finding with its verification status and owning workstream |
| `wsNN-*.md` | One plan per workstream: scope, owned files, steps, tests, exit criteria |
| [`TIPS.md`](./TIPS.md) | Where the audit was wrong, and practical advice for running the program |

---

## 1. The audit in short

The audit is mostly right about **what** is broken, sometimes wrong about **how to fix
it**, and its tool configs need trimming before use. The hand check on 2026-10-27
confirmed most of the Critical and High findings. Three of its claims were wrong or
overstated (see [TIPS.md §1](./TIPS.md)).

**Real problems, worst first:**

1. **A remote client can crash the host.** RFB `ClientCutText` and `FileChunk` allocate
   `vec![0u8; len]` from an untrusted `u32`. The tile decoder trusts a wire-supplied
   decompressed size. With `panic = "abort"`, a single packet can kill the host.
2. **PIN pairing can be attacked by anyone on the same LAN.** During PIN pairing the
   client accepts any TLS certificate, then sends `SHA256(pin)`. An attacker in the
   middle can relay it, or recover the 6-digit PIN offline in milliseconds. The fix
   Gemini proposed (an HMAC bound to the certificate) does **not** stop the offline
   brute force. The plan uses a PAKE instead (WS-03).
3. **The Windows host crashes on any machine without NVIDIA.**
   `Session::open_dx` calls `nvenc_init().unwrap()` before the WMF fallback can run.
4. **An RFB stream can be desynchronized.** The server shortens a control-message read
   to 64 KiB but never discards the remaining bytes. The leftover attacker bytes are
   then parsed as new messages, which lets a view-only guest inject input.
5. **Wasted CPU, and leaks.** The DXGI capture loop polls with a 0 ms timeout and never
   sleeps. Two `Vec`s are allocated per tile per frame. Full frames are cloned. The WMF
   encoder leaks COM objects.
6. **Concurrency bugs in native code.** The C++ and ObjC++ decoders have data races.
   On Android, `closeSocket()` can wait on the main thread for a lock that a blocking
   write holds, which can cause an ANR. MediaCodec is released while worker threads
   are still running.
7. **Missing backpressure.** The Tauri shell uses unbounded channels for decoded
   frames. Several handshakes and reads have no timeout, so 4 idle sockets fill every
   viewer slot.
8. **UI problems.** React re-renders on every decoded frame. Encoded frames queued
   before the decoder is configured are never replayed. A WebGPU device leaks on
   unmount. `StreamView.tsx` has mojibake strings and is 2,947 lines long.
9. **Duplicated protocol code.** OPV1 framing is written separately in Rust, Swift (×2)
   and Kotlin (×2), with nothing checking that the copies agree.
10. **Tooling gaps.** No Swift, Kotlin, C++ or Python linters. CI actions are not
    pinned and have no `permissions:` block. `check-ipc.mjs` only checks one direction.

**What's already good (keep it):** domain crates really don't depend on Tauri. The
workspace already denies `unsafe_code`, `clippy::all`, `unwrap_used` and `panic`. IPC
is typed. There are fuzz targets for the transport. Gemini's lint table would
*loosen* some of these, so don't paste it in as-is.

---

## 2. Workstreams

### Wave 1: start all of these in parallel today

Each workstream owns a disjoint set of paths. "Owns" means only that workstream edits
those files during Wave 1.

| WS | Plan | Owns (exclusive) | Findings | Size |
| :--- | :--- | :--- | :--- | :--- |
| **01** | [CI, repo tooling & scripts](./ws01-ci-repo-tooling-and-scripts.md) | `.github/**`, `deny.toml`, `clippy.toml`, `.editorconfig`, `lefthook.yml`, `.gitleaks.toml`, `ruff.toml`, `scripts/**` except `check-ipc.mjs` | CI-01, SCRIPT-02, TOOL-01/03 | M |
| **02** | [RFB protocol hardening](./ws02-rfb-protocol-hardening.md) | `crates/rfb-protocol/**`, `fuzz/fuzz_targets/rfb_*.rs` | RUST-01, 07, 08, 10 (RFB part) | M |
| **03** | [Pairing v2 (PAKE + channel binding)](./ws03-pairing-v2-pake.md) | `crates/pairing/**`, `docs/design/pairing-v2.md` | RUST-03 | L (2 phases) |
| **04** | [Stream/transport hardening & perf](./ws04-stream-transport-hardening-and-perf.md) | `crates/orchard-stream/**`, `crates/orchard-transport/src/**`, `crates/stream-policy/**`, `fuzz/Cargo.toml`, other new `fuzz/fuzz_targets/*` | RUST-04, 05, 09, PERF-5 | M |
| **05** | [Windows host, capture & NVENC](./ws05-windows-host-capture-nvenc.md) | `crates/windows-host/**`, `crates/screen-capture/**`, `crates/input-injector/**`, `third_party/nvenc/**` | RUST-02, 06, 10 (host part), 11, 12, 13, 14 | L |
| **06** | [Tauri shell & discovery](./ws06-tauri-shell-and-discovery.md) | `src-tauri/src/{main,session,stream_client,host,storage,app_log,win_keyboard_hook}.rs`, `crates/bonjour-discovery/**`, `crates/mac-input-bridge/**` | TAURI-01, 02, 03, RUST-11 (discovery) | M |
| **07** | [Native video C++/ObjC++](./ws07-native-video-cpp-objc.md) | `src-tauri/native-video*/**`, `src-tauri/src/native_video*.rs`, `src-tauri/build.rs`, `crates/orchard-transport/include/**`, `macos-host/Sources/COPV2/**`, `.clang-format`, `.clang-tidy` | CPP-01..04, TOOL-04 | M |
| **08** | [UI (React/TS) & IPC contract](./ws08-ui-react-and-ipc.md) | `ui/**`, `scripts/check-ipc.mjs` | UI-01..04, SCRIPT-01, TOOL-02 | M |
| **09** | [Apple / Swift](./ws09-apple-swift.md) | `macos-host/**` except `COPV2`, `apple-client-core/**` except pairing files, `macos-client/**`, `docs/ios-client/**`, `.swiftlint.yml`, `.swift-format` | SWIFT-01..05 | M |
| **10** | [Android / Kotlin](./ws10-android-kotlin.md) | `android-client/**` except `PairingKey.kt`/`PairingStore.kt` | KOTLIN-01..04 | M |

### Wave 2: start once the listed Wave 1 branches have merged

| WS | Plan | Needs merged first | Size |
| :--- | :--- | :--- | :--- |
| **11** | [Rust lint ratchet & edition 2024](./ws11-rust-lint-ratchet-and-edition.md) | 02, 04, 05, 06, 07 | M |
| **12** | [One protocol source of truth & conformance vectors](./ws12-protocol-single-source-and-conformance.md) | 04, 05, 06, 09, 10 | L |
| **13** | [End-to-end latency observability & benchmarks](./ws13-latency-observability-and-benchmarks.md) | 04, 05, 06 (09/10 for the client spans) | M |
| **03b** | Pairing v2: Swift + Kotlin ports (phase 2 of [WS-03](./ws03-pairing-v2-pake.md)) | 03 (phase 1), 09, 10 | M |

### Wave 3: needs a quiet repo (no open branches in the area)

| WS | Plan | Why it waits |
| :--- | :--- | :--- |
| **14** | [Decompose god files & apply formatters](./ws14-decompose-and-format.md) | Splitting `StreamView.tsx` (2,947 lines), `MainActivity.kt`, `capture.rs` and others, and running Biome, swift-format, ktlint and clang-format, rewrites whole files. That would conflict with every open branch. |

```mermaid
flowchart LR
  subgraph W1[Wave 1 — parallel]
    WS01[01 CI & tooling]
    WS02[02 RFB hardening]
    WS03[03 Pairing v2 Rust]
    WS04[04 Stream/transport]
    WS05[05 Windows host]
    WS06[06 Tauri shell]
    WS07[07 Native video]
    WS08[08 UI & IPC]
    WS09[09 Swift]
    WS10[10 Kotlin]
  end
  subgraph W2[Wave 2]
    WS11[11 Lint ratchet + edition 2024]
    WS12[12 Protocol SSOT + conformance]
    WS13[13 Latency observability]
    WS03b[03b Pairing v2 Swift/Kotlin]
  end
  WS14[14 Decompose + formatters]
  WS02 & WS04 & WS05 & WS06 & WS07 --> WS11
  WS04 & WS05 & WS06 & WS09 & WS10 --> WS12
  WS04 & WS05 & WS06 --> WS13
  WS03 & WS09 & WS10 --> WS03b
  W2 --> WS14
```

### If you have fewer than 10 agents

Run the workstreams in this order. Each pair below shares no files, so one agent can
take both, one after the other.

| Agents | Grouping |
| :--- | :--- |
| 3 | A: 02 → 04 → 03  ·  B: 05 → 06 → 07  ·  C: 08 → 09 → 10 → 01 |
| 5 | A: 02 → 03  ·  B: 04 → 01  ·  C: 05  ·  D: 06 → 07  ·  E: 08, then 09/10 |
| 10 | one workstream each |

Security first: if you can only start one agent today, start **WS-02**, then
**WS-05** (the crash on non-NVIDIA machines), then **WS-03**.

---

## 3. Worktree and branch setup

All workstreams branch from one integration branch, `quality/base`, created from the
current tip of `multi-viewer-hosts-and-android-host`. That branch is ahead of `master`,
so branching from `master` would start every agent on stale code.

```bash
git switch multi-viewer-hosts-and-android-host
```

```bash
git branch quality/base
```

Then create one worktree per workstream, as a sibling folder of the repo:

```bash
git worktree add ../orchardpane-ws02 -b quality/ws02-rfb-hardening quality/base
```

Branch names to use:

| WS | Branch | Worktree folder |
| :--- | :--- | :--- |
| 01 | `quality/ws01-ci-tooling` | `../orchardpane-ws01` |
| 02 | `quality/ws02-rfb-hardening` | `../orchardpane-ws02` |
| 03 | `quality/ws03-pairing-v2` | `../orchardpane-ws03` |
| 04 | `quality/ws04-stream-transport` | `../orchardpane-ws04` |
| 05 | `quality/ws05-windows-host` | `../orchardpane-ws05` |
| 06 | `quality/ws06-tauri-shell` | `../orchardpane-ws06` |
| 07 | `quality/ws07-native-video` | `../orchardpane-ws07` |
| 08 | `quality/ws08-ui-ipc` | `../orchardpane-ws08` |
| 09 | `quality/ws09-swift` | `../orchardpane-ws09` |
| 10 | `quality/ws10-kotlin` | `../orchardpane-ws10` |

If you use the Claude desktop app, a new session with a worktree does this for you.
Point each session at `quality/base` as the base branch.

**Build cache.** Each worktree gets its own `target/`, so 10 cold Rust builds will
compete for disk and CPU. Installing `sccache` and setting `RUSTC_WRAPPER=sccache`
shares compiled dependencies across worktrees. Don't point all worktrees at one
`CARGO_TARGET_DIR`: parallel builds would block each other on the lock.

**Platform split.** WS-09 (Swift) and the macOS parts of WS-07 need the Mac. WS-10
(Kotlin) builds anywhere, but device tests need the phone attached to the Mac (see the
real-device rig notes). WS-05 and the Windows parts of WS-07 need this Windows PC.

---

## 4. Merge order and integration

1. Each workstream opens a PR into **`quality/base`** (not `master`).
2. Merge in this order. Lower-numbered rows go first because later ones rebase onto them:
   1. **WS-01**: the CI gates land first, so later PRs run under them. Its new checks
      start as non-blocking where they would fail on code that other workstreams are
      still fixing.
   2. **WS-02, WS-04, WS-05**: the security fixes, in whatever order they finish.
   3. **WS-06, WS-07, WS-08, WS-09, WS-10, WS-03**: in whatever order they finish.
3. After each merge, everyone still open rebases onto `quality/base` (or merges it in).
   Conflicts should be rare because ownership is exclusive. Expect them only in
   `Cargo.lock` and `fuzz/Cargo.toml`. Both are append-only, so keep both sides.
4. Start Wave 2 when its prerequisites have merged.
5. After Wave 3, open one PR from `quality/base` → `master`, and run the real-device
   smoke tests (`scripts/smoke-real-device.ps1`, `scripts/smoke-ios-real-device.sh`,
   `scripts/multi-viewer-smoke.py`) before merging it.

**Shared files that nobody owns** (`Cargo.toml`, `Cargo.lock`, `package.json`,
`CLAUDE.md`, `.agent/rules/engineering-standards.md`, and this folder): edit them only
to add something, never to restructure. List the edit in your PR description. Changes
to `[workspace.lints]` are reserved for WS-11.

---

## 5. Starting an agent

Paste this into each agent, replacing `NN` and the file name:

```text
You are running workstream WS-NN of the OrchardPane quality overhaul.
Your worktree is already on branch quality/wsNN-... based on quality/base.

1. Read docs/tasks/26-quality-overhaul/AGENT_BRIEF.md and follow it exactly.
2. Read docs/tasks/26-quality-overhaul/wsNN-<name>.md: that is your plan.
3. Read the FINDINGS.md rows assigned to WS-NN. Line numbers there are hints and may
   have drifted, so find the code by symbol name.
4. Edit only the paths your plan lists under "Owns". If a fix needs a change outside
   them, stop and write it up under "Cross-workstream requests" in your PR description.
5. Re-verify each finding before fixing it. If a finding is wrong, don't "fix" it.
   Record why in your PR.
6. Finish with every command in your plan's "Verify" section passing. Open a PR into
   quality/base with the summary format from AGENT_BRIEF.md.
```

---

## 6. Definition of done for the whole program

- Every Critical and High row in [FINDINGS.md](./FINDINGS.md) is fixed with a
  regression test, or marked disputed with a reason.
- Every untrusted parser has a fuzz target. Each target runs for at least 60 s in CI
  without a crash, out-of-memory error or timeout.
- Rust: `cargo clippy --workspace --all-targets -- -D warnings` passes with the
  WS-11 lint set. No crate-level `allow(clippy::undocumented_unsafe_blocks)` remains.
  No `unbounded_channel` remains on media or control paths.
- UI: strict ESLint (type-checked) and the stricter `tsconfig` flags pass. Vitest
  covers `lib/` and the IPC wrappers.
- Swift builds in Swift 6 language mode with SwiftLint clean. Kotlin passes detekt and
  ktlint. C++ passes clang-tidy, and its tests are clean under ASan and UBSan.
- OPV1/OPV2 conformance vectors pass in Rust, Swift and Kotlin.
- A latency budget for each stage (capture → present) is measured and recorded in
  `docs/verification/`, with a before/after comparison.
- The real-device smoke tests pass on Windows → macOS, macOS → Windows,
  Android ↔ desktop, and iOS.
