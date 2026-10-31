---
name: phase-1-driver
description: Drive the Oyna Phase 1 plan set (docs/plans/phase-1) to completion. Use when starting, resuming, or reporting on any Phase 1 milestone, when deciding what to build next, or when a change touches the wire format, host engine, viewer, or Mac/Windows apps during Phase 1.
---

# Phase 1 driver

Phase 1 turns Oyna into a two-platform product: a Rust host engine shared by
macOS and Windows, a native WinUI 3 viewer, and a menu-bar Mac app. The plans
are in `docs/plans/phase-1/`; `00-overview.md` owns the order.

## Loop

1. Read `docs/plans/phase-1/PROGRESS.md`. It is the truth about what is done.
2. Take the lowest unfinished milestone from the recommended sequence in
   `00-overview.md`. Do not skip ahead unless a milestone is blocked
   (`[!]`) or dropped by owner decision (`[-]`).
3. Read that milestone's plan file section in full before writing code.
4. Implement the milestone only. No drive-by refactors, no new wire features
   outside the registry in `00-overview.md`.
5. Run the checks the milestone lists plus the shared matrix below.
6. Commit with the plan's commit subject, update `PROGRESS.md` in the same
   commit, and push to `phase-1`.
7. If a milestone is blocked on hardware or the owner, mark `[!]` with the
   reason and move to the next unblocked milestone.

## Shared checks before every commit

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --exclude oyna-tauri
npm --prefix ui run typecheck && npm --prefix ui run lint && npm --prefix ui run build
npm run check:ipc                     # only if src-tauri or ipc.ts changed
swift test --package-path apple-client-core
macos-host/build.sh                   # only if macos-host/Sources changed
```

Every commit must leave the tree green. Never edit production code to make a
test pass.

## Hard rules

- The Swift host is frozen: bug fixes only, never new wire features.
- OYN1/OYN2/OPA bytes never change for existing packet types. New packet types
  ship only behind the capability that gates them.
- Frames stay on the GPU. No per-frame allocation, no CPU copies outside the
  exception register in `docs/design/gpu-media-path.md`.
- `crates/*` never depends on `tauri`.
- Tauri is the reference viewer and must keep streaming at every commit.
- `[owner-review]` in the commit subject for wire format, TLS, pairing/trust,
  privileged code, file handling and security/privacy rules.

## Reporting

Write the milestone status into `PROGRESS.md` immediately. At the end of a work
session add a short dated paragraph under "Session log" with what landed, what
failed and what the owner must do at the keyboard.
