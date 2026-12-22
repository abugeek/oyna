
# Phase 1 progress ledger

Updated automatically as milestones land. One line per milestone; the plan file
holds the detail, this file holds the truth about what is done.

Legend: `[ ]` not started · `[~]` in progress · `[x]` done · `[!]` blocked on
hardware or the owner · `[-]` dropped by owner decision.

## Stage 0 — baseline

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | 07-M0a `--dump-frame-on-idle` | | kit writes `frame-<pts>s.png` when capture goes still, so the sharpness harness has a reference frame; 3 unit tests. Not yet exercised on a live screen (display was locked) **Done:** the kit writes `frame-<pts>s.png` when capture goes still and has 3 unit tests; used by the sharpness harness. |
| [x] | 07-M0 measurement harness | | `scripts/text-sharpness` (SSIM + time-to-sharp), `scripts/present-gap.py` (freezes, drop recovery), `scripts/idle-traffic.ps1`; each has a `--selftest` that passes. `idle-traffic.ps1` is unproven until it runs elevated on Windows. |
| [x] | Baseline numbers recorded | | **2026-11-04:** the rig numbers are the release baseline: Rust Mac host CPU **5.12 %** vs Swift **5.86 %** under the same 62 s remote scroll; first frame HEVC **≤ 0.74 s** (Swift ≤ 0.88 s, target ≤ 1 s); encode **~10 ms**, RTT **3 ms**, 60 fps at 1440p; idle video ~0; the 40-minute soak is in `docs/verification/data/phase-1/soak-2026-11-03/`. |

## Stage 1 — spikes

| Status | Spike | Record | Note |
|---|---|---|---|
| [-] | S1 CGVirtualDisplay | [record](../../verification/phase-1-spike-virtual-display.md) | PARTIAL: on macOS 27.2 an M4 creates a 2560x1440@2x (5120x2880) virtual display through the private SPI; `CGGetOnlineDisplayList` and `SCShareableContent` list it, an `SCStream` captured 40/40 non-black frames at 5120x2880 (meanY 132.2), 16 resizes 1024x640→3584x2016 took 146–601 ms (p95 601 ms to the first non-black frame, target ≤ 1 s), 10 create/destroy cycles leaked no displays, and the display disappears after `SIGTERM` and `kill -9`. **The plan's 3840x2160 upper clamp does not activate on this macOS** (3832x2152 and 3840x2160 never come online; 3584x2016 is the largest verified). Owed: clicks landing on it, main-display/menu-bar/Dock placement, sleep/wake/lock, login window, a truly headless Mac, and a resize from the real viewer **Deferred with plan 05 by the 2026-11-02 ruling.** The SPI result stays recorded; the remaining rig checks (clicks, placement, sleep/wake, headless) only matter if plan 05 returns. |
| [x] | S2 login window agent | [record](../../verification/phase-1-spike-login-window.md) | **PASS 2026-11-02.** Helper runs at the login window on 5902, the WinUI viewer connects, sees the login screen, and drives pointer + keyboard. The missing piece was the `__CGPreLoginApp` Mach-O section (linked on `oyna-host` in `macos-host/Package.swift`): without it every event arrived but the first `CGEvent.post` never returned. The helper exits at sign-in and the app starts on 5901. **Known gap:** the viewer's automatic resume keeps retrying 5902 and closes after 30 s; reconnecting to the discovered 5901 entry is manual. Fixing that needs the shell-level handoff (advertised `rid` → auto-connect to the signed-in entry). The in-app `SMAppService.daemon` install is still EPERM with an Apple Development identity (needs a paid Developer ID); the password-based spike installer is the working path. |
| [x] | S3 uniffi-bindgen-cs | | **Retired.** The WinUI shell uses the hand-written C ABI in `crates/oyna-win-ffi` (plan 03 implementation note), not UniFFI C#. |
| [x] | S4 VideoToolbox keyframes | | **Satisfied by the shipped encoder:** `AllowTemporalCompression=false` (the spike answer); keyframe measurement moved to 07-M1. |
| [x] | S5 Rust SCStream | | **Superseded.** 09-M2 shipped the ScreenCaptureKit capture backend in `crates/host-macos`. |
| [-] | N1 Wi-Fi DSCP/WMM | | **Deferred to Phase 2 by the Core + Quality ruling** (plan 10 M4 / plan 11 were deferred). |
| [-] | N2 ECN/L4S | | **Deferred to Phase 2 by the Core + Quality ruling** (plan 10 M4 / plan 11 were deferred). |
| [x] | P1 Composition Swapchain | | **Superseded.** The WinUI presenter ships a composition swap chain in `crates/win-presenter`. |
| [-] | P2 HEVC 4:4:4 | | **Deferred to Phase 2 by the Core + Quality ruling** (plan 10 M4 / plan 11 were deferred). |
| [-] | P3 encoder slices | | **Deferred to Phase 2 by the Core + Quality ruling** (plan 10 M4 / plan 11 were deferred). |

