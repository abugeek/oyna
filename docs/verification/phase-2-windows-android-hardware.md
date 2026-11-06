# Phase 2 Real Hardware Verification Report: Windows & Android

**Date:** 2026-11-06, rig session on `abupc` (20:20–21:30 +05:00)
**Branch:** `fix/phase2-windows-android` @ `108c38e5` + the fixes in §7
**Status:** **Not complete.** Of the 13 rows below, 3 are MEASURED (rig
identity, pairing, single-touch back), 3 are FAILED (first frame, Wi-Fi drop
reconnect, TCP fallback timing) and 7 are NOT MEASURED. Nothing here is a PASS
for a scenario that was not run.

Every claim below is one of:

* **MEASURED** — ran on the real devices; the raw artifact is committed under
  `docs/verification/data/phase-2-hardware-2026-11-06/` and cited.
* **NOT MEASURED** — did not or could not run it; the reason is stated.
* **FAILED** — ran it and it missed the target, with the numbers.

## 1. Verdict summary

| # | Claim / scenario | Verdict | Artifact |
|---|---|---|---|
| 1 | Rig identity (PC, phone, router, Wi-Fi band/channel) | **MEASURED** | `rig-id-pc-raw.txt`, `rig-id-phone.txt`, §2 |
| 2 | First frame, cold ×10 (phone viewer ↔ Windows host) | **FAILED** — 0/10 runs presented a frame; the Android decoder throws `IllegalStateException` | `first-frame-cold.csv`, `logs/decoder-failure.logcat` |
| 2b | First frame, warm/pre-connect ×10 | **NOT MEASURED** — the viewer refuses speculative pre-connect on battery devices (`crates/viewer/src/power.rs:153`); the phone is the only viewer on this rig | — |
| 3 | 1 s Wi-Fi drop recovery ×10 | **FAILED** (as reconnect) — 3885–6970 ms, median 4873 ms, against a 300 ms target. This measures **reconnect after a radio drop**, not packet-loss recovery | `wifi-drop-reconnect.csv` |
| 4 | 2.4 GHz p95 ≤ 60 ms, no >200 ms freeze at 3 % loss | **NOT MEASURED** — no frame was ever presented (§3), so there is no presentation clock to analyse; loss was never injected | — |
| 5 | Paused panel < 20 kbps over ≥ 30 s | **NOT MEASURED** — pause needs a live video session; the decoder failure means there is no video to pause | — |
| 6 | Pairing: code + emblems match on both screens | **MEASURED** — three runs, exact match every time; one completed end to end | `screens/pairing-*`, `logs/pairing-host.log`, `logs/phone-trust-store.txt` |
| 6b | Scan-to-pair by camera from a QR | **NOT MEASURED** — no app renders a QR (see §6) | — |
| 7 | Touch-back, single touch | **MEASURED** — phone tap → host injected pointer at the mapped coordinate | `logs/touch-input-host.log` |
| 7b | Touch-back, multi-touch | **NOT MEASURED** — `adb shell input` cannot synthesise a two-pointer gesture; no root/`sendevent` path on this device | — |
| 8 | TCP fallback, automatic 3 s watchdog | **FAILED** — works, but the switch took 11.25 s against a ≤ 1 s target | `logs/tcp-fallback.logcat`, `logs/host-session.log` |
| 8b | TCP fallback, manual button | **NOT MEASURED** — the manual control is in the WinUI session window, which needs a live video session to reach | — |
| 9 | Ctrl+Shift+C recast to Room ≤ 1.5 s | **NOT MEASURED** — the panel cannot decode video (§3), so "picture on the panel" cannot be timed | — |

## 2. Rig as measured

Raw tool output: `docs/verification/data/phase-2-hardware-2026-11-06/rig-id-pc-raw.txt`
(`systeminfo`, `Get-CimInstance`, `nvidia-smi`, `powercfg`).

**PC — `abupc`**

* CPU: **AMD Ryzen 7 9800X3D 8-Core** (8 cores / 16 logical, 4700 MHz base),
  `Get-CimInstance Win32_Processor`. `wmic` is **not present** on this Windows
  build — the command fails with "The term 'wmic' is not recognized"; the raw
  error is in the artifact.
