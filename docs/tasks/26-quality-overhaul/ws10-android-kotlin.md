# WS-10 — Android / Kotlin

**Branch:** `quality/ws10-kotlin` · **Wave:** 1 · **Runs on:** any machine for builds and
unit tests. Device tests use the phone on the Mac's adb (build the APK on the Mac, per
the real-device rig notes).

## Goal

The Android client and host never ANR on socket teardown, never race `MediaCodec`
teardown against worker threads, release every `Surface`, time out hung peers, and use
structured concurrency with linting.

## Owns

`android-client/**` except `PairingKey.kt` and `PairingStore.kt` (WS-03b).
`StreamClient.kt` is yours. WS-03b will later touch only its pairing function, so keep
that function's signature stable.

## Findings

KOTLIN-01, KOTLIN-02, KOTLIN-03, KOTLIN-04, PERF-6 (Android part).

## Steps

### 1. No lock held across blocking I/O (KOTLIN-01), first
In `StreamClient.kt`, the writer (around line 568–570) holds `synchronized(lock)` around
`OutputStream.write`, and `closeSocket()` (around line 1404) waits on the same lock
from the main thread.
- Target design: **one writer coroutine** owns the `OutputStream`, fed by a bounded
  `Channel<ByteArray>(capacity = 32, onBufferOverflow = …)`. Choose the policy per
  message class: input events must not be dropped (`SUSPEND`); telemetry may drop
  (`DROP_OLDEST`). Then nothing else touches the stream, and the lock disappears.
- `closeSocket()`: close the **socket first, without the lock**. That unblocks any
  in-flight `write` with an `IOException`. Then cancel the writer and join it, off the
  main thread.
- **Test (JVM unit test):** a fake `OutputStream` that blocks forever in `write`;
  `closeSocket()` returns within 100 ms.

### 2. Codec lifecycle (KOTLIN-02)
- `PlaybackAudioCapture.stop()` and `ScreenHostService.rotateEncoderIfNeeded()`: stop
  feeding, then **cancel and join** the worker (thread `join()` or
  `job.cancelAndJoin()`), then `codec.stop()`, then `codec.release()`. Never release
  while a worker can still call `dequeueOutputBuffer`.
- `PlaybackAudioCapture.available`: compute it once (`by lazy`), using `MediaCodecList`
  capabilities instead of creating and releasing a codec on each read, and never on the
  main thread.

### 3. Surface and copies (KOTLIN-03, PERF-6)
- Store the `Surface` returned by `createInputSurface()`. Release it on rotation and in
  `onDestroy`, after the codec stops and before the codec is released, and release the
  VirtualDisplay too.
- `sendVideo`: don't hold `clientLock` across sleep or retry loops (`40 × sleep(5)`).
  Hand the frame to the client's writer coroutine (same pattern as step 1), and let
  backpressure drop old **non-key** frames.
- Copies: write the 16-byte OPV1 header and 12-byte video header into one reusable
  header array, then write the payload straight from the codec's `ByteBuffer`. Use a
  pooled array and `get(array, 0, size)` once, instead of 4 intermediate copies.
  Measure with Android Studio's memory profiler, or by counting allocations in a debug
  build.

### 4. Timeouts and scopes (KOTLIN-04)
- Accepted host sockets: `soTimeout = 10_000` during the handshake and pairing, then
  ~15 s while streaming (paired with the client's keepalive interval; check it). On
  timeout, drop the client and free `activeClient`.
- `MainActivity.scope` and `VideoDecoder.scope`: cancel them in `onDestroy` / `stop()`.
  Prefer `lifecycleScope` (Activity) and a service-owned `CoroutineScope(SupervisorJob()
  + Dispatchers.Default)` that is cancelled in `onDestroy`. Search for
  `GlobalScope` and stray `CoroutineScope(` instances, and replace them.
- Move socket, codec and keystore work off `Dispatchers.Main`. Enable `StrictMode` in
  debug builds (`detectNetwork`, `detectDiskReads`, `penaltyLog`) to catch the rest.

### 5. Lint and static analysis
- Add detekt (`android-client/detekt.yml`, Gradle plugin) and ktlint (via the ktlint
  Gradle plugin, or Spotless). Check the current plugin versions on the Gradle plugin
  portal, and that they're compatible with the project's Kotlin and AGP versions.
- Start with `buildUponDefaultConfig = true` and a **baseline file**
  (`detekt-baseline.xml`), so CI blocks only *new* issues. Fix the baseline entries in
  files you touched. Report-only ktlint at first, because formatting runs in WS-14.
- Turn on `allWarningsAsErrors` for Kotlin only if the warning count is already zero;
  otherwise record the count in the PR.
- Android Lint: `./gradlew lint`, with `abortOnError` true and a lint baseline.

### 6. Tests
Today there are tests in `android-client/app/src/test/java/dev/orchardpane/mobile`.
Add JVM tests for:
- the OPV1 packet encode/decode helpers (also the seed for WS-12 conformance vectors)
- `closeSocket` with a blocked writer (step 1)
- the codec lifecycle order, using a fake codec wrapper interface around `MediaCodec`,
  introduced only where it doesn't distort the code

## Verify

```bash
cd android-client && ./gradlew test lint detekt
```

On the device (phone via the Mac's adb): pair, stream the phone → desktop and
desktop → phone, rotate the phone 20 times while hosting, toggle pause and stop
rapidly, and lock and unlock the screen. Collect `adb logcat` for ANRs and
`MediaCodec` errors (there should be none). Check for leaked `Surface` objects with
`dumpsys SurfaceFlinger --list` before and after.

## Done when

- No lock is held across socket writes.
- Codec teardown always joins its workers first.
- `Surface`s are released, and hung clients time out.
- Every coroutine scope is cancelled with its lifecycle.
- detekt, ktlint and lint run in CI with baselines.
