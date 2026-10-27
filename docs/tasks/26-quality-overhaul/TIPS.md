# Tips, Corrections & Suggestions

## 1. Where the Gemini audit is wrong or risky (don't apply these as written)

| Audit claim or snippet | Problem | Do instead |
| :--- | :--- | :--- |
| RUST-03 fix: "send `HMAC(pin_token, server_cert_sha256)`, so a MITM can't brute-force the PIN" | The MITM still receives an HMAC keyed by a 10⁶-value secret. It tries every PIN offline in milliseconds. Binding stops *relay*, not *guessing*. | A PAKE (CPace / SPAKE2) bound to the observed certificate hash. See WS-03. |
| SWIFT-03: "`fps <= 60` guard freezes video above 60 fps" | `Server.swift` only creates a `FramePacer` when `steadyCadence && fps <= 60`. Above 60, frames come from the capture callbacks. The guard is deliberate. | Leave it, and add an explanatory comment. |
| SWIFT-01: "unaligned `storeBytes(of:as: UInt32.self)` traps" | Since Swift 5.7 (SE-0349), raw-pointer `storeBytes` allows unaligned stores. | Fix only the non-contiguous `CMBlockBuffer` read. |
| UI-03: "18 empty `catch {}` blocks" | They have bodies or comments (17 in `StreamView.tsx`). ESLint `no-empty` already passes. | Review each one. Keep deliberate ones, and narrow or log the rest. |
| §2.1 `[workspace.lints]` table | Sets `unsafe_code = "warn"` and `clippy::all = "warn"`, both **weaker** than today's `deny`. Turns on `nursery` and `cargo` wholesale, which is noisy and unstable. | WS-11's curated table: add lints one per commit, and keep the existing denies. |
| §2.1 `deny.toml` "layering" | `wrappers = []` with a comment does nothing. | `[[bans.deny]] name = "tauri", wrappers = ["orchardpane-tauri"]` (WS-01). |
| §2.1 `rustfmt.toml` `newline_style = "Unix"` | On a Windows-first repo with git autocrlf this can churn every file. | Leave line endings to `.gitattributes`. |
| §2.3 `Package.swift` with `swift-tools-version: 6.0` | `apple-client-core` already declares 6.4. This would be a downgrade. | Keep the tools version. Enable the language mode per target. |
| Assumed tool versions (TS 5.8, ESLint 9, Kotlin 2.1, cargo-deny 0.16, Biome 1.9, SwiftLint 0.58, detekt 1.23) | These look like early-2025 numbers, not late 2026. | Look up current versions when you configure (`npm view`, `cargo search`, release pages), and pin exactly. |
| Code snippets (for example `ZstdDeltaTileDecoder::new(64*64*4)`) | Some don't match the real APIs (`decode_tile(&self, payload, prev_rgba)`). | Treat the audit's code as sketches. Compile against the real code. |
| "Phase 0–3 in 15 days" | Optimistic for 4 languages, 3 operating systems and device testing. | Plan on Wave 1 taking 1–2 weeks with parallel agents, and Waves 2–3 another 1–2 weeks. |

## 2. Running the program with multiple agents

- **You are the integrator.** Agents report finding status in their PR description.
  *You* update `FINDINGS.md` when you merge. If 10 agents edit one table, it conflicts
  every time.
- **Review the tests first.** For each PR, read the new tests before the fix. A test
  that would pass without the fix proves nothing. Ask the agent to show that it fails
  on `quality/base`.
- **Check the scope.** `git diff --stat quality/base...` should only list files in that
  workstream's "Owns". Anything else needs a reason in the PR.
- **Small PRs merge.** If a workstream PR grows past about 1,500 changed lines (not
  counting formatting), ask the agent to split it by stage (WS-05's A–E stages exist
  for this).
- **Plan device time.** WS-05, WS-07, WS-09 and WS-10 all end with real-device checks.
  Batch them: one session where you run all the smoke scripts for every merged
  workstream, rather than ten interruptions.
- **Build cost.** 10 worktrees × a cold Rust build is a lot of disk (each `target/` can
  reach several GB) and CPU. `sccache`, or starting agents in staggered batches of 3–4,
  helps. `git worktree remove` each finished worktree.
- **Run `/code-review`** on each workstream branch before merging. A second agent
  reviewing the first agent's work catches a surprising amount.
- **Rebase often.** After each merge into `quality/base`, tell the open agents to
  rebase. Conflicts stay tiny if they're resolved daily.

## 3. Suggestions beyond the audit

1. **Write a threat model** (`docs/design/threat-model.md`, half a page). It should
   cover: who is on the LAN, what a malicious viewer can send, what a malicious host
   can send, what pairing protects, and what it doesn't. Most of the Critical findings
   come from not having written this down. WS-03 is the natural place to start it.
2. **Property-based tests** (`proptest`) for every codec: `decode(encode(x)) == x`
   for tile codecs, FEC (with any k of n shards), OPV1 packets, and RFB rect
   encoders. They're cheap, and they find edge cases that unit tests miss.
3. **Mutation testing** (`cargo-mutants`) on the parser crates, once WS-02 and WS-04
   land. It shows which checks have no test that would notice their removal. Run it on
   a schedule, not per PR.
4. **Miri** on the pure crates (`orchard-stream`, `orchard-transport` packet and
   reassembler code, `stream-policy`) in a nightly CI job. It finds undefined behavior
   in the `unsafe` code that WS-05 and WS-07 are documenting.
5. **Decision records.** Add short ADRs (`docs/adr/NNNN-title.md`) for the choices this
   program makes: the PAKE choice, the full-channel policy for frames, edition 2024, and
   generated vs. hand-written protocol code. Future agents (and future you) will ask "why".
6. **Write the rules where agents read them.** When the program ends (WS-14 part C),
   fold AGENT_BRIEF §3 into `CLAUDE.md` and `.agent/rules/engineering-standards.md`.
   Then every future agent session follows the bounds, timeout and backpressure rules
   by default, and the codebase doesn't drift back.
7. **Crash visibility.** With `panic = "abort"`, a host crash leaves nothing behind but
   a dead process. Consider a panic hook that logs the panic message and location
   through `tracing` before aborting (it costs almost nothing). On Windows, also
   consider a minidump. It helps when real users hit edge cases that the fuzzers
   missed.
8. **Don't optimize without the WS-13 numbers.** After Wave 1, the biggest remaining
   latency source may not be in code at all. On the test rig, Bluetooth coexistence
   causes regular Wi-Fi stalls. Measure before choosing the next optimization.