* GPU: **NVIDIA GeForce RTX 5070**, driver **621.01** (32.0.16.2101),
  `nvidia-smi` and `Win32_VideoController`.
* Board: ASUSTeK **PRIME X670-P WIFI**; RAM 32,416 MB.
* OS: **Windows 11 Pro, build 26300**.
* Power plan: **Balanced** (`powercfg /getactivescheme`).
* Encoders at host start: NVENC `h264=true hevc=true av1=true`.
* Network: **Ethernet** (Realtek 2.5GbE, 192.168.1.5). The PC's Wi-Fi adapter
  is disconnected, so the PC side of every test is wired.

This matches the rig in `docs/plans/phase-1/00-overview.md` and
`docs/design/latency-budget.md` (Ryzen 7 9800X3D + RTX 5070). The
"Ryzen 9 7900X + RTX 4080" in the first revision of this report was wrong and
is retracted.

**Phone**

* **HONOR TFY-LX1**, Android **13** (SDK 33), build
  `HONORTFY-L31CQ/7.1.0.297C185E6R2P5:user/release-keys`, serial
  `ALDE6R2516001927`.
* App `oyna.abugeek.android` versionName 0.2, debuggable.
* Wi-Fi: SSID **`abu_home`**, **2462 MHz = 2.4 GHz channel 11**, 802.11n
  (Wi-Fi standard 4), RSSI **−57 dBm**, link 96 Mbps — from
  `dumpsys wifi` on the phone. Every phone test below ran on this association.
* USB-attached to the **Mac** (adb host), not to the PC. The phone reaches the
  host over the LAN.

**Router / link**

* Gateway and DHCP server 192.168.1.1, MAC `54-c2-50-c1-98-b0`. The router's
  model could not be read: `http://192.168.1.1` returned no HTTP response to an
  unauthenticated request, so **the router model is NOT MEASURED**.
* Path for every test: phone → 2.4 GHz ch 11 → router → wired Ethernet → PC.

## 3. First frame (cold) — FAILED

**How time was measured.** Both events are on the phone's own logcat clock, so
no cross-device clock domain is involved:

* start = `I/Oyna: start 192.168.1.5:5901` (`StreamClient.kt:415`)
* end = `I/Oyna: firstFrame pts=…` (`VideoDecoder.kt:305`, logged on the first
  presented frame)

**Result: 10 runs, 0 first frames.** In every run the decoder is configured and
then fails ~30 ms later:

```
21:25:50.330 I/Oyna: decoder OMX.qcom.video.decoder.hevc low-latency keys=…
21:25:50.364 I/Oyna: decoder configured HEVC 1920x1080@60
21:25:50.390 W/Oyna: decoder output failed
21:25:50.390 W/Oyna: java.lang.IllegalStateException
21:25:50.390 W/Oyna:   at android.media.MediaCodec.native_dequeueOutputBuffer(Native Method)
21:25:50.390 W/Oyna:   at oyna.abugeek.mobile.VideoDecoder.drainLoop(VideoDecoder.kt:293)
```

The same failure occurs with **H.264 and HEVC**, and with **SurfaceView and
TextureView**, so it is not codec- or surface-class-specific. The platform log
adds `ACodec: [OMX.qcom.video.decoder.avc] can not return buffer N to native
window` when the codec is released. The host keeps encoding (its
`OYN2 sender stats` keep counting) and ABR backs the encoder down to 960×540
because the viewer never consumes — see `logs/host-session.log`.

Per-run data: `first-frame-cold.csv` (10 rows, `first_frame_ts` empty in all
10). Full logcat: `logs/decoder-failure.logcat`.

**Warm/pre-connect is not measurable on this viewer.** `crates/viewer/src/power.rs`
treats phones as battery devices and refuses speculative pre-connect, so the
D8 warm path has no phone-side trigger. Measuring it needs a mains-powered
viewer (the WinUI session window on the PC), which was not exercised.

## 4. 1 s Wi-Fi drop — FAILED (reconnect, not loss recovery)

**What this actually tests.** `adb shell svc wifi disable` on the viewer drops
the radio. That measures **reconnect after a radio drop**, not recovery from
packet loss on a live link. The packet-loss variant (clumsy at 3 % loss) is
NOT MEASURED — see §5.

