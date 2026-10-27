# WS-09 — Apple / Swift (macOS host, Apple client core, macOS client, iOS client)

**Branch:** `quality/ws09-swift` · **Wave:** 1 · **Runs on:** the Mac (build and install
through the Mac launchd rig; see the iOS spike build notes)

## Goal

The Swift code can't be crashed by wire input, never deadlocks the main thread, adopts
Swift 6 strict concurrency in a controlled way, and is linted.

## Owns

`macos-host/**` except `Sources/COPV2/**` (WS-07), `apple-client-core/**` except
`PairingCode.swift`/`TLSParameters.swift` (WS-03b), `macos-client/**`, `docs/ios-client/**`
except `Transport/*.h` (WS-07), `.swiftlint.yml` (new), `.swift-format` (new; **don't run it
repo-wide**, that's WS-14).

## Findings

SWIFT-01 (partly), SWIFT-02, SWIFT-03 (only the race parts; the fps guard is
**disputed**), SWIFT-04, SWIFT-05 (`CGEventSource` part; protocol dedupe is WS-12),
PERF-7 (macOS part).

## Steps

### 1. Wire-input crashes (SWIFT-04), first
Swift traps on an overflowing integer conversion, so any `Int64(x)`, `Int(x)` or
`UInt32(x)` on a wire value is a remote crash.
- Search: `rg -n "Int64\(|Int\(|UInt32\(|Int32\(" apple-client-core/Sources docs/ios-client/Sources macos-host/Sources macos-client/Sources`
- At packet decode boundaries (`OPV2Receiver`, `AudioPacket`, `OpusAudioPacket`,
  `OPV1Packet` parsing), validate the value, or use `Int64(exactly:)` /
  `clamping:` / `truncatingIfNeeded:` deliberately, and drop invalid packets with a log
  line. Same for array subscripts computed from wire offsets.
- **Tests** in `apple-client-core/Tests`: a packet with `ptsUs = UInt64.max` is rejected,
  not trapped. A truncated header is rejected. An offset past the end is rejected.

### 2. CMBlockBuffer reads (SWIFT-01)
- `macos-host/.../Encoder.swift` (AVCC → Annex-B), `Protocol.swift:316`,
  `docs/ios-client/.../VideoDecoder.swift`, `BroadcastSpike/.../SampleHandler.swift`:
  `CMBlockBufferGetDataPointer` returns `lengthAtOffset`, which can be shorter than
  `totalLength` for a non-contiguous buffer. Either check `lengthAtOffset == totalLength`
  (or `CMBlockBufferIsRangeContiguous`), and fall back to
  `CMBlockBufferCopyDataBytes` into a reusable buffer, or always use
  `CMBlockBufferCopyDataBytes`.
- The audit's "unaligned `storeBytes` traps" claim: since Swift 5.7 (SE-0349),
  `UnsafeMutableRawPointer.storeBytes(of:toByteOffset:as:)` allows unaligned stores.
  Check `swift --version` and the package's tools version. If they're ≥ 5.7, leave
  `storeBytes` alone, and mark that part as disputed in the PR.
- **Test:** build a non-contiguous `CMBlockBuffer` (two appended memory blocks), and
  check that the converter output is correct.

### 3. Main-thread deadlocks and semaphore bridges (SWIFT-02)
- `HostClipboard.swift`: mark the type `@MainActor`, and make callers `await` it. As a
  stopgap, `if Thread.isMainThread { body() } else { DispatchQueue.main.sync(execute: body) }`.
- `Capturer.swift`, `Server.swift`: replace `DispatchSemaphore.wait()` bridges around
  async APIs (ScreenCaptureKit is async) with `async` functions all the way up. Where a
  sync entry point must stay (a C callback), document why, and make sure it's never
  called on the main thread or a cooperative-pool thread. Blocking a Swift concurrency
  thread can deadlock the whole pool.

### 4. Races (SWIFT-03, the real parts)
- `FramePacer.stop()`: `pool = nil` runs after `encodeQueue.sync {}`. Check whether the
  timer queue can still read `pool` concurrently. If it can, guard it with the same
  lock or confine it to one queue.
- `main.swift` `log(_:)`: a shared `DateFormatter` used from several threads. Use
  `Date.ISO8601FormatStyle` (a value type, thread-safe), or confine it to a serial
  queue. Better: move host logging to `os.Logger`, which is structured, cheap and
  thread-safe. That matches the "structured logging" rule on the Rust side.
- **Don't** change the `fps <= 60` guard in `FramePacer.restartTimer`.
  `Server.swift` (around line 574) creates a pacer only when
  `steadyCadence && fps <= 60`; higher rates are driven by capture callbacks. Add a
  comment at the guard explaining this, so the next auditor doesn't flag it.

### 5. Hot-path allocations (SWIFT-05, PERF-7)
`Input.swift`: create one `CGEventSource(stateID: .hidSystemState)` per
`InputInjector` and reuse it. Check that its lifetime and thread usage are safe.

### 6. Swift 6 strict concurrency (gradual)
Turn on strict concurrency one target at a time, with a green build each time:
1. `apple-client-core`: `swiftSettings: [.enableExperimentalFeature("StrictConcurrency")]`
   or, on Swift 6 toolchains, `.swiftLanguageMode(.v6)`. Fix the `Sendable` warnings with
   real isolation: actors for shared mutable state, `@MainActor` for UI,
   `Sendable` value types for messages. **Avoid `@unchecked Sendable`.** Each one that
   remains needs a comment explaining why it's safe.
2. `macos-host`.
3. `macos-client`, then `docs/ios-client` (the iOS app).

Check the Xcode and Swift version on the Mac and in CI (`macos-host.yml` uses
`latest-stable`). Use the language-mode API that version supports. Note: the package
declares tools 6.4 in `apple-client-core`; keep `macos-host` consistent.

### 7. SwiftLint
Add `.swiftlint.yml` at the repo root, with `included:` limited to the Swift source
folders, and `excluded:` covering `.build` and `COPV2`. Start from the audit's rule set,
but set `force_unwrapping` and `force_try` to **warning** at first. Fix the violations in
new and touched code, and record the remaining count in the PR. WS-11/WS-14 flip them to
errors once the count is zero. Ask WS-01 to add a `swiftlint --strict` job (report-only at first).

## Verify (on the Mac)

```bash
swift build -c release --package-path macos-host
```

```bash
swift test --package-path apple-client-core
```

```bash
swiftlint lint
```

Then:
- `macos-host/.build/release/orchardpane-host --encodetest --seconds 2 --out /tmp/t.bin`
- Real device: stream macOS host → Windows viewer, and the iOS client against the macOS
  host. Copy and paste both ways (the clipboard path). Try 120 fps if the display supports it.

## Done when

- A wire-overflow test exists for every decode boundary.
- No main-thread `sync` without a guard remains.
- No semaphore bridge remains around an async API, unless it's documented.
- `apple-client-core` builds in strict concurrency mode.
- SwiftLint runs in CI.
