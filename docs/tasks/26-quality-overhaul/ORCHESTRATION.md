# Orchestration sheet (operator + Claude reviewer)

Roles: **you** relay between agents; **Claude (orchestrator)** reviews each finished branch;
**opencode agents** each implement one workstream in their own worktree.

Correction to README §3: `multi-viewer-hosts-and-android-host` is an ancestor of `master`
(master is 2 commits ahead), so `quality/base` is cut from **master**, not from that branch.

## 1. One-time setup (run in the main repo, PowerShell)

```powershell
git branch quality/base master
```

Per workstream (example WS-02; see table for the others):

```powershell
git worktree add ../orchardpane-ws02 -b quality/ws02-rfb-hardening quality/base
```

| WS | Branch | Worktree | Machine | Start in |
| :-- | :-- | :-- | :-- | :-- |
| 01 | quality/ws01-ci-tooling | ../orchardpane-ws01 | any | batch 2 (but merges first) |
| 02 | quality/ws02-rfb-hardening | ../orchardpane-ws02 | any | **batch 1** |
| 03 | quality/ws03-pairing-v2 | ../orchardpane-ws03 | any | batch 2 |
| 04 | quality/ws04-stream-transport | ../orchardpane-ws04 | any | **batch 1** |
| 05 | quality/ws05-windows-host | ../orchardpane-ws05 | **Windows PC** | **batch 1** |
| 06 | quality/ws06-tauri-shell | ../orchardpane-ws06 | any (Windows ok) | batch 2 |
| 07 | quality/ws07-native-video | ../orchardpane-ws07 | Windows + Mac parts | batch 2 |
| 08 | quality/ws08-ui-ipc | ../orchardpane-ws08 | any | **batch 1** |
| 09 | quality/ws09-swift | ../orchardpane-ws09 | **Mac** | batch 2 |
| 10 | quality/ws10-kotlin | ../orchardpane-ws10 | any (device tests on Mac) | batch 2 |

Batches are staggered because each worktree builds its own Rust `target/` (several GB each).
Optional: install `sccache`, and set `RUSTC_WRAPPER=sccache` in each agent's shell.
Do not share one `CARGO_TARGET_DIR`.

## 2. Prompt to paste into each opencode agent

Replace `NN`, `<branch>`, `<file>` from the table. Start the agent with its worktree as the
working directory.

```text
You are running workstream WS-NN of the OrchardPane quality overhaul.
Your working directory is a git worktree already on branch <branch>, based on quality/base.
Do not switch branches, do not touch other worktrees, do not push to master.

1. Read docs/tasks/26-quality-overhaul/AGENT_BRIEF.md and follow it exactly.
2. Read docs/tasks/26-quality-overhaul/<file>: that is your plan.
3. Read the FINDINGS.md rows assigned to WS-NN. Line numbers may have drifted; find code by symbol.
4. Edit only the paths your plan lists under "Owns". If a fix needs a change outside them,
   stop and record it under "Cross-workstream requests" in your report.
5. Re-verify every finding before fixing. If a finding is wrong, do not "fix" it: record it as disputed with the reason.
6. Test first: for each fix, write a test, run it, and confirm it FAILS on the unfixed code
   (keep the failing output), then fix and confirm it passes.
7. Commit in small steps, one finding/logical step per commit, imperative messages, finding IDs in the body.
   Do not commit target/, node_modules/, or build output. Do not rewrite or squash history.
8. Finish with every command in your plan's "Verify" section passing, plus AGENT_BRIEF section 4 gates.
   If a gate cannot run on this machine, say so and say what is unverified.
9. Do not open a PR and do not merge. When done, write your report to
   ../orchardpane-wsNN-report.md using the PR template in AGENT_BRIEF.md section 5
   (Summary, Findings table with test names + disputed reasons, Measurements, Shared-file edits,
   Cross-workstream requests, Not verified here). Add the output of
   `git diff --stat quality/base...HEAD` and the final gate results (pass/fail per command).
10. Never claim a gate passed that you did not run. Never edit tests to make them pass, never add
    #[allow]/eslint-disable/@Suppress to silence a gate unless the plan says so and you explain it in the report.
Then stop and tell the operator you are done.
```

Workstream-specific additions:

- **WS-03**: do phase 1 only (Rust crate + design doc). Phase 2 (Swift/Kotlin) is WS-03b, later.
- **WS-05**: Windows PC only. Stages A–E; commit per stage. If NVIDIA hardware is unavailable, say which paths are unverified.
- **WS-07 / WS-09**: say up front which parts need macOS; do not fake-verify them on Windows.
- **WS-01**: new CI checks that would fail on code other workstreams are fixing must start non-blocking (`continue-on-error`), per README §4.

## 3. How I review (when you say "WS-NN is done")

1. Scope: `git diff --stat quality/base...<branch>` only touches files under the WS "Owns".
2. Tests first: new tests must fail on `quality/base` without the fix. I check this by stashing the fix
   or checking out the test files onto base and running them.
3. Re-run the gates myself (fmt, clippy -D warnings, tests, UI typecheck/lint, check:ipc, plan-specific).
4. Read the diff against the findings: wire compat (OPV1/OPV2/RFB/OPA1/IPC), `MAX_*` before alloc,
   no blocking in async, bounded channels with a stated full-policy, SAFETY comments, no new unwrap/lints weakened.
5. Verdict: approve (I merge to `quality/base` with `--no-ff`, update FINDINGS.md) or a list of required fixes
   that you paste back to the agent.

Merge order: WS-01 first, then 02/04/05, then the rest. After each merge, tell open agents to
`git rebase quality/base` (conflicts expected only in `Cargo.lock` / `fuzz/Cargo.toml`: keep both sides).
Wave 2 (11, 12, 13, 03b) starts only after its prerequisites are merged; Wave 3 (14) last.