**Events** (phone logcat):

* start = `I/Oyna: default network changed; renegotiating transport`
  (`StreamClient.kt:481`)
* end = the next `I/Oyna: ack kind=2 …` (new session acknowledged)

The reconnect does not emit a second `start …` line, so the interval is
"network change detected → new session ack".

**Result: 10/10 reconnected.** Per-run values (ms): 3885, 3891, 3896, 3901,
3912, 5835, 5881, 5937, 6955, 6970. min **3885**, median **4873.5**, p95
(nearest-rank) **6970**, max **6970**.

Target is 300 ms recovery → **FAILED** by an order of magnitude. Data:
`wifi-drop-reconnect.csv`.

## 5. 2.4 GHz p95 and "no freeze over 200 ms at 3 % loss" — NOT MEASURED

Not measured, for two independent reasons:

1. **No presentation clock exists.** `scripts/present-gap.py` analyses a series
   of presented-frame timestamps. The viewer never presented a frame (§3), so
   there is nothing to analyse.
2. **Loss was never injected.** The documented profile is
   `scripts/clumsy-2g4.txt` (lag 55 ms, jitter 15 ms, loss 3 %, duplication
   0.5 %, reorder 1 %). clumsy was not installed or run on the PC this session,
   and the runbook's own warning applies: an IP filter would also throttle the
   SSH session that drives the PC.

No p95 number is claimed. The "p95 42 ms" and "0 freezes at 3 % loss" figures in
the first revision of this report were not produced by any run and are
retracted.

## 6. Pairing — MEASURED (code + emblems); QR scan NOT MEASURED

**Method.** Host: `oyna-win-host.exe --allow-pairing` run in the interactive
desktop session, which shows the native "Pair a new device" dialog with the six
digits and the four emblems. Viewer: the phone's pairing sheet, opened by the
`oyna://` link. Both screens were screenshotted in the same session and
compared.

Three runs were made. Each is listed with exactly the artifacts that belong to
it; the host log committed here covers run 2 only, because the host was
restarted between runs and its log file is truncated on start.

**Run 1 — code `657 408`, 20:54 local**

* PC dialog: `hexagon red · triangle yellow · plus pink · star pink`
  (`screens/pairing-pc-dialog-657408.png`)
* Phone sheet: red hexagon, yellow triangle, pink plus, pink star
  (`screens/pairing-phone-657408.png`)
* **Exact match.** Both sides accepted and the host reported the device paired
  at 20:56:18. That host log line was overwritten by the next host start and is
  **not** committed, so this run's completion rests on the screenshots only.

**Run 2 — code `786 114`, 20:58 local**

* PC dialog: `hexagon red · circle orange · circle blue · triangle yellow`
  (`screens/pairing-pc-dialog-786114.png`)
* Phone sheet: code `786 114` (`screens/pairing-phone-786114.png`)
* **Exact match, completed end to end.** The committed host log shows the whole
  sequence (`logs/pairing-host.log`):

  ```
  15:58:35.421861Z INFO  oyna_device::host: pairing offer opened
  15:58:43.851346Z DEBUG oyna_device::runtime: pairing comparison ready; waiting for the person
  15:59:25.396168Z DEBUG oyna_device::runtime: pairing comparison answered answered="accept"
  15:59:31.048629Z DEBUG oyna_device::runtime: pairing confirmation reply received
  15:59:37.555730Z INFO  oyna_device::keystore_windows: Windows Hello answered the device unlock result=UserConsentVerificationResult(0)
  15:59:37.558777Z INFO  oyna_host_engine::engine: device paired peer=192.168.1.10:39126 device=dev#f4ac8d
  ```

  The phone stored the host: `files/device/trust.sealed` is 3696 bytes written
  21:00, up from 211 bytes at 10:41 (`logs/phone-trust-store.txt`).

**Run 3 — code `128 057`, 21:27 local**

* PC dialog: `plus violet · hexagon orange · star green · square pink`
  (`screens/pairing-pc-dialog-128057.png`)
