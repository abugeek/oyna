# Agent Brief — rules for every Task 26 workstream

Read this before you touch code. It applies to every workstream (WS-01 … WS-14). If
your workstream plan conflicts with this brief, follow the plan and note the
conflict in your PR.

## 1. Ground rules

1. **Stay in your lane.** Edit only the paths your plan lists under **Owns**. Some files
   are shared but unowned: `Cargo.toml`, `Cargo.lock`, `package.json`,
   `crates/e2e-tests/**`, `CLAUDE.md`, `.agent/rules/*`. You may *add* to them (a
   dependency, a test, a rule line), but not restructure them. List every
   shared-file edit in your PR.
2. **Verify before you fix.** The audit's line numbers have drifted, and some of its
   claims are wrong ([TIPS.md §1](./TIPS.md)). For each finding:
   - find the code by symbol name
   - confirm the bug by reading the code, and by a failing test where you can
   - then fix it

   If the finding is wrong, record it as **disputed** in your PR, with the reason.
3. **Write the test first.** For every correctness or security fix, add a test that
   fails before the fix and passes after. For parsers, also add or extend a fuzz
   target.
4. **Don't change behavior beyond the fix.** No drive-by refactors, renames or
   reformatting. Formatter-wide rewrites belong to WS-14.
5. **Wire protocols stay byte-compatible.** OPV1, OPV2, RFB, OPA1 and the IPC
   contract stay compatible unless your plan says otherwise. A deliberate protocol
   change must be versioned (old peers keep working, or get a clear error), and you
   must call it out in the PR title with `[protocol]`.
6. **Don't touch signing, certificates or notarization.** That is deferred until close
   to the first release.
7. **Unsure about a tool or library version? Look it up.** Run `cargo search`,
   `npm view <pkg> version`, check the Gradle plugin portal, or read the tool's
   release page. The audit's version numbers are guesses. Pin exact versions in
   configs.

## 2. Project rules that already exist (still binding)

From `CLAUDE.md` and `.agent/rules/engineering-standards.md`:

- Crates under `crates/*` never depend on `tauri`.
- Every Tauri command and event is typed in `ui/src/types/ipc.ts`, and called only
  through `ipc()` / `onIpcEvent()`. `npm run check:ipc` must pass.
- Fire-and-forget IPC calls use `.catch(warnOnReject("name"))`.
- No `any` in TypeScript. No empty `catch {}`. No ignored `let _ =` on I/O or
  channels.
- No `unwrap()` / `expect()` / `panic!()` in library code (the workspace denies
  `unwrap_used` and `panic`). Tests may use them.
- Log with `tracing` macros and structured fields:
  `tracing::warn!(peer = %addr, error = %e, "...")`.
- Every `unsafe` block gets a `// SAFETY:` comment that states the invariant.

## 3. New rules this program adds (apply them in the code you touch)

**Untrusted input**
- Every length read from the network, a file or FFI is checked against a named
  `const MAX_*` **before** any allocation, `read_exact`, or decompression.
- Never clamp a length and then keep reading the same stream. Either reject the
  message (close the session), or read and discard the excess bytes.
- Use checked or saturating arithmetic on wire values (`checked_mul`, `try_from`),
  never `as` casts that can truncate.

**Async and concurrency**
- No blocking calls inside `async fn`: `std::thread::sleep`, `JoinHandle::join`,
  `std::sync::mpsc::recv*`, blocking file I/O, Win32 waits. Use
  `tokio::task::spawn_blocking` or a dedicated thread.
- Media and control paths use bounded channels. Decide explicitly what happens when
  the channel is full (drop the oldest frame, coalesce, or apply backpressure), and
  write that decision in a comment.
- Every network read that waits on a peer has a timeout. Use
  `tokio::time::timeout` in Rust, `soTimeout` or a coroutine `withTimeout` in Kotlin,
  and a deadline in Swift.
- Every spawned task, thread, listener, codec or GPU device has a defined owner and a
  teardown path. Cancel, then join, then release.

**Hot paths** (capture, encode, packetize, network, decode, render)
- No per-frame heap allocation in steady state. Reuse scratch buffers.
- No full-frame copies to compare or forward data. Borrow slices, or share with
  `Arc<[u8]>` / `Bytes`.
- Claim a performance win only with a benchmark or measurement. Put the numbers in
  your PR.

**Errors**
- Library crates return typed errors (`thiserror` enums). `String` errors and
  `Box<dyn Error>` are allowed only at the app edge (`src-tauri`, binaries).

## 4. Quality gates (run them before you open a PR)

Always run these, from your worktree root:

```bash
cargo fmt --all -- --check
```

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

```bash
cargo test --workspace --exclude orchardpane-tauri
```

```bash
npm --prefix ui run typecheck
```

```bash
npm --prefix ui run lint
```

```bash
npm run check:ipc
```

Your plan lists any extra gates for its language (`swift test`, `./gradlew check`,
clang-tidy, fuzz runs). If a gate can't run on this machine (for example Swift on
Windows), say so in the PR, and say where it was or still needs to be run.

## 5. Commits and the PR

- Use small commits, one finding or one logical step each. Write the message in the
  imperative mood ("Bound ClientCutText length before allocating"). Reference
  finding IDs in the body.
- Open the PR into `quality/base`, titled `WS-NN: <short summary>`.
- Use this PR description template:

```markdown
## Summary
<2–4 sentences: what changed and why>

## Findings
| ID | Status | Test |
| --- | --- | --- |
| RUST-01 | fixed | `server::tests::rejects_oversized_cut_text` |
| RUST-07 | disputed — <reason> | — |

## Measurements (if any)
<before → after, with the command used>

## Shared-file edits
<Cargo.toml: added `foo = "x.y"` to [workspace.dependencies]> or "none"

## Cross-workstream requests
<anything another WS must do; name the WS> or "none"

## Not verified here
<things that need a device / other OS / manual test>
```

## 5a. When you get stuck

- **The fix needs a file outside your lane.** Make the smallest change you can inside
  your lane (for example, add the API), and write up the other half under
  "Cross-workstream requests". Don't edit the other lane's file.
- **A gate fails on code you didn't touch.** Check whether it also fails on
  `quality/base`. If it does, note that in the PR and move on. Don't fix someone else's
  lane.
- **The fix needs real hardware you don't have.** Ship the change behind the existing
  code path where you can, keep the test that you *can* run, and list the device test
  under "Not verified here".