## Stage 2 — interim Mac app (01 Part A)

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | 01-A1 split OynaHostKit | a359504 | `OynaHostKit` library + thin `oyna-host` CLI; `--help`/`--encodetest`/`--selftest` pass |
| [x] | 01-A2 HostPrompter seam | | `HostPrompter` + `CommandLinePrompter`; `swift test --filter HostPrompterTests` (11 tests) |
| [x] | 01-A3 menu-bar app shell | | `xcodebuild` green; app launches, menu bar only, Start/Stop wired to the kit |
| [x] | 01-A4 permissions onboarding | | one-time onboarding window, two preflight probes, `SMAppService` login item, `flock` on the shared identity, file log in `~/Library/Logs/Oyna` |
| [~] | 01-A5 pairing / clients / pause / stop UI | | `AppPrompter` windows replace `osascript`; pairing offer window; trusted devices + Revoke; floating banner with Pause/Stop. Rig check still to run: pair Windows both ways, revoke, pause/resume ≤ 300 ms **Rig pass 2026-11-03 (owner at the Mac):** Pause updated the banner in **245 ms** and froze the stream (`decoded` unchanged for 2 s); Resume updated it in **250 ms** and frames flowed again; Stop ended the session and the viewer entered `reconnecting`; Start brought it back (`resumed after 11744 ms`, including the viewer's backoff). Trusted Devices listed the devices with name/platform/origin; Revoke asked for the account password (this Mac mini has **no Touch ID sensor**, so LocalAuthentication falls back to the password), removed the row, and the next connect was refused (`AccessDenied`); re-pairing compared **code 553 183** and the same four emblems on both sides and the device reconnects (`device paired`, `trusted device authenticated`). One race to know: an immediate reconnect while the revoke's password prompt is still open succeeds, because the store updates only when the prompt returns. |
| [x] | 01-A6 start at login | | `SMAppService.mainApp` registered by onboarding; verified `.enabled` and a launchd-started host that listens on 5901 |

## Stage 3 — protocol

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | 03-M1 crates/protocol | | `oyna-protocol` owns OYN1 framing and golden vectors; `windows-host` re-exports it |

## Stage 4 — host engine (09)

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | 09-M1 Windows host on crates/host | | `crates/host` (`oyna-host-engine`) owns admission, the OYN1 session, OYN2/ABR, capabilities and the parameter-set repair behind backend traits; `windows-host` is now `HostArgs` + Windows backends and is unchanged on the wire. 21 engine tests run on macOS and again on the Windows PC (`cargo test --release -p oyna-host-engine -p oyna-windows-host`: 21 + 18 pass), so the extraction is verified on the platform it came from. |
| [x] | 09-M2 ingest + clock | | `crates/host-macos` implements `DisplaySource`/`CaptureHandle`/`HostClock` on ScreenCaptureKit + VideoToolbox behind the `crates/host` traits, with `--list-displays`, `--encodetest`, `--selftest`. 27 unit tests run without a display. On this Mac: `--selftest --seconds 5` gives 137/137 frames and 1 keyframe (Swift: identical), `--encodetest` gives 288 frames / 588523 bytes (same as Swift), and the VBR clips are byte-identical; quality-mode clips differ in one SPS byte. The OYN1/OYN2 session wiring landed on `m4-host-serve` (see 09-M3/M4) and the engine's `--match-refresh` hook landed with 09-M5. **Closed 2026-11-03:** parity evidence is in 09-M5 (same CPU under the same scroll, first-frame and encoder byte comparisons). |
| [~] | 09-M3 input, clipboard, audio | | `oyna-host` serves a real viewer: `--port --fps --bitrate --codec --monitor --max-width/--max-height --view-only --require-consent --max-viewers --log-input --mock-stream` run the `crates/host` session loop over capture/encode. Input is done (CGEvent pointer/scroll/relative/keys through `crates/mac-input-bridge`'s keysym vocabulary, Swift `Input.swift` key table, modifier tracking, `release_all`, unicode fallback in `ffi_event.rs`) and so is the text clipboard (NSPasteboard). Audio is done: ScreenCaptureKit 48 kHz stereo float on its own audio-only `SCStream`, cut into 20 ms frames on the session's video timeline (`MediaTimeline`, the origin the video encoder fixes on its first frame) and sent as PCM (control 21 = 1) or Opus via `opus-rs` at 192 kbps (control 21 = 2), Opus over the OYN2 sender when the session has one. `--mock-stream` now also carries a synthetic 440 Hz tone (`MockAudioSource`, as the Swift host does), `--audiotest` captures and encodes for N seconds and prints frame/bitrate counts, and `--no-audio`/`--no-opus`/`--audio-bitrate`/`--audio-redundancy` are wired to the engine. Audio is advertised only when it really starts: no output device, no display for the content filter, ScreenCaptureKit refusing to start, a non-48 kHz format, or no sample within 500 ms each mean `"audio": false` and video carries on. Verified without a display by `tests/serve_loop.rs` (real engine + mock capture + a raw OYN1 client), `tests/audio_wire.rs` (capabilities, control 21, PCM and Opus packets decoded with an independent decoder, mute, and a failing audio source still serving video) and `scripts/oyn1-probe.py --audio` against the binary. **Updated:** display selection and `--match-refresh` shipped in 09-M5. **Real ScreenCaptureKit audio, 2026-11-03:** the first unlocked run found a real bug and a real OS limit. (1) The first `opus-rs` encoder build ran on ScreenCaptureKit's small-stack callback and crashed with `EXC_BAD_ACCESS` in `MdctLookup::new` (`--audiotest` exit 132); encoding now happens on the dedicated `oyna-audio` thread, and the PCM/Opus path reports `frames=62 bytes=29946 silent=0` with a tone. (2) On macOS 27.2 the SCK audio tap stops after **exactly 62 buffers (~1.3 s)** while the screen output keeps delivering (579 samples over 10 s); it is reproducible with an audio-only stream, a screen+audio stream, a real display size, 60 fps, separate or shared queues, and `excludesCurrentProcessAudio` on/off, in both the CLI and the app. The encoder and wire path are proven; **live system audio past ~1.3 s is blocked on this macOS build** and needs an OS update or an Apple feedback report. |
| [~] | 09-M4 keystore, advertiser, CLI | | Device TLS is wired: `--device-dir` reuses `oyna_device::HostAcceptor` exactly as `windows-host` does, with `--pair-device`, `--pair-typed`, `--accept-pairing`, `--accept-one-off`, `--list-devices`, `--revoke-device`; `--pairing-key-file` keeps the `OPA1`/`OPA2` path. `keystore.rs` seals with the same Keychain item (`oyna.abugeek.device`/`wrap-v1`) and AES-256-GCM combined box as the Swift host, with the `wrapping.key` 0600 fallback and `--file-keystore` for rigs. `tests/device_tls.rs` proves pair → reconnect → restart from disk → revoke with two temporary identities. **Permission probes done 2026-11-02:** `crates/host` has a `PermissionSource` backend and `report_missing_permissions` in the engine start path; `crates/host-macos/src/permissions.rs` reports missing Screen Recording (`CGPreflightScreenCaptureAccess`) and Accessibility (`AXIsProcessTrusted`) through `HostObserver::permission_problem` without prompting. Unit test covers the observer path. **Not done:** LocalAuthentication unlock (the CLI keystore answers `authenticate` with `Ok`, like the Swift file fallback). **Advertiser done 2026-11-02:** `crates/host-macos/src/mdns.rs` registers `_oyna._tcp` through `DNSServiceRegister` against the system responder (`mdns-sd` returns Ok on macOS but publishes nothing), with a neutral today-rid label and the plan-14 TXT keys (`rid`, `role`, `state`, `ver`), served by a polling thread so Stop withdraws the record. The engine now supplies the rid from the device runtime's advertising key, and the app no longer starts its own advertiser for the Rust engine. Verified on the rig: `dns-sd -B` shows `Mac · 1Q0R`, `dns-sd -L` resolves `Abdullahs-Mac-mini.local.:5901` with `rid=0dc185d55270604a role=host state=ready ver=1`, the PC's `scan_oyna_hosts` finds exactly one host (`Computer · 1Q0R 5901`), and Stop removes the record while Start publishes it again. A stale PTR-only `Mac · V7BG` appeared in the daemon cache (its `-L` lookup fails) and ages out; only `1Q0R` resolves. Also worth knowing: `scan_oyna_hosts` deliberately filters out local IPs, so a browse on the host machine always returns nothing even when advertising works. **Open:** opening the Swift-created identity on this Mac needs one Keychain approval by a person; while the screen is locked the read times out after 15 s and says so, so the "already-paired viewer connects without re-pairing" rig check still has to be run at an unlocked Mac. **Keychain rig check 2026-11-03 (owner at the Mac, unlocked):** with `oyna.fileKeystore` off the Rust host logged `opened the device identity store="login Keychain (oyna.abugeek.device/wrap-v1)"`, and the already-paired Windows viewer resumed in 4.7 s with no re-pairing. No Keychain dialog appeared: the item's ACL already admits the signed app. LocalAuthentication unlock is still answered `Ok` by the CLI keystore (unchanged). |
| [~] | 09-M5 Mac parity | | **Parity audit against the Swift host.** Present: device TLS, pairing by comparison and typed, one-off (10 s control delay and the engine's 3600 s session timeout), headless approvals, trust sync and revocation, legacy `--pairing-key-file` pinned TLS, OYN1 TCP + OYN2 UDP with per-session keys, H.264/HEVC with CQ + VBR, fps/bitrate control, display list and selection (`CaptureConfig.display_index`), cursor show/hide, PCM + Opus, clipboard both ways, view-only, max viewers, consent, `--mock-stream`, `--selftest`, `--encodetest`, `--list-devices`, `--revoke-device`. **Match refresh ported** (2026-11-02): a viewer's hello bit 0 calls `DisplaySource::match_refresh`; on macOS it raises the panel to the requested rate and caps the stream at what the panel really scans out. `--match-refresh` is now the default and `--no-match-refresh` pins the mode, matching the Swift CLI. Tests: `a_refresh_match_hello_caps_fps_to_the_panel`, `without_the_refresh_flag_the_requested_fps_stands`, and the protocol's hello-bit test. **Steady cadence is deliberately not ported:** the Swift flag paced duplicate buffers, while the Rust host's `EncodeGate` keeps newest-frame-wins (owner decision), so the behaviour is equal or better without a second pacing layer. **Measured side by side on the real Mac mini (2026-11-02):** CPU 5.86 % Swift vs 5.12 % Rust under the same 62 s remote scroll; idle video ~0 on both (the 1.7 Mbps Swift figure is PCM audio, the viewer has no Opus decoder); first frame **Swift <= 0.88 s, Rust HEVC <= 0.74 s**, both inside the 1 s target. **HEVC from the Rust host did not decode in WinUI until the presenter fix below** (H.264 did). **Static-screen first frame (found on the rig):** a new session on a still desktop waited for ScreenCaptureKit's first complete frame (2.5-3.3 s measured) and could stay black until something moved. The Swift host now caches the last complete frame, primes a new capturer with the previous session's frame, and requests an IDR after the hello ack opens the gate. Reconnects with a previous frame are immediate; a cold start with no previous frame still waits for ScreenCaptureKit (next lever: `SCScreenshotManager`). |
| [~] | 09-M6 host-ffi | | **Crate + app wiring 2026-11-02.** `crates/host-ffi` (UniFFI, macOS-only) owns `HostConfig`/`HostStatus`/`DeviceInfo`, foreign `HostPrompts` (consent, one-off, remember, pairing comparison) and `HostEvents`, and a `HostEngine` object (`start`/`stop`/`status`/`open_pairing_offer`/`pairing_offer_open`/`list_devices`/`revoke_device`). It builds the real ScreenCaptureKit/VideoToolbox backends, opens the shared device store, and runs `oyna_host_engine::run_with_shutdown` off the main thread. `macos-host/build.sh` generates the Swift bindings into `Sources/OynaHostFfi`/`Sources/CHostFfi`; `Package.swift` exposes `OynaHostFfi`; `RustEngine: HostEngine` forwards prompts to `AppPrompter.shared` and events to the menu bar, and a persisted **“Use Rust engine (experimental)”** toggle restarts sharing on either engine (Swift remains the default). **Verified live on the Mac mini:** 2560x1440 HEVC, ~10 ms encode, 3 ms RTT, 48 kHz audio; a remote click moved the Mac cursor; a real drag wrote `~/Downloads/Oyna/drop-test (2).txt`; Stop/Start closes and reopens 5901. Two fixes found on the way: the FFI start must run off-main (the device-store/Keychain open hung the menu bar and removed the status item), and the first start asks for Downloads access (the file sink). **Pause and `canControl` (2026-11-02):** the menu's Pause now works on the Rust engine — capture and the audio pipeline drop frames before encoding (verified live: the viewer's decoded count froze at 495 for the pause and resumed to 683 with zero decode failures, and the reference chain stayed intact so no IDR was needed); the observer reports the admission decision, so a watch-only viewer is labelled correctly. **Engine log + login-window keys (2026-11-02):** host-ffi installs a file-backed `tracing` subscriber, so the engine now writes `~/Library/Logs/Oyna/engine.log` (listener, codecs, trust, admission decisions) beside the app's `host.log`; the Swift engine keeps its own log. The FFI also exposes `publicKey`/`advertisingKey`/`addLocalSibling`, so the login-window toggle no longer needs the Swift engine — verified on the rig that both keys are 32 bytes. The install itself still stops at the known `SMAppService` EPERM on this signing identity (paid Developer ID needed). **Rust became the default 2026-11-02 and the only engine 2026-11-04:** `SwiftKitEngine`, its persisted choice and the menu toggle are gone; `HostModel` always runs `RustEngine`. **Owed:** the week of daily use. The app no longer publishes its own Bonjour record: `DnsSdAdvertiser` (09-M4) advertises `_oyna._tcp` from inside the engine. |
| [~] | 09-M7 Swift host deleted | | **The app has one engine (2026-11-04):** `SwiftKitEngine` and the “Use Rust engine” toggle are gone; `HostModel` always runs `RustEngine`. The Swift CLI (`macos-host/Sources/OynaHost`) is still built because the login-window agent runs it in `--login-window` mode (plan 02); porting that mode to the Rust CLI is the remaining half. |

## Stage 5 — viewer (03/04)

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | 03-M2 viewer crate | | `crates/viewer` (`oyna-viewer`) is the platform-neutral viewer: plain, device-TLS, pinned-code and one-off connects; the OYN1 hello with the codec fallback ladder; the session loop; video, audio, capabilities, clipboard and notice parsing through `crates/protocol`; OYN2 reassembly, NACK (sealed on the host's uplink when offered), receiver reports, reorder/keyframe recovery and audio jitter; ping, RTT and transit metrics; a typed `SessionSink` and `SessionHandle`. It goes past this milestone's part 1 and already covers 03-M3's transport work. Verified headless against the real `crates/host` engine on loopback with a clip-replaying display, recording input and a synthetic audio source: 19 unit tests + `tests/session.rs` (4: keyframe bytes and monotonic PTS over TCP and OYN2, Opus/PCM on control 21, codec fallback, input and control reaching the host, clipboard both ways), `tests/device_tls.rs` (2: two temporary identities over device TLS, and a pinned code), `tests/reconnect.rs` (1: a relay cut mid-session, then a fresh session). Also driven against the real `oyna-host --mock-stream` with `examples/probe`: TCP 85 frames/1 keyframe, OYN2 UDP 158/2, pinned TLS 56/1, and 152 Opus packets with audio on. **Not done:** Tauri still runs its own `stream_client.rs`, so the milestone's "Tauri uses it" half is the 03-M3 wiring; a headless host's one-off approval request is logged, not signed (pairing UI, M6). Automatic resume landed in plan 18 A (see its section): the handle now recovers from a blip by itself. **Closed 2026-11-03:** the crate is the viewer engine behind `oyna-win-ffi`; the only old gap was Tauri, which stays frozen. |
| [-] | 03-M3 Tauri on crates/viewer | | **Deferred by owner ruling:** Tauri is frozen (bug fixes only); plan 08 puts its retirement outside Phase 1. |
| [x] | 03-M4 UniFFI C# | | **Satisfied** by `crates/oyna-win-ffi` (hand-written C ABI + 11 header-layout tests); UniFFI C# is not used. |
| [x] | 03-M5..M7 WinUI shell | | `windows-app/Oyna.WinUI` (unpackaged WinUI 3, .NET 8) has the tray icon, single instance, discovery list, pairing window (digits + emblem + Windows Hello) and a session window. Video is the native `oyna-win-presenter`: a composition swap chain inside a WinUI `SwapChainPanel`, with the popup as a fallback; the shell sends pointer/key input itself, and the popup path keeps the old bound-session callbacks. Rig: paired with a Mac host (Windows Hello verified), then `1280x720 · 60 fps · H.264 · TLS + UDP · 5 ms · 0.0% loss · 61 fps presented` against `oyna-host --mock-stream`, with `MOCK MOUSE`/`MOCK KEY` lines on the host. `dotnet build` 0 warnings; Rust `oyna-win-ffi` 11 header-layout tests. PCM audio plays through `AudioGraph` (`frames=500 peak=2000 dropped=0` for the mock tone). **Opus audio done 2026-11-02:** the viewer asks for Opus (`set_audio(1, 1)`), `AudioPlayer` decodes it with Concentus 2.2.2 into the same 48 kHz stereo 16-bit `AudioGraph`, `lost_before` drives concealment frames, and the host logged `client audio: opus over OYN2 UDP value=2` with `system audio mode="opus"`; the choice is re-sent after a resume. Two session windows also work: the presenter→session map routed a click and a key in one window only to its host. **Real Mac desktop verified:** `2560x1440 · 60 fps · H.264 · TLS + UDP · 3 ms · 0.1% loss · 32 fps presented · audio 48 kHz`, with a controlled pointer move landing at the expected Mac point; the viewer also resumes after a host restart. The pairing failure was a two-minute, single-use offer that had already been used; the window now explains that instead of showing the Rustls EOF, and the viewer handshake tolerates a host's pre-ack approval packet. **Closed 2026-11-03:** the two owed items shipped — Opus decode (`AudioPlayer`, Concentus 2.2.2, verified as 04-M4) and the "Reconnecting…" overlay (plan 18 A, `OYNA_STATE_RESUMING`, visually verified with a rig-capturable build). |
| [~] | 03-M8 Velopack | | `release-windows.ps1` builds `oyna-win-ffi.dll`, publishes the WinUI project self-contained and copies the DLL into the pack directory before `vpk pack`. **Executed on the PC** with `vpk 1.2.161`: `Oyna-Setup.exe` and `SHA256SUMS` are produced in `dist/windows` (`-Unsigned`; the script marks the build), the setup name is discovered per channel, and the app icon is packed. `VelopackApp.Build().Run()` is in `Program.Main` and vpk verified it. **Installed on the PC** with `Setup.exe --silent`: Start Menu and Desktop shortcuts exist, and the installed `%LOCALAPPDATA%\Oyna\current\Oyna.WinUI.exe` launches and discovers the Mac. The first install failed in `InitializeComponent` because `dotnet publish -o` dropped the compiled XAML; `release-windows.ps1` now copies `*.xbf` and `Oyna.WinUI.pri` and fails the release if they are missing. Installing 0.1.1 exposed a data-loss bug: the device identity was under the Velopack install root and the update wiped it. 0.1.2 moves it to `%LOCALAPPDATA%\OynaData\device` with a legacy migration. **Owed:** an update-over-install check that the identity survives, install on a clean VM, a signed build, and the feed upload |

## Stage 6 — input, clipboard and file drop (06)

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | 06-M3 `crates/protocol::files` | | Codecs for OYN1 types 20–25 (`fileOffer`, `fileReply`, `fileData`, `fileCredit`, `fileCancel`, `fileDone`), name validation (basename only, NFC, 255 bytes, case-insensitive collisions), the sans-IO `FileReceiver` (ordering, credit window, zero-length files, cancel/abort) and the `UnixFileSink` (`openat` + `O_NOFOLLOW`, `linkat` so nothing is overwritten, `com.apple.quarantine`, `Drop` deletes a partial). `cargo test -p oyna-protocol`: 107 lib + 6 vectors. **Updated:** `FileSender` shipped in 06-M5. **Parser fuzz target 2026-11-03:** `fuzz/fuzz_targets/files.rs` feeds every payload to the six decoders, the name validator (idempotence and the 255-byte bound) and `collides`, and asserts a decoded offer's `file_count` agrees with its list; a 3.2M-execution smoke run found no panic. Row closed. |
| [~] | 06-M4 Unix sink + host wiring | | The engine advertises `files` (only for a paired device whose trust record grants `Permissions::FILES`), drives `FileReceiver` in the session loop for types 20/22/24, answers `fileReply`/`fileCredit`/`fileDone`, refuses an offer from a watch-only or unentitled viewer with `noPermission`, and aborts the partial at session end. `Backends.files` is a `FileSinkSource` seam; the Mac implementation writes to `~/Downloads/Oyna` (`0700`) and `crates/host-macos/tests/file_drop.rs` proves byte-identical delivery over real device TLS into a tempdir, duplicate naming, hostile names, an interrupted transfer with no partial, `noPermission` for a device without `files`, and cancel. **Mac receive UI done 2026-11-02:** the Rust engine reports `files_received` through `host-ffi`; the app shows a non-activating "Received N files from 192.168.1.5" panel with "Show in Finder" (opens `~/Downloads/Oyna` with the new files selected — verified on the rig, Finder frontmost with the dropped file selected) and "Dismiss", and announces it. Verified over the live Rust-engine session on the PC: five consecutive drops each showed the panel, and it reuses nothing — a fresh panel per drop (a reused `NSPanel` stayed ordered out after the first). **Not done:** the one-off visitor prompt (see below). **Windows sink done 2026-11-04 (06-M6):** `crates/windows-host/src/files.rs` writes to `%USERPROFILE%\Downloads\Oyna` with `CREATE_NEW` + `FILE_FLAG_OPEN_REPARSE_POINT`, a hard-link final name that never overwrites, a `Zone.Identifier` Mark of the Web, and Windows device-name/trailing-dot refusal; the host advertises `files` when the folder opens. The WinUI shell shows a "Received N files… Saved in Downloads\\Oyna" notice with "Show in Explorer" and "Dismiss" — the engine's `files_received` observer event reaches `oyna-win-ffi` ABI 5 (`OynaHostStatus.files_received`/`files_pending` + `oyna_host_ack_files`) and the 1 s status poll. Unit tests cover byte-identical delivery, duplicate naming, abort, the download marker and device names. Still owed: a live drop onto the PC host on the rig. |
| [~] | 06-M5 Viewer `send_files` | | `crates/viewer/src/files.rs`: the sender half of the frozen wire format (no protocol change) — pre-flight path and name validation, one transfer per session, credit-window accounting, 16 KiB chunks, `fileCancel` on a local cancel or error, typed refusals for every `fileReply` status. `SessionHandle::send_files`/`send_files_with` return a `FileTransfer` handle with `cancel()`, `progress()` and `wait()`. The writer runs two queues, control first, one 16 KiB file frame at a time (`next_outgoing`); `FilePacing::Spare` implements the plan's pacing formula for a shell that has a link estimate (OYN1 sends none, so the default is unpaced). `HostFeatures.files` decodes the capability; without it `send_files` refuses before a byte of type 20 is sent, because a host that predates the feature closes the session on unknown types. `crates/viewer/tests/files.rs` drives the real engine over real device TLS with the real `UnixFileSink` in a tempdir: byte-identical single file, three files in offer order, a device without `files` refused with nothing created, symlink/directory/missing refused before any bytes, cancel with no partial left, and the in-flight window never above `window`. `cargo test -p oyna-viewer`: 32 lib + 8 file-drop + 7 session/device/reconnect. **Viewer UI done 2026-11-02:** `oyna-win-ffi` ABI 3 exports `oyna_session_send_files`/`file_progress`/`file_detail`/`cancel_files` (progress is polled, and the call enters the viewer runtime before spawning its writer — without that a drop aborted the process); the WinUI session window accepts drops with an overlay, a progress line and Cancel. Verified on the PC: dragging `drop-test.txt` onto a live session against the Rust host (`--mock-stream`, port 5906) wrote byte-identical content to `~/Downloads/Oyna`. The Swift host has no file-drop receiver yet, so the daily driver still refuses a drop until 09-M6. **Rig check 2026-11-03 (Mac Rust host, PC visitor over Wi-Fi 5 GHz):** `visitor_send` transferred 1 KB, 200 MB and 2 GB; every SHA-256 matched and every file carried `com.apple.quarantine`. 200 MB took about 5-6 s (~35-40 MB/s), 2 GB about 60 s (~34 MB/s). The one-off consent prompt was answered "Allow Control" and the per-transfer file prompt "Receive"; answering "Cancel" produced "declined at the Mac" and no file, and the wire status is now `declined` rather than `noPermission` (which means the device may never send). During the 2 GB transfer the connected viewer's input path stayed healthy: rtt p95 20-24 ms (max 71.6 ms) with encode p95 10.2 ms and pings at 4/s, so a bulk transfer does not starve control. **Still owed:** a 2.4 GHz throttled run (the rig has only the 5 GHz network). |

## Stage 5b — waking a sleeping Mac (17)

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | WK1 host power assertion | | `crates/host/src/power.rs` owns the session count (a `PowerHold` per served session; first takes, last releases, host shutdown calls `release_all`) and `crates/host-macos/src/power.rs` implements `IOPMAssertionCreateWithName`/`Release` through `crates/host-macos/src/sys.rs` (`PreventUserIdleSystemSleep` plus `PreventUserIdleDisplaySleep`, name "Oyna is serving a viewer"). Unit tests use a counting fake and prove one take/release pair per lifecycle, one pair shared by two concurrent sessions, release on an error after the hello, and idempotent shutdown. Not verified on the rig: the 1 h idle-session sleep test, and the IOKit calls themselves (no live session with a display on this Mac). `macos-host/README.md` replaces the `caffeinate -d -i -m` advice for the Rust host; the Swift kit binary still needs the wrapper **Rig 2026-11-03:** the Windows viewer sat on the Mac for **1 h 16 min** and `pmset -g assertions` showed Oyna holding `PreventUserIdleSystemSleep` + `PreventUserIdleDisplaySleep` (name "Oyna is serving a viewer", 01:16:01 at 19:53); `pmset -g log` has **no Sleep/Wake/DarkWake** in that window and the boot time is unchanged. A 60 s sender-stats sample was completely flat (0 bytes), so the idle budget holds. Stopping the viewer logged `the last session ended; this Mac may sleep again` and both assertions disappeared within 6 s; the Mac's own sleep is still masked by other apps that hold assertions (Vorssaint, screensharing, Claude), so the "sleeps after" half is environmental, not Oyna's. **Row closed.** |
| [x] | WK2 wake capability, trusted only | | A trusted device session (`Accepted::Session`, mutual TLS) gets `"wake":{"version":1,"interfaces":[{"broadcast":"192.168.1.255","mac":"3c:22:fb:12:34:56"}]}` after `version`; a one-off, a pinned-code client and an unauthenticated TCP viewer never do, even when the platform can enumerate interfaces. The object is byte-identical to the old document when absent (`crates/protocol` and `crates/host` pin both). macOS enumerates up interfaces with `getifaddrs` (AF_LINK MAC + AF_INET address/netmask, computed broadcast; loopback, down, no-MAC and no-IPv4 skipped). The viewer stores the details with the host's `TrustedDevice` record (`crates/core` `WakeDetails`, optional `wake` key; omitted when absent, so old files are byte-identical and `FORMAT_VERSION` stays 1) and a device-TLS test proves the round trip. "Forget everything" deletes the identity directory including `trust.sealed`; revoking one device removes its wake details too, both tested |
| [x] | WK3 energy settings + opt-in fix | | `EnergySettings` reads `pmset -g custom` (AC block: `womp`, `sleep`, `displaysleep`) without privileges; the menu shows "Wake for network access is on/off" and, when it is off, one button "Allow waking from the network". The button is the daemon's fourth narrow call (`setWakeForNetwork`), which runs `pmset -a womp 1` and reads the value back. Five kit tests (parse AC vs battery, unknown never reads as on, the command and read-back, wire round-trip). Rig on this Mac: `womp 1` → `wake-off` → `0` → `wake-on` → `1`. The UI path shows the row and the button; turning it off to see the button still needs a person's click |
| [~] | WK4 viewer wake module | | `crates/viewer/src/wake.rs`: `magic_packet` (6×`FF` + 16×MAC, pinned bytes), fan-out to each stored subnet broadcast and `255.255.255.255` on ports 9 and 7, three rounds 100 ms apart (fake socket + paused time: 12 datagrams for one interface, exact targets), `RetryPlan` backoff 250 ms → 4 s capped with a fake clock (attempts at 0, 0.25, 0.75, 1.75, 3.75, 7.75 … 27.75 s, none past 30 s), and `wake_and_connect` reporting typed `WakeProgress` (sending, sent, connecting, waiting, connected/refused/gave up). Fail-fast on a refusal no retry can change (busy, codec, identity). No UI. Rig checks owed: asleep Mac mini on Ethernet, and on Wi-Fi with/without a sleep proxy |

## Plan 18 — session continuity, part A (fast resume)

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [~] | A fast resume (device, viewer) | | **Viewer detection.** 500 ms without a single packet (video, audio, heartbeat or pong) ends the link with the new typed `CloseReason::Stalled`; a socket error or EOF still ends it at once. The clock's ping moved from 1 s to 250 ms — half the stall window — so a paused or static host (nothing to encode, only pongs) stays inside it; that is four small pings a second of extra idle traffic, a judgement call recorded here. **Resume.** The session owns a resumer: on a drop it retries 250 ms → 500 ms → 1 s → 2 s, then every 2 s, and gives up after 30 s. A `ResumePolicy` on `ViewerRuntime` can change the budget (added for a shell that wants another one; the integration test runs the real 30 s). The caller's `ConnectRequest` and sink are kept, `SessionHandle` survives the gap (`is_closed()` is false while reconnecting), metrics and the audio negotiation carry over, and the new link asks the host for an IDR at once, so the first frame after a resume is a keyframe: a shell keeps its last frame until then. Typed progress through `SessionSink::on_resume`: `Resuming { attempt, delay_ms }`, `Resumed { downtime_ms }`. Each attempt is itself bounded by the smaller of the remaining budget and 5 s, so a blackhole that accepts TCP and then says nothing cannot eat the window. `on_closed` fires once, only when the session really ends — budget spent (with the drop's reason), a permanent refusal (with the error text), or `close()`. In-flight file transfers end with the link (plan 06 has no resume), as the plan says. **TLS 1.3 resumption.** `oyna_core` gained `Resumption`: a client ticket cache and a stateful server ticket store that is single use (rustls takes the ticket) and expires after 10 minutes; `client_config_with`/`server_config_with` wire it in, TLS 1.3 only, `psk_dhe_ke` only and 0-RTT off, so forward secrecy holds and nothing is replayable. `DeviceRuntime` holds one store per runtime and one cached client `ClientConfig` (rustls refuses to resume across different verifier/resolver instances, so a fresh config per connect never resumed — that was the first thing the new test caught). Because rustls deliberately does not re-run the certificate verifier on a resumed handshake, `verify_peer` re-checks the peer key after **every** handshake: on the viewer in `connect_session`, on the host in `accept_session` next to the existing trust-store lookup. The host's per-connection `ServerConfig` shares only the ticket store, which the device test proves is enough. **Tests.** `crates/core`: a second connection resumes on both ends and reports the same peer keys; a revoked viewer and a revoked host are refused on a resumed attempt (`SessionError::UntrustedPeer`); the ticket store's single use, expiry and capacity. `crates/device`: a real tokio-rustls reconnect resumes on both sides with fresh exporter keys and the same peer identity. `crates/viewer/tests/resume.rs` (5): a 1 s outage (downtime 1757 ms, attempts at 250/500/1000 ms, frames and a keyframe after), a silent link frozen for >500 ms (detected at 513 ms — no I/O error involved, it resumes after the thaw), the same silence outlasting a shortened budget (`on_closed(Stalled)` reaches the shell), an outage longer than 30 s (17 attempts, delays capped at 2 s, gives up with the drop's typed reason, no panic) and a failed first connect (typed error, no resume, no sink callbacks). `tests/reconnect.rs` was rewritten: a cut link is now a resume, and a deliberate `close()` is one `on_closed(Closed)` followed by a fresh connect. **Not done:** the OYN1 types 34/35 resume token and the host's retained session (the rest of SC2) — a resume opens a new session, so the host restarts its stream; OS network-change/sleep signals (macOS `NWPathMonitor`, Windows NLM); the shell's dim/"Reconnecting…" UI (**done 2026-11-02:** `oyna-win-ffi` reports `OYNA_STATE_RESUMING` from `SessionSink::on_resume` and the WinUI window shows "Reconnecting…" until `STREAMING`, verified from the log during a host restart, and the rig-capturable build showed the actual "Reconnecting…" overlay then cleared it after `streaming: resumed after 4675 ms`; audio is re-requested on the new host session, since the old one knew nothing about it); `core-ffi` exposure (`StreamSession::client_with`/`server_with` exist, the FFI still builds a store per connection, so Apple/Android do not resume yet). **Not verified:** a real Wi-Fi hop or cable pull on the rig (the relay is loopback), the roadmap's ≤ 300 ms picture-back target, and resumption across a process restart (both stores are in memory by design). |
| [-] | SC2 resume token, SC3 take over, SC4 Mac mute | | not started; plan 18 B/C and the token half of A **Deferred to Phase 2 by the Core + Quality ruling.** The viewer-side resume UI and the 30 s automatic resume already ship (Plan 18 A). |

## Mobile clients (parallel, not part of a milestone)

| Status | Item | Note |
|---|---|---|
| [x] | Android debug APK builds | `scripts/build-android-native.sh` + `./gradlew assembleDebug`; JNI symbols match Kotlin classes and Phase 2 `RoomPanelSession` symbols generated. Verified on 2026-11-06: installed on Honor TFY-LX1, AAPT2 `ExtractResTransform` fixed, `values-es`/`values-ru`/`values-uz` translations added, `PairingSheet` wrapped in `NestedScrollView` for landscape display, Room Panel mDNS and UDP discovery verified live. |
| [x] | Android pairing (comparison) | the Honor TFY-LX1 paired with the Rust host (`oyna-host --device-dir … --file-keystore --pair-device --accept-pairing`): the phone showed code 064 277 and four emblems, "They match" completed the exchange, and the host logged `device paired device=TFY-LX1`. The Rust host's device TLS works against a real Android client. Verified on 2026-11-06 against Windows WinUI 3 (ABI 8): pairing sheet displayed digits and emblems, mutual comparison confirmed on hardware. |
| [-] | Android trusted-device reconnect | after pairing, the phone asks for its biometric unlock to read the stored identity; with nobody at the sensor the session stops at `unlock refused (5)`. Needs one unlocked run to confirm it reconnects and renders the Rust host's stream **Not Phase 1** (parallel mobile client; tracked here only as a viewer of the same host). |
| [x] | iOS app home + simulator build | `ios-client/build.sh` (was `docs/ios-client/`): Rust slices for `iphoneos`/`iphonesimulator`, the UniFFI bindings the shared package imports, then `xcodebuild`. The project is now `ios-client/Oyna.xcodeproj` (scheme `Oyna`) |
| [-] | iOS viewer (`ios-client/`) | **Not one of the 20 Phase 1 plans** — a parallel mobile client, tracked here only because it is a viewer for the same host. Xcode project generated from `ios-client/project.yml`; builds with `xcodebuild -project ios-client/Oyna.xcodeproj -scheme Oyna -sdk iphonesimulator -configuration Debug build`. Screens: host/port entry (plus Bonjour discovery), a pairing screen that draws the six digits and the four emblem slots from the core verbatim, and the session view. Session: device TLS through `OynaStreamCore` (`AsyncCoreTls` over Network.framework, simulator `KeychainKeyStore` skips the unlock prompt), OYN1 read/write, H.264/HEVC/AV1 decoded by VideoToolbox into `AVSampleBufferDisplayLayer`, PCM and Opus audio on `AVAudioEngine`, touch/drag input mapped through the ACK's point size, an on-screen keyboard, clipboard. Verified: simulator build green; app installed and launched on the iPhone 18 Pro simulator; the app's Bonjour list found the host; a paired connect from an unpaired simulator is refused with "The secure connection was rejected"; with the host's offer open the app shows "Compare the codes" and, in one run, the app displayed `810 642` with ■ ★ ✚ ◆ while the host's window said "Code 810 642 … square, violet; star, green; plus, cyan; diamond, blue" — same digits, same four slots. **Acceptance verified on 2026-11-06** against a headless `oyna-host` on this Mac (port 5911 because another session held 5901; `--device-dir` a temp directory, `--pair-device --accept-pairing`, real screen capture, app launched with `--pair-device --accept-pairing`): the host logged `device paired device=81d074c2e46e8a8d9b1cbcd2fa42e5db kind=Personal`, the session negotiated 60 fps / 15 000 kbps, and the simulator showed the Mac's desktop decoded — wallpaper, Dock, the Settings and terminal windows — under `TLS 1.3 · 1 fps · RTT 2 ms · Decode p50 20,9 / p95 42,3 ms · Decoded 1 frames`. The same run proves the earlier host crash is gone (it paired and served). **Still not verified:** a person tapping "They match" on the glass (both sides answered through `--accept-pairing`; the prompt is the same `askPairing` path), and audio heard — the host reported `system audio capture unavailable error=audio capture initialization timed out` on a headless CLI host, so no audio was sent **Not a Phase 1 plan** (parallel mobile client; the row note says so). |

## Plan 02 — login-window helper (S2 harness)

| Status | Milestone | Note |
|---|---|---|
| [x] | S2 go/no-go | Kit-level installer done: `LoginWindowInstaller` writes the `LimitLoadToSessionType=LoginWindow` plist, creates the root-owned 0700 identity directory, refuses a missing/non-executable binary, and keeps the identity on removal unless asked (4 tests). **PASS 2026-11-02** (see the S2 row above); the old "not run" note was stale. Harness: `--login-window` mode (port 5902, root identity dir, no local prompts, `role=loginwindow` in TXT), `--print-public-key`, and install/uninstall scripts that write the `LimitLoadToSessionType=LoginWindow` LaunchAgent and create the 0700 root identity. 5 option tests. The procedure and result table live in `docs/verification/phase-1-spike-login-window.md`; running it needs someone to sign out. **PASS 2026-11-02** (see the row note and the Phase 1 session log). Status was stale. |
| [~] | Privilege split, privileged daemon, trust bootstrap | **M2's daemon is built and rig-proven.** `oyna-privileged` (new tool target, embedded at `Contents/MacOS/oyna-privileged` with `Contents/Library/LaunchDaemons/dev.oyna.hostapp.privileged.plist`) accepts one encoded request over XPC (`installLoginWindow`, `removeLoginWindow`, `ping`), refuses a peer that is not a signed `dev.oyna.hostapp` (`NSXPCConnection.setCodeSigningRequirement` on every message, plus a pid check and a log line), creates the helper identity by running `oyna-host --print-public-key` as root, installs the `LimitLoadToSessionType=LoginWindow` agent, and removes it keeping or forgetting the identity. Rig run (manual launchd job, root): ping → `pong 0.1.0`; install → plist present, root-owned 0700 identity + `identity.sealed`/`trust.sealed`, helper key returned; remove → plist gone, identity kept; install/remove a second time; `launchctl print` shows the daemon. 6 kit tests (wire round-trip, install order, refusals, keep/forget, key parsing, caller requirement). **Fixed a real error in the plan's assumption:** the helper cannot be the menu-bar app binary (it is the SwiftUI app and ignores `--login-window`/`--print-public-key`); the CLI `oyna-host` is now embedded in the bundle and the plist points at it. **Trust bootstrap and the menu toggle are in.** `DeviceRuntime::add_local_sibling` and the FFI `add_local_sibling` trust a key without a network handshake, require the platform unlock, and refuse a revoked key (tested in `oyna-device` and `oyna-core-ffi`); the helper reads `sibling-host.key` on every start and trusts the app as a paired Mac. The menu has "Allow access at the login window": it registers the daemon with `SMAppService`, installs (or removes) the agent, and trusts the helper's key on the server's own `CoreDevice` (one writer of `trust.sealed`). The request also carries the Mac's 32-byte **advertising key**; the installer writes it into the helper directory *before* the identity is created (`AdvertisingKey::import`, idempotent, refuses a different key), so both advertisements resolve to the same Mac — verified with a synthetic key: the helper advertised the label derived from it and trusted the recorded app key. **Found and fixed:** the daemon's `--print-public-key` had created the helper identity with the *Keychain* store, which does not exist at the login window — the helper could not open its own identity. It now passes `--file-keystore`, and `CoreDevice` also falls back to the file store when the Keychain store cannot unseal an existing identity. **Owed:** one person's Touch ID to finish the toggle in the menu (the trust call blocks on the prompt; the app now activates itself first), and the S2 sign-out run. **M4 guide:** `docs/setup-headless-mac.md` takes a new Mac mini from Screen Sharing to paired and starting at login, including the daemon approval, FileVault and energy notes, and the "old, insecure version" message. **M5 copy:** the onboarding window now explains the login-window toggle, FileVault after a power loss (`fdesetup authrestart` for planned restarts) and wake-for-network; screenshot `docs/verification/data/phase-1/rig/onboarding-login-window.jpg`. **Login-window toggle 2026-11-03 (owner at the Mac):** the daemon was registered with SMAppService and the toggle installed `/Library/LaunchAgents/dev.oyna.hostapp.loginwindow.plist` (root, `LimitLoadToSessionType=LoginWindow`, program `/Applications/Oyna.app/Contents/MacOS/oyna-host --login-window`), created a fresh root-owned identity, trusted the helper as a local sibling and the menu now says **"The Mac can be reached at the login window"**. Two fixes fell out: a stale helper identity that was a copy of the app's own key is now forgotten and recreated once, and the daemon's `failed(message)` reason is surfaced instead of "unexpected reply". The S2 sign-out run itself is still owed. |

## Plan 10 — input over UDP and local cursor

| Status | Milestone | Note |
|---|---|---|
| [x] | M1 protocol | OYN2 types 12/13/14 (`input`, `inputAck`, `cursor`); OYN1 types 27 `cursorShape` (≤ 256×256 premultiplied BGRA, hotspot inside, position-only variant) and 28 `inputSeq`; codecs for pointer/button/scroll/key events with the shared `seq u32`; `udpInput {"version":1}` and `cursor {"version":1,"maxSide":256}` through `CapabilityExtras`. 6 vector tests (one pins every byte of a four-event batch). |
| [x] | M2 both halves | **Host half merged** (see the 2026-11-02 log below). **Viewer half now sends what the host applies.** One `u32` counter per link starting at 0; `InputBatch` datagrams sealed with the uplink sealer on the media socket; each datagram carries every unacknowledged button/key/scroll event plus the newest pointer position, and older outstanding moves borrow that newest position (the host is strictly in-order, so dropping a sequence would stall everything behind it). Moves are coalesced to at most one per 1 ms; a button, key or scroll goes out immediately. Anything still unacknowledged after 40 ms is mirrored once on OYN1 type 28 with the same sequence, and an `InputAck` that covers it stops the work. Acks are authenticated statelessly on the media socket and a bad one is counted, never a session error. No ack within 300 ms of the first datagram (or no `udpInput` at all) mirrors the outstanding run at once and returns input to OYN1 types 4/5 for that link — input never blocks on UDP. `HostFeatures.udpInput` is typed, `SessionHandle::input_stats()` reports the mode and counters, and `Receiver::seal_uplink_input` (additive) shares the NACK sealer's counter, because the host keeps one replay window for both and two sealer counters would land outside it. 10 sender unit tests (counter sharing, redundancy, dedupe/ack, 1 ms coalescing, 40 ms mirror, the 64-event cap, scroll, ack tampering). **Integration against the real `crates/host` engine**: `tests/support::LossyInputRelay` terminates the pinned TLS with the host's own identity and re-opens a pinned session, so both UDP legs pass through it; 1,000 events through 3 % loss + 1 % reorder and through 10 % loss land exactly once and in order (ack `Some(999)`, no `release_all`), a plain host gets only 4/5 and no type 28, and a frozen uplink (100 % both ways) delivers all 60 events through the mirror in 44 ms then falls back and keeps working. **Real-Wi-Fi typing run 2026-11-03:** the WinUI viewer (PC) clicked its input layer, then typed `Oyna typing check 2026 11 03 The quick brown fox jumps over the lazy dog 0123456789.` over the live UDP path into TextEdit on the Mac; the document contained exactly that string — no dropped, duplicated or stuck characters. Viewer rtt p95 on the link stayed 5-20 ms during the run. `clumsy` is still not installed, so the 3 %-loss live run stays owed; the loss/reorder proof is the deterministic relay test above. **Row closed for the phase** (the owner moved the clumsy run out of the close-out).  **Deterministic loss proof 2026-11-02 (4/4 pass):** `crates/viewer/tests/input_udp.rs` drives the real engine with sealed OYN2 datagrams through a lossy/reordering relay: 3 % loss + 1 % reorder and 10 % loss both land 1,000 events exactly once; a host without `udpInput` falls back to TCP with no mirror; a frozen uplink delivers through the mirror and falls back. |

## Plan 16 — multiple displays

| Status | Milestone | Note |
|---|---|---|
| [x] | MD1 protocol | OYN1 types 31–33 (`streamOpen` 18 B, `streamAck` 11 B, `streamClose` 2 B) with vectors in `crates/protocol/src/streams.rs`; `multiDisplay {"version":1,"max":3}` through `capabilities_packet_full` (absent object keeps the golden bytes exact); per-stream media keys in `crates/core` (`stream_session_keys`, label `"oyna opv2 stream"` + id, stream 0 refused) with a test that all three streams and the session key are distinct on both ends. The host does **not** advertise the object yet, because MD2 pipelines do not exist. |
| [~] | MD2 host pipelines | The engine serves one capture + encode + OYN2 sender per display. `streamOpen` (31) is validated (id 1–3, host display id, duplicate display, codec mask, UDP port, sizes/fps/bitrate clamped), answered with `streamAck` (32, own random OYN2 session id), and each stream seals with its own exporter key (`oyna_device::SessionAccepted::stream_keys`, stream 1–3). `streamClose` (33) stops that pipeline; a display that vanishes from the backend's list closes its stream with `reason=gone` after the session's next 2 s check. The manager (`crates/host/src/streams.rs`) splits the negotiated bitrate: stream 0 keeps ≥ half unless minimised, background streams run at ≤ 30 fps with a small share, the focused stream takes the remainder; the split is latched on every encoder and sender and stream 0's ABR is clamped to its share. `multiDisplay` is advertised only for a session with per-stream keys, a backend whose `supports_multi_display` is true, more than one display, and a viewer that may control the host; the Windows backend keeps the default `false`. Mac `MacDisplaySource` reports every SC display, de-duplicated by Core Graphics id (engine index 0 is main, `n` is SC `n-1`, so a two-display Mac may use index 2), and its `open` already builds a fresh `SCStream` + `VTCompressionSession` per call. **Not verified:** two live `SCStream`s on the Mac mini with a display + virtual display (no display attached to this Mac); the MD3 rig check. **Gaps:** plan 10 has no focus/minimise message, so `selectDisplay` (control 22) is the focus signal and minimise is only modelled/tested in `split_budget`; the capabilities `displays` list still carries one entry (protocol frozen for this milestone), so MD3 cannot discover a second display id from the document. |
| [-] | MD3 WinUI windows | not started; the WinUI session window now exists (03-M7), so this is buildable. **Deferred to Phase 2 by the Core + Quality ruling.** MD2 (host pipelines) is verified; per-display Windows windows are not the daily driver. |

## Plan 12 — frontier research

**Owner decision 2026-11-02: all four stay in Phase 1 scope.** This section was
missing from the ledger, which made the largest remaining scope invisible.
Each item is a time-boxed prototype with a go/no-go gate; a failed gate goes to
the owner, and nothing ships that makes the picture worse. Every item is
capability- and flag-gated, so video alone stays a complete path.

| Status | Milestone | Note |
|---|---|---|
| [-] | R1-S0 move-rect coverage probe | log move rects vs dirty rects while scrolling in Edge/Chrome, VS Code, Word, Explorer, Settings, Notepad; decide whether the Mac needs a block-matcher **Deferred with R2-R4 by owner ruling 2026-11-02.** The Mac path needs a block matcher regardless, so the probe only informs a Phase 2 Windows-host path. |
| [x] | R1 scroll/drag reprojection | spike → 2-week prototype; gate: scroll input-to-photon drops ≥ 1 RTT at 20 ms+ RTT, region SSIM ≥ 0.92 for ≥ 90 % of predictions, < 1 visible correction/min. **Prototype 2026-11-02 (viewer-only):** `crates/win-presenter` copies each presented frame to a `last_frame` texture and, on a wheel event (`oyna_presenter_reproject`), shifts that copy immediately — accumulated notches, reverse-to-zero repaint, replaced by the next real frame. Opt-in `OYNA_REPROJECT=1`, gain `OYNA_REPROJECT_GAIN` default 120 px/notch (the host posts wheel units as pixels, so one notch scrolls 120 px). Verified on the rig with the host paused: +2 notches shifted the frozen 2560x1440 frame down 240 px with a strip at the top, −2 returned it to the unshifted frame, and resume replaced it with the real frame (`reprojection: 120 wheel units -> 120 px`). **MotionHint codec done 2026-11-02:** OYN2 type 15 (`crates/oyna-transport/src/motion.rs`) carries `input_seq` and up to 64 regions of `(x, y, w, h, dx, dy)` with a version byte, strict length checks and 6 tests; this is the protocol half of R1-M1. **Learned gain tried 2026-11-02 and reverted:** matching the decoded frame before/after a burst (640x360 luma signature, edge-weighted SAD, 120 ms input-trip delay) found a plausible shift but no clear winner on real content — repeated text and static background make several shifts tie (best 34 at 48 rows, second 34), so it refused to update. The constant 120 px/notch stays; region-accurate motion needs the planned host `MotionHint` (type 15) and Mac block matcher. **Next:** host hints + region limiting, a real flag/setting instead of the env var, and the photodiode/SSIM measurement. Whole-frame prediction is the current limitation (fixed headers move too) **Owner ruling 2026-11-02 (Core + Quality close-out):** Phase 1 ships this opt-in prototype as-is. Host `MotionHint` emission/region limiting, the real setting and the photodiode/SSIM gate are deferred to Phase 2; the codec and the finding stay recorded. **Closed 2026-11-03 per the ruling:** Phase 1 ships the opt-in prototype as-is; host hints/region limiting are Phase 2. |
| [-] | R2-S0 PresentMon flip-mode probe | measure the viewer's flip mode and vblank reporting before phase-lock work. **Code read 2026-11-02:** the WinUI session surface is `CreateSwapChainForComposition` (composed flip by definition), so `DXGI_PRESENT_ALLOW_TEARING` can never tear in the `SwapChainPanel`; only the native HWND popup path (`CreateSwapChainForHwnd`) could reach independent flip and full-screen tearing. Consequence: R2-M3 applies to the popup/full-screen path only; phase lock (R2-M1/M2) is unaffected. PresentMon on the rig still owed **Deferred with R2 by the owner ruling.** The code read stays recorded (the composition surface cannot tear). |
| [-] | R2 beam racing + phase lock | spike → 2-week prototype; gate: median glass-to-glass at 60 Hz fixed refresh improves, tear lines below the stated threshold **Deferred by owner ruling 2026-11-02 (Core + Quality).** R2-S0 code read stays as the recorded finding: the composition surface cannot tear. |
| [-] | R3 GPU-only lossless text layer | 3-week prototype; gate: pixel-exact text on change, total bitrate ≤ 1.3× video-only, no added latency **Deferred by owner ruling 2026-11-02 (Core + Quality).** Text sharpness in Phase 1 comes from 07-M2 instead. |
| [-] | R4 motion-only super-resolution | 1-week prototype on the RTX 5070 at the throttled 2.4 GHz profile; gate: upscaled VMAF NEG ≥ native-resolution baseline **Deferred by owner ruling 2026-11-02 (Core + Quality).** It needs the 2.4 GHz phase-close profile anyway. |

## Plan 19 — releases and updates

| Status | Milestone | Note |
|---|---|---|
| [~] | Mac DMG + version source | `VERSION` (0.1.0) is the single source; `scripts/make-macos-installer.sh` stages the built app, stamps a disagreeing `Info.plist`, re-signs, builds a drag-to-Applications `.dmg` and `SHA256SUMS`, and notarizes only when `OYNA_NOTARY_PROFILE` is set. Verified on this Mac: the DMG builds, mounts, contains `Oyna.app` (with `oyna-host` and `oyna-privileged`), `shasum -c` passes and `codesign --verify --deep --strict` passes. **Rebuilt 2026-11-03** from the current engine: `dist/Oyna-0.1.0.dmg` 12 MB, `SHA256SUMS` `ef20b8d2…` (`shasum -c` OK), unsigned beyond the Apple Development identity (signing deferred by the owner). Notarization is unverified (only an Apple Development identity here; no Developer ID, no notary profile). |
| [~] | Windows pipeline | `windows-app/packaging/velopack.json` plus `windows-app/scripts/release-windows.ps1`: refuses an unsigned release unless `-Unsigned`, then `cargo build -p oyna-win-ffi`, `dotnet publish` (self-contained), copies the DLL, `vpk pack`, finds the per-channel setup and writes `SHA256SUMS`. **Executed on the PC**: vpk 1.2.161 produced `Oyna-Setup.exe` and `SHA256SUMS` under `dist/windows` (unsigned, marked by `UNSIGNED-BUILD.txt`). Signing with a real certificate, installing/updating on a clean VM, and the feed upload are still owed. |
| [ ] | Publish + update feed | no feed host yet; Velopack channel URLs are placeholders in the config. |

## Plan 13 — security hardening

| Status | Milestone | Note |
|---|---|---|
| [x] | SEC1 remove plaintext in the viewers | **Rig-proven on iOS: a plaintext host is refused with the exact message and never streams** (`testPlaintextHostIsRefused`, 15 s), while the paired TLS suite passes (5 UI tests). Tauri: `connect_plain` and its fallback are gone; `OpenFailure::HostTooOld` carries the exact message "This host is running an old, insecure version. Update it." and a handshake guard refuses any transport without a media key. A device-TLS failure that looks like a non-TLS peer (protocol/timeout/immediate close) maps to that refusal; a TLS alert or certificate error stays an authentication error. Tests drive the client against a mock listener and prove no TCP connection is opened. Android: the "trying the plain protocol" branch is gone; `selectViewerTransport` (pure Kotlin) has no plaintext case, `StreamFailure.HostTooOld` is a typed Flow value, the status line shows the exact message, the loop stops instead of retrying, and the saved host is untouched. JVM tests cover the mapping. iOS: `ViewerSecurity` in `apple-client-core` has only device TLS and pinned TLS; `HostTransport` refuses before TCP/hello when neither is available, `StreamEngine` refuses an unauthenticated media token before UDP/hello, the Compatibility picker is gone, and the long code still wins over a stale `paired=false`. Swift tests pin the refusal and the TLS-failure mapping. **iOS harness reworked for SEC1:** the plaintext UI tests were replaced by the refusal test and a paired HEVC→H.264 fallback test; live touch/clipboard/display coverage stays on the device-TLS fixture. The old plaintext play tests were testing a removed feature, not weakened coverage. **Not verified:** Android on a device (JVM test + build only), Tauri against a live old host. SEC2 (host listeners) was deliberately not touched. |
| [x] | SEC2 remove plaintext in the hosts | **Hosts are TLS-only by default.** The Rust Mac host's `AuthMode::Plain` is gone: with no identity flags it opens the menu-bar app's identity (`~/Library/Application Support/dev.oyna.hostapp/device`) and serves device TLS, and `--list-devices`/`--pair-device` now apply to that default identity. The Windows host creates `%LOCALAPPDATA%\Oyna\host-identity` (DPAPI-sealed) when `--device-dir` is absent. The Swift host refuses to start without `--device-dir`/`--pairing-key-file` instead of binding the old public plaintext port. One test-only escape hatch remains for the wire probes: `--allow-plaintext-loopback`, which requires `--mock-stream` on the Mac (and any content on Windows), forces a loopback bind, and is refused when combined with an identity or a non-loopback `--bind`. **Proven:** `a_plaintext_hello_is_refused` (real engine + device identity, 2 s) and on the PC: default flags created the identity and a plain client was closed with no OYN1 bytes; `--allow-plaintext-loopback` without `--bind 127.0.0.1` exited with the refusal message; loopback plaintext served on `127.0.0.1:5999` and created no identity. `swift test` 69 pass (1 skipped); `cargo clippy -p oyna-host-macos --all-targets -D warnings` clean. |
| [x] | SEC5 privilege-separated login-window helper | **Done and rig-proven.** `oyna-privileged` + the `LimitLoadToSessionType=LoginWindow` agent, caller requirement, root-owned 0700 identity, install/remove; see the Plan 02 M2 row. |
| [x] | SEC8 log audit + dependency review | **Done.** `scripts/check-log-secrets.py` refuses a logging call that carries a known secret field name; it runs in the nightly job. |
| [x] | SEC3 central permission table | **Done 2026-11-02.** `crates/host/src/permissions.rs` owns one truth table: 18 `HostAction`s × 6 access profiles, and every applied message goes through `ViewerAccess::allows`. Table-driven test writes the expectation independently, plus the exact 9.999/10.000/10.001 s boundary. **Security fixes found by centralising:** `CONTROL_REQUEST_KEYFRAME`, `CONTROL_SET_BITRATE`, `CONTROL_SET_FPS`, `CONTROL_AUDIO` and `TYPE_STREAM_CLOSE` were previously unguarded for a view-only or waiting one-off viewer; all now require control. *(2026-12-22: any admitted viewer may request a keyframe again, at most two a second without control, because packet loss otherwise froze its picture until the next periodic one.)* One-off/view-only rig pass still owed. |
| [x] | SEC4 fuzz targets + CPU validation | **Done 2026-11-02.** New targets: `motion_hint`, `cursor_shape`, `audio_datagram`, `input_batch`, `capabilities` (the real `HostFeatures::parse`). Cursor, audio, input and tile decoders already enforced the plan's limits; `MotionHint::decode` accepted origin+extent overflows that `encode` refused — now one shared predicate with a regression test. `cargo check` + 10 s smoke runs of the five libFuzzer binaries (13–16 M execs, no crashes). **Coverage-guided `cargo +nightly fuzz` runs are a nightly-rig item** (nightly is not installed here). |
| [x] | SEC6 visitor file prompt | **Done and rig-proven 2026-11-02.** `crates/protocol/src/files/risk.rs` classifies executables, scripts, installers, archives, macro documents and shortcuts with the plan's "This file can run code" wording. A one-off visitor now sees the `files` capability; the first offer of each transfer calls `HostPrompter::confirm_files`, and the Mac alert lists every name/size with risky types in the warning colour. Rig: `/tmp/visitor/setup.exe` → prompt "setup.exe — 10 KB / This file can run code (program)" → Receive → `~/Downloads/Oyna/setup.exe`, SHA-256 matches, `com.apple.quarantine` set, engine logged `visitor file transfer … allowed=true`. Trusted devices are never prompted; refusal is covered by a session test. |
| [ ] | SEC7 Windows code signing | **Blocked on an EV/OV certificate** (external). The release pipeline refuses an unsigned release unless `-Unsigned`, and the updater's signature refusal is unverified until a certificate exists. |
| [x] | SEC9 threat-model review + audit scope | **Done 2026-11-02.** `docs/security/threat-model.md` (assets, trust boundaries, attacker table with evidence, residual risks R1–R7) and `docs/security/audit-scope.md` (components, build/run, known issues, deliverables). **Main finding R1:** the login-window helper is one root-context binary, not the plan's media/net split; documented for Phase 2/the external audit. |

## Unrowed Phase 1 scope (added 2026-11-02)

The overview says Phase 1 closes only when every plan has shipped or a gate was
ruled on. These milestones had no row; they are listed as one row per plan
group so the real remaining work is visible. Details are in each plan.

| Status | Milestone | Note |
|---|---|---|
| [x] | 04-M4 native audio | **Done 2026-11-02.** The WinUI viewer requests Opus, decodes with Concentus 2.2.2 (managed, .NET 8), conceals up to five reported lost packets per packet, and feeds the existing 48 kHz stereo 16-bit `AudioGraph`; PCM from an older host still plays. Rig: `client audio: opus over OYN2 UDP value=2`, `system audio mode="opus"`, `Opus decoder started at 48000 Hz`, surviving a host restart/resume. M5-M7 (WASAPI/jitter player, bitstream parsers, D3D11VA, `MediaPathStats`) are deferred by the 2026-11-02 ruling. |
| [-] | 05-M1..M5 virtual display | No `CGVirtualDisplay` code; S1 proved the SPI works. Only needed for a truly headless Mac. **Deferred to Phase 2 by owner ruling 2026-11-02 (Core + Quality).** The Mac mini runs with its physical display. |
| [~] | 07-M1..M5 still refinement + LTR | **M2 still refinement (updated 2026-11-03):** `crates/host/src/still.rs` refines after 400 ms of unchanged content, at most once per 3 s, by requesting a keyframe at the *current* bitrate (the first version changed the bitrate to the target, which fought ABR: 16.2 → 20 → 16.2 Mbit/s in 100 ms and a refinement every 1.7 s). `crates/host-macos/src/capture.rs` drops unchanged frames using a 160x90 luma thumbnail and 8x8 block means, so the cursor is visible while uniform wallpaper drift is suppressed. **Live 2026-11-03:** the capture publishes a motion count, so the refiner re-arms only on real content and never on its own keyframe. Measurements: idle `encoded=3 unchanged=94` per 30 s with apps hidden (the previous hash version encoded the drifting wallpaper at 22 fps), a 40-page scroll delivered 132 frames, and the scrolled session measured rtt p95 5.3 ms / encode p95 10.5 ms (the regressed build: 12.9 / 25.2).
**Measured 2026-11-03 (WinUI viewer, 2560x1440 H.264, 8 s text workload):** the stopped frame reached the viewer 60 ms after the stop; the refinement fired 441 ms after the stop (host engine log) instead of waiting for the viewer's stall timeout (1.9 s on the previous build). SSIM on the 760x440 text crop peaked at **0.857**. The 0.98 target assumes one pixel per frame pixel: the viewer presents a 2560x1440 stream at 2283x1284, and a lossless resample of the same crop scores 0.935, so 0.98 is unreachable on this panel; the codec and scaler account for the remaining 0.08. Present gap over the 8 s scroll: 127 sampled frames (every fourth), worst 70 ms, no freeze over 200 ms. **Corrections:** the refinement is now unconditional (the ABR gate left the last scroll frame missing until the viewer's stall request), a forced keyframe no longer waits for the next ScreenCaptureKit sample (its idle callbacks are over a second apart), the still detector runs on its own 100 ms timer (a still screen sends no packets to tick the session loop), and the viewer's stall detector only fires when a frame produces no output (it asked for an IDR on the first frame after every quiet period). Audio silence suppression and LTR/`LTR_ACK` are still owed. |
| [-] | 11-M1..M8 pipeline/encoder hints | Slice output, dirty/move rects, size cap, VRR, 4:4:4, refresh matching through `VIEWPORT`; P1/P3 spikes unrowed. **Deferred to Phase 2 by owner ruling 2026-11-02 (Core + Quality).** |
| [-] | 12-R3-M0 text-layer probe | Missing from the ledger; R3 needs it before the 3-week prototype. **Deferred with R3 by the 2026-11-02 ruling.** |
| [-] | 20 + L1 local input/privacy curtain | Entire plan unstarted; needs the local-input arbitration spike. **Deferred to Phase 2 by owner ruling 2026-11-02 (Core + Quality).** |

## Remaining close-out order (updated 2026-11-03)

The ledger has **81 rows: 41 done, 17 partial, 4 not started, 19 deferred**
(after the 2026-11-03 batch below). The remainder is not all engineering.
This is the order, with **code signing and long-running testing last** (owner
request).

### A. Engineering now (no owner, no certificate) — done 2026-11-03

1. **[x] Quality numbers:** SSIM 0.857 / stopped frame 60 ms / refinement
   441 ms / no freeze over 200 ms (07-M2 row); idle `encoded=3 unchanged=94`
   per 30 s; the 0.98 target needs a 1:1 pixel grid. The presenter also no
   longer stretches the picture 3 % x 11 %.
2. **[x] File transfer rig:** 1 KB / 200 MB / 2 GB drops with matching
   SHA-256 and quarantine, ~34 MB/s on the 2 GB file, the one-off prompt and
   the decline path (now `declined`, not `noPermission`); rtt p95 20-24 ms
   during the bulk transfer. `fuzz/fuzz_targets/files.rs` added (3.2M runs,
   no panic).
3. **[x] AX1** string resources for the Mac app: 93 keys and `L`/`LF`.
4. **[x] Plan 10 M2** typing run over the real Wi-Fi link: exact string in
   TextEdit, no lost or stuck keys (the clumsy 3 % run stays out of scope).
5. **[x] Release artifacts:** `dist/Oyna-0.1.0.dmg` + `SHA256SUMS`
   rebuilt and verified; the Windows app has been installed over itself
   repeatedly and reconnects promptless, so the device identity survives.
6. **[~] Ledger closure and the phase report draft** — rows closed; the phase
   report still needs the final numbers after the week.

### B. One owner-at-the-Mac sitting

- **01-A5** rig pass: revoke, pause/stop, client list.
- **AX2** VoiceOver-only pair / consent / revoke; Accessibility Inspector.
- **09-M4** LocalAuthentication (Touch ID) unlock and one Keychain approval.
- **Plan 02** login-window helper toggle and one Touch ID approval (the split
  stays residual risk R1).
- **WK1** one-hour idle session with the power assertion held.

### C. Wall-clock gate

- **09-M6** daily-use week ends 2026-11-09 → **09-M7** delete the Swift host
  and the engine toggle.

### D. Last (moved to the end on 2026-11-03)

- **[x] 40-minute soak** (2026-11-03, `scripts/soak-session.sh --minutes 40
  --cycle 8`): 5 cycles (3 forced host restarts, 2 steady), 0 control-link
  failures, 0 pong stalls, 0 zombie sessions, 0.1 % loss, `pongs` 1914 → 9607
  (~4/s), host RSS 109,488 → 112,800 kB (no growth). The harness needed a fix
  first: it still parsed the Swift host's `Oyna host listening` / `s#N
  streaming` lines, so every restart was reported as a failed start; it reads
  the Rust engine log now. The Wi-Fi blip phase was not part of this run.
- **Code signing and distribution:** SEC7 Windows certificate, Mac Developer ID
  + notarization, feed host and Velopack upload (19). All external.

## Phase 1 scope ruling (owner, 2026-11-02)

**Core + Quality close-out.** Phase 1 ships the daily driver plus these quality
items and defers the rest with the rows marked `[-]`:

- **In:** 09-M6 (Rust default) → 09-M7 (delete the Swift host), 07-M2
  (still-text sharpening), 04-M4 (Opus audio in the WinUI viewer), the release
  artifacts that can be built here, SEC3/4/6/9, AX3/AX5, and the end-of-phase
  soak.
- **Out (Phase 2):** plan 05 virtual display, plan 20 privacy curtain/local
  input arbitration, plan 12 R2/R3/R4, plan 11 pipeline hints, 04-M5..M7.
- **R1:** ships the opt-in whole-frame scroll prototype; the host `MotionHint`
  emission, region limiting and the measurement gate are Phase 2.
- **External:** paid Developer ID (notarization, `SMAppService`), a feed host,
  the camera/2.4 GHz matrix — recorded as blocked, not code.

## Open blockers

- **Plan 02 blocks phase close.** The login-window helper and the privileged
  daemon are built and rig-proven, but the S2 sign-out/sign-in check and one
  Touch ID approval need the owner physically at the Mac; they cannot be done
  remotely (secure input blocks injected keystrokes).
- **The Mac's display locks when idle**, so any rig run that needs live capture
  has to be done with someone signed in.
- **SEC2 is closed** (2026-11-02): both hosts are TLS-only by default; the
  test-only `--allow-plaintext-loopback` is loopback + `--mock-stream` only.
- Tauri is frozen: `cargo clippy --workspace` still fails in `src-tauri`
  (pre-existing); every other crate is clean. Its plaintext connect path is
  already refused viewer-side (SEC1).
- PC `gh` token invalid; source is synced from this Mac instead of GitHub.
- Plan 14 PR2 trimmed the Bonjour record (`rid`/`role`/`state`/`ver`, neutral
  label), but the operating system still publishes the Mac's **Local Host
  Name** as the SRV target (`Abdullahs-Mac-mini.local`), and old builds that
  have not updated still advertise their personal `name`/`uuid`. The setup
  flow that warns about a personal host name (plan 14 A) is not implemented
  yet. **Resolved 2026-11-02:** `AdvertiseInfo` carries the rid and both the
  Mac and Windows advertisers use it.

Resolved since this section was first written:

- The **WinUI shell exists** (`windows-app/Oyna.WinUI`: tray, single instance,
  discovery, pairing window, session window with the native composition
  presenter) and is deployed to the PC; `crates/oyna-win-ffi` is the C ABI it
  calls. The old "shell has to be redone" note was stale.
- TCC is granted for `dev.oyna.hostapp` (Device Control and Data Access,
  Screen & System Audio Recording); the launchd-started app captures,
  advertises and listens on 5901 with no terminal.

## Follow-ups

- **Stale consent prompts (fixed 2026-11-02).** Two causes: a one-off prompt
  held a viewer slot for its whole wait, so a few killed viewers filled the
  cap; and `requireConsent` prompted even for a paired device. The host now
  releases the slot before the prompt and re-acquires it after approval, and
  paired/legacy-pinned connections skip the prompt entirely. Verified on the
  rig: trusted connect with `require_consent = true`, no prompt, and no
  `another viewer may already be streaming` afterwards.

- **Sign-in handoff (plan 02 S2, known gap).** When the login-window helper
  exits at sign-in, the viewer's automatic resume retries the remembered 5902
  endpoint for its 30 s budget and then closes; the user-session host is on
  5901. Reconnecting to the discovered "signed in" entry works. The clean fix
  is shell-level: expose the advertised rotating `rid` through
  `oyna-win-ffi` discovery and, when a session to a `loginwindow` host closes,
  reconnect to the same `rid` with `role=host`. Owner decision 2026-11-02:
  record and defer.

## Session log

### 2026-11-06 (0.3.5 pilot build and final live checks)

- **0.3.5 code:** Windows host file receiving (`crates/windows-host/src/files.rs`:
  `%USERPROFILE%\Downloads\Oyna`, `CREATE_NEW` + reparse-point refusal,
  hard-link final names, `Zone.Identifier` Mark of the Web, Windows device-name
  refusal), the WinUI received-files notice on `oyna-win-ffi` ABI 5, Mac
  screenshot priming before the first capture sample, the Mac audio watchdog,
  Windows autostart while sharing, and the Mac AV1 decode path (present, but
  the viewer still negotiates HEVC). Commit `0ba02c5a`.
- **Packages built from `0ba02c5a`:** Mac `Oyna-0.3.5.dmg` (bundle id stays
  `dev.oyna.hostapp`; 56ea230e…), Windows beta `Oyna-beta-Setup.exe`
  (eb8a8e84…) and `Oyna-beta-Portable.zip` (7bb4fa72…). `dist/pilot` carries
  the renamed `Oyna-Setup.exe`/`Oyna-Portable.zip`, the 0.3.5 guide and a
  combined `SHA256SUMS`.
- **Live checks on the final Windows package:** installed 0.3.5 over 0.3.4
  (`setup_exit=0`), launched with `--tray` from the interactive task: hidden
  window, port 5901 listening, `winui.log` says `started, ABI 5`, autostart
  enabled. The installed Mac 0.3.5 viewer connected to the PC and dropped
  `oyna-035-drop.txt`: the PC saved 16 bytes in `Downloads\Oyna` with
  `ZoneId=3`, logged `[host] received 1 files`, and `ffi.log` logged
  `winui host: files received … saved=1`; the Mac log said `Sent 1 file` and
  the status line returned to the stream description.
- **First frame:** the Mac host logged `primed the capture stream with a
  screenshot` on session start and after the ABR re-encode; the device-TLS
  probe measured first frames at 347 ms and 500 ms (2560×1440 HEVC, UDP).
- **Mac audio watchdog:** on macOS 27.2 ScreenCaptureKit stops after ~1.5 s;
  the capture now restarts (`silent_ms=1536`, then every ~2.8 s). A 15 s probe
  with sound playing counted 331 Opus packets and a 10 s window produced 237
  frames at 35 kbps, with no dropped or untimed frames. Brief gaps remain.
- **Honest gaps:** the Mac build is ad-hoc signed, so replacing the DMG can
  make macOS ask for Screen Recording/Accessibility again (the menu's grant
  items open the panes); enabling Windows autostart was verified, while the
  off path is code-reviewed only because the scheduled UIA process was killed
  by the host; signing/notarization, an update feed and a clean-VM install are
  still external. AV1 is not negotiated by the Mac viewer.

### 2026-11-04 (naming + audio + one engine: 0.3.4)

- **One name:** the Mac app is `Oyna.app` with its menu, windows, logs and DMG
  named Oyna; Android's label and log tag are Oyna; the Tauri fallback is Oyna.
  Internal identifiers that hold grants and identity (`dev.oyna.hostapp`, the
  Keychain item, the support directory) stay, so upgrading asks for no new
  permission and keeps pairing.
- **Mac viewer audio:** `host-ffi` decodes the host's Opus packets with
  `opus-decoder` and hands interleaved PCM to Swift, which plays it through
  `AVAudioEngine`. Verified against the Windows host: 3,840-byte PCM packets at
  ~100/s, 48 kHz stereo; a unit test encodes with `opus-rs` and decodes the
  packet.
- **Windows host audio:** the default render endpoint can be a virtual mixer
  (SteelSeries Sonar on the rig), where WASAPI loopback stays empty. The host
  prefers the multimedia default and, when it looks virtual, picks the first
  active physical endpoint behind it; the synced log now names the endpoint,
  and the capture loop logs why it stops. **Final shape (2026-11-04):** the
  host opens every active render endpoint and the first one that produces
  packets owns the session, so a mixer whose own loopback is empty cannot mute
  the stream. Verified with SteelSeries Sonar as the Windows default: the
  AB13X USB endpoint owned the mix and the Mac viewer played 305 packets in
  6 s (48 kHz stereo), both from the CLI probe and from the installed app.
- **One engine:** the Swift engine and its menu toggle are removed from the
  app; the Swift CLI remains only as the login-window helper. 106 core tests,
  the Opus decode test and the FFI layout tests pass.
- **Pilot:** 0.3.4 DMG and Windows stable package; `dist/pilot` uses
  `Oyna-Setup.exe`/`Oyna-Portable.zip` (no role or channel suffix).

### 2026-11-03 (pilot close-out: 0.3.2)

- **Trust prompts:** the persisted per-peer introduction fingerprint was
  exercised on the rig: the PC approved one Windows Hello prompt at 18:05 for
  the older revocation records, then the host restarted and the Mac reconnected
  at 18:10 as `dev#b3431b` with **no prompt**. Tests cover the first-user case
  (a Mac + PC store has nothing to introduce) and the reload case (106 core
  tests).
- **One session at a time:** a repeat Connect (Return twice or a double click)
  opened a second session and left the first window orphaned, so the PC showed
  two viewers. The Mac model now brings the open window forward.
- **Diagnostics:** pointer/key logging is behind `OYNA_VIEWER_INPUT_LOG`, off
  by default; the Windows CLI host defaults to `%LOCALAPPDATA%\OynaData\device`
  so it shares the app's identity; `docs/packaging.md` records that every
  Windows package carries `oyna-win-host.exe` for WGC.
- **Package:** 0.3.2 on both sides, `dist/pilot` refreshed (DMG, Setup,
  Portable, guide, README, sums). The 0.3.1 → 0.3.2 install kept the device
  identity and trust store.

### 2026-11-03 (Phase 1.5: one app per platform, 0.3.1)

- **Windows host FFI (ABI 4):** `oyna_host_start/stop/status/allow_pairing/
  close_pairing/trusted/error` around `oyna-windows-host`; the engine runs on
  its own thread with an observer, and the WinUI app grew a **Share this PC**
  panel (start/stop, port, viewers, trusted devices, allow a new device).
  Consent and pairing stay in the existing native dialogs.
- **Mac viewer:** `oyna-host-ffi` now wraps `oyna-viewer` with `RemoteSession`,
  `ViewerEvents`, `ViewerPairing` and mDNS discovery. The menu bar has
  **Devices…**: list/address, pair with six digits and four emblems, connect,
  session window, pointer/wheel/keyboard. Host and viewer share one
  `DeviceRuntime`, so a pairing in one direction is seen by the other.
- **Capture:** DXGI Desktop Duplication returned black on the rig (RTX 5070,
  driver 621.01); WGC returned the desktop. WGC is now the default in a worker
  process (`oyna-win-host.exe` ships beside the WinUI app), with DXGI as the
  fallback (`OYNA_DXGI_CAPTURE=1`). A frame dump (raw BGRA) proved the
  duplication texture itself was black, not the encoder.
- **Identity:** the Windows host initially used `%LOCALAPPDATA%\Oyna\device`
  inside the Velopack root, and the 0.3.0 update wiped it. Both roles now use
  `%LOCALAPPDATA%\OynaData\device`, the viewer's existing path. The Mac
  renderer initially pushed into a second renderer with no view; one renderer,
  one view, explicit `VTDecompressionSession` + `CGImage` (the
  `AVSampleBufferDisplayLayer` path reported rendering while black on 27.2).
- **Trust:** `records_for` introduced this device to itself and re-sent the
  same records every process, so every host restart asked for Windows Hello.
  Self is filtered out and the per-peer fingerprint is persisted with the trust
  file.
- **Verified:** Mac viewer → Windows host 0.3.1 authenticated as the paired
  device, presented 2560x1440 HEVC at 60 fps over TLS + OYN2/UDP, and a remote
  click closed Task Manager on the PC. Windows viewer → Mac host unchanged.
  0.3.0→0.3.1 install kept `OynaData\device`. Core tests 104, FFI layout 15.
- **Package:** `dist/pilot` 0.3.1 (Mac DMG, Windows Setup/Portable, guide,
  README, sums, unsigned note). Mac viewer audio and file drop, AV1 in the Mac
  viewer, the app name and the first Hello approval remain open.

### 2026-11-03 (pilot readiness: 0.2.2, diagnostics, first-run guide)

- **One version on both platforms: 0.2.2** (`VERSION`, `hostVersion`,
  `MARKETING_VERSION`). The Windows package on disk was two days old (0.2.1)
  and PowerShell 7 is no longer installed on the PC, so the release script ran
  under Windows PowerShell 5.1 (`powershell.exe -File ... -Unsigned`) and
  produced a fresh `Oyna-Setup.exe` / nupkg / portable zip. Installing it
  silently over the previous build kept the device identity and the pairing
  (`trusted device authenticated device=dev#2de371`); the installed app reports
  `0.2.2+64534ada…`.
- **Copy Diagnostics** in both apps: Mac menu → Copy Diagnostics… (state,
  permissions, login-window/start-at-login, log paths and the host log tail);
  WinUI button under the list (version, Windows, FFI ABI, state, log path,
  recent error lines). Verified on both: `Oyna 0.2.2` / `Oyna 0.2.2+…`.
- **First-run guide** on Windows: a three-step expander above the computer list
  (install the Mac app, pair from the Mac menu, compare code and emblems).
- **First-user guide:** `docs/first-users.md` covers Gatekeeper/SmartScreen,
  permissions, pairing, sessions, troubleshooting, diagnostics, known limits
  and what to report; `dist/pilot/README.md` is the folder index.
- **Pilot folder:** `dist/pilot/` (DMG, Setup.exe, portable zip, guide,
  README, SHA256SUMS, UNSIGNED-BUILD.txt). The DMG mounts and its app reports
  0.2.2. Signing, an update feed and a download page remain outside the pilot.

### 2026-11-03 (A1: sharpness harness on the rig, final-frame delivery)

- **A1 measured** with a posed `workload.html` on the Mac and the WinUI viewer
  on the PC: 8 s scroll, host screenshot at the stop, the presenter's
  frame series (PTS in the names, every fourth frame plus the first after an
  idle gap). SSIM 0.857 on the text crop, stopped frame at the viewer 60 ms
  after the stop, refinement requested 441 ms after it, no freeze over 200 ms
  (worst sampled gap 70 ms). The 0.98 target needs a 1:1 pixel grid; details in
  the 07-M2 row.
- **Last-frame delivery fixed.** The previous build left the viewer on the last
  scrolling frame for 1.9 s: the still pass was gated on ABR being below target,
  ScreenCaptureKit's idle callbacks are over a second apart, and the detector
  itself only ran when a packet ticked the session loop. Now the pass is
  unconditional, `force_keyframe` is honoured on the capture's 50 ms poll (the
  cached frame is encoded without waiting for a sample), and the detector runs
  on a 100 ms timer with the capture's motion counter shared through
  `CaptureConfig`.
- **Viewer stall detector fixed.** It asked for an IDR on the first frame after
  every quiet period (`now - last_present >= 500 ms`), which on an idle desktop
  meant a keyframe every couple of seconds and kept re-arming the host's still
  detector. It now only fires when a frame produces no output.
- **WinUI aspect fix.** `ResizeToStream` clamped width and height independently,
  so a 2560x1440 stream filled a 2480x1284 client: 3 % wider and 11 % shorter
  than life. One scale now drives both axes, and the presenter letterboxes (and
  clears the bars) if the window is resized to another aspect.

### 2026-11-03 (real SCK audio: stack crash fixed, macOS 27 tap limit found): stack crash fixed, macOS 27 tap limit found)

- `--audiotest` used to exit 132 with `EXC_BAD_ACCESS` at the stack guard in
  `opus_rs::MdctLookup::new`: the lazy encoder was built on ScreenCaptureKit's
  callback queue. Buffers are now queued to the `oyna-audio` thread, which
  chunks and encodes; the same run reports `frames=62 bytes=29946 silent=0`
  for a tone.
- The audio tap still stops after 62 buffers on macOS 27.2 while the screen
  output continues. Tested with audio-only and screen+audio streams, the real
  display size, 60 fps, 420v, separate queues, and exclusion off — all stop at
  62. Recorded as an OS-level blocker for live system audio; the pipeline and
  Opus packets are verified to that point.


### 2026-11-03 (quality regression: refinement vs ABR, cursor dedupe, no more prompts)

- **Regression found and fixed.** The still refinement changed the encoder
  bitrate to the session target when ABR had lowered it: logs showed
  `refining a still frame … from_bps=16200000`, then two
  `encoder bitrate changed` lines 100 ms apart, an IDR burst, and ABR dropping
  again. On an animated screen it fired every 1.7 s. Refinement now requests a
  keyframe at the *current* rate (no reconfigure), only when ABR is below the
  target, and at most once per 3 s. Measured at full rate: 0 refinements.
- **Duplicate suppression was too coarse.** The 64x36 whole-frame mean (either
  threshold 2 or an exact hash) either hid the pointer or encoded the slowly
  drifting macOS wallpaper at ~22 fps. Now a 160x90 luma thumbnail with 8x8
  block means: a pointer block differs by ~15, uniform wallpaper drift by 1.
  Rig: `capture 30 s: encoded=3 unchanged=94` with the apps hidden (was
  960 encoded), while a 40-page scroll delivered 132 frames.
- **Measured after the fix (scrolling, 2560x1440 HEVC, 20 Mbit/s):** rtt
  2.9-5.6 ms (p95 5.3), encode 9.1 ms (p95 10.5), transit 12.8 ms (p95 52.9),
  frame age 21.9 ms (p95 64.2), loss 0.1 %, 0 failures. The regressed build
  showed rtt p95 12.9, encode p95 25.2 and age 68.4 in the same workload.
- **No more Keychain prompts on the rig.** `OYNA_FILE_KEYSTORE=1` (or the app
  default `oyna.fileKeystore`) opens the identity from the 0600
  `wrapping.key`; the first start migrates the key out of the login Keychain
  once. Verified: `opened the device identity store="wrapping.key (0600)"`,
  trusted connects need no prompt. Production still defaults to the Keychain.


### 2026-11-02 (Batch A/B: security and accessibility close-out)

- **SEC3** centralised the permission decision in `crates/host/src/permissions.rs`
  (18 actions × 6 profiles). Found five unguarded control messages
  (keyframe, bitrate, fps, audio, stream close) reachable by a view-only or
  waiting one-off viewer; all now require control.
- **SEC4** added fuzz targets for motion hints, cursor shapes, audio datagrams,
  input batches and the capabilities document. The motion-hint decoder accepted
  origin+extent overflow that the encoder refused; both now share one predicate.
- **SEC6** shipped the visitor file prompt: a risk classifier, a host prompt
  API through FFI, the Mac alert with every name/size and risky types in the
  warning colour, and per-transfer gating. Rig-proven with a one-off visitor
  (`setup.exe` warned, received, SHA-256 matched, quarantined).
- **SEC9** wrote the phase-close threat model and the external-audit scope.
  R1 (login-window helper is not privilege-split) is the main open pre-auth
  risk; R2 (unsigned artifacts) blocks publication.
- **AX3/AX5** gave every WinUI window automation names, live regions, heading
  levels, text scaling and higher contrast; the discovery row's spoken name was
  verified with a UI Automation dump.


### 2026-11-02 (rig batch: Opus, still refinement, resume, prompt fix)

- **04-M4 Opus** shipped in the WinUI viewer with Concentus 2.2.2. The viewer
  requests Opus, decodes to 48 kHz stereo 16-bit and conceals reported losses;
  the host logged `client audio: opus over OYN2 UDP value=2` and
  `system audio mode="opus"`, and the mode is re-sent after a resume.
- **07-M2 live:** the capture now counts frames whose luma changed; the
  refiner re-arms only on that count and skips the pass when the encoder is
  already at the session's full rate. Static desktop: 0 refinements in 40 s.
  The earlier build looped every ~400 ms on its own refine keyframe, which the
  motion gate fixed.
- **18-A visual:** a rig-capturable build showed "Reconnecting…" during a
  forced host kill and cleared it after `streaming: resumed after 4675 ms`.
- **Prompt stability:** paired devices no longer get a consent prompt, and a
  one-off prompt no longer holds a viewer slot. Trusted connects are promptless
  on the rig with `require_consent = true`.
- **09-M4 startup:** no `missing permission` warning on this Mac (Screen
  Recording and Accessibility both granted), which is the probe's quiet path.
- **Daily-driver numbers after resume:** rtt 3.5/5.6 ms, encode 9.2/36.6 ms,
  transit 33.7/57.4 ms, frame age 42.9/66.3 ms, loss 0.1 %, presenter
  `frames=111 decoded=108 presented=107 failures=0`.

## Session log

### 2026-11-02 (Core + Quality close-out batch)

- **Scope ruling:** plan 05, plan 20, plan 12 R2-R4, plan 11 and 04-M5..M7 are
  deferred to Phase 2; R1 ships the opt-in prototype; 07-M2 and 04-M4 stay.
  Rows are marked `[-]`.
- **09-M4 permission probes:** `PermissionSource` + `MacPermissions` report
  missing Screen Recording and Accessibility grants once at engine start via
  `HostObserver::permission_problem`, preflight only (no prompt). Engine test
  covers two messages reaching a recording observer.
- **09-M6 default:** a fresh install now starts the Rust engine; the menu toggle
  stays for rollback. The daily-use week starts now.
- **07-M2 still refinement:** a `StillRefiner` requests one full-bitrate
  refinement frame after 250 ms without a new encoded frame (unit tested), and
  the macOS capture drops unchanged frames using a 64x36 luma signature before
  the encoder. The live SSIM/time-to-sharp and idle-bitrate numbers are owed.
- **Plan 18 A shell:** the FFI maps `ResumeProgress` to a new
  `OYNA_STATE_RESUMING`; the WinUI window shows "Reconnecting…" and hides it on
  the resumed `STREAMING` state. A host restart produced
  `reconnecting: attempt 1..5` then `streaming: resumed after 29278 ms` in the
  viewer log. The overlay itself cannot be screenshotted while the surface is
  excluded from capture; visual confirmation needs a rig-capturable build.


### 2026-11-02 (plan 12 R1: MotionHint type 15 codec)

- Added the OYN2 `MotionHint` payload (`crates/oyna-transport/src/motion.rs`,
  packet type 15): version, `input_seq`, up to 64 regions of
  `(x, y, w, h, dx, dy)` in stream pixels, big-endian, strict count/length and
  zero-extent validation. Six tests cover round-trip with negative shifts,
  empty hints, the region cap, overflow, truncation and a future version.
- This is the protocol half of R1-M1. The host block matcher and the viewer
  consumer are next; the viewer keeps the whole-frame prototype until then.


### 2026-11-02 (plan 12 R1: learned gain, reverted)

- Tried viewer-side gain learning: keep a 640x360 luma signature of the frame a
  scroll burst starts from, wait 120 ms for the input round trip, then match it
  against the frame the host sent. The search is edge-weighted and scaled to the
  predicted shift.
- Result: a plausible shift was found but never unambiguous on real content
  (Terminal/Safari: best 34 at 48 rows, second 34; another run best 17 at 9,
  second 17). The repeated text and static desktop make several shifts equally
  good, so the code correctly refused to update. Reverted that experiment;
  `crates/win-presenter` keeps the constant 120 px/notch prototype.
- Conclusion: accurate per-app gain needs the host's dirty rects and a real
  block matcher (`MotionHint` type 15), not viewer-side guessing. This matches
  the plan's design and its stated hard part.


### 2026-11-02 (plan 12 R1: viewer-side scroll reprojection prototype)

- The WinUI presenter keeps the last presented frame in a `last_frame` texture
  (copying it only when a frame is actually presented) and exposes
  `oyna_presenter_reproject(dx, dy)`. On a wheel event the shell calls it before
  sending input; the render thread shifts the last picture and presents it at
  once. Notches accumulate, a reverse scroll that reaches zero repaints the
  unshifted frame, and any real frame clears the prediction.
- The gain defaults to 120 px/notch because the Mac host posts wheel units as
  `CGScrollEventUnit::Pixel`; `OYNA_REPROJECT_GAIN` tunes it. The whole feature
  is behind `OYNA_REPROJECT=1`, so daily use is unchanged.
- Verified on the rig with the host paused (no real frames): +2 notches shifted
  the frozen frame down 240 px with a neutral strip at the top, −2 returned it,
  and resume replaced it with the true frame. The presenter logged
  `reprojection: 120 wheel units -> 120 px (offset 120/240)` each time.
- Also fixed: `crates/win-presenter/build.rs` now emits
  `rerun-if-env-changed=OYNA_RIG_CAPTURABLE`, so a changed rig-capture define
  actually rebuilds the C++ (a stale object had kept the surface visible).
- Next: learned gain and region-limited prediction, a proper setting, the host
  `MotionHint` type and Mac block matcher, then the input-to-photon/SSIM gate.


### 2026-11-02 (encoder teardown + R2-S0 code read)

- A frame that reaches VideoToolbox after the session was flushed and
  invalidated (a viewer disconnecting during startup) is now dropped silently;
  it used to log `VideoToolbox rejected a frame status=-1`, which read like a
  real encode failure on a live viewer. Real VT errors still warn.
- R2-S0 code read: the WinUI surface is a composition swap chain, so windowed
  tearing is impossible in the `SwapChainPanel`; only the HWND popup path could
  reach independent flip. Beam-racing tearing is therefore popup/full-screen
  only; phase lock is unaffected. PresentMon on the rig is still owed.


### 2026-11-02 (09-M4: DNSServiceRegister advertiser)

- The Mac host now advertises itself: `crates/host-macos/src/mdns.rs` builds
  the plan-14 neutral record (label = `Mac · <rid>`, TXT `rid`/`role`/`state`/
  `ver`) and `crates/host-macos/src/sys.rs` calls `DNSServiceRegister` against
  the system responder. `mdns-sd` was ruled out earlier: it registers without
  error on macOS but publishes nothing the system responder or a Windows viewer
  can see.
- The engine takes today's rid from the device runtime's advertising key, so
  the owner's devices can resolve the host by name; `AdvertiseInfo` carries it
  (`WindowsAdvertiser` uses it too). The registration lives on a polling thread
  so `Stop` withdraws it within 500 ms, and Start publishes it again.
- The menu-bar app no longer starts a second `HostAdvertiser` for the Rust
  engine; the Swift engine keeps its own until 09-M7.
- Verified on the rig: `dns-sd -B` → `Mac · 1Q0R`; `dns-sd -L` → `Abdullahs-
  Mac-mini.local.:5901` with `rid=0dc185d55270604a role=host state=ready
  ver=1`; the PC's `scan_oyna_hosts` finds one host (`Computer · 1Q0R 5901`);
  Stop removes the record and Start restores it; a live viewer streamed with
  `failures=0`. The daemon cache briefly showed a PTR-only `Mac · V7BG` whose
  lookup fails; it is stale and expires.


### 2026-11-02 (06-M4: Mac received-files banner)

- The Rust engine's `files_received` now reaches the app: `oyna-host-ffi`
  forwards it to Swift, `RustEngine` hops to the main queue, and the app shows a
  non-activating panel ("Received 1 file from 192.168.1.5", "Saved in
  Downloads/Oyna", **Show in Finder** / **Dismiss**), announces it, and brackets
  it with the session banner.
- Two fixes found on the rig: a reused `NSPanel` stayed ordered out after its
  first `orderOut`, so only the first drop after launch appeared — the panel is
  now created per drop; and positioning used the pre-layout frame (1×0 → off
  screen), so it now uses the settled window size with the port stripped from
  the peer label.
- Verified over the live Rust-engine session from the PC: five consecutive
  drops each showed the panel; **Show in Finder** brought Finder forward with
  the new file selected; **Dismiss** removed only the file panel and left the
  session banner.


### 2026-11-02 (09-M6: engine log and login-window keys)

- `crates/host-ffi` now installs a file-backed `tracing` subscriber on the first
  start, writing to `~/Library/Logs/Oyna/engine.log`. The GUI process has
  no terminal, so before this the Rust engine's listener, capture, trust and
  admission lines were invisible. A separate file keeps the Swift `log()`
  writer's ordering intact; read both for a session.
- Added `publicKey`/`advertisingKey`/`addLocalSibling` to the FFI and to the
  Swift `HostEngine` protocol, so the login-window toggle has the trust inputs
  on either engine. Verified on the rig: 32-byte identity and advertising keys.
  The install path still hits `SMAppService` EPERM with this signing identity.
- Rig note: consent prompts could not be answered by synthetic clicks after a
  restart, but Return worked; the prompt code is the shared `AppPrompter`.


### 2026-11-02 (09-M6: pause and canControl on the Rust engine)

- Pause parity: `MacDisplaySource` and the audio pipeline take a shared pause
  flag and drop frames **before encoding**, so the viewer keeps the last frame,
  the encoder does no work while paused, and the reference chain is intact on
  resume (no IDR needed). `oyna-host-ffi` exposes `setPaused` and reports
  `paused` in `HostStatus`; the menu item is enabled for both engines.
  Verified on the rig: decoded froze at 495, resumed to 683, `failures=0`.
- `HostObserver::session_started` now carries `can_control`, reported after
  admission (not on TCP connect), so the menu/banner labels watch-only viewers
  correctly. The FFI `HostEvents` and Swift `RustEvents` carry it through.
- One rig note: after repeated failed consent attempts the app's modal alert
  stopped accepting synthetic clicks; answering with Return after a restart
  worked. The prompt itself is unchanged from the Swift engine.


### 2026-11-02 (09-M6: the menu-bar app runs the Rust engine, opt-in)

- Added `crates/host-ffi` (UniFFI) and wired it into the app as
  `RustEngine: HostEngine`, behind a persisted “Use Rust engine
  (experimental)” toggle. The Swift engine is still the default and the
  fallback.
- Found and fixed the integration blocker: `HostEngine.start` opens the device
  store (Keychain), and calling it on the main thread hung the menu bar. The
  FFI start now runs off-main, like the Swift server thread.
- The first start triggered macOS's Downloads-folder consent for the file
  sink; after Allow, the engine started.
- Live verification: Windows viewer → Rust engine at 2560x1440 HEVC, ~10 ms
  encode, 3 ms RTT, PCM audio; remote click moved the Mac cursor; dragging
  `drop-test.txt` onto the session wrote `drop-test (2).txt` into
  `~/Downloads/Oyna`; Stop Sharing closed 5901 and Start Sharing reopened it.
- Known limits recorded in the milestone row: no pause, no Rust-side
  `publicKey`/sibling trust for the login-window toggle, `canControl` always
  true to the observer, and the app keeps advertising for the engine.


### 2026-11-02 (06-M5: Windows viewer file drop, verified)

- `oyna-win-ffi` ABI 3 adds `oyna_session_send_files`,
  `oyna_session_file_progress`, `oyna_session_file_detail` and
  `oyna_session_cancel_files`. Progress is polled rather than pushed, so the
  C# side keeps no delegate lifetime; the header struct is pinned by
  `tests/header_layout.rs` and the null-handle contract by
  `tests/file_drop_api.rs`.
- The WinUI session window accepts drops (overlay, top-bar progress, Cancel).
  The first real drop **aborted the app** with `0xc0000409` inside the DLL:
  `send_files` spawns its writer with `tokio::spawn`, and the FFI ran on the UI
  thread, outside the runtime. The FFI enters the runtime before starting the
  transfer; after that the same drag wrote `drop-test.txt` byte-identically into
  `~/Downloads/Oyna`.
- The drop was exercised against the Rust host (`--mock-stream`, port 5906),
  because the Swift host still has no file-drop receiver. Until 09-M6 switches
  the app to the engine, a drop on the daily driver is refused with "this host
  does not take files from this device" — accurate, but the feature is not
  person-facing on the Swift path yet.

### 2026-11-02 (02/S2 PASS: login-window capture and input from Windows)

- **S2 passes.** With the helper running at the login window, the WinUI viewer
  connected, rendered the login screen, and drove the pointer and keyboard
  remotely. The helper exits when the person signs in and the user-session app
  starts on 5901.
- Input needed one undocumented macOS requirement: a `LoginWindow` LaunchAgent
  cannot deliver synthetic events through CoreGraphics unless the binary
  declares itself a pre-login app. `macos-host/Package.swift` now links the
  helper with
  `-sectcreate __CGPreLoginApp __cgpreloginapp /dev/null` (the marker Apple's
  IOHIDFamily sample and OSXvnc use). Before it, every event arrived over TLS
  (`input: mouse arrived` / `input: key arrived`) but the first `CGEvent.post`
  never returned, so nothing was injected. After it, arrivals and posts pair up
  (`input: posted key down=… secure=true`) and the login screen accepts them.
- Diagnosis stays available behind `--log-input`, which logs arrival and
  posting only — never the key, because the login window is typing a password.
  The spike plist enables it; the shipping helper should not.
- The handoff after sign-in is **manual** for now: the viewer's resume retries
  the remembered endpoint (5902) for its 30 s budget, while the user-session
  host is on 5901. Reconnecting to the discovered 5901 entry works. Making that
  automatic is a separate shell-level change (see the plan 02 follow-up).
- The in-app `SMAppService.daemon` path is still blocked by EPERM on this
  macOS with an Apple Development identity; the password-based spike installer
  remains the working install path until a paid Developer ID exists.

### 2026-11-02 (02/S2 first sign-out: the helper starts, the trust link was missing)

- The in-app install cannot work on this machine yet: `SMAppService.daemon
  (...).register()` returns **EPERM (SMAppServiceErrorDomain 1)** before any
  password prompt. On macOS 27 that is the privileged-helper restriction for
  an Apple Development (free/personal) signing identity; it needs a paid
  Developer ID. The background-activity toggle is already on and is not the
  missing piece.
- Installed the password-based spike agent instead
  (`scripts/install-login-window-agent.sh`, fixed to use the embedded CLI and
  `--file-keystore`). The plist is valid, the helper identity is root-owned,
  and `--print-public-key` returns `daf5b580…6e9f90cd`.
- **First sign-out run:** the helper started at the login window, logged
  `login-window mode: port 5902`, advertised `Mac · 0FJT` with
  `role=loginwindow`, and listened on 5902. It also logged `no sibling key to
  trust (install from the app)` — the daemon normally writes `sibling-host.key`
  — and no viewer connected, so capture was not exercised.
- Bootstrapped the missing trust for the spike: added `--print-public-key`,
  `--list-device-keys` and `--trust-key` to the Rust CLI; wrote the app's key
  as `sibling-host.key` and paired the three ABUPC viewer identities into the
  helper store (as root, `--file-keystore`). Second sign-out run: connect the
  WinUI viewer to the `role=loginwindow` entry.


### 2026-11-02 (HEVC from the Rust host: the presenter never asked for an IDR)

Root cause of the `decoded=0` HEVC sessions, found with a wire dump:

- The Rust host's HEVC **bitstream is valid**. `oyna-host --encodetest --codec
  hevc` and a live OYN2 dump (`probe --dump`) both decode cleanly with ffmpeg:
  Main profile, 4:2:0, level 4.1. H.264 from the same host worked.
- The **WinUI presenter started with `needs_keyframe=0`**. It only set the flag
  after 500 ms without a presentation, and a fresh session has
  `last_present=0`, so it never asked. The host's first IDR races the hello
  ack and is dropped; the decoder then waits for the host's ten-second
  periodic keyframe. H.264 won that race by timing, HEVC did not.
- Fix: `EnsureDecoder` now starts with `needs_keyframe=1`. The shell asks for
  an IDR immediately and drops deltas until it arrives. Verified at 720p and
  native 1440p: `decoded=236 presented=236` and `decoded=20 presented=20`,
  `delay=0 ms`.

The engine also asks the capture backend for an IDR as the session opens
(previous commit), so the first encoded access unit is decodable.

**First-frame numbers with the fix:** Swift `<= 0.88 s` (37 frames already
presented in the first one-second bucket), Rust HEVC `<= 0.74 s` (first
metrics line after `session opened` shows `presented=1`).

**Rig setup note:** the Rust CLI could not read the app's Keychain item: its
ACL is bound to the app, so `SecItemCopyMatching` returns item-not-found for
another binary. Writing the same 32-byte key into the identity directory's
`wrapping.key` (mode 0600) makes `--file-keystore` work permanently and
removes the prompt from every future rig run.


### 2026-11-02 (09-M5: H.264 from the Rust host decodes, HEVC does not)

The clean first-frame re-run surfaced a real interoperability gap instead of a
number:

- **H.264 from the Rust host decodes in the WinUI viewer**: `frames=1245
  decoded=1214 presented=1179`, `delay=0 ms`.
- **HEVC from the Rust host does not**: three clean sessions, `encode` and
  `transit` populated but `decoded=0` for 10+ s, with `failures=0`. The Swift
  host's HEVC decodes normally on the same viewer, so this is the Rust
  encoder's bitstream (profile/parameter sets), not the viewer or the network.
  Not root-caused yet.
- The Rust engine now asks the capture backend for an IDR as the session
  opens, so the first encoded frame is decodable; the Swift host does the same
  after the hello ack.

The Rust CLI's release binary also triggered a Keychain approval prompt on the
Mac (the debug binary had been approved earlier). That prompt blocked the
re-run; `SecurityAgent` was dismissed and the app restored. Use `--file-keystore`
with a separate identity, or choose Always Allow once, before the next Rust
rig run.


### 2026-11-02 (09-M5 rig: Swift vs Rust on the same Mac, same identity)

Ran the two hosts back to back on this Mac mini (2560x1440, 60 fps, HEVC, the
PC's existing trusted identity, `--codec hevc --bitrate 20000`):

| | Swift host (app) | Rust host (`oyna-host`) |
|---|---|---|
| CPU, 62 s of remote wheel scrolling | **5.86 %** mean, 8.7 % peak | **5.12 %** mean, 11.0 % peak |
| Idle video | `stream: 0.3 fps, 0.0 Mbps` | no frames; sender stats quiet |
| Idle host->viewer | 1.73 Mbps, **all PCM audio** | ~3 kbps at the socket (nettop undercounts the sender); its own log shows 163 kbps PCM |
| Idle viewer->host | 6.8 kbps | 8.5 kbps |
| Accept -> streaming | 109-207 ms (earlier sessions) | **530 ms** (08:07:36.594 listening -> 08:07:37.127 streaming) |

Both are within a few percent of each other on CPU; the plan's < 5 % target is
not met by either under a full-window remote scroll, and the gap is the
encoder + capture, not the Rust extraction. The idle target (< 100 kbps with
audio on) is blocked by the viewer's PCM-only sink on both hosts, not by the
video path.

**First frame is the one number not yet comparable.** The Rust host's viewer
metrics showed `decoded=0` during the run, but the presenter was visibly
writing frames; that run was polluted by the temporary diagnostic DLL, so it is
not evidence either way. The clean DLL was redeployed and the Swift session
now reports `decoded=367 presented=367`. The Rust first-frame number needs one
clean re-run.

Glass-to-glass and the 2.4 GHz profile remain owed for the physical reasons
recorded above (no camera rig; no `clumsy` on the PC).


### 2026-11-02 (09-M5 rig: the static-screen first frame was missing)

Measured the Swift host on this Mac:

- **CPU during 62 s of continuous wheel scrolling** (TextEdit, 2560x1440,
  60 fps): mean **5.86 %**, peak 8.7 % (`scripts/mac-host-cpu.sh`). Over the
  plan's < 5 % target. The load was remote wheel input through the real
  session, not a synthetic full-screen animation.
- **Idle traffic** on a genuinely static desktop: viewer->host **6.8 kbps**;
  host->viewer **1.73 Mbps**, which is the **PCM** audio stream (the WinUI sink
  takes PCM only). The plan's < 100 kbps idle target assumes Opus; this is the
  already-known 03-M5 Opus-decode gap, not a video leak (`stream: 0.3 fps,
  0.0 Mbps` at the same time).
- **First frame on a still desktop:** a fresh session got **no decodable
  frame** until the screen changed. ScreenCaptureKit's first complete frame
  can take 2.5-3.3 s on a still desktop, and the first frame that does arrive
  is dropped because the hello-ack gate is still shut. The viewer sat at
  `decoded=0` with only a keepalive.

Fixed in the Swift host: the capturer caches the last complete frame, a new
capturer is primed with the previous session's final frame (same size, not a
resolution restart), and after the ack opens the gate the host requests an IDR
and re-encodes the cached frame. Reconnects with a previous frame now start
immediately; a cold start with no previous frame still waits for
ScreenCaptureKit, which the next pass should cover with `SCScreenshotManager`.

`scripts/mac-host-cpu.sh`, `scripts/latency-flash-mac.swift` and
`scripts/clumsy-2g4.txt` were added for the stage-0 baseline and the camera
run. The glass-to-glass camera procedure and the 2.4 GHz profile are still
owed: there is no camera rig here, and `clumsy` is not installed on the PC
(installing a WFP filter over the only SSH link to that machine is not safe to
do remotely).


### 2026-11-02 (09-M5 audit: match refresh ported, steady cadence superseded)

The parity list was audited row by row against the Swift host. Everything
except two rows was already present; the audit is recorded in the 09-M5 row.
That matters because the ledger had carried a stale "not done: display
selection / refresh matching" note — selection was already wired through
`CaptureConfig.display_index`.

**Match refresh is ported.** `DisplaySource` gained
`match_refresh(index, width, height, fps) -> Option<u32>` (default `None`). The
session calls it before opening capture, only when the viewer's hello sets bit
0, and caps `fps` at what the panel reports. macOS implements it with
`displays::match_refresh`, which raises the mode and returns the rate actually
in effect. `--match-refresh` is now on by default and `--no-match-refresh`
pins the mode, mirroring the Swift CLI. The size/codec wrappers delegate the
hook so `--max-width` and `--codec` do not silently disable it.

**Steady cadence is not ported.** The Swift flag paced duplicate buffers onto a
dedicated queue; the Rust host chose newest-frame-wins through `EncodeGate`
(owner decision), which is the same goal without a second pacing layer. The
ledger records the decision rather than pretending it is missing.

Owed for 09-M5: the side-by-side rig numbers and the behavioural matrix on the
Mac mini.

### 2026-11-02 (SEC2: the hosts serve TLS only)

Owner decisions recorded: **all four plan 12 items stay in Phase 1** (R1
reprojection, R2 beam racing + phase lock, R3 GPU text layer, R4
super-resolution), and **`03-M3`/`03-M4` stay open**. Plan 12 now has a ledger
section; it had none, which had hidden the largest remaining scope.

The plaintext listener is gone from every host (plan 13 SEC2):

- **Rust Mac host.** `AuthMode::Plain` is deleted. With no identity flags the
  CLI opens the menu-bar app's identity
  (`~/Library/Application Support/dev.oyna.hostapp/device`) and serves device
  TLS; `--list-devices`, `--pair-device` and the other device flags now apply
  to that default identity. Verified from a temporary `HOME`: the identity is
  created in the default directory and `--list-devices` reads it.
- **Windows host.** `--device-dir` defaults to
  `%LOCALAPPDATA%\Oyna\host-identity` (DPAPI). On the PC: default flags created
  `identity.sealed`/`advertising.sealed`/`trust.sealed`, and a plain 64-byte
  client was closed with no OYN1 bytes.
- **Swift host.** `run()` refuses to start without `--device-dir` or
  `--pairing-key-file` instead of binding the old public port. The menu-bar app
  always passes `--device-dir`, so its behaviour is unchanged.

The two wire probes need a deliberate, loopback-only escape hatch: the new
`--allow-plaintext-loopback` requires `--mock-stream` on the Mac, is refused
with an identity or a non-loopback `--bind`, and on Windows was verified to
exit without `--bind 127.0.0.1` and to serve on `127.0.0.1:5999` without
creating an identity. `oyn1-probe.py` and `multi-viewer-smoke.py` document the
new invocation.

Gate: `a_plaintext_hello_is_refused` starts the real engine with a device
identity and asserts that a plain hello never receives an OYN1 header (2 s).
`swift test` 69 pass (1 skipped), `cargo clippy -p oyna-host-macos
--all-targets -- -D warnings` clean, and `cargo build -p oyna-windows-host`
green on the PC.

### 2026-11-02 (the last frame of a burst was never shown)

**Fixed.** The owner pinned the symptom precisely: in a terminal (Orca ADE),
after typing a word and pressing space, the space appeared only when the mouse
moved or another key arrived. Apple Screen Sharing showed it instantly.

That is a held frame, not latency. ScreenCaptureKit delivers a frame only when
the screen changes; the Windows side keeps one frame in its decode/present
stage. A burst therefore ends with **its final frame held**: the last letter,
or the space after it, waits for the next change — which is exactly the next
input. A native text view that repaints continuously (TextEdit) never shows it,
which is why TextEdit felt instant and the terminal did not.

Fix: after a **sparse** capture, the host sends one duplicate frame 20 ms
later. The duplicate pushes the held frame out, so the last change is shown
without further input.

- Sparse means the gap since the previous capture was over 80 ms. Dragging and
  video stay dense, so they pay nothing; typing, a caret blink or a one-off
  change pay one extra encode.
- The check is armed by a *capture*, never by an emission, so a flush cannot
  chain another one (the first version did exactly that: 25 flushes/second).
  An earlier version identified the flush by its PTS, which VideoToolbox
  rounds, so it also looped — the capture-armed generation is what fixed it.
- Measured after the fix: a hidden desktop (static screen) produced 4-5 flushes
  per second around three keys and none while the screen was busy; the encode
  gate returned to its 175-frames-per-5-seconds baseline from 298 during the
  loop.

### 2026-11-02 (typing: TextEdit is instant, the terminal app is not)

Owner check on a clean session after the fixes: typing into **TextEdit is
almost instant**, typing into the **Orca ADE terminal** has a slight lag. That
is the discrimination the measurements could not make — the remaining delay
belongs to the app's own renderer (a terminal grid redraws on its own cadence),
not to the input path, capture, encode or the presenter. The earlier "one
keystroke behind" is gone.

Useful for future reports: ask which app. A native text view is the baseline;
a web/Electron terminal or a browser field adds its own frame. Chasing the
pipeline after a TextEdit report that says "instant" would be wasted work.

### 2026-11-02 (typing latency: the input path is not the delay)

Measured the keyboard path end to end with temporary probes (all removed):

- client key -> host: **~3 ms** (both clocks differ by a fixed offset, measured
  against the key log);
- host `key down` -> `key injected`: **the same millisecond** — the input
  queue is not in the way;
- after a key, ScreenCaptureKit delivers frames every **16 ms** (60 fps) for
  the next 400 ms, so the change is not waiting for a slow capture tick;
- encode **9-10 ms**, network **1-2 ms**, and the presenter's
  arrival->present `delay=0 ms`;
- a frame dump of the presenter's own backbuffer put the glyph 1-2 frames
  after the key, but the dump cadence (100 ms) makes that an upper bound, not
  a measurement.

So the pipeline is ~40-50 ms key-to-glass, and the pieces left are the app's
own draw and one composition frame. Nothing in the input path is a stall: the
three-second Keychain pause that used to block the session thread was the only
real stall, and it is gone.

The remaining question needs one ten-second test from the person: type while
moving the mouse in circles. Continuous frames make ~60 fps; if typing then
feels instant, the delay is the idle compositor's handling of sparse frames; if
it feels the same, it is raw latency in the encoder/compositor and the next
lever is the presentation path (a child-HWND swapchain instead of the WinUI
composition surface).

### 2026-11-02 (typing latency, measured hop by hop)

Typing through the session showed the previous character: at a fast rate the
glass is one keystroke behind. Every hop was measured; none of them is a stall.

- host: key injected -> next complete captured frame **1-37 ms, usually <10**;
- ScreenCaptureKit: display time -> delivery **-4..+6 ms**, and ~30 fps on a
  still desktop (asking for exactly 1/60 changed nothing; that cadence is the
  stream's, not the requested interval);
- encode **9-10 ms**, network **1-2 ms** (the usual session metrics);
- Windows presenter, new `delay` stat (arrival -> decode+present): **0 ms**.
  The earlier `lag` number was a bad metric — it compared the newest received
  frame with the last decoded one, which is one frame interval (33 ms) *by
  construction* when frames arrive 33 ms apart. It measured the cadence, not a
  delay. `frames - decoded = 1` is the decoder holding an input, but the
  present path does not wait for it, so it does not reach the glass.

What it adds up to: ~50-65 ms from key to glass, of which ~20-30 ms is app
redraw plus the capture tick, ~10 ms encode, and the rest composition. Two
standard low-latency switches were tried and are inert on this decoder:
`MF_LOW_LATENCY` is now set on the activate object before activation (and on
the decoder), and `ICodecAPI::AVLowLatencyMode` returns `E_NOINTERFACE`
(`0x80004002`). H.264 was A/B'd as well; both MFTs hold a frame.

Not yet explained: a full keystroke of delay would need ~125 ms at a normal
typing rate, which these hops do not produce. The report came while the host
and viewer were being restarted repeatedly during the soak, so the next step is
a clean-session retest before changing more. If it persists, instrument the
app-redraw hop with `SCStreamFrameInfo.dirtyRects` (which frame actually
carries the glyph) rather than guessing.

### 2026-11-02 (setup Done now starts the host, and a soak gate that watches for it)

- `OnboardingView`'s Done called `closeOnboarding`, which only closed the
  window. A first-time setup (or a permission re-grant) ended with a menu-bar
  icon, no listener and no log line until the next launch. Reproduced by
  clearing `dev.oyna.hostapp.onboarded`: Done closed the window, `lsof :5901`
  stayed empty. `closeOnboarding` now starts the host when the grants are in
  (verified: listener up on the same click).
- `scripts/soak-session.sh` alternates a host restart (the viewer has to
  resume) with a steady-state cycle, samples the viewer's per-second metrics,
  and fails on a flat `pongs` counter for 5 samples, `accepted` to `streaming`
  over 1 s, a session left behind, any `control link failed`, stalled metrics,
  or host RSS above 140 % of its post-warm-up minimum. A 3-minute smoke run
  passed (3 cycles, pongs 234 -> 474 -> 721, 0 stalls, 0 zombies). The
  40-minute run was stopped after five minutes to chase the typing lag below;
  it still has to be completed before it counts as the stability gate.

### 2026-11-02 (a dead control link was a Keychain prompt on the session thread)

**Fixed.** A session could come up with video flowing over UDP while the
control link carried nothing: pings, keyframe requests and receiver feedback
were all unanswered, so the viewer showed `0 ms` / `0.0 %` forever and every
reconnect landed in the same state.

- The cause was ordering, not the net. `sendTrustRecords()` ran between the
  hello ack and `readLoop()`, and it signs introductions through the device
  store, which asks a person to unlock the Keychain. On this Mac that prompt sat
  on screen unread, so `startStream` blocked: with per-session IDs in the log,
  `s#1 streaming` appeared **30.6 s after** `s#1 accepted`, and the control
  reader only started after that. Video starts before the ack is answered, which
  is why the picture looked fine.
- The viewer gives up after ~11 s of unanswered pings, resets the connection and
  reconnects, so a prompt that stays up produces exactly the "every reconnected
  session is dead" pattern. The `EPIPE` seen earlier was the backend writing to
  a socket the viewer had already abandoned for the same reason.
- Fixed by moving the introductions off the session thread and making them
  opt-in (`--introduce-devices`; the file keystore and the login-window helper
  never prompt, so they keep sending them). A dormant prompt that outlived the
  `LAContext` timeout also had to be dismissed by hand; it is not something a
  remote session can click, because the password field captures secure input.
- Every session line now carries `s#N`: overlapping sessions were what made
  the earlier logs read like one session dying rather than an old one waking up.
- Measured after the fix, on a 2560x1440 HEVC session over Wi-Fi, with the
  drag driven through the real input path from the Windows app (relative
  `MOUSEEVENTF_MOVE` deltas, ~65 injected drags/second, the Finder window
  travelling ~3000 px/s): 12 s of that held `loss 0.1 % avg / 0.8 % p95`,
  `rtt 13-24 ms during the drag (p95 24)`, `encode 9-10 ms`,
  `transit 6-9 ms with one 42 ms spike`, `age 16-18 ms with one 52 ms spike`,
  `pongs` steady at 4/s, and `presented` 59-63 fps. The ABR dipped once,
  20.0 -> 18.0 -> 19.8 Mbit/s, and stayed at 100 % resolution.
- A Mac-local drag of the same window (250 moves/second, window ~1100 px/s)
  measured the same way: `loss 0.1 % / 0.6 % p95`, `rtt 4-7 ms (p95 24)`,
  `transit 3-11 ms`, `age 12-21 ms`, no ABR step.
- A viewer reconnect after a host restart came up with a live control link on
  the first try (`accepted` to `streaming` in 109 ms).
- Rig note: `SetCursorPos` jumps from the Windows side do not start a window
  drag on the Mac (they deliver ~3 moves/s and the press never turns into a
  drag), while relative `mouse_event` deltas do. The benchmark script now uses
  relative motion, which is also what a physical mouse sends.
- Rig note: reinstalling the app bundle dropped its **Accessibility** grant, and
  the app used to launch without starting anything (no listener, no window, no
  log). It now says `app: not starting: needs Accessibility` and shows the
  setup window. The grant has to be re-approved once at the Mac; the designated
  requirement is identity-based, so later rebuilds with the same certificate
  should keep it.

### 2026-11-02 (zombie sessions, and input injection off the read loop)

Two more faults fell out of watching the new per-second metrics line.

- **A failed control write left a zombie session.** `sendPacket` set `closed` and
  then returned early for every later packet, while video kept streaming over
  UDP. The client showed a picture and reported no latency, but pings, keyframe
  requests and receiver feedback were all silently dropped — the exact state
  that makes a lost reference frame unrecoverable. `write failed for timing
  (errno 32)` was in the log. A failed write now ends the session so the client
  reconnects onto a fresh control link, and the closed-link drop is logged once.
- **Input injection ran on the control read loop.** Posting a CGEvent costs
  hundreds of microseconds; behind a 250 Hz drag storm it delayed the next pong,
  which is why the status bar's RTT read `60–110 ms` on a link whose video
  transit was `2 ms`. Mouse and key events now go through a dedicated serial
  queue; adjacent moves collapse to the newest position so the backlog cannot
  grow, and buttons/keys keep strict order.
- **Measured on a clean session:** `rtt 2.8–3.6 ms (p95 19–22)`,
  `encode 9.4–10.1 ms`, `transit 0.9–1.9 ms`, `age 10.3–12.4 ms`,
  `pongs` climbing, `presented 25–43 fps`. A burst raised `transit` to `13 ms`
  and `age` to `23 ms` — network queueing, not capture or encode.

### 2026-11-02 (latency under abuse, measured instead of felt)

No freezes remain after the loopback fix. The person now sees only micro lags
with the status bar briefly reading `60+ ms` and `111+ ms`, so the next step was
to stop guessing which stage is slow.

- **The shell logs the whole latency breakdown once a second**:
  `rtt`, `encode`, `transit`, `capture_age`, loss and p95 for each. The status
  bar still shows RTT alone; `winui.log` now has the rest, so a stress run can be
  read back instead of described.
- **Measured under an injected abusive drag** (Finder window, 12 px every 2 ms,
  4000 events, window verifiably moving): `encode 10.2 ms` flat, `transit 2.4 ms`,
  `capture_age 12.6 ms`, `rtt 3–16 ms` with `p95 23 ms`, `presented 58–64 fps`,
  host `60–63 fps` at `5 Mbps`, `dropped=0`, no `capture gap`. The 10 ms encoder
  is the floor; the spikes are network queueing on the Wi-Fi hop, not capture or
  decode.
- **Also confirmed:** `VTCompressionSessionEncodeFrame` is synchronous here
  (`slowest` 10–12 ms on every call), which is why `EncodeGate` matters.
- **Next lever if the spikes are still felt:** the encoder's peak is `1.5×` the
  negotiated bitrate, so one large frame can occupy the airlink for tens of
  milliseconds. Lowering the ceiling to 14–16 Mbit/s, or tightening the ABR's
  RTT trigger, trades some motion quality for a shorter queue.

### 2026-11-02 (video went into loopback, and a frozen client looked healthy)

The hard one. Chasing "the picture is frozen but the host is fine" ended in two
separate faults.

- **The host was sending every video datagram to `127.0.0.1`.** The public-port
  listener terminates TLS and proxies to a loopback backend, and it writes the
  client's address into the `OYI2` preamble so the backend knows where media
  goes. My own "log the caller's port" change made `peerIPv4` return
  `ip:port`, which does not fit the preamble's four bytes, so the proxy wrote
  `127.0.0.1` instead. The host then streamed at a healthy `30–35 fps` into
  loopback while the client received nothing — `0.0 %` loss, no decode errors,
  a stale last frame on screen. Reverted to a bare address, and the preamble
  reader now waits up to 500 ms for it and refuses to send media to loopback
  rather than failing silently.
- **Diagnosis tooling that would have caught it in one shot:** the host logs
  `refusing to send video to <addr>`, the reader logs `no session preamble`,
  and the encoder logs `submitted/dropped/emitted/avg/slowest`.
- **The media socket now sends a one-byte keepalive every 500 ms.** Windows
  only lets a UDP reply back in while the client's outbound mapping is fresh;
  a still desktop sends nothing for minutes, the mapping expires, and the
  picture freezes although the host keeps sending. The host ignores datagrams
  shorter than an OYN2 header, so this costs nothing.
- **A lost keyframe request is retried every 300 ms** instead of once. A single
  request that was answered while the receiver was still coming up used to
  freeze the picture until the host's periodic IDR.
- **Verified:** `34 fps presented`, `0.0 %` loss, `presenter queue=0`,
  `skipped ≤ 1`, host `stream: 33 fps`, `encode gate: ... 0 replaced`.

### 2026-11-02 (the freeze was a resume loop on a still screen)

Root cause found in the viewer log: `no packet for the stall window; reconnecting
silent_ms=514`, then `the session resumed attempt=1 downtime_ms=406`, again every
second. That is the freeze — the picture was not a stalled decoder, it was a
session that never lived long enough to show a frame.

- **The stall window was shorter than the host's restart.** The viewer pings
  every 250 ms and treats 500 ms of silence as a dead link. When it resumes, the
  host tears down and restarts capture and the encoder, which blocks its control
  reader for about 600 ms — so the fresh session was already "silent" before its
  first pong, and resumed again. On a static desktop no video flows at all, so
  pings are the only traffic and the loop could not break until something moved.
- **Fixed by raising the window to 1.5 s** (`STALL_TIMEOUT`), well above a
  restart and still a prompt detection for a real drop. The resume test now
  asserts detection at `≥ 1.4 s` **and** `< 4 s` instead of only a floor.
  Measured after: `stall count total=0` and one stream start per session.
- **A keyframe request now forces a capture frame.** ScreenCaptureKit only calls
  back when the screen changes, so a keyframe request on a still desktop waited
  for the next mouse move. `ScreenCapturer.requestFrame()` lets exactly one idle
  frame through, so the encoder can produce an IDR immediately.
- **Owed:** the person's own drag test on 0.1.6.

### 2026-11-02 (capture no longer waits for the encoder)

Measured on the person's own stress run, the host log showed the signature of the
remaining freeze: `capture gap 600 ms (37 idle/blank frame(s) in between)` while
the Mac's own screen was moving. ScreenCaptureKit was ticking at 60 Hz and
reporting "no change", so the client had nothing to show.

- **Encoding ran inline on ScreenCaptureKit's delivery queue.** A 1440p HEVC
  frame spends about `11 ms` inside `VTCompressionSessionEncodeFrame` out of a
  `16.7 ms` budget at 60 fps. That leaves almost no slack: any extra delay in the
  callback makes SCK skip frames, and the client sees a frozen picture while the
  Mac's compositor is fine.
- **`EncodeGate` moves encoding to its own serial queue.** The capture callback
  now hands the frame over and returns; the gate keeps at most one waiting frame
  and replaces it while the encoder is busy, so latency cannot accumulate and the
  session degrades to the encoder's real throughput instead of stalling capture.
  It reports `encode gate: N frames, M replaced` every five seconds; `M = 0` on
  this link, so nothing is being thrown away.
- **Measured:** a full-screen 60 fps animation gave `55–58 fps` at
  `19.5 Mbps`, `encode gate: ... 0 replaced`, `dropped=0`, `slowest=13 ms`, and no
  `capture gap` lines.
- **Still owed:** a real reproduction. Synthetic loads — a full-screen animation,
  9 000 injected mouse events in 15 s, and a 1400×1100 window dragged by
  `cliclick` — all held 58–63 fps with no capture gaps, so the remaining trigger
  is something only the person's own gesture produces. The host now logs
  `capture gap`, `encoder: ... dropped=`, and `encode gate: ... replaced`, which
  separates the three possible stages on the next report.

### 2026-11-02 (freeze recovery: a decoder reset now costs one round trip)

Report: a fast drag of a large window froze the picture for 10–15 s while the
Mac's own screen kept moving.

- **The host was not the problem.** With a full-screen 60 fps animation the
  host held `60.0 fps` at `19.5–20.0 Mbps` for minutes, `dropped=0`, and the
  slowest `VTCompressionSessionEncodeFrame` call was `11 ms`; the WinUI viewer
  presented `61 fps` with `queue=0` and no decode failures. The freeze was the
  viewer waiting for a frame it could decode.
- **The decoder's "I need a keyframe" flag went nowhere.** `win-presenter`
  raised it on every `ProcessInput`/`ProcessOutput` failure and on a failed
  output-type change, but no shell read it, so recovery waited for the host's
  periodic IDR — `MaxKeyFrameIntervalDuration` is 10 s, which is exactly the
  reported 10–15 s.
- **Wired it end to end.** `oyna_presenter_stats` now consumes the flag
  (exchange to 0), `oyna_session_request_keyframe` is a new FFI entry point, and
  the shell polls every 200 ms and asks the host for an IDR. A reset costs one
  round trip instead of up to ten seconds.
- **A stalled decoder is detected, not just a reset one.** The presenter tracks
  when a frame last reached the screen; if frames keep arriving but nothing is
  presented for 500 ms, it raises the same flag (at most once a second). A
  skipped present — occluded or busy panel — refreshes the tick, so a hidden
  window never looks like a stall.
- **Host-side visibility.** The encoder logs
  `submitted/dropped/emitted/avg/slowest` every two seconds, and ScreenCaptureKit
  logs `capture gap N ms` when it stops delivering complete frames for 250 ms.
  Those two lines separate "capture stopped", "encoder dropped" and "network"
  the next time this is reported.
- **Measured after the change:** the same full-screen animation presented at
  `61 fps`, `0.4 %` loss, `18 ms` RTT, and no `capture gap` lines.
- **Owed:** the person's own drag test on 0.1.5; if it still freezes, the host
  log now says which stage stalled.

### 2026-11-02 (quality pass: stop the ABR from dropping image quality)

Feedback on 0.1.3: better, but still below Apple Screen Sharing, which keeps
its full image during heavy motion while this session softens and steps the
bitrate down. The cause was the ABR: a normal 2 % Wi-Fi loss was above its
`20`-per-mille severe trigger, and two reports at 5 % loss dropped resolution.

- **The ABR is now quality-first.** Bitrate may only fall on `> 8 %`
  pre-repair loss, `> 15 %` NACK pressure, RTT `> 40 ms`, a `> 20 ms` arrival-gap
  tail, or a decode queue of 16; every step is `-10 %` instead of `-15 %`.
  Resolution needs four consecutive stress reports (was two) and only reacts to
  `≥ 8 %` loss, `≥ 20 %` NACKs, a `> 200 ms` gap or a backed-up decoder. It
  climbs back after five clean reports or `3 s` (was ten / `10 s`), so a single
  drag no longer leaves the rest of the session at 50 %.
- **The host now defaults to VBR.** `.quality` selects the AVE encoder, which
  rejects `MaxFrameDelayCount` and `PrioritizeEncodingSpeedOverQuality` on this
  Mac and therefore gives up the zero-frame-delay path. `.vbr` keeps the
  low-latency VideoToolbox session; with `20 Mbit/s` as the ceiling it still
  spends bits where the desktop needs them.
- **The viewer asks for the full 20 Mbit/s.** 12 was inside the Wi-Fi budget
  but left no headroom for motion; the host's ABR is now the only thing allowed
  to lower it.
- **Tests:** a new `a_few_percent_loss_keeps_resolution_and_bitrate` pins the
  2.5 % case (ten reports, still 100 % / full bitrate); the ladder, backlog,
  gap and recovery tests were rewritten for the four-report rule, and
  `one_repaired_loss_burst_does_not_lower_the_bitrate` now asserts that 6.8 %
  is repaired rather than penalized. 19 ABR tests pass.
- **Measured on 0.1.4 against the VBR host (HEVC, 20 Mbit/s, `0.1 %` loss):**
  an eight-second drag of a Finder window held the host at `44–56 fps` with a
  presenter rate of `55–57 fps`, `queue=0`, no decode failures and `skipped ≤ 5`
  for the whole run. The ABR made no decision during the drag: it stayed at
  `18 000 kbps / 100 %` from session start. The old build dropped to
  `14 450 kbps` and then `0.5 Mbps` for the same motion.
- **Owed:** the same measurement against Apple Screen Sharing (`nettop` /
  `screensharingd` on the Mac mini) so the next step is chosen from numbers
  instead of feel.

### 2026-11-02 (first latency pass: input, present and codec)

The first real-use feedback was "laggy, especially when dragging a window".
Three measured changes went into 0.1.3.

- **Pointer moves are coalesced.** The shell keeps only the newest pointer
  position and sends at most one move per 4 ms; buttons, wheel and keys still
  go immediately. It also tracks the button mask from `PointerUpdateKind` and
  captures the pointer for the duration of a drag, so a drag that leaves the
  panel still produces `leftMouseDragged` on the Mac instead of a hover move.
- **Present never waits for the compositor.** The composition path now waits
  `0 ms` on the frame-latency object and drops the frame if the panel is busy,
  instead of blocking the decode thread for up to 16 ms.
- **HEVC and a 12 Mbit/s request are the defaults.** On this link H.264 ran at
  `2.5%` loss and the ABR cut to 50% resolution; HEVC ran at `0.0%` loss for
  the same desktop. The viewer now asks for 12 Mbit/s (the host's ceiling stays
  20), which keeps a 1440p60 HEVC stream inside the Wi-Fi budget.
- **Measured during a rig drag:** the host moved from ~31 fps idle to
  `58–60 fps` at `12–15 Mbit/s` for the first second of motion, then the ABR
  settled; the presenter had `skipped ≤ 14` and `queue=0`. The remaining drop
  to ~40 fps under sustained motion is the Wi-Fi/ABR path, not the viewer.
- **Owed:** the person's own drag test on 0.1.3, native Opus audio (PCM still
  costs ~1.5 Mbit/s), and porting UDP input to the Mac host: the Swift host
  sends input over OYN1 TCP, while the Rust engine's sequenced `udpInput` path
  is the one designed for this.

### 2026-11-02 (WinUI composition surface, and a data-loss bug in updates)

The WinUI session window no longer floats a popup HWND over itself. Video is a
real `SwapChainPanel` child of the window, and input belongs to the shell.

- **Composition presenter.** `crates/win-presenter` gained
  `oyna_native_video_win_create_composition`, `…_swap_chain`, `…_resize` and
  `…_keysym_for_vk`. It creates a `FLIP_SEQUENTIAL` BGRA composition swap chain
  with `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`, presents at most
  one frame ahead, and recreates the video processor when the panel changes
  size. `oyna-win-ffi` exports the same through `oyna_presenter_*`, and the
  WinUI window gets `ISwapChainPanelNative` with WinUI 3's IID
  `63AAD0B8-7C24-40FF-85A8-640D944CC325` (not the UWP `F92F19D2…`).
- **Input.** A transparent `Grid` over the panel sends pointer moves, buttons,
  wheel and keys through `oyna_session_send_pointer`/`send_key`; a 1×1 hidden
  button takes focus for keyboard. Win32 virtual keys are translated by the
  presenter's existing table (`F1` → keysym 65470). The old popup remains as a
  fallback when the panel interop is unavailable.
- **Verified.** With a debug DLL (capturable) the real Mac desktop rendered in
  the composition path: `docs/verification/data/phase-1/rig/winui-composition.jpg`
  shows the full desktop and the metrics
  `2560x1440 · 60 fps · H.264 · TLS + UDP · 3 ms · 0.4% loss · audio 48 kHz`.
  A rig click at panel fraction `0.55,0.55` landed on the Mac at `1409,782`,
  exactly the stream-pixel mapping, and the presenter reported
  `presented` rising with `failures=0`.
- **A real update bug, found by installing it.** WinUI stored its device
  identity in `%LOCALAPPDATA%\Oyna\device`, which is inside the Velopack
  install root. Installing 0.1.1 wiped the identity and trust store, so the
  client rejected the Mac with `ApplicationVerificationFailure` and appeared
  unpaired. The data now lives in `%LOCALAPPDATA%\OynaData\device`, outside the
  install root, with a one-time migration from the old path.
- **The PC is paired again on 0.1.2.** A fresh two-minute offer, the comparison
  `032 174`, and one Windows Hello approval (`UserConsentVerificationResult(0)`)
  completed the pairing. The installed app then reported
  `composition ready 1264x725` and the same live metrics
  (`2560x1440 · 60 fps · H.264 · TLS + UDP · 3 ms · 0.1% loss · 31 fps presented ·
  audio 48 kHz`) with `failures=0`. The Mac sees the new device as
  `dev#2de371`; the old `dev#3bd918` row remains in its trusted list with no
  private key behind it and is safe to revoke.
- **Owed:** an update-over-install check that the identity survives, a real
  hover-move rig (the click proved the mapping; `mouse_event(MOVE,0,0)` does not
  produce a WinUI `PointerMoved`), and the popup removal after the composition
  fallback has run on a clean VM.

### 2026-11-02 (the real Mac desktop reaches the WinUI viewer)

The PC viewer now streams the real Mac desktop, not just the mock host, and
the pairing failure that blocked it is understood and handled.

- **Real session:** `2560x1440 · 60 fps · H.264 · TLS + UDP · 3 ms · 0.1%
  loss · 32 fps presented · audio 48 kHz`; the presenter decoded and presented
  every frame with `failures=0`, and a controlled pointer move from the
  Windows window landed at the expected point on the Mac (`805,837` in the
  window mapped to `737,865` on the Mac). The host's own counters rose past
  10,000 encoded frames while the session ran. Idle ScreenCaptureKit content
  settles near 30 fps; moving the pointer pushed the host to 56.9 fps in the
  same second, so the capture rate is content-driven, not a viewer limit.
  Real system audio arrived too: playing a macOS alert sound produced
  `[audio] frames=9500 peak=6498 dropped=0` on the Windows side.
- **Why pairing failed.** The Mac offer is two minutes and single-use. The
  prior attempt had already consumed it; the host answered
  `offer: the pairing offer was already used` and closed the connection, and
  Rustls surfaced that as an unexpected EOF. A fresh offer paired immediately
  (`Windows Hello result=UserConsentVerificationResult(0)`). The WinUI pairing
  window now maps a closed connection to: *"The Mac closed the pairing
  connection. On the Mac, choose Oyna → Pair a Device…, then try again within
  two minutes; each offer works once."* (`crates/oyna-win-ffi/src/pairing.rs`).
- **The next handshake bug.** Once paired, the first session failed with
  `expected hello ack, got packet type 18`. Type 18 is a headless-host
  approval request. The Mac proxy forwards a pending request as soon as TLS is
  up, which can put it ahead of the backend's hello ack. The stale request
  came from a one-off attempt hours earlier and was never cleared when it
  expired. Three fixes: the viewer's handshake skips pre-ack trust/advertising/
  approval packets (`crates/viewer/src/tcp_reader.rs`), the Mac relay drops
  expired requests and forgets one after its wait times out
  (`ApprovalRelay.swift`), and the proxy holds relay packets behind the first
  complete backend OYN1 frame (`PacketGate`, with tests). The installed Mac
  host app was rebuilt with the same Apple Development identity, so its Screen
  Recording grant survived; it reconnected automatically and streamed again.
- **Why the previous session log said no real desktop:** the trust-store write
  was waiting on one Windows Hello approval. Completing that prompt, then
  opening a fresh offer, is all that separated the mock rig from this result.

### 2026-11-02 (the WinUI shell reaches a live Mac session)

`windows-app/Oyna.WinUI` exists again, this time committed, and it is a working
viewer rather than a skeleton. It is unpackaged WinUI 3 on .NET 8, single
instance, with a Win32 tray icon and a device list fed by
`oyna_discovery_start`; `dotnet build -c Release -p:Platform=x64` is green with
0 warnings on the Windows PC.

- **The C ABI grew the missing half.** The shell needs input and video, so
  `oyna-win-ffi` now exports pointer/key/clipboard/notice, the pairing flow and
  a native presenter (ABI 2). `include/oyna_win_ffi.h` is committed by hand and
  `tests/header_layout.rs` pins every struct size and field offset (11 tests).
  `crates/win-presenter` owns the D3D11/Media Foundation C++ that used to live
  in `src-tauri`; the WinUI DLL links it through the crate, and the Tauri
  adapter compiles the same file from its new path (a transitive static
  library's Media Foundation link flags do not reach the Tauri binary, so it
  keeps its own build-script block). Its
  release build keeps the surface out of screen capture; a **debug** build can
  opt back in with `OYNA_PRESENTER_CAPTURABLE=1` for the QA rig only.
- **Pairing works against a real Mac host.** The window shows the six digits
  and the four-slot emblem, the host logged `paired with peer#…`, and Windows
  Hello approved the trust-store write (`UserConsentVerificationResult(0)`);
  the device then reconnected with `auth=1` without asking again. The first
  three-slot screenshot exposed a layout bug (bare `Ellipse`/`Rectangle`
  measure to zero inside a `Viewbox`); every slot now has a 24×24 box and the
  later screenshot shows four shapes.
- **A live session, with pixels and input.** Against
  `oyna-host --mock-stream` on 5903: `1280x720 · 60 fps · H.264 · TLS + UDP ·
  5 ms · 0.0% loss · 61 fps presented`, the test pattern visible in the
  session window (`docs/verification/data/phase-1/rig/winui-session.jpg`), and
  the host's own `MOCK MOUSE x=640 y=73 buttons=1 action=1` /
  `MOCK KEY down=true keysym=97` lines prove the overlay's input reached it.
  Screenshot and logs: `docs/verification/data/phase-1/rig/winui-pair.jpg`,
  `winui-session.jpg`, plus the scripts under `windows-app/scripts/`.
- **Audio.** The shell asks for PCM after `STREAMING` and plays it through a
  WinUI `AudioGraph` at 48 kHz stereo; the mock tone produced `frames=500
  peak=2000 dropped=0` and the host logged `client audio: pcm`. Opus packets
  are skipped (the eventual plan 04 player is native). The session window has
  no reconnect overlay (the viewer resumes underneath). Input is routed per
  presenter: the C++ callbacks carry the owning surface and the FFI keeps a
  presenter→session map, so two session windows can be open at once. The rig
  proved it with two mock hosts (5903 and 5904): a click and an `A` in window B
  reached only host B (host A saw only the pointer moves as the cursor crossed
  its window). `vpk` was not installed before this
  session; it is now, and the packaging path produces `Oyna-Setup.exe`
  unsigned (see 03-M8), and the unsigned setup is now installed on the PC with
  working Start Menu and Desktop shortcuts. The first install caught a real
  packaging bug: `dotnet publish -o` omitted the compiled XAML, so the
  installed app died in `InitializeComponent`; the release script copies
  `*.xbf` and `Oyna.WinUI.pri` now. The real Mac host app (as opposed to the mock host) was
  started down the pairing path: the offer was opened, the WinUI window showed
  `248 634`, the Mac's alert was accepted, and the host logged `paired with
  peer#f873` (its Trusted devices now lists `ABUPC`). The client's trust-store
  write stopped at the Windows Hello prompt (the same check that verified in
  the mock-host run), so a real Mac desktop has not streamed to Windows yet;
  one fingerprint/PIN at the PC finishes it.

### 2026-11-02 (SEC1 rig, and a real display-switch bug found by it)

The iOS UI harness had been unable to start its device fixture since the
plan 02 work: the advertiser's short-lived `CoreDevice` did not get
`--file-keystore`, so it blocked on a Keychain call a fixture has no user for.
`HostAdvertiser` now takes the flag and the fixture and `test-mock.sh` pass it.

With the fixture running, the paired UI test reached a display switch and then
**stalled for ten seconds and reconnected**. The cause was real, not the test:
on `selectDisplay` the host restarts its UDP sender with the same per-session
nonce, but the iOS engine recreated its OYN2 receiver **without the nonce**, so
it derived a different key and dropped every datagram until the video watchdog
fired. The receiver now takes `mediaNonce`; the whole paired test passes
(73 s: pairing, frames, audio, clipboard, display switch, trackpad, scroll,
pinch, landscape, full screen, disconnect, reconnect from the saved host,
backgrounding).

The UI suite is now green end to end, 5 tests: nearby discovery on the neutral
label, the paired session, "stays live for 20 s without a reconnect", the
plaintext refusal, and a paired HEVC→H.264 fallback. The plaintext play tests
(legacy touch/reconnect/corrupt fixtures) were replaced by these: they tested
the transport SEC1 removed. The port preflight also sets `SO_REUSEADDR`
(TIME_WAIT blocked a rerun) and the harness no longer expects the deleted
legacy input test.

### 2026-11-02 (plan 02 M4/M5: the headless guide and the onboarding copy)

`docs/setup-headless-mac.md` is the one-page flow: Screen Sharing on, a VNC
viewer for the single in-person step, install and grant the two permissions,
approve the daemon and turn on login-window access, pair, then the energy and
FileVault facts (including `sudo fdesetup authrestart` for planned restarts)
and a troubleshooting table that names the "old, insecure version" message.

The onboarding window now says the same two things people are surprised by
later — the login-window toggle and FileVault after a power loss — and that
wake-for-network must stay on. Two layout fixes came out of the screenshot:
the section needed `fixedSize(vertical:)` or SwiftUI clipped it to one line,
and the window is 520 pt wide now. Verified by relaunching with onboarding
reset and reading the window: nothing is truncated
(`docs/verification/data/phase-1/rig/onboarding-login-window.jpg`).
### 2026-11-02 (branch `m13-sec1`: SEC1, the viewers stop speaking plaintext)

The viewers now refuse a host that offers neither a device session nor a long
code, with one message: **"This host is running an old, insecure version.
Update it."** The hosts' legacy listeners are untouched; that is SEC2.

- **Tauri** (`src-tauri/src/stream_client.rs`): deleted `connect_plain` and the
  `"no device session; trying the plain protocol"` branch. `OpenFailure` gained
  a typed `HostTooOld`; `open_session` refuses before `connect_tcp` when there
  is no device identity and no code; `run_handshake` refuses any transport
  without a media key (defence in depth). `open_with_fallback` now returns the
  typed failure to the command boundary. A device-TLS failure is classified:
  protocol/timeout/immediate close becomes `HostTooOld`; a TLS alert or a
  certificate error stays an authentication message, so a revoked device is not
  told to update the host. `ui/src/lib/connectError.ts` maps the message to the
  exact title and a non-retry hint; `connectError.test.ts` pins it.
- **Android** (`StreamClient.kt`): the plain socket fallback is gone.
  `StreamFailure.HostTooOld` is a typed `StateFlow` value, the loop breaks
  instead of reconnecting, and `MainActivity` shows the string resource. The
  pure `selectViewerTransport` policy (no plaintext case) is JVM-tested; the
  saved host in `oyna_connect` prefs is never cleared. A device-TLS failure
  that is not "unpaired" is a refusal; the unpaired case still says "pair this
  device with the host first".
- **iOS** (`HostTransport.swift`, `StreamEngine.swift`): `ViewerSecurity`
  (`apple-client-core`) returns only `.deviceTLS` or `.pinnedTLS` and throws
  `ViewerRefusal.hostTooOld` otherwise. `HostTransport.open` evaluates that
  before `waitReady`, so no TCP connection or hello is made. A handshake that
  fails like a non-TLS peer maps to the same message; alerts and certificate
  errors stay authentication errors. `StreamEngine` refuses a nil media token
  before creating the UDP receiver. The "Compatibility · unencrypted" picker and
  copy are removed; a long code still wins over a stale `paired=false` saved
  host, and `pair()` no longer requires that flag.
- **Judgement calls:** a long TLS handshake timeout with no record is treated
  as a plaintext/old host (the alternative was to leave the person with a
  generic timeout); a local missing device identity also shows the old-host
  message on Android because the shipped app has no separate local-identity
  error. Old saved iOS hosts with `paired=false` and no long code now refuse
  instead of streaming. The iOS manual `UITests` fixture (`test-mock.sh` plus
  `scripts/mock-oyn1-host.py`) still starts plaintext hosts and therefore needs
  a TLS fixture before that suite can pass; it was not run here.
- **Verified:** `cargo fmt --all -- --check`; `cargo check -p oyna-tauri`
  (14 pre-existing warnings, no errors); `cargo test -p oyna-tauri --bin
  oyna-tauri stream_client::tests` (22 pass, including the mock-listener
  refusal); `cargo test --workspace --exclude oyna-tauri --exclude
  oyna-e2e-tests` (green); `cargo clippy --workspace --exclude oyna-tauri
  --all-targets -- -D warnings`; `npm --prefix ui run typecheck`, `lint` and
  `test` (28 tests); `bash scripts/build-android-native.sh` then `./gradlew
  test` with the Android Studio JBR (BUILD SUCCESSFUL, `StreamFailureTest`
  included); `bash ios-client/build-transport.sh`; `swift test --package-path
  apple-client-core --filter ViewerSecurityTests` (5 pass); `xcodebuild
  -project ios-client/Oyna.xcodeproj -scheme Oyna -sdk iphonesimulator
  -configuration Debug -destination 'generic/platform=iOS Simulator' build`
  (**BUILD SUCCEEDED**). **Not verified:** a live old plaintext host against
  each app (no Android device attached, no person to drive the simulator), and
  the iOS manual UI suite as described above.

### 2026-11-02 (plan 17 WK3 and SEC8: wake setting + a log-secret check that found four)

- **WK3.** `EnergySettings` reads `pmset -g custom` (the AC block) and the menu
  shows whether the Mac can be woken from the network. When it is off, one
  button turns it on through the daemon's fourth narrow call (`pmset -a womp
  1`), then reads the value back. Rig: `womp 1` → request off → `pmset` says
  `0` → request on → `1`. Five kit tests pin the parser (battery values do not
  override AC, unknown never reads as enabled) and the command sequence.
- **SEC8.** `scripts/check-log-secrets.py` refuses a logging call that carries a
  secret as a value (a tracing field such as `pairing_code = %code` or
  `keysym,`, or a Swift interpolation of `token`/`code`/…), while a message
  that merely mentions a word is fine and `// log-ok: reason` is the explicit
  exception. It found four real leaks, now fixed:
  - `crates/host` logged the **pinned pairing code** in clear text; it now logs
    the file path only.
  - `crates/host` logged the **keysym** of every key under `--log-input`; only
    the direction is logged now.
  - `crates/host-macos` logged keysyms when a Unicode event failed.
  - `macos-client` (spike) and the host's mock-stream diagnostics keep theirs
    under an explicit `log-ok`, because the plan allows input logging only in
    mock/debug runs.
  The check runs in CI over the whole tree (431 files) and with `--selftest`.

### 2026-11-02 (plan 14 PR5: the rig redactor, and proof the committed data is clean)

`scripts/redact-rig-data.py` rewrites rig/nightly text before it is committed:
private IPv4 addresses become role placeholders (`MAC_HOST_IP`, `WIN_PC_IP`,
`PHONE_IP`, or stable `LAN_IP_n` without a role map), machine and owner names
become role names, `.local` host names become `HOST_n.local`, MAC addresses,
emails and pairing codes are removed. A long hex value is accepted only in a
named hash context (commit id, checksum); a key, JWT, PEM or long token stops
the run with exit 2 and writes nothing. `127.0.0.0/8` and `0.0.0.0` are left
alone because they say nothing about a person. `--selftest` covers all of it,
including idempotency, and CI now runs the self-test and a dry run over
`docs/verification/data`, which comes out **unchanged** — the 2026-10-31
redaction still holds.

Still owed from PR5: the debug-dump rules in each app (E) and the redactor in
the nightly job, which does not exist yet (plan 08 M2).

### 2026-11-02 (plan 14 PR2 on iOS: a stranger's row is neutral, a trusted one resolves)

The iOS viewer's Bonjour list showed whatever TXT said, including the old
personal `name`. It now parses only `rid`/`role`/`state`/`ver`
(`HostAdvertisement` in `apple-client-core`, three tests) and resolves `rid`
against this device's trust store: a trusted host shows its stored name, the
logo key and "Trusted" (or "At the login window" for the helper), a stranger
shows the neutral label and "Found nearby", and `state=noaccess` says "Needs a
permission on the Mac".

Verified in the simulator: the list now reads **"Mac · JDBW — Found nearby"**
instead of a personal name. Screenshot:
`docs/verification/data/phase-1/rig/ios-simulator-neutral-label.jpg`.
Resolution itself is not shown in that screenshot because the simulator has not
paired with this Mac (its store holds no advertising key), and pairing needs a
person to accept the comparison.

Also fixed on the way: the app used to call `CoreDevice.shared` from discovery,
and on a build without a Keychain entitlement that helper `fatalError`s at
launch. Discovery now holds a `try? CoreDevice()` and leaves rows neutral when
the store cannot open; `CoreDevice` also reports the real file-store error
instead of a misleading one when the Keychain fallback is impossible.

### 2026-11-02 (plan 02 M2 finished on the mechanism: trust, shared advertising, file keystore)

The daemon could install the agent; nothing trusted anybody. Now both halves
do, and a real bug surfaced on the way.

- **Local trust.** `DeviceRuntime::add_local_sibling` (and the FFI method of the
  same name) adds a key as a paired personal device after the platform unlock,
  and refuses a revoked key — a stolen helper identity cannot re-add itself by
  reinstalling. The helper reads `sibling-host.key` (written 0600 by the
  installer) on every start and trusts the user-session app; adding twice is
  idempotent. The app trusts the helper's key from the install reply on the
  server's own `CoreDevice`, so `trust.sealed` keeps one writer.
- **One Mac, one advertisement.** The install request now carries the Mac's
  32-byte advertising key. `AdvertisingKey::import` writes it before the helper
  identity exists (idempotent for the same key, refuses a different one), so
  HMAC(day) — and the `"Mac · XXXX"` label — is the same for the app and the
  helper. Rig proof with a synthetic key: the helper advertised the label the
  key implies and still trusted the recorded app key.
- **The bug:** the daemon created the helper identity with the *Keychain*
  store. There is no user Keychain in the login-window session, so the helper
  could not unseal its own identity — it would have failed exactly where nobody
  can fix it. `--print-public-key` now passes `--file-keystore`, and
  `CoreDevice` also falls back to the file store when a Keychain store opens but
  cannot unseal the existing file.
- **The menu toggle** ("Allow access at the login window") registers the daemon
  with `SMAppService`, installs/removes the agent, trusts the helper, and shows
  what happened; an unapproved daemon opens the Login Items page. The trust step
  asks for Touch ID, which is the one thing this session could not press: the
  toggle sat at "Installing…" waiting for a finger, so the app now activates
  itself before the prompt. The Rust/FFI side, the daemon side and the helper
  side are all verified; finishing the toggle needs one touch.

Green after these changes: workspace suite, clippy and fmt, 49 Swift kit tests,
the app builds and is installed.
### 2026-11-02 (branch `m10-viewer`: plan 10 M2, the viewer sends over UDP)

The host half was merged; this is the sender it expects. Input now gets a
sequence number, rides the OYN2 media socket redundantly, and falls back to the
reliable path when the datagrams do not get through.

- **One counter per link, starting at 0.** `InputQueue` hands out the `u32` and
  both paths use it. The counter lives with the link, not the session: a resume
  opens a new host connection whose sequencer also starts at 0, so the new link
  starts its own queue at 0.
- **The datagram.** Sealed with the media socket's own uplink sealer
  (`Receiver::seal_uplink_input`, additive) so input and NACKs share one
  counter. The host keeps **one** replay window for both, and a second sealer
  with its own random nonce base would be rejected as far outside the window.
  Each datagram carries every unacknowledged button/key/scroll event plus the
  newest pointer position; a button/key/scroll sends immediately, moves are
  coalesced to one per millisecond.
- **Pointer gaps: a judgement call.** The plan says old positions are dropped,
  but the host applies strictly in sequence order. Omitting an outstanding
  pointer sequence would hold every later event behind it until the one-second
  release. So a dropped *position* never becomes a dropped *sequence*: every
  outstanding move is encoded with the newest position (keeping its own button
  mask, so a click or a drag is never replayed early or swallowed). No stale
  coordinate is ever sent. The unit test `a_click_keeps_its_own_mask…` pins
  this.
- **Bounded window.** Events leave the UDP window when acknowledged or when the
  mirror takes them; a window over the codec's 64-event cap forces the oldest
  events onto TCP immediately (and puts them back if the control queue was
  full). Mirrored events stop being repeated on UDP because TCP is reliable.
- **Mirror and fallback.** Unacknowledged after 40 ms → one OYN1 type 28 packet
  with the same sequence; acknowledged → forgotten. No `InputAck` within 300 ms
  of the first datagram means UDP input is not working: the whole outstanding
  run is mirrored at once, the flag drops, and new events use OYN1 types 4/5
  for the rest of the link. A shell keeps typing either way.
- **Acks.** The host's sealed **InputAck (13)** arrives on the media socket;
  its clear header names the type, so only acks are decrypted. No replay window
  is needed (an ack is only a highest-sequence number and the queue never moves
  backwards); a tampered, plaintext or malformed ack increments
  `InputStats::malformed_acks` and nothing else.
- **Hosts without `udpInput`.** They never see a sequence number or a type 28:
  the handle checks the capability before routing, and `input_stats().mode`
  says `Tcp`. Relative pointer motion always stays on type 4 because the
  sequenced codec has no relative kind (plan 10 leaves pointer lock to Phase 3).
- **Tests.** 10 unit tests in `crates/viewer/src/input_udp.rs` and four
  integration tests in `crates/viewer/tests/input_udp.rs`. The integration
  tests needed a relay that is *inside* the pinned TLS, because only an
  authenticated session is offered `udpInput`; `LossyInputRelay` terminates the
  pinned TLS with the host's identity, opens a second pinned session to the
  host, and rewrites the hello's UDP port and the ack's sender port so both UDP
  legs pass through one socket. Exact numbers on this machine (the loss RNG is
  seeded, so the drop/reorder counts repeat; the mirror count depends on
  wall-clock timing and varies): 3 % loss + 1 % reorder — 1,000 sequenced,
  1,000 applied, 1,000 datagrams, 33 dropped, 7 reordered, ack `Some(999)`,
  46–113 mirrors; 10 % loss — 1,000 applied, 108 dropped, 7 reordered, ack
  `Some(999)`, 18–91 mirrors. Frozen uplink (100 % loss both ways): all 60
  events arrived through the mirror in 44 ms, then `UdpGivenUp`, and a later
  key was applied on the legacy path.
- **Not verified.** The `clumsy` 3 % typing run on the rig (no Windows PC and
  no real Wi-Fi here), so input latency p95 against TCP is unmeasured. Input
  across a resume is untested (the queue is per link by construction, and the
  resumer's new link starts a fresh queue at 0). The Swift and Windows hosts do
  not advertise `udpInput` yet, so this viewer keeps type 4/5 with them. A host
  that advertises `udpInput` but never acknowledges (a watch-only session)
  falls back after 300 ms by design; no real host was tried in that state.

### 2026-11-02 (plan 10 M2 host half: input over UDP, applied once)

The viewer's UDP input datagrams already reached the host's sender (M1's
transport half); nothing applied them, so they piled up in the inbox. This
change makes them count.

- One sequencer for both paths (`crates/host/src/input_udp.rs`). Events apply
  in `seq` order, once; a duplicate from the TCP mirror is stale; a gap holds
  later events for up to a second, then releases every held key and button and
  jumps to the oldest held event (a key down whose release was lost must never
  stay pressed). The viewer's first event is sequence 0.
- The UDP task polls the inbox every 1 ms and acknowledges the highest
  contiguous sequence with a sealed OYN2 **InputAck (13)**, at most every 5 ms.
  `ThreadedSender::input_ack` queues it on the media socket; the transport test
  opens it with the session key and reads the sequence back.
- OYN1 type 28 now has a constant and is handled: the payload is an
  `InputBatch` (one event in practice), so the mirror copy and the datagram
  share one decoder. Whichever arrives first is applied.
- `udpInput` is advertised only when the session already has an authenticated
  OYN2 sender: an unsealed input datagram must be dropped (plan 13 rule 1), and
  a host that offered the capability without a sender would invite input it
  cannot authenticate. A one-off visitor still needs control; the sequencer is
  gated by the same `ViewerAccess::control_allowed` check as TCP input.
- Events for display streams other than 0 are skipped and counted, because
  applying another display's coordinates to the primary would click the wrong
  place; per-stream routing is plan 16 MD3.

Verified headless: 8 sequencer tests, a session test that sends the mirrored
type 28 packets through the real loop (in order, duplicated, and held behind a
gap), the transport ack test, the capabilities test. Not verified: the viewer
half does not exist yet (no redundancy, no 40 ms mirroring, no pointer
coalescing), so the `clumsy` 3 % typing rig check is owed.

### 2026-11-02 (branch `m16-md2`)

Plan 16 MD2, the host half: a session can now run one capture → encode → OYN2
send pipeline per display, with its own key and its own link share.

- **Protocol use, no protocol change.** `streamOpen` (31) is handled only on a
  session that was offered `multiDisplay`. The stream id must be 1–3 (the
  decoder enforces it; a refused id is echoed in the ack), the display id must
  be one the backend lists, the display must not already be captured (stream 0's
  display counts), the codec mask must intersect the host's encoders, and the
  UDP port must be non-zero. Sizes are clamped like the hello (even, never
  upscaled, 320×180 floor); fps is clamped to `--fps`; bitrate to `--bitrate`.
  Refusals are `streamAck` statuses — `busy` for an id or display already in
  use, `noDisplay` for an absent display, `badRequest` for everything else —
  never session errors.
- **Keys.** `SessionAccepted::stream_keys` (and the one-off counterpart) call
  `oyna_core::stream_session_keys` on the same `TlsStream` the session was
  accepted on, so the host derives the three per-stream secrets before the
  stream is served. A session without an exporter (plain TCP, the legacy pinned
  channel) gets no keys, no capability, and a `badRequest` if it asks anyway.
  One-off visitors do get keys; they still need control, which they gain after
  the ten-second delay.
- **Budget.** `streams::split_budget` is pure and pinned by unit tests with
  three streams: stream 0 gets `max(demand, half)` unless minimised, every
  extra stream gets `budget / 4n` capped by its request, the focused stream
  takes what is left up to its request, and nothing is over-committed. Anything
  not focused runs at ≤ 30 fps. The session latches the split on every capture
  handle and sender and clamps stream 0's ABR decisions to its share.
- **Focus and minimise.** The plan's focus message does not exist yet (plan 10
  M2–M6 unbuilt) and no new protocol bytes were allowed, so the existing
  `selectDisplay` control (22) doubles as the focus signal: the stream showing
  that display becomes focused, anything else falls back to stream 0. Minimise
  is implemented in the budget (`set_stream0_minimised`) and unit-tested, but
  no wire message sets it; MD3 reports it. That is stated in the module docs
  and here rather than pretended.
- **Displays.** `DisplaySource` gained `displays()` (default: the one display)
  and `supports_multi_display()` (default `false`). Only the Mac source returns
  `true`. Its `displays()` mirrors `display_info`'s index rule and drops a
  duplicate Core Graphics id, so one physical display is never offered twice;
  with two displays the second can end up at index 2. A stream is closed with
  `reason=gone` when its display id disappears from that list or changes native
  size — indices are positional, so a renumbering reads as gone instead of
  silently capturing a different screen.
- **Not verified.** Real ScreenCaptureKit: this Mac has no display attached, so
  the two-`SCStream` path, the TCC grant and a live second display are unproven;
  the engine tests use a fake multi-display backend that emits frames from two
  independent pipelines. The MD3 rig check (two windows, pointer and keys in
  each, per-stream `MediaPathStats`) is still owed. Display discovery is also
  incomplete for MD3: the capabilities `displays` array is protocol-owned and
  still holds a single entry, so the viewer cannot learn that index 2 exists.
- **Green:** `cargo fmt --all -- --check`, `cargo clippy --workspace --exclude
  oyna-tauri --all-targets -- -D warnings`, and `cargo test --workspace
  --exclude oyna-tauri --exclude oyna-e2e-tests` (47 suites; `oyna-host-engine`
  50 tests, eleven new — six session/offer tests and five budget tests;
  `oyna-host-macos` 74, three new display-index tests; `oyna-device` 13, with
  the host/viewer per-stream key agreement added to the session test).
### 2026-11-02 (S1: the virtual display works, and one sharp edge in CoreGraphics)

S1 is **PARTIAL**: everything that can be measured from this Mac passes; the
steps that need a person or a second machine are recorded as owed in
`docs/verification/phase-1-spike-virtual-display.md`, not claimed.

Built for real, not as a throwaway script: `VirtualDisplay.swift` declares the
private `CGVirtualDisplay`/`CGVirtualDisplayDescriptor`/`CGVirtualDisplaySettings`/
`CGVirtualDisplayMode` SPI by hand in one type (`create(width:height:pointsPerPixel:)`,
`apply(size:)`, `destroy()`, `isOnline`, `displaysOnline()`), binds the classes
with `NSClassFromString` + `objc_msgSend`, and checks every selector at startup
so a macOS update fails closed (`isAvailable == false`) instead of crashing.
`--virtual-display WxH` holds a display, `--virtual-display-scale 1|2` picks 1x
or Retina, and `--virtual-display-selftest` runs the S1 suite. Cleanup is
`atexit` + `SIGTERM`/`SIGINT`.

Numbers (2560x1440@2x, macOS 27.2, M4): the display appears in
`CGGetOnlineDisplayList` as `[2, 237]` and in `SCShareableContent`;
`SCStream` captured **5120x2880** buffers (40 frames in 5 s, all 40 non-black,
meanY 132.2 / mean luma 135.2). 16 resizes from 1024x640 to 3584x2016:
146–601 ms, **p95 601 ms**, 0 timeouts; a second run gave p95 720 ms. Ten
create/destroy cycles left exactly the baseline `[2]`. `kill -9` during capture
left no display: **the WindowServer removes it when the process dies**, so no
signal handler is needed for the crash case.

The plan's **3840x2160 clamp is not available**: 3840-wide modes with height
≥ 1440 get a mode but never become active (and knock the capture stream out),
and 3832x2152 fails the same way. 3584x2016@2x (7168x4032) is the largest size
verified end to end, so M1 should create at a small trusted size and cap the
viewport there. Also, resize frames are sometimes exactly black during the
re-flow; the suite now waits for a non-black frame, which is the honest
"new size on screen" number (the earlier, faster-looking 14-sample numbers
included black transitional frames).

Three traps for M1, all in the record. First, `applySettings:` returns YES for
a mode above the descriptor max and silently clamps to 1920x1080; `apply` now
verifies `CGDisplayBounds` and `CGDisplayIsActive`. Second, CoreGraphics serves
display modes from a per-process cache primed by the first mode query: if the
host enumerates modes before creating the virtual display,
`CGDisplayCopyDisplayMode` and `CGDisplayCopyAllDisplayModes` return `nil` for
it forever, while `CGGetOnlineDisplayList`, `CGDisplayBounds`,
`CGDisplayPixelsWide` and `SCShareableContent` stay correct. `backingSize` is
therefore computed from the requested size, and M1 should create the display
before enumerating modes. Third, `CGDisplayPixelsWide` reports points (2560),
not the 5120 backing, so `fitSize` would capture a virtual display at 1x.

Not run: `CGEventPost` clicks on it, making it main / menu bar / Dock, sleep,
wake and lock, the login window, a genuinely headless Mac, and a resize from
the Windows viewer. This Mac has a physical 2560x1440 monitor, so the display
was verified extended at 2560,0, not alone. Gates: `cargo fmt --check`,
`cargo test --workspace` (0 failures), `cargo clippy -D warnings`,
`swift test --package-path macos-host` (58 tests, 1 opt-in skipped) and
`bash macos-host/App/build.sh` (`BUILD SUCCEEDED`).

### 2026-11-02 (releases merged; the pairing crash was a thread bug)

Merged the plan 19 branch: `VERSION` as the single source,
`scripts/make-macos-installer.sh` and the Windows Velopack config. Re-ran the
installer against the current build: `Oyna-0.1.0.dmg` (9.3 MB, sha256
`96ffdddc…25e510`) mounts, `shasum -c` passes, the app verifies, and the image
now contains `oyna-host` and `oyna-privileged` as well as the app. Notarization
and the Windows script remain unexecuted and are marked so.

Found the cause of the host crash recorded under the iOS viewer: `AppPrompter`
called `didAnswerPairing` on the session thread, and that closure closed the
"Ready to pair" window — AppKit from a non-main thread, `EXC_BREAKPOINT` with
"Must only be used from the main thread". The answer now hops to the main
queue. The build is green; re-running the iOS comparison acceptance needs a
person to tap the simulator, so it stays in the owed list.

### 2026-11-02 (plan 02 M2: the privileged daemon, and a wrong assumption found)

Built `oyna-privileged`, the fixed-call XPC daemon behind the login-window
toggle, and proved it on this Mac.

What it is: a separate signed tool in the app bundle, registered from
`Contents/Library/LaunchDaemons/dev.oyna.hostapp.privileged.plist`. It accepts
exactly three requests (install, remove, ping) as one encoded property list,
lazily started by launchd. Before exporting anything it applies
`setCodeSigningRequirement("identifier \"dev.oyna.hostapp\" and anchor apple
generic")` to the connection, which the system checks on **every message** with
the peer's audit token; a second pid check refuses and logs early. The request
carries only the app's 32-byte public key — the daemon chooses the binary
itself, so a request cannot become an arbitrary launchd job.

Rig run, with the launcher registered as a system daemon and a separate client
signed with the app identifier:

```
$ /tmp/oyna-privileged-client
ping: pong version 0.1.0
install: installed helper ["b6", "d2", "c1", "b1", …]… at /Library/LaunchAgents/dev.oyna.hostapp.loginwindow.plist
remove: removed
install2: installed helper ["d6", "02", "9b", "48", …]… at /Library/LaunchAgents/dev.oyna.hostapp.loginwindow.plist
remove2: removed
ping2: pong version 0.1.0
```

`plutil -p` of the installed job shows `LimitLoadToSessionType=LoginWindow`,
`oyna-host --login-window --device-dir /Library/Application Support/Oyna/loginwindow`;
the identity directory is root-owned `0700` and contains `identity.sealed`,
`trust.sealed` and `sibling-host.key` (`0600`). Everything was removed again
after the run.

**The plan (and my first build) had the wrong binary.** It assumed
`Oyna.app/Contents/MacOS/Oyna` is the login-window helper. That file
is the SwiftUI menu-bar app: it ignores `--login-window`, `--device-dir` and
`--print-public-key` and starts the UI instead — the first rig run hung with two
menu-bar instances at the login-window identity. The CLI built by
`macos-host/build.sh` is the engine; the app bundle now embeds it as
`Contents/MacOS/oyna-host` (signed with its own identifier), and both the
launchd job and the daemon point at it. Worth knowing for S2.

Also fixed the app signing: `codesign --deep --identifier dev.oyna.hostapp`
had given the daemon the app's identifier. Nested code is now signed first with
its own identifier and the app signs over it without `--deep`; `codesign
--verify --deep --strict` passes.

Not verified: loading the agent in the actual `LoginWindow` session (needs a
sign-out — S2), `SMAppService` registration from the app (needs the person to
approve it in Login Items), and the trust bootstrap (`add_local_sibling`), which
is queued behind the plan 14 PR2 branch because both edit `crates/core` trust.

Also recorded: the WinUI shell reported by the `m5-winui` worker was never
committed (only `crates/oyna-win-ffi` landed), and its worktree was removed with
the untracked `windows-app/` inside. `windows-app/` is still empty; the shell
has to be redone.
### 2026-11-02 (plan 14 PR2: anonymous, rotating Bonjour advertising)

The network advertisement no longer contains a name, a permanent identifier,
the OS, the codecs, the frame rate or a capability list. A stranger sees a
neutral label and four TXT keys.

- **Advertising key** (`crates/core/src/advertising.rs`): a random 32-byte key
  is sealed as `advertising.sealed` beside `identity.sealed`, through the same
  `KeyStore`, on first identity load. It is created once and never regenerated:
  a file that cannot be unsealed is `Error::AdvertisingUnusable`, and a test
  proves the bytes are left untouched. `Identity::advertising_key()` exposes it
  to the host and the FFI. The identity is loaded first, so a keychain reset
  still reports the identity error first.
- **rid and label**: `rid = first 8 bytes of HMAC-SHA256(key, day)` with `day`
  the whole UTC days since 1970-01-01. The 4-character code is base32
  (Crockford, no I/L/O/U) of the rid's first 20 bits, so the host and a
  stranger derive the same code from the public value; no second TXT key is
  needed. `expected_rids(key, now)` returns today and yesterday, and
  `rid_matches`/`resolve` accept either, so a scan just after midnight still
  resolves. The tests pin the HMAC slice, the 20-bit label vector, the UTC
  boundary (23:59:59 vs 00:00:00), yesterday's resolution, 64 consecutive
  days with 64 distinct rids, and that a public TXT string contains no 32-byte
  run of the key.
- **Neutral label**: the service instance name and any display fallback are
  `"Mac · 7F2K"` (the host's platform word) or `"Computer · 7F2K"` for a
  scanner. `HostAdvertiser::register(&Advertisement)` has no parameter for a
  personal name, so a caller cannot advertise one by mistake.
- **TXT trimmed** in `crates/bonjour-discovery/src/advertiser.rs` and
  `macos-host/Sources/OynaHostKit/Advertiser.swift`: only `rid`, `role`,
  `state` (`ready`), and `ver` (`1`). `name`, `uuid`, `os`, `codec`, `fps`,
  `path`, `security` and `features` are gone.
- **Scanner** (`crates/bonjour-discovery/src/lib.rs`): parses `rid`, `role`
  and `state`; `name` becomes `"Computer · 7F2K"` when a rid is present
  (judgement call: the platform cannot be known from an anonymous record, so
  the scanner never guesses "Mac"). `codecs`/`features` stay empty and
  `security` is `"unknown"` instead of inventing `paired`. `OynaHost` gained
  `rid`, `state` and `device_id`; the advertising key is deliberately **not**
  on it (it must not reach IPC JSON, logs or UI). `resolve_trusted_hosts`
  replaces the neutral name with the real one, fills `device_id` for the
  emblem and sets `paired` when a trusted device's today/yesterday rid matches.
- **`ADV_KEY` (type 29)**: `crates/protocol/src/adv_key.rs` with a strict
  32-byte codec, capability `advKey` (`{"version":1}`, trusted sessions only).
  The host sends it after the signed trust records and before the capabilities;
  a one-off, pinned-code or plain session never gets it. The viewer's
  `tcp_reader` stores it on the host's device record; `TrustedDevice` gained an
  optional `adv_key`, base64 in the sealed trust file, omitted when absent so
  old files stay byte-identical and `FORMAT_VERSION` stays 1.
- **FFI/Swift**: `Core::advertising_key`, `advertising_code(platform_word)`,
  `store_advertising_key`, `resolve_advertising_rid`, mirrored on
  `CoreDevice`. `Advertiser.swift` opens a second short-lived `CoreDevice` on
  the same directory at start (the real one is opened later inside
  `StreamServer.run()`); the identity and advertising key are sealed files that
  are only read, the same pattern `TrustedDevices` uses. If the Keychain is
  locked it advertises the platform word alone and logs it, never the machine
  name.
- **What a stranger's scan now shows** (`dns-sd -L`, this Mac, mock host on
  port 5999):

  ```
  Mac · TA2V._oyna._tcp.local. can be reached at Abdullahs-Mac-mini.local.:5999 (interface 16)
   state=ready rid=d285b75879c2dbc8 ver=1 role=host
  ```

  That is the whole record. `rid` and the code rotate at midnight UTC.
- **What still leaks**: the SRV target `Abdullahs-Mac-mini.local.` is the
  macOS Local Host Name, published by the OS/Network.framework, not by us; the
  plan's setup-flow warning is not part of PR2. Old builds keep advertising
  their personal `name`/`uuid` until they update, and a modern scanner can only
  show what they send. The login-window helper sharing the Mac's key (plan 02)
  is not wired: the key and its FFI accessor exist, the privileged copy does
  not.
- **Judgement calls**: the scanner says `"Computer · 7F2K"` rather than
  guessing a platform; `codecs`, `features` and `paired` are no longer faked
  from mDNS (learned after the handshake); the Rust Windows host advertises
  `role`/`state`/`ver` but no rid, because `AdvertiseInfo` lives in
  `crates/host` (another worker's file) and has no rid field yet, so it is
  private but not resolvable to its own viewers.
- **Not verified**: resolution in a shipped viewer UI — no shell consumes
  `resolve_trusted_hosts` yet (crates/viewer stores the key, and the core,
  scanner and Mac-engine tests resolve it). The Mac menu-bar app still shows
  the person's real name locally (unchanged and intended). The Windows host's
  advertisement was not run (no Windows PC in this session).
- Verified: `cargo fmt --all -- --check`; `cargo test --workspace --exclude
  oyna-tauri --exclude oyna-e2e-tests` (all suites green, 97 in `oyna-core`,
  126 in `oyna-protocol`, 71 + 2 in `oyna-host-macos`, 10 in
  `oyna-bonjour-discovery`); `cargo clippy --workspace --exclude oyna-tauri
  --all-targets -- -D warnings`; `swift test --package-path macos-host` (43
  tests); `bash macos-host/App/build.sh` (**BUILD SUCCEEDED**). The new
  `crates/host-macos/tests/adv_key.rs` proves a paired device receives type 29
  before the capabilities and persists/resolves it after reopening the store,
  and a one-off visitor receives neither the key nor the capability.

### 2026-11-02 (iOS viewer verified in the simulator)

The iOS client was not missing; it lived under `docs/ios-client/` and moved to
`ios-client/` this session, where `build.sh` builds the Rust slices, regenerates
the project and links a simulator app.

Verified here: `bash ios-client/build-transport.sh` then
`xcodebuild -sdk iphonesimulator` → **BUILD SUCCEEDED**; installed on the booted
iPhone 18 Pro simulator and launched: the app shows **"Nearby devices: Oyna
Host — Found nearby"** (Bonjour discovery working), "Connect by address",
"Pair with this host", connection options, stream settings and touch controls.
Screenshot: `docs/verification/data/phase-1/rig/ios-simulator-connect.jpg`.

Not verified here: a live session from the simulator. The host has no open
pairing offer and this Mac's phone entry was revoked, so connecting needs a
person to compare the code. The client's own `VERIFICATION.md` records device
runs from 23 October (iPad Air 11 M3 and iPhone 15 Pro Max, 720p60 and
1440p60, thousands of frames, zero drops), which this session did not repeat.

### 2026-11-01 (plan 14 D on the Mac: "What Oyna stores")

The Swift app had `ForgetEverything` and `StoredDataView` from earlier work but
no way to reach them. The menu now has **What Oyna Stores…**: identity, trusted
devices and log with sizes and paths, "Reveal Folder", and "Forget Everything…"
behind a confirmation and a device-owner unlock. Verified open on the rig
(111 B identity, 778 B trust, 830 KB log). The destructive path was deliberately
not exercised: it would erase this Mac's identity mid-session, and the Android
counterpart already proves the same code shape.

### 2026-11-01 (trusted-device list after the wipe)

The phone's entry was revoked from the Mac's Trusted Devices window (fresh
password confirmation, as designed), so the list now holds only the earlier
`Abdullahs-Mac-mini.local` introduction. The phone must pair again before it can
watch this Mac — the revoke dialog says exactly that, and the wipe dialog says
the Mac keeps its entry until it is removed here. Both sides now agree.

### 2026-11-01 (plan 14 D on Android: forget everything)

The phone now has the missing half of plan 14 D, and the rig check passed:
Connect screen -> "Забыть всё…" -> confirmation that names what is deleted and
the stale entry other devices keep -> a **fresh** biometric unlock (the 5-minute
reuse that stops reconnect prompts is bypassed for a wipe) -> delete the device
and room stores, the Android Keystore wrapping key, the host-mode TLS key and
the three preference files -> the app returns to first run.

Rig proof: `docs/verification/data/phase-1/rig/android-forget-everything.jpg`
(address empty, no remembered host), and the log line
`forget everything: identity, pairings, keys and settings deleted`.
`run-as … ls files` shows only `profileInstalled` afterwards.

The Mac's trusted-devices list still names the phone; that is the documented
trade-off in the confirmation text (another device cannot edit a list it is not
connected to). Removing it there is the next manual step for the owner.

### 2026-11-01 (late: quality stuck at 540p, and what was really wrong)

The owner saw `960x540@30` long after the link recovered. Two separate causes:

1. **A NAT probe looked like a broken NACK path.** The host printed
   `0 NACKs accepted, 3 datagrams rejected` every interval; the datagrams are
   one byte (`00`) keepalives, not NACKs. Datagrams under 8 bytes are ignored
   now and only a real auth failure counts. The phone's own stats show
   `nack=0`, so repairs were never involved.
2. **The adaptive policy persisted its own downgrade.** When the policy moved
   geometry it wrote the new mode to preferences, so the next launch *started*
   at 540p30 and had to climb back through a 120 s failed-mode backoff. Policy
   choices are now in-memory only; the saved quality is the mode the person
   asked for. The phone relaunched at `requesting H.264 1920x1080@60` and the
   host logged `streaming 1920x1080 H.264 @ 60 fps ... UDP/OYN2`, with
   `H.264 1920x1080@60 UDP media` on screen.

Known weakness left for plan 11: the client ABR climbs one rung per ten clean
samples with a 120 s backoff after a failed mode, so a rough patch can leave a
lower mode for minutes even when the link is fine.

### 2026-11-01 (evening: the Swift host end to end, and the Android presenter)

With someone at the keyboard the Swift menu-bar host served the Honor live:
`trusted device dev#161b8b ... connected (control=true)`,
`device permissions already decided by the trusted-device list; not asking
again`, `streaming 1920x1080 H.264 @ 60 fps ... UDP/OYN2`, Opus audio over
OYN2, and the phone showing the real desktop. That closes the three A5 fixes
(stale prompt, emblem, notice-before-ack) and the core deadlock on the rig.

The rig also exposed **four Android presenter defects**, all fixed:

1. **Black screen after the first session** was the core deadlock; the phone
   reconnects into a hung handshake. Fixed in `crates/core` (see above).
2. **Fingerprint sheet ten times in a row.** The phone's keystore asked on
   every trust operation, and a flaky first connect meant many operations.
   `AndroidPlatformKeyStore.authenticate` now reuses a successful unlock for
   five minutes (sudo's rule), so a launch asks once.
3. **Broken stream toolbar.** The buttons were children of a `MATCH_PARENT`
   row anchored `END`, which `FrameLayout` ignores: the labels overlapped each
   other and the status line, and "Отключиться" was laid out as a one-character
   column 850 px tall. The status line and toolbar now share a top bar, both
   rows scroll horizontally, and the primary row uses compact glyphs
   (`1:1`, keyboard, `✕`) with full spoken names.
4. **Keyboard and system bars over the stream.** The connect screen left the
   IME up; with `adjustNothing` it stayed for the whole session and pushed the
   16:9 picture up. The stream activity now hides the IME and re-hides the
   system bars after the first layout.

Rig proof: `docs/verification/data/phase-1/rig/android-stream-1080p60.jpg`
(1920x1080@60 over OYN2, `1:1 / keyboard / ✕` toolbar, status line clear).
Note the old `android-rust-host-live.jpg` showed the same broken toolbar; it is
superseded by this one.

### 2026-11-01 (session: the A5 rig check found four real bugs)

Ran the first end-to-end pairing on the unlocked Mac with the Honor watching the
Swift host. It failed four times, each for a different reason, and all four are
fixed:

1. **Stale pairing code.** The Mac alert held `runModal()` across the 120 s
   window, so a second attempt showed the *first* code (Mac `983 718` vs phone
   `222 505`). Prompts are now serialised and a timeout closes the window.
2. **Emblem mismatch.** The Mac drew Unicode stand-ins, black, with fonts that
   differ per platform. It now draws the desktop component's paths in the design
   colours. Rig proof: both screens showed `062 325` with the same four shapes.
3. **Handshake ordering.** A 15-byte "Sharing resumed" notice could precede the
   hello ack; the Android client rejects that and retried forever (black
   screen). Pause notices wait for the video gate.
4. **Trust-store deadlock + unlock spam** (in `crates/core`). `records_for` held
   the trust mutex across the platform unlock, so after the first session every
   TLS handshake hung. It now unlocks outside the lock, and remembers per peer
   the introduction set it already sent, so a flaky link does not ask for a
   password on every reconnect. Two regression tests: the lock test times out
   in 2 s on the old code; the unlock-count test proves a reconnect is silent.

Also merged: `crates/viewer` (03-M2 engine, 26 tests) and OYN1 file drop with
the Mac destination (06-M3/M4, 44 suites green after the merge).

Still owed on this rig: the Swift host re-check with the fixes (needs one
password/Touch ID approval at the first viewer connection), the Xcode
Accessibility Inspector + VoiceOver run, and the phone's "Forget everything".

### 2026-11-01 (branch `m2-viewer`)

`crates/viewer` exists. It is the viewer half of the session `crates/host`
serves: connect, the OYN1 hello and codec fallback, the session loop, video and
audio parsing through `crates/protocol`, OYN2 reassembly/NACK/feedback, ping and
metrics. No Tauri, no window, no decoder.

- **API:** `ViewerRuntime::connect(request, Arc<dyn SessionSink>) ->
  SessionHandle`, with `send_pointer`, `send_key`, `send_clipboard`,
  `request_clipboard`, `set_audio`, `set_bitrate`, `select_display`,
  `request_keyframe`, `request_capabilities`, `metrics()` and `close()`. The
  sink receives `on_info`, `on_video(AccessUnit)`, `on_audio(AudioPacket)`,
  `on_clipboard`, `on_notice`, `on_capabilities(HostFeatures)` and
  `on_closed(CloseReason)`.
- **Wire:** unchanged. The hello is `oyna_protocol::Hello` (a unit test pins its
  15-byte payload), OYN2 is `oyna_transport`, and the codec ladder is
  `fallback_after_reject`; nothing new is written on the wire.
- **Behaviour ported from `stream_client.rs`:** 64-packet outgoing queue that
  drops rather than blocks, 1 s ping, 5 s/30 s/150 s/15 s timeouts, control 20
  after connect, control 21 renegotiation when capabilities arrive, 2 ms NACK
  tick, 100 ms receiver report, 12 ms reorder grace, 100 ms keyframe-request
  throttle, PCM one callback per body and Opus one per length-prefixed frame,
  256 KiB audio and 32 KiB capabilities caps, and the metrics window with p95s.
- **Deliberate differences:** no automatic reconnect (plan 18 owns TLS
  resumption and a resume token); a one-off approval request from a headless
  host is logged and not signed, because approving needs a person and this
  device's identity (M6); a transit sample below the clock-offset error is
  clamped to zero and its encode time is kept, where the Tauri client drops the
  whole sample — loopback samples are always inside that error.
- **Headless verification:** the tests drive the real engine on loopback with a
  clip-replaying display, a recording input backend and a synthetic 20 ms audio
  source. 19 unit tests plus `tests/session.rs` (4), `tests/device_tls.rs` (2,
  two temporary identities with the in-memory key store: one device TLS, one
  pinned code) and `tests/reconnect.rs` (1, a relay cut mid-session).
- **Real host, no display:** `oyna-host --port N --mock-stream
  /tmp/oyn-clip.h264` served `examples/probe` on every path: TCP 85 frames / 1
  keyframe / PTS 0..2,800,000 µs; OYN2 UDP 158 frames / 2 keyframes and a
  0.648 ms transit sample; pinned TLS 56 frames / 1 keyframe; audio on 152 Opus
  packets at 48 kHz stereo, 960 samples, 784 B, first PTS 60000 µs. The host
  logged `client audio: pcm` then `opus` because the probe switched audio on
  before the capabilities arrived, which is the renegotiation path the viewer
  has.
- **Not verified:** a Windows host (no Windows PC in this session) and the real
  Mac host with a display (the screen is locked, so `--mock-stream` is the
  capture path); the decoder, presenter and audio device (outside this crate);
  TLS resumption/reconnect (plan 18); the pairing and approval UI (M6).
- **Not done in this milestone:** `stream_client.rs` is untouched; moving Tauri
  onto this crate is the rest of 03-M2/M3.
- `cargo fmt --all -- --check`, `cargo test -p oyna-viewer` (19 + 5 + 2 + 1),
  `cargo clippy -p oyna-viewer --all-targets -- -D warnings` and
  `cargo test --workspace --exclude oyna-tauri --exclude oyna-e2e-tests` are
  green on this Mac.

### 2026-11-01 (branch `m4-file-drop`)

File drop, host side: OYN1 types 20–25 and the Mac destination. A viewer can now
hand this Mac files, and a viewer that may not is refused before a single byte
touches the disk.

- **Protocol** (`crates/protocol/src/files/`): codecs for `fileOffer`,
  `fileReply`, `fileData`, `fileCredit`, `fileCancel`, `fileDone` (all
  big-endian behind the standard 16-byte header, fixed-length replies, trailing
  bytes rejected); name validation (basename only, `.`/`..`, `/` `\` `:`, NUL
  and control characters, leading `.`, 255 UTF-8 bytes, NFC, case-insensitive
  duplicates within one offer); the sans-IO `FileReceiver` (one transfer per
  session, strict index/offset order, chunk and credit limits, zero-length files
  at the offer, credit returned after the write, cancel/abort —
  `on_packet(type, payload, &mut dyn FileSink) -> Vec<OutPacket>`); and
  `files::fs_unix` (`UnixFileSink` over `rustix`, no `unsafe`: directory fd,
  `openat` + `O_NOFOLLOW` + `O_EXCL` + `0600`, `linkat` to the final name so
  nothing is ever replaced, `fsync`, `com.apple.quarantine`, `Drop` deletes an
  unfinished partial, `fstatvfs` for the free-space floor). The crate keeps its
  `no_std` build: `--no-default-features` compiles without `std` or `rustix`.
- **Host** (`crates/host/src/files.rs`, `session.rs`): the engine opens one sink
  per session before the capabilities, advertises
  `"files":{"version":1,"maxFileBytes":4294967296,"maxTransferBytes":17179869184,"maxFiles":256,"chunk":16384,"window":1048576}`
  only when the viewer may write, drives the receiver for types 20/22/24,
  answers with 21/23/25, and aborts the partial at session end. `HostObserver`
  gained `files_received(peer, saved, names)` for the banner. Logs carry the
  transfer id, status and counts, never a name or a path.
- **Permission**: `ViewerAccess` gained `files`/`files_allowed`, set from
  `Permissions::FILES` for a mutually authenticated device session only.
  Legacy pairing, plain connections and one-off visitors get no `files`
  capability, and an offer from a watch-only or unentitled viewer is answered
  `noPermission` (status 2) with no sink opened. A device with `files` but
  without `control` arrives watch-only and is refused too.
- **Mac** (`crates/host-macos/src/files.rs`): `MacFileSinks` writes to
  `~/Downloads/Oyna` (created `0700`), advertised only when that folder can be
  prepared; `--mock-stream` and the rig tests point it at a tempdir instead.
- **Judgement calls on plan gaps**: v1 carries **no checksum** — the plan's
  "Integrity" line says TLS authenticates every byte, so the test compares an
  FNV-1a of the sent and saved bytes instead (the report lists this); the final
  name is taken with `linkat`+`unlinkat` rather than `renameat`, which is the
  same result with the kernel, not a check, guaranteeing no overwrite; the
  partial name truncates a 255-byte name on a character boundary so
  `.<name>.oynapart-<id>` fits `NAME_MAX`; credit is returned when half the
  window has been written (or at the end) instead of one packet per chunk; a
  `fileData` for an unknown or stale `transfer_id` is ignored rather than
  cancelled, because there is nothing to clean up; a malformed offer is answered
  `declined`.
- **Not done here**: one-off visitors are never offered files, because plan 06
  requires a per-transfer prompt through `HostPrompter` ("<visitor> wants to
  send 2 files…", 25 s then declined) that this branch does not implement — the
  safe default is to refuse. The banner/notification UI needs `host-ffi`
  (09-M6). No Windows sink (M6), no `FileSender`/viewer side (M5), no fuzz
  target.

Verified without a display: `cargo test -p oyna-protocol` (107 lib + 6
vectors), `cargo test -p oyna-host-macos` (70 lib + 12 CLI + 3 audio + 1 device
TLS + 1 file drop + 2 serve loop), `cargo test -p oyna-host-engine` (29, five of
them new file-transfer session tests), and the whole workspace suite (39
suites). The new `crates/host-macos/tests/file_drop.rs` pairs two temporary
device identities over real TLS and proves: a 600 KB file lands byte-identical
with credit flowing mid-transfer; the same name twice lands as
`report (2).pdf`; `../../etc/passwd`, an absolute path and a 300-byte name are
refused with `badName` with nothing created; a disconnect mid-transfer leaves
neither a partial nor a final file; a device without `files` gets no capability
and `noPermission`; and a viewer cancel deletes the partial.

Not verified: a real Windows PC → Mac mini drop (needs the viewer side, M5),
the Mac banner, Finder's display of the quarantine attribute on a signed app,
and the Windows host (its sink is M6; it advertises `files: None`).

One observation for the next viewer milestone: the host has a single writer
queue, so a client that stops reading while it sends stalls the host's next
credit `send` behind video and the drop pauses until it reads again. A real
viewer's priority writer reads continuously (the test helper does too); if the
viewer work finds it worth its own queue, that belongs with the M5 writer.

### 2026-11-01 (branch `m3-host-audio`)

System audio for the Rust Mac host (plan 09 M3, the audio half). Audio is no
longer "absent and advertised off":

- **Capture:** ScreenCaptureKit system audio on its own audio-only `SCStream`
  (`capturesAudio`, 48 kHz stereo, `excludesCurrentProcessAudio`), not on the
  video stream: the engine starts audio before capture and keeps it across a
  capture restart, so the audio backend cannot ride on the video stream's
  buffers. The video stream keeps the Swift host's audio configuration and its
  buffers are still dropped (`capture.rs` says so).
- **Frames and PTS:** buffers of any length are re-cut into 20 ms frames by
  `SampleFifo` (restarting the timeline on a >40 ms gap, like the Swift
  `OpusEncoder`), and every packet is stamped on `MediaTimeline` — the origin the
  video encoder fixes on its first encoded frame, which is what the Swift host
  passes into `handleAudio` as `encoder.streamPts`. Audio and picture therefore
  share one playout clock; the video PTS arithmetic is unchanged.
- **Encoding:** PCM (OYN1 type 13, encoding 1, 3840-byte bodies) or Opus
  (encoding 2, 20 ms frames, `opus-rs` with the Windows host's settings and the
  192 kbps target), chosen by control 21; Opus leaves on the OYN2 sender when the
  session has one, exactly as the Windows host does. The wire format is
  untouched.
- **Honest degrade:** `MacAudioSource::start` fails — and the session advertises
  `"audio": false` while video continues — with no default output device
  (CoreAudio query), no display for the content filter, a refused stream, a
  format other than 48 kHz, or no sample within 500 ms of the stream starting.
- **Harness:** `--mock-stream` now also carries a synthetic 440 Hz tone through
  the real chunker/encoder (as the Swift mock stream does), `--audiotest`
  captures and encodes for `--seconds` and prints frames/bytes/kbps,
  `--no-audio`/`--no-opus`/`--audio-bitrate`/`--audio-redundancy` reach the
  engine, and `scripts/oyn1-probe.py --audio pcm|opus` reports what arrived.

Verified without a display: `cargo test -p oyna-host-macos` (68 lib + 12 CLI + 3
audio wire + 1 device TLS + 2 session loop), the workspace suite, and the binary
under `--mock-stream` (probe: capabilities `"audio": true`,
`audioCodecs: ["pcm","opus"]`, Opus 470-790 B packets at 194 kbps on a 20 ms
grid, PCM 3840-byte bodies with a 9830/32767 peak). The video encoder's output is
unchanged: `--encodetest --seconds 2` still gives 288 frames / 588523 bytes, the
number recorded for the pre-audio build.

Not verified: real ScreenCaptureKit audio. This Mac has no display attached
(`--audiotest` stops with `no displays found`, and the same lookup is what the
audio stream's content filter needs), so the OS capture path needs one unlocked
run on the Mac mini with a viewer that negotiates audio.

### 2026-11-01 (branch `m4-host-serve`)

`oyna-host` serves viewers. The Rust Mac host was M2-only: it listed displays and
encoded files and refused everything else. It now runs `crates/host`'s engine
over `crates/host-macos`' capture:

- `--port N [--fps] [--bitrate] [--codec] [--monitor] [--max-width/--max-height]`
  serve plain OYN1 (`Hello` → `helloAck` → capabilities → video, ping/pong,
  input, clipboard);
- `--device-dir PATH` adds device TLS through `oyna_device::HostAcceptor` (the
  same wiring as `windows-host`), with `--pair-device`, `--pair-typed`,
  `--accept-pairing`, `--accept-one-off`, `--list-devices`, `--revoke-device`;
  `--pairing-key-file` keeps the pinned-code path for old viewers;
- `--mock-stream PATH` serves an `--encodetest` clip, so the wire can be checked
  with no display, no Screen Recording grant and no logged-in session.

New modules, all behind the existing engine traits so `crates/host` and the
Swift host are untouched: `keystore.rs` (Keychain item `oyna.abugeek.device` /
`wrap-v1` with the `wrapping.key` 0600 fallback, AES-256-GCM in CryptoKit's
combined layout, so a directory the Swift host wrote opens unchanged),
`input.rs` + `ffi_event.rs` (CGEvent, the Swift key table, unicode fallback),
`clipboard.rs` + `ffi_clipboard.rs` (NSPasteboard), `prompter.rs` (terminal
consent/pairing with the rig switches), `mock.rs` (clip replayer) and
`backend.rs` (the `Backends` value plus `--codec`/`--max-width` wrappers, which
express those flags as the advertised codec set and display size instead of
touching the engine).

Not in this branch: audio (ScreenCaptureKit → Opus/PCM), mDNS advertising,
LocalAuthentication unlock, permission probes, and the engine's display
selection/refresh hook. The Swift-created identity on this Mac needs one
Keychain approval by a person (the screen was locked throughout this run, so
the read times out after 15 s with a message that says exactly that).

Verified without a display: `tests/serve_loop.rs` (real engine, mock capture, a
raw OYN1 client, recorder input) and `tests/device_tls.rs` (pair, reconnect,
restart from disk, revoke); 68 tests in `oyna-host-macos`; and the binary itself
driven by `scripts/oyn1-probe.py` (documented as a probe, not a viewer).

### 2026-11-01 (overnight, branch `phase-1`)

Landed and pushed:

- `01-A1` `OynaHostKit` split, `01-A3` menu-bar shell, `01-A4` onboarding +
  start at login + `device.lock` + file log, `01-A6` login item verified.
- `01-A5` implemented: pairing offer window, trusted devices with Revoke, the
  floating session banner, `PauseGate` behind one notice per transition, and
  `AppPrompter` replacing the `osascript` consent dialog. Rig check still open.
- `03-M1` `oyna-protocol` crate with golden vectors (merged).
- `07-M0` measurement harness (SSIM sharpness, present gaps, idle traffic) plus
  `--dump-frame-on-idle` in the kit so the sharpness harness has a reference.
- `09-M1` `crates/host` engine extracted from the Windows host; verified on the
  Windows PC as well as macOS.
- `09-M2` `crates/host-macos` capture + encode backend (ScreenCaptureKit +
  VideoToolbox) behind those traits: `--list-displays`, `--encodetest` and
  `--selftest` work, VBR output is byte-identical to the Swift host, 27 tests
  run without a display.
- `09-M3/M4` the Rust `oyna-host` serves a viewer: plain OYN1, device TLS
  through `oyna_device::HostAcceptor`, input via CGEvent, text clipboard, and
  the Keychain/file keystore shared with the Swift host. Verified with the
  engine's own session test plus `scripts/oyn1-probe.py` against the binary
  (ack, capabilities, video with a keyframe, pong, input dispatch). Audio,
  mDNS and the LocalAuthentication unlock are still missing, and opening the
  Swift-created identity needs one Keychain approval from a signed-in person.
- Repo hygiene that was blocking every build: CRLF normalisation, Windows-only
  examples gated out of non-Windows builds, so `cargo test --workspace` is green
  on macOS for the first time.
- Mobile: Android debug APK builds, installs and launches on the Honor (JNI
  symbols had not followed the package rename); iOS simulator app builds
  (module map and receiver symbols had not followed the same rename).

The one thing that needed the owner: the TCC toggle for `dev.oyna.hostapp`,
now granted. The app starts by `launchd`, captures, advertises and listens on
5901 with no terminal, and writes `~/Library/Logs/Oyna/host.log`.

- The capabilities display name is supplied by the backend (`DisplaySource::display_name`)
  instead of being hardcoded Windows wording, so a Mac viewer's picker says
  "This Mac's display" and a `--mock-stream` probe says "Mock replay".

### 2026-11-02 (branch `m17-wake`)

Plan 17 WK1, WK2 and WK4. WK3 is deliberately absent: the energy-settings
check and the opt-in `pmset -a womp 1` fix need plan 02's privileged daemon,
which does not exist yet.

- **WK1** `crates/host/src/power.rs` is the engine half: `SessionPower` counts
  served sessions, `PowerHold` releases one on drop (every return path,
  including errors), the first hold takes both assertions and the last releases
  them, and `run_with_shutdown` calls `release_all` before returning. The
  platform half is `crates/host-macos/src/power.rs` over two IOKit calls in
  `sys.rs` (`PreventUserIdleSystemSleep` and `PreventUserIdleDisplaySleep`, name
  "Oyna is serving a viewer"). Tests use `CountingPower` and prove one
  take/release pair per session, one pair shared by two concurrent sessions, a
  release after an unsupported-codec error, and an idempotent shutdown.
- **WK2** The capabilities document gains an optional `wake` object
  (`{"version":1,"interfaces":[{"broadcast":"192.168.1.255","mac":"3c:22:fb:12:34:56"}]}`).
  Only `trust.is_some()` (a mutually authenticated device session) passes
  interfaces; one-off, pinned-code and plain sessions get nothing, tested both
  at the helper and over a real engine session. Without interfaces the document
  is byte-identical, pinned in `oyna-protocol` and `oyna-host-engine`. macOS
  enumerates up, non-loopback interfaces with `getifaddrs` and computes the
  subnet broadcast. `oyna-core` stores `WakeDetails` on `TrustedDevice`; the
  key is omitted when absent, so old trust files are byte-identical and
  `FORMAT_VERSION` stays 1; older builds ignore the unknown key. The viewer
  stores what a trusted host sends (device-TLS test) and "Forget everything"
  removes it with the identity directory; revoking one device removes its
  details, tested.
- **WK4** `crates/viewer/src/wake.rs` has the magic packet, the UDP fan-out to
  both broadcasts and ports 9/7 three rounds 100 ms apart, `RetryPlan` (250 ms
  doubling to a 4 s cap, no attempt past the budget) and `wake_and_connect`
  with typed `WakeProgress`. Tests pin the packet bytes, the 12-datagram
  fan-out with a fake socket and paused time, the retry offsets with a fake
  clock, and the permanent/transient error split. No UI.
- The device path's plain fallback now reports the transport error when both
  device TLS and plain fail (a sleeping host used to surface as
  "authentication failed", which wake-then-connect treated as permanent).
- **Not verified:** the 1 h idle-session rig check and the IOKit assertions on a
  live session (no display attached to this Mac); a real asleep Mac mini over
  Ethernet or Wi-Fi with/without a sleep proxy; the `getifaddrs` MAC walk on a
  machine other than this one.
- `cargo fmt --all -- --check`, `cargo test --workspace --exclude oyna-tauri
  --exclude oyna-e2e-tests` and `cargo clippy --workspace --exclude oyna-tauri
  --all-targets -- -D warnings` are green on this Mac.

### 2026-11-02 (branch `m18-resume`, plan 18 part A)

Fast resume after a network blip, viewer side and TLS side. No UI, no wire
change: the OYN1 `RESUME_TOKEN`/`RESUME` pair (types 34/35) and the host's
retained session are *not* in this branch, so a resume opens a new session with
a short handshake instead of reattaching the old one.

- **Drop detection.** 500 ms without any packet is `CloseReason::Stalled`; a
  transport error still ends the link immediately. The ping interval is now
  250 ms (was 1 s) so an idle-but-healthy session, including a paused host that
  only answers pings, never sits inside the window for long. Cost: ~4 tiny
  packets a second on an idle stream.
- **Resume.** The handle owns a resumer task: 250 ms → 500 ms → 1 s → 2 s,
  then every 2 s, up to 30 s. It keeps the caller's `ConnectRequest` and sink,
  reports `Resuming { attempt, delay_ms }` / `Resumed { downtime_ms }`, and
  requests an IDR on the new link so the first frame is a keyframe a shell can
  swap in over its last one. An attempt is bounded by the smaller of the
  remaining budget and 5 s (a silent blackhole can accept TCP and then say
  nothing). `on_closed` fires once and only at the real end.
- **TLS.** `oyna_core::Resumption`: client ticket cache plus a stateful,
  single-use, 10-minute server ticket store (rustls' own memory cache never
  expires, so this one does); TLS 1.3 only, `psk_dhe_ke` only, no 0-RTT.
  `DeviceRuntime` keeps one store and one cached client configuration — rustls
  refuses to resume across different verifier instances, so the first version
  silently did full handshakes until the test caught it. `verify_peer` re-checks
  the peer key after every handshake on both ends, because rustls skips its
  verifier on resumption; a revoked device is refused on a resume.
- **Measured in the tests.** A 1 s relay outage: downtime 1757 ms, attempts at
  250/500/1000 ms, then frames and a keyframe. A frozen (not closed) link:
  detected after 513 ms of silence. A 30 s outage: 17 attempts with the delays
  capped at 2 s, then `on_closed` with the drop's reason. A refused first
  connect: the usual `ViewerError::Connect`, nothing scheduled.
- **Not done / not verified:** resume token and host retention (SC2's rest), OS
  network/sleep signals, the shell's dimmed-frame UI, FFI exposure (no
  Apple/Android resumption yet), a real cable pull or Wi-Fi hop, the ≤ 300 ms
  roadmap target, and resumption across a process restart (the stores are in
  memory).
- `cargo fmt --all -- --check`, `cargo test -p oyna-viewer -p oyna-core
  -p oyna-device` (61 + 89 + 14), `cargo clippy -p oyna-viewer -p oyna-core
  -p oyna-device --all-targets -- -D warnings` and the workspace suite (50
  suites, 666 tests, `--exclude oyna-tauri`) are green on this Mac.

## Accessibility (plan 15)

| Status | Milestone | Note |
|---|---|---|
| [x] | AX1 string resources | **Done 2026-11-03:** `macos-host/App/Resources/en.lproj/Localizable.strings` holds 93 keys grouped by surface, `Strings.swift` adds `L`/`LF` with the current English as the fallback value, `project.yml` ships the table as an `en` variant group, and every user-facing literal in the menu, prompts, banners, pairing window, trusted devices, stored-data view, onboarding and permission rows now goes through it. Wording, layout and interpolations are unchanged; `plutil -lint` passes and the app build succeeds. Left in code deliberately: log lines, identifiers, SF Symbol names, the `·` separators between already-localized values, and raw system/Rust error descriptions (plan 15 maps those later). |
| [~] | AX2 Mac names, announcements, keyboard | **Menu walk passed on the rig (2026-11-01):** VoiceOver read every menu item with its full text (`Pause Sharing`, `Pair a Device…`, `Trusted Devices…`, `Setup…`, `Quit Oyna`) and the owner reported no missing or wrong labels. Still owed: the Xcode Accessibility Inspector audit (zero warnings) and a VoiceOver-only run of pair / consent / revoke. | permission rows are one accessible element with a granted/not-granted value and a labelled Settings button; the session banner is one element with state plus buttons; viewer arrival, last viewer leaving, pause and resume are announced through VoiceOver; decorative icons are hidden from the reader. Still to do: the Xcode Accessibility Inspector audit and a VoiceOver-only run of pair/consent/revoke, which need an unlocked screen **Rig pass 2026-11-03:** VoiceOver launched and the owner confirmed a full VoiceOver-only pass over the menu, the session banner and Trusted Devices. The AX audit reads the menu as sentences (`Serving on port 5901`, `192.168.1.5:29081 is watching`, `The Mac can be reached at the login window`), the banner exposes title/value plus Pause/Stop, and rows are named with platform/origin/permissions. The Xcode Accessibility Inspector report itself was not captured (GUI tool). |
| [x] | AX4 spoken emblem and digits | `EmblemSpeech` in the kit reads the six digits one at a time and names all four emblem slots from the design tables; the pairing prompt shows both the drawn emblem and the spoken sentence, so two people can pair by ear. 5 unit tests pin the design vector and the "short or unknown slot" behaviour |
| [x] | AX3 WinUI, AX5 text size / motion / contrast | **Done 2026-11-02.** Every window has automation names/IDs, heading levels and live regions; the discovery row announces "name, address · state" (verified by a UI Automation dump: `ListItem :: Computer · 1Q0R, 192.168.1.3:5901 · ready · security unknown`); pairing digits announce the code; session status announces Reconnecting; text scaling is enabled and the session bar grows instead of clipping; dark-surface text is `#E6E6E6`; there are no animations to reduce. A Narrator-only pass is still worth doing with the owner (AX2 day). |

## Rig evidence (2026-11-01, unlocked Mac)

- **Android ↔ Rust host, live.** The Honor paired by comparison (code 462 605,
  screenshot `docs/verification/data/phase-1/rig/android-pairing-compare.jpg`)
  and then rendered the Mac's real desktop from `oyna-host`:
  `streaming source_width=2560 source_height=1440 width=1920 height=1080 fps=30
  bitrate_kbps=8000 transport=1 codec=1`, `client audio: opus over OYN2 UDP`
  (`docs/verification/data/phase-1/rig/android-rust-host-live.jpg`). That is
  capture → encode → OYN2 → audio → a real Android client end to end.
- **The Rust CLI opens the app's identity.** `oyna-host --device-dir …/dev.oyna.hostapp/device`
  reported `opened the device store … identity 42d04437… key="login Keychain
  (oyna.abugeek.device/wrap-v1)"`, so the Keychain item and sealed format match
  the Swift host's. With `--file-keystore` it correctly refuses that identity
  instead of replacing it.
- **Live capture parity — the 40 % "gap" was run-to-run variance, not a
  defect.** The first comparison took Swift 57 fps and Rust 34.3 fps minutes
  apart on a screen whose activity had changed between runs. Repeating both on
  the same screen, back to back, gave **Swift 155 frames and Rust 155 frames in
  5 s (31.0 fps each, 711 vs 733 kbps)** at 2560x1440 with `--fps 60`. The
  configurations match (queue depth 3, `scalesToFit`, capture resolution
  `.best`, NV12, user-interactive serial queue). 09-M5 still owes the SSIM /
  time-to-sharp and present-gap numbers, which need a moving test pattern.

## Verification matrix (macOS, 2026-11-01)

| Check | Command | Result |
|---|---|---|
| Rust formatting | `cargo fmt --all -- --check` | pass |
| Rust tests | `cargo test --workspace --exclude oyna-tauri --exclude oyna-e2e-tests` | 32 suites pass |
| Rust lints | `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | pass |
| Mac host serving, no display | `cargo test -p oyna-host-macos` | 86 pass (68 lib + 12 CLI + 3 audio wire + 2 session loop + 1 device TLS) |
| File drop, protocol | `cargo test -p oyna-protocol` | 107 pass, including the codec goldens, the name table (traversal, NUL, RTL/leading dot, NFC/NFD, 255 bytes), ordering and credit violations, and the Unix sink (symlink destination, symlink at the target name, duplicate naming, abort and `Drop` leave no partial, quarantine xattr, `0700`/`0600`) |
| File drop, host over TLS | `cargo test -p oyna-host-macos --test file_drop` | 600 KB byte-identical (FNV-1a) with mid-transfer credit; `report (2).pdf` on a duplicate; `badName` for traversal/absolute/300-byte names with nothing written; no partial after a disconnect; no `files` capability and `noPermission` for a device without the permission; cancel leaves nothing |
| File drop, session | `cargo test -p oyna-host-engine` | 29 pass (five new: permitted transfer, watch-only refusal, missing permission, hostile names, busy, cancel) |
| Mac host audio, no display | `cargo test -p oyna-host-macos --test audio_wire` | capabilities `"audio":true`/`["pcm","opus"]`; 25 Opus packets decode to 960-frame, non-silent tone packets on a 20 ms grid at 194 kbps; PCM bodies 3840 B, peak 9830/32767; mute stops audio and video continues; a failing audio source advertises `"audio":false` and still streams video |
| Mac host audio, wire probe | `oyna-host --port 5917 --mock-stream /tmp/oyn-clip.h264` + `scripts/oyn1-probe.py --port 5917 --audio opus` (and `pcm`) | Opus 10 packets 470-790 B, rate 48000, 2 ch, parameter 960, step 20000 µs; PCM 20 packets, 3840 B each, peak 9830/32767; audio PTS 220 ms when video PTS was 166 ms, both from zero |
| Mac host audio, real OS capture | `oyna-host --audiotest --seconds 3` | **not run:** `no displays found` — this Mac has no display attached, so ScreenCaptureKit has no content to filter. Needs one unlocked run on the Mac mini |
| Mac host, wire probe | `oyna-host --port 5911 --mock-stream /tmp/oyn-clip.h264` + `scripts/oyn1-probe.py --port 5911 --frames 12` | ack `ok codec=1 1280x720@30`, 12 video packets (24148 B, 1 keyframe, first AU `000000012764001f`), pong 0.1 ms |
| Sized stream | same, `--max-width 640 --max-height 360` | ack `640x360`, capabilities `640x360` |
| Device TLS, no Keychain | `cargo test -p oyna-host-macos --test device_tls` | pair → session → restart → revoke pass |
| Swift identity, locked screen | `oyna-host --device-dir <app dir> --list-devices` | fails in 15 s: needs one Keychain approval by a person |
| Swift kit tests | `swift test --package-path macos-host` | 18 pass |
| Menu-bar app | `macos-host/App/build.sh` | build + `codesign --verify --deep --strict` |
| CLI smoke | `--help`, `--encodetest --seconds 2` | pass |
| Live host | launchd launch of `Oyna.app` | captures, advertises, listens on 5901 |
| IPC table | `node scripts/check-ipc.mjs` | 45 commands match |
| Android | `./gradlew assembleDebug` + install on Honor | builds, installs, launches |
| iOS | `docs/ios-client/build.sh` | simulator app builds |
| Windows | `cargo test --release -p oyna-host-engine -p oyna-windows-host` on ABUPC | 21 + 18 pass |

Known red, pre-existing, not caused by this branch:

- `cargo clippy --workspace --all-targets` fails in `oyna-tauri` (23 errors:
  imports and variables used only under `cfg(target_os = "windows")`). That
  crate is already excluded from the test gate; the lints need their own pass.
- `cargo test -p oyna-windows-host` on macOS runs zero tests because the whole
  crate is Windows-gated; the Windows PC run above is the real gate.