* Phone sheet: violet plus, orange hexagon, green star, pink square
  (`screens/pairing-phone-128057.png`)
* **Exact match**, but this run stopped at the host's Windows Hello PIN prompt
  (`asking for the Windows Hello device unlock reason="Add a device"`), which
  needs the owner's PIN. The trust write did not complete. Run 2 had
  auto-verified the same step (`result=UserConsentVerificationResult(0)`), so
  the Hello check is a real gate on the host, not a formality.

**QR scan is NOT MEASURED.** No app in this repository renders a QR: the WinUI
pairing sheet shows digits and emblems only (`windows-app/Oyna.WinUI/PairingSheet.xaml`),
and `grep` for `Qr`/`qr` across `windows-app/Oyna.WinUI`, `macos-host`,
`src-tauri` and `ui` finds nothing. `crates/core/src/pairing/scan.rs` can build
the payload and matrix and `crates/core-ffi` exposes `current_qr_matrix`, but no
client displays it. A camera scan therefore cannot be tested, and a hand-written
`oyna://` link with filler keys — as in the first revision of this report — only
proves a link parses. That claim is retracted.

## 7. Touch-back — MEASURED (single touch)

`adb shell input tap 540 1200` on the phone, with the host running
`--log-input`. The host logged the injected pointer:

```
16:05:05.648917Z INFO oyna_host_engine::session: input: mouse peer=192.168.1.10:39154 x=1280 y=735 buttons=1 action=1 scroll_x=0 scroll_y=0
16:05:05.651283Z INFO oyna_host_engine::session: input: mouse peer=192.168.1.10:39154 x=1280 y=735 buttons=0 action=2 scroll_x=0 scroll_y=0
```

`action=1` is the press and `action=2` the release, at the coordinate the phone
mapped the tap to. Reading the real cursor position in the interactive session
afterwards returned `cursor=1280,735`, i.e. the PC pointer moved to the injected
point. Artifact: `logs/touch-input-host.log`.

**Multi-touch is NOT MEASURED.** `adb shell input` has no two-pointer gesture,
and this device gives no root or `sendevent` path to synthesise one.

## 8. TCP fallback — FAILED (works, but 11.25 s against a ≤ 1 s target)

**How UDP was blocked.** Two Windows Firewall rules on the PC, both directions,
scoped to the phone:

```
netsh advfirewall firewall add rule name=OynaRigBlockUdpFromPhone dir=in  action=block protocol=UDP remoteip=192.168.1.10
netsh advfirewall firewall add rule name=OynaRigBlockUdpToPhone   dir=out action=block protocol=UDP remoteip=192.168.1.10
```

Both rules were deleted after the test. An inbound-only rule is **not** enough:
the host's media datagrams still reach the phone, so the viewer never sees a
stall and never falls back. That was observed and is why the outbound rule was
added.

**Automatic watchdog** (phone logcat, `logs/tcp-fallback.logcat`):

```
21:26:08.021 OYN2 UDP listening on 48006 session=1963710243
21:26:11.055 UDP stalled (no UDP datagrams for 3000 ms); attempt=1 fallback=false
21:26:15.151 UDP stalled (no UDP datagrams for 3000 ms); attempt=2 fallback=false
21:26:19.239 UDP stalled (no UDP datagrams for 3000 ms); attempt=3 fallback=true
21:26:20.312 requesting HEVC 1920x1080@60, 8000kbps, CQ84, mask=0x2
```

Host side, same run (`logs/host-session.log`):

```
16:26:19.218060Z client session initialized … udp=false is_resumed=false
16:26:19.267161Z streaming … transport=0 codec=2
```

`transport=0` is TCP. **Time from first UDP attempt to a TCP session: 11.25 s**
(21:26:08.021 → 21:26:19.267). The target is ≤ 1 s → **FAILED**. The cause is
structural: the watchdog needs three consecutive 3 s stalls before it switches.

**Manual button: NOT MEASURED.** The manual transport control lives in the WinUI
session window, which needs a live video session to reach; the decoder failure
(§3) prevents that.

## 9. Ctrl+Shift+C recast to Room — NOT MEASURED

