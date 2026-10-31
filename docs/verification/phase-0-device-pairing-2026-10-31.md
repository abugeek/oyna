# Phase 0 device pairing and sessions — rig checks (2026-10-31)

Status: **complete for the available hardware (2026-10-31).** Windows, the
physical Honor phone, the Android emulator, the iPhone/iPad and the macOS host
were exercised on the real machines. Introductions and revocations travel over
device sessions; room trust, the room admin PIN, headless approvals, one-off
control and the desktop trust/revoke panel were exercised. The two-Mac
host/viewer pass is the only deferred check.

## What was checked

### Rust workspace

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace --exclude oyna-tauri`
  - core 78, device 11, pairing 13, transport 115, windows-host 41, core-ffi 3
- `npm run check:ipc`, `npm run typecheck`, `npm run lint`, `npm run build`
- Android `:app:assembleDebug` and `:app:testDebugUnitTest`
- macOS host and viewer `build.sh` (Xcode 27.2, generated UniFFI bindings)

### Windows host + device session (real host, same machine)

`crates/windows-host/examples/device_session.rs` pre-trusts two in-process
devices, opens a real Windows host session and decrypts one OYN2 datagram with
the exporter keys:

```text
device session established
ack carries the exporter nonce
decrypted authenticated media datagram (76 bytes, 1 received)
```

### Windows host ↔ physical Honor phone

- TFY-LX1 on the LAN (`192.168.1.10`), Android 13, installed debug APK.
- Paired by comparison through the TLS dialog (`849 182` on both sides); the
  host ran `pair_host.rs` with an auto-accepted offer.
- Reconnected as a trusted device and decoded **authenticated OYN2 UDP** at
  1080p60, 0 drops:

```text
UDP media arr=60 key=1 src=59 vkbps=7095 ... drop=0/0/0/0 late=0:- pres=59
udp dgram=1035 nack=0 unack=0
```

- This is the first real-hardware confirmation that the TLS exporter media keys
  drive the Android receiver.

### Windows host ↔ Android emulator

- Pixel_10a over the emulator NAT (TCP media fallback) paired (`080 400`) and
  decoded video after the `message buffer full` fix (64 KiB regression test in
  core).

### Windows PC ↔ macOS host (Mac mini, real hardware)

- macOS host built with generated UniFFI Swift bindings, started with
  `--device-dir /tmp/oyna-device --pair-device --accept-pairing --mock-stream`.
- The headless Keychain was unavailable over SSH, so the core used the mode-0600
  `wrapping.key` fallback.
- Windows probe `pair_remote.rs` paired (`578122`) and received video over
  mutual TLS:

```text
paired with abdullahs-mac-mini.local
device session open, host key 32 bytes
received 10 video packets, 131889 bytes, 5 trust records over device TLS
```

### Windows host ↔ macOS viewer (Mac mini)

- `--selftest --pair --accept-pairing` paired (`640 191`) and decoded video.
- `--devices` on the Mac viewer showed `TFY-LX1` and `Windows Probe` as
  **introduced** devices, learned from the Windows host without pairing with
  them.

### macOS host ↔ physical Honor phone

- Mac mini host with a fresh `--device-dir`, `--pair-device
  --accept-pairing --mock-stream`.
- The Honor paired (`686 840`), reconnected as a trusted device, and created
  an AES-GCM OYN2 sender on the Mac:

```text
trusted device TFY-LX1 at 192.168.1.10 connected (control=true)
OYN2 UDP sender ready for 192.168.1.10:39351 local:63496 (AES-GCM)
```

- The guest Wi-Fi path delivered no UDP datagrams to the phone in this run, so
  the client's liveness recovery fell back to TCP after three attempts and
  decoded the mock stream at 60 fps. This still exercises the macOS
  exporter-key sender creation; the physical Windows-host UDP path is the one
  with confirmed datagrams.

## Unlock, typed pairing, platforms and emblems

- **Windows Hello** on this PC reports `Available`
  (`crates/device/examples/hello_probe.rs`) and
  `DpapiKeyStore::authenticate` returned `unlock: verified` through
  `UserConsentVerifier` (`hello_auth_probe.rs`). Adding a device now goes through
  that prompt.
- **Android biometric**: pairing with a fresh macOS host showed the system
  "Add a device" prompt (fingerprint or PIN). Back/cancel produced
  `unlock refused (10)` and the pairing failed with `Denied`; the app stayed
  alive. This is a presence gate; the AES wrapping key is not yet auth-bound.
- **Apple LocalAuthentication**: the shared Keychain store now calls
  `LAContext.evaluatePolicy(.deviceOwnerAuthentication)`; headless/SSH runs log
  that no unlock UI is available and continue, while a GUI app prompts.
- **Typed fallback**: macOS host `--pair-typed --accept-pairing` chose
  `show_only`; `pair_remote` with `OYNA_TYPE_CODE=1` returned
  `enter_code`. They paired (`789873`), opened a device session and received 10
  video packets. A device test (`a_shown_code_can_be_typed_on_the_other_device`)
  covers the same flow over loopback.
- **Platforms**: pairing messages are protocol version 2 and carry the sender's
  platform. `pair_remote` printed `paired with abdullahs-mac-mini.local
  (platform MacOs)` and the Mac host's `--list-devices` printed
  `Windows Probe  windows  paired`. The earlier unconditional `Platform.ANDROID`
  label on the Android side is gone.
- **Emblems**: `docs/design/emblem.md` and `emblem-vectors.json` define the
  four slots. The Rust `shared_emblem_test_vector`, Kotlin
  `EmblemRenderTest` and Swift `sharedEmblemVector` all pass with seed
  `1f2e…0718` -> shapes `[7,6,5,4]`, colors `[3,5,7,1]`.

### Introductions and revocation over sessions
- After the phone and emulator both paired with the Windows host, the next phone
  session applied an introduction for the emulator:

```text
applied trust record: Introduced(deviceId=54c26c9d…, introducedBy=2e7314fe…)
```

- Revoking the emulator on the host produced a signed record that the phone
  applied on its next session:

```text
applied trust record: Revoked(deviceId=54c26c9d…)
```

- Revoking `Windows Probe` from the phone's new **Trusted devices / revoke**
  dialog removed it from the host's store on the next session (`dump_trust`
  no longer lists it).
- A stale introduction for an already-revoked device is refused:

```text
refused trust record: trust: the device was revoked
```

## One-off access, headless approvals, Android host and iOS

- **One-off viewer (Android).** A fresh macOS host
  (`--device-dir /tmp/oyna-once-host2 --pair-device --accept-pairing
  --mock-stream`) logged `one-off access request from an unknown device at
  192.168.1.10`, then `one-off session with 192.168.1.10: view only, one hour at
  most`. The Honor app started with `--ez oneOff true` showed
  `H.264 1280x720@60 TCP media`; nothing was added to either trust store. After
  a first attempt stalled on UDP, one-off sessions were pinned to TCP, which
  removed the stall.
- **Headless approval hub.** `a_trusted_device_can_approve_one_off_access_for_a_headless_host`
  pairs two devices, requests approval for a third, has the trusted device sign
  the request after its unlock, submits it to the hub, and asserts the stranger
  is now trusted. The Windows host exposes this live path with `--headless`
  (`TYPE_APPROVAL_REQUEST` 18 / `TYPE_APPROVAL` 19); the desktop, Android,
  macOS and iOS viewers sign the request when it arrives.
- **Android host on the core.** The Honor screen host now takes the same core
  mutual-TLS sessions, runs `CoreTls.pairAccept`, stores the peer in the trust
  store and applies view/control permissions. Room mode uses a separate room
  store and identity. This was built and installed but its screen-capture
  handshake was not driven to completion on the phone.
- **Long-code `OPA2`.** `legacy_client_config` and
  `Core::startLegacySession` run the old pinned TLS in the core, so Android and
  iOS can compute the upgrade binding. Android and iOS call it when a long code
  is supplied; a host without `OPA2` falls back to the old pinned connection on
  Android. A live long-code host was not available for the final pass.
- **iOS adoption.** `docs/ios-client` now links the shared core for iOS
  (device slice and simulator slice) and uses it for device TLS, pairing,
  trust sync, approvals and the long-code upgrade. `xcodebuild` for
  `generic/platform=iOS Simulator` with `CODE_SIGNING_ALLOWED=NO` succeeds.

## Physical rig pass (M9)

Three real machines: Windows PC, Honor TFY-LX1, Mac mini. Two iOS devices
(iPhone 15 Pro Max and iPad Air 11-inch M3) are paired to the Mac but their app
install is blocked by the Mac's locked login keychain over SSH (see below).

- **Android host on the shared core (Honor).** The Honor ran the room-mode
  screen host on port 5901 and paired with `pair_remote`. The pair dialog showed
  `726761` and the room device was stored with `cast=true touchBack=true`
  (room permissions, not personal view/control). A later session logged:

  ```text
  TLS handshake done for /192.168.1.5:42896 (pairing=false once=false)
  trusted device Windows Probe view=false cast=true control=false touchBack=true
  first packet kind=1
  viewer 1280x720 TCP 8000 kbps, watch only
  received 10 video packets, 121958 bytes, 0 trust records over device TLS
  ```

  Two bugs were found and fixed by this pass: `HostActivity` was not attached to
  `DeviceCore`, so the host's pairing dialog never appeared; and
  `StreamSession::send` used `write_all` on a full rustls buffer, which failed
  the first large video frame. `send` now writes in chunks, draining records
  between them.
- **Long-code `OPA2` upgrade (Honor to Windows).** Windows ran with
  `--device-dir` and `--pairing-key-file`. The Honor connected with only the
  long code and the Windows host logged:

  ```text
  pairing code client upgraded to a device identity peer=192.168.1.10:42732 device=TFY-LX1
  paired session using authenticated OYN2 UDP
  streaming source_width=2560 source_height=1440 width=1920 height=1080 fps=60 transport=1
  ```

  The phone showed live video and the next connection can use device TLS without
  the code.
- **Headless approval, live three-process path.** A macOS host ran without
  `--accept-one-off` on port 5907. A Windows `approve_remote` probe paired and
  stayed connected. The Honor then requested one-off access. The host sent the
  request, the probe signed it, and the host logged:

  ```text
  one-off access request from an unknown device at 192.168.1.10
  sent the approval request to trusted devices
  approval from the trusted viewer: introduced(...)
  a trusted device approved one-off access from 192.168.1.10
  one-off session with 192.168.1.10: view only, one hour at most
  ```

  The Honor then showed `H.264 1280x720@60 TCP media`.
- **iOS adoption (simulator).** The `docs/ios-client` app against the Mac host
  paired by comparison, opened device TLS, synchronised trust and streamed:
  `OynaAvSync` lines reported audio/video offsets within about 6 ms and no
  dropped frames. The same app and `apple-client-core` code builds for the iOS
  device destination; installing on the physical iPhone/iPad needs the Mac's
  login keychain unlocked:

  ```text
  /usr/bin/codesign ... OynaMobile.debug.dylib: errSecInternalComponent
  security show-keychain-info ~/Library/Keychains/login.keychain-db
  -> User interaction is not allowed.
  ```

- **iOS on physical devices.** The Mac mini was signed in through its GUI
  session with the team's automatic signing. `xcodebuild` then produced a
  device build, and `devicectl` installed `dev.oyna.mobile` on the
  iPhone 15 Pro Max and iPad Air 11-inch M3. The iPhone paired with the Mac host
  (`iphone.local`), opened a trusted session and streamed. Its diagnostics
  reported:

  ```json
  {"frameCount":4792,"presentedFPS":60.23,"videoMegabits":19.62,
   "decodeP50Milliseconds":4.32,"decodeP95Milliseconds":4.65,
   "droppedFrames":0,"reconnectCount":0,"transport":"TCP"}
  ```

  The iPad paired as `ipad-abdullah.local` and opened the same trusted session.
  The first runs exposed the reconnect loop below; after the fix the retained
  iPhone media metrics covered 1,087 frames with `reconnectCount: 0`.
- **iOS reconnect loop fixed.** The one-second reconnects were the adaptive
  policy, not the network. Policy asked for 1920x1080 HEVC; the mock/Android
  hosts only serve 1280x720 H.264, so the policy saw a geometry change on every
  tick and reconnected forever. The host chooses the final encoded size (the UI
  says so), so the app now accepts it and only adjusts fps/bitrate in-session;
  codec is a preference rather than a reconnect trigger. The final physical
  iPhone run held one connection, 1,087 frames at 43.7 fps, `reconnectCount: 0`,
  0 dropped frames and 0 dropped audio buffers. The iPad reached 1,311 frames
  at 59.9 fps with 0 dropped frames on the previous build; the latest build is
  installed on both.
- **Windows TPM wrapper.** `cargo run -p oyna-device --example
  keystore_probe` printed `TPM/CNG + AES-GCM`, sealed a 318-byte blob and
  unsealed it. Reopening a fresh identity directory twice kept the same device
  id. Existing DPAPI blobs still unseal through the fallback path.
- **One-off controls.** A real one-off session from the Honor to the macOS host
  logged `one-off viewer gets control after 10 seconds`; a tap after the wait
  produced `MOCK MOUSE x=640 y=367 buttons=1 action=1` in the host. The Windows
  prompt and Android notification also offer Remember, which stores the visitor
  after the unlock.
- **Real-UI headless approval.** The Mac host ran without `--accept-one-off`,
  the iPhone was connected as a trusted viewer, and the Honor requested one-off
  access. The iPhone app answered the `TYPE_APPROVAL_REQUEST` through its normal
  approval path; the host logged `approval from the trusted viewer`,
  `a trusted device approved one-off access`, and the Honor showed
  `H.264 1280x720@60 TCP media`.
- **Desktop GUI click-through.** The Tauri app was rebuilt (the first release
  binary was stale and reported `Command pair_oyna_device not found`). In
  the rebuilt app, Command Palette -> Add Remote Device -> Pair this device
  showed the compare modal (`573 726`), matched, and connected after the Windows
  Hello PIN. The session panel showed `1280×720 · H264 · 4ms`, and the Mac host
  listed the Windows device as trusted. A second request with the one-off box
  checked was approved on the iPhone and showed `1280×720 · H264 · 3ms`; this
  exposed a 30-second desktop handshake timeout that expired while the iPhone
  approval was pending. The desktop now waits 150 seconds for a one-off ack, and
  Android's one-off socket timeout was raised to match.
- **Room admin PIN.** The Android host stores a salted SHA-256 PIN and requires
  it before clearing room pairings. The PIN-set dialog was exercised on the
  emulator (`roomPinSalt`/`roomPinHash` appeared in `oyna_host` preferences).
  The clear flow was then driven by hand: a wrong PIN showed "Wrong room admin
  PIN." and left the room store untouched; the right PIN showed
  "Cleared 0 room pairing(s)." and created `files/room/identity.sealed` and
  `files/room/trust.sealed`.
- **Repeated introduce prompt fixed.** Every new iOS session used to call the
  trust-record sync, which asks for the device passcode/biometrics. A cancelled
  prompt or an early disconnect then restarted the session, prompting again, so
  the person saw an endless "Introduce your devices" loop. The app now asks at
  most once per app run per host, skips the prompt entirely when there is
  nothing to introduce, and runs the sync off the media read path.

## Stabilization pass (after M10)

- **iOS Simulator pairing.** Pairing hung for two minutes in the Simulator:
  `finishPairing` calls `TrustStore::add_paired`, which asks the platform key
  store to authenticate, and the Simulator's LocalAuthentication prompt cannot
  be answered by a UI test. `KeychainKeyStore.authenticate` now returns
  immediately for `targetEnvironment(simulator)`; device builds still require
  the passcode/biometric unlock.
- **iOS UI suite.** The paired UI test now drives the shipping device-pairing
  path against a `--device-dir --pair-device --accept-pairing` fixture on port
  15908, passes `--pair-device` so an earlier test's saved hosts cannot fold the
  form away, and relaunches with `--diagnostics` (the old test expected
  `decodedFrames` without the flag). The harness uninstalls the app first and
  no longer copies a long-code document into Documents. All 9 UI tests pass,
  including `testPairedAudioClipboardDisplaysAndLandscape`.
- **Trust list and revoke (macOS host).** After pairing the Simulator app,
  `oyna-host --list-devices --device-dir /tmp/verify-trust` printed
  `abdullahs-mac-mini.local  macOs  paired  Permissions(view/control/clipboard/files)`.
  `--revoke-device` emptied the list. A running host keeps its in-memory store,
  so after a reload the revoked client was refused with
  `invalid peer certificate: ApplicationVerificationFailure`.
- **Desktop trust list and revoke.** The sharing panel listed two trusted
  devices and Revoke asked for Windows Hello. The first attempt froze the whole
  window: `revoke_device` was a synchronous Tauri command, and joining the WinRT
  consent prompt on the main thread deadlocks. The command is now async and runs
  the blocking part in `spawn_blocking`; the second attempt stayed responsive,
  the Hello prompt completed, and the list dropped from 2 to 1.
- **Connection errors.** Connecting the desktop to a stopped host showed
  "Nothing is listening on 192.168.1.3. Open Oyna on that computer and
  start hosting, then try again." with Try again/Close. A deliberately altered
  long code was refused by the host (`handshake failure`) and the desktop showed
  "The pairing code was not accepted. Check the code shown on 192.168.1.3 (Host
  tab) and try again. Codes change when the host restarts."
- **iOS long-code import.** `--pairing-document` / `--pairing-file` used to
  write a pin that nothing read. They now keep the code text in Keychain, load
  it into the connection so the first attempt runs the `OPA2` upgrade, and
  delete it after a stream succeeds. The macOS `--pairing-key-file` fixture only
  speaks `OPA1`, so the README now points iOS at `--device-dir` and documents
  `PAIR_DEVICE=1` in `run-device.sh`.
- **One-off and Remember text.** The desktop and Android one-off hints no longer
  promise view-only/unremembered sessions; both now describe the host person's
  choice, the 10-second control delay and the one-hour cap. The Windows consent
  dialog says control starts after 10 seconds, the Android notification says the
  same, and a headless Windows host now honours the control bit in the signed
  approval instead of always serving view-only (matching the macOS host).

## Not checked on hardware

- A two-Mac host/viewer pass; only one physical Mac is available, so the Mac
  host was exercised from Windows, iPhone/iPad and the Honor.

## Notes

- macOS headless runs fall back from Keychain to a mode-0600 wrapping key. GUI
  app runs use the Keychain when it is available.
- The macOS host's `OYI2` preamble carries the exporter secret/nonce, the
  control permission and the viewer's identity key to the loopback backend, so
  OYN2 stays per-session encrypted and record sync has a peer key.
- Android now translates core TLS alerts into `IOException`, so a revoked
  device reconnects instead of crashing the app.
- The physical Android-host runs used a debuggable build with
  `--ez skipUnlock true` after the phone was unlocked by hand; the flag is
  ignored in non-debuggable builds. Its purpose is to keep a long automated run
  from depending on the phone's screen-lock timer.
- `crates/device/examples/approve_remote.rs` is the rig's trusted approver. It
  pairs once, then signs one `TYPE_APPROVAL` request for a headless host.