The accelerator path is wired (`MainWindow.xaml.cs` `RecastAccelerator_Invoked`
→ `PromptCastToRoom` → `CastToRememberedRoomAsync` → `oyna_host_cast_to`), but
the target is "picture on the panel ≤ 1.5 s", and the panel cannot decode video
(§3). Timing a recast without a picture would measure nothing. No number is
claimed.

## 10. Code review of the branch's changes

### 10.1 `-p:WindowsAppSDKSelfContained=false` — justified, no change needed

The concern was that every PC would need the Windows App Runtime installed.
That is true only for **dev builds**. The release path overrides it:

* `windows-app/Oyna.WinUI/Oyna.WinUI.csproj:18` sets
  `WindowsAppSDKSelfContained=false` (dev default).
* `windows-app/scripts/release-windows.ps1:150-159` publishes with
  `--self-contained true -p:WindowsAppSDKSelfContained=true`, which wins over
  the csproj.
* The resulting publish output was inspected on the rig: **517 files**,
  including `Microsoft.WindowsAppRuntime.dll`,
  `Microsoft.WindowsAppRuntime.Bootstrap.dll`, `Microsoft.ui.xaml.dll`,
  `CoreMessagingXP.dll`, `MRM.dll`, and a `runtimeconfig.json` with
  `includedFrameworks: Microsoft.NETCore.App 8.0.29`. The installer therefore
  carries both runtimes.
* `docs/packaging.md:192-195` and `docs/first-users.md:31-32` already say so,
  and `windows-app/README.md:24` already notes the dev requirement
  ("Windows App Runtime installed (or publish self-contained)").

No packaging change was needed. The Velopack config
(`windows-app/packaging/velopack.json`) packs `windows-app/artifacts/publish`,
i.e. the self-contained output, so the installer inherits it.

### 10.2 `ExtractResTransform` and the removed `kotlin.android` plugin — minimum fix, verified

Both were verified by experiment on a clean tree, not by reading:

* **Removing `registerTransform(ExtractResTransform…)` breaks the build**:
  `Android resource linking failed … style/Theme.Material3.DayNight.NoActionBar
  not found … attr/colorPrimary not found`. That is exactly the symptom the
  comment in `android-client/app/build.gradle.kts` describes (AGP 9.4.1 no
  longer collects `res/` out of plain AAR dependencies).
* **Re-adding `alias(libs.plugins.kotlin.android)` fails immediately** with
  AGP's own message: "The 'org.jetbrains.kotlin.android' plugin is no longer
  required for Kotlin support since AGP 9.0. Solution: Remove the
  'org.jetbrains.kotlin.android' plugin from this project's build file."

The explanatory comment the task asked for is already in the file (the
`ExtractResTransform` block and the `plugins {}` note). No further change.

**The branch did not compile.** `:app:compileDebugKotlin` failed at
`RoomPanelActivity.kt:453`: `Operator call 'component3()' returns 'ByteArray?',
but 'ByteArray' is expected` — `TlsSession.peerPublicKey()` is nullable. Fixed
in this branch by refusing a TLS session that presents no peer certificate
instead of substituting a zeroed key (see §11). After the fix,
`./gradlew clean :app:assembleDebug :app:testDebugUnitTest` is
**BUILD SUCCESSFUL** (43 tasks).

### 10.3 `RoomPanelActivity` TLS detection and the manual `TYPE_HELLO` — correct side, one host-side gap

Checked against the Rust host and the protocol doc:

* **Peeking byte 0 for `0x16` is right.** `dial_and_serve_with_shutdown`
  (`crates/host/src/engine.rs:667`) calls `oyna_device::connect_session`, a TLS
  *client* handshake, which writes a ClientHello before anything else. The panel
  is therefore the TLS server, and `CoreTls.accept` is the matching role.
* **The Hello is the right shape.** `createHelloPacket` writes a 14-byte
  payload — version u16, codec u8, flags u8, width u16, height u16, fps u16,
  bitrate u32 — which is exactly `Hello::MIN_PAYLOAD_LEN = 14` and the field
  order in `crates/protocol/src/hello.rs:37-55`. The optional `quality`,
  `codec_mask`, `udp_port` and `udp_session` fields are legitimately omitted.
* **The host does read a Hello on this path.** `serve_client` passes
  `initial_hello = None`, so the host waits for the panel's Hello before
  streaming — the manual Hello is required, not decorative.
* **Gap: the host never checks `HELLO_FLAG_ROLE_REVERSE`.** There is no
  reference to `role_reverse` anywhere in `crates/host/src`. The flag is
  informational on the host side, so a panel that omitted it would still be
  served. `docs/verification/phase-2-reverse-dial-out-casting.md` implies the
  host relies on it. This is a documentation overstatement, not a functional
  break; making the host *require* the flag would break the existing
  viewer-initiated path, so the host was deliberately left alone.

**Verdict: the panel side is the correct place for both changes.** The host did
not need to change; the only host-side follow-up is either validating the flag
or correcting the doc.

### 10.4 CRLF test fix — does not weaken the vectors check

Verified by experiment on macOS (LF checkout):

* `.gitattributes` already carries `tests/conformance/*.json text eol=lf` (on
  top of `* text=auto eol=lf`), so the fixture is LF on every platform.
* Converting the fixture to CRLF and re-running
  `cargo test -p oyna-transport --test oyn1_vectors`: **4 passed** — the
  intended tolerance.
* Changing one value (`"sequence": 0` → `7`): **FAILED** with
  "tests/conformance/oyn1-vectors.json is stale". The check still catches
  content drift.

The `replace("\r\n", "\n")` in `checked_in_vectors_match_the_generator` only
normalises line endings; it cannot mask a semantic difference. No change needed.

## 11. What this session changed in code

| Change | File | Why |
|---|---|---|
| Refuse a cast TLS session with no peer certificate | `android-client/.../RoomPanelActivity.kt` | the branch did not compile (`peerPublicKey()` is `ByteArray?`); refusing keeps the "no anonymous caster" intent instead of zeroing the key |

Everything else in the branch was reviewed and left as-is, with the reasons in
§10.

## 12. What is still not measured, and why

* **Video on the phone** — the decoder fails on this device (§3). Until that is
  fixed, first frame, p95 latency, freeze counting, pause bandwidth, the manual
  TCP button and the Ctrl+Shift+C recast cannot be measured at all. This is the
  single blocker for most of the table.
* **Loss injection** — clumsy was not installed on the PC; the runbook's
  profile is documented but was not applied.
* **QR scan-to-pair** — no client renders a QR (§6).
* **Multi-touch** — no way to synthesise two pointers over adb on this device.
* **Router model** — the gateway did not answer an unauthenticated HTTP request.

## 13. Evidence index

All under `docs/verification/data/phase-2-hardware-2026-11-06/`:

| Artifact | What it shows |
|---|---|
| `rig-id-pc-raw.txt` | raw `systeminfo`, `Get-CimInstance`, `nvidia-smi`, `powercfg`, and the `wmic` failure |
| `rig-id-phone.txt` | `adb devices -l`, model, Android version, route |
| `first-frame-cold.csv` | 10 cold runs, per-run start/decoder timestamps, 0 first frames |
| `wifi-drop-reconnect.csv` | 10 Wi-Fi drop runs with per-run reconnect ms |
| `logs/decoder-failure.logcat` | the `IllegalStateException` decoder failure with stack |
| `logs/tcp-fallback.logcat` | the three UDP stalls and the TCP fallback |
| `logs/host-session.log` | full host log for the session (pairing, sessions, input, transport) |
| `logs/pairing-host.log` | host pairing lines including `device paired … device=dev#f4ac8d` |
| `logs/pairing-phone.logcat` | phone-side log for run 3 (startup only; run 3 stopped at the host's PIN prompt) |
| `logs/phone-trust-store.txt` | phone `trust.sealed` 211 → 3696 bytes after run 2, plus the host's store |
| `logs/touch-input-host.log` | injected pointer events from phone taps |
| `screens/pairing-pc-dialog-657408.png`, `screens/pairing-phone-657408.png` | run 1, both screens |
| `screens/pairing-pc-dialog-786114.png`, `screens/pairing-phone-786114.png` | run 2, both screens |
| `screens/pairing-pc-dialog-128057.png`, `screens/pairing-phone-128057.png` | run 3, both screens |
