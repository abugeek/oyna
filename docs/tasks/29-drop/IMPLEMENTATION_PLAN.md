# 29 — Drop

Status: approved by the owner on 2026-12-23. Step 1 is done; its results are in
[tools/drop-spike](../../../tools/drop-spike/README.md). Step 2 is built and
tested: the core is `crates/drop`, the phones reach it through
`crates/core-ffi/src/drop.rs`. Step 3 is built on iPhone, Mac and Android and
passes its checks. On 2026-12-23 the owner sent photos both ways between the
iPhone and the Mac. They expected the devices to find each other by closeness,
which is step 5, and missed dragging a photo onto a device on the Mac, which now
works for one photo.

At the owner's request step 5 was built before step 4, on iPhone, Mac and
Android. Its limits (`crates/drop/src/near.rs`) are a first tuning on six
recordings from the touch test, where the nearest device was inferred afterwards;
the 20 tries in section 6 are still to do and decide whether it is good enough. It works when no device was chosen: a photo shared to Oyna from another
app, or dropped beside the cards on the Mac. A device the person picked is never
replaced by a nearer one. So step 4's share entries exist for one photo. On
iPhone that needs no extension: Oyna declares that it opens photos, and iOS
opens the app with it.

Also built on 2026-12-23, at the owner's request: **Show my screen here** on a
device's card (3.10), on Mac, Android, iPhone and iPad. Until then a screen could
only be shown by going to the other device and opening this one from there, and
an iPhone's not at all. Others can only watch an iPhone or iPad.

Built on 2026-12-24: **Windows, step 6**, with Show my screen here. The moment is
drawn with Direct3D in a small window that stays on top, the sounds play through
XAudio2, and sending starts from a card (menu, swipe, or files dropped on it).
GitHub's Windows machine opens two copies of the app, sends files from one to the
other and shows a screen (`windows-app/scripts/try-app.ps1`). Still to do on a
real PC: how it looks and sounds, and Bluetooth closeness. Windows only listens
for nearby phones; it does not announce itself.

Two things are built differently than planned below:

- The movement, the sounds and the shader are Rust code in `crates/drop`
  (`scene.rs`, `sound.rs`, `moment.shader`), not a table of numbers that each app
  reads (3.8). Every app draws what the same code says, so they can't drift apart.
- The Mac app receives on a port of its own, like the phones, not on the host's
  (3.1). So it takes files while screen sharing is off. The host's way in stays
  for Windows. The port is 5905 on every device, or any free one when that is
  taken: a weak Wi-Fi loses the news of a new port, and then nobody gets in.

Send photos and files between any two devices, on every platform Oyna supports,
with one shared moment: the gap between the two devices becomes the window, and
the photo goes through it.

- Feel: [drop-prototype.html](../../design/drop-prototype.html), chosen by the
  owner on 2026-12-23.
- Who may send what: [FEATURE_MATRIX.md](../27-device-tiers-once-saved-my-devices/FEATURE_MATRIX.md)
  (My Devices: lands directly. Saved: asks. Everyone nearby: asks, 10 minutes).
- Layout rules: [native-experience.md](../../design/native-experience.md) §4.

## 1. What the person does

1. Pick a photo: share it to Oyna, or choose **Send files** on a device card.
   The Drop screen opens with the photo at the bottom.
2. The closest device that can receive is already picked and named. The others
   are one tap away.
3. Hold the devices close. Each screen draws half of the O.
4. Push the photo up through the ring. Flick to send, or pull it back.
5. It lands on the other screen, sharpens as the data arrives, and says where it
   was saved.

A plain tap on a device's name also sends. The gesture is never the only way:
this is what VoiceOver, TalkBack, keyboards and a computer across the room use.

**Rules that don't bend**

- Being close only *suggests* a device. Only the flick or a tap sends.
  The touch test failed 10 of 10 prompted phone-to-phone touches
  (`tools/touch-spike/README.md`).
- The picture never claims more than is true: it is sharp only when the data is
  there, and says "Saved" only after the file is on disk.
- Until a Saved friend accepts, their screen shows only a blur.
- Reduce Motion replaces the show with 150 ms fades. Same steps, same words.

## 2. What exists today

| Piece | State |
|---|---|
| File messages (types 20–25), size limits, name checks, risky-file warning | Works, in `crates/protocol/src/files`. Has both a sender and a receiver, and the receiver has no platform code in it |
| Saving on Mac and Windows | Works, into `Downloads/Oyna` |
| Sending from phones | Works, but only inside an open screen session |
| Receiving on phones | Missing. iPhone never listens. Android listens only while sharing its screen |
| Tier rules for Drop | Written and tested in `crates/core/src/features.rs`, but **nothing calls them yet** |
| Knowing which of my devices is nearby | One way only: hosts tell viewers their key (`ADV_KEY`). Phones never tell theirs, and the phone apps don't store the ones they get |
| Share sheet entry, Bluetooth closeness | Missing |

So the main work is: a connection for Drop that isn't a screen session, phones
that can receive, and the shared moment on top.

## 3. Design

### 3.1 One Rust implementation

New crate `crates/drop`: listener, sender, receiver, and the state of one Drop.
It depends on `core` and `protocol`, never on `host`, `viewer` or an FFI crate.

- Mac and Windows: `crates/host` hands it Drop connections from the port it
  already listens on.
- iPhone, iPad and Android: exposed through `core-ffi`, because that library
  already owns the phone's identity and trust list. Loading them a second time
  in `viewer-ffi` would give two copies that disagree.
- Swift, Kotlin and C# get events ("near", "asking", "progress", "saved") and
  never parse a packet.

### 3.2 A connection of its own

Oyna already tells connections apart by their TLS server name
(`oyna-device`, `oyna-pairing`, `oyna-once`). Drop adds two:

| Name | Who may connect | When |
|---|---|---|
| `oyna-drop` | Keys in the trust list only | Whenever receiving is on |
| `oyna-drop-nearby` | Any key, then the person is asked | Only while the 10-minute window is open; refused otherwise |

Both are mutual TLS 1.3. There is no plaintext path and no fallback to one.
After every handshake, including a resumed one, the peer is checked again
(`verify_peer`). A Drop connection can never open a screen, input or clipboard:
its reader accepts only the messages in 3.3 and the file messages, and closes on
anything else. It does not use a viewer slot, so sending a photo works while
someone is watching the screen.

### 3.3 New messages

Types 45–50, all with fixed or capped sizes checked before any allocation.

| Type | Name | Content | Cap |
|---|---|---|---|
| 45 | `dropHello` | version, what this device can show, its `ADV_KEY` (trusted peers only), its name (nearby peers only) | 128 bytes |
| 46 | `dropNear` | here / gone, item count, kind, 16×16 colour grid | 800 bytes |
| 47 | `dropMotion` | how far through the photo is, sideways offset, speed | 8 bytes, at most 120 a second |
| 48 | `dropPreview` | one JPEG, about 640 px | 64 KiB |
| 49 | `dropShow` | the port this device's screen is served on (3.10) | 2 bytes |
| 50 | `dropShowReply` | the person's answer | 1 byte |

- The colour grid is raw pixels, so a stranger's data never reaches an image
  decoder before someone accepts. Nearby strangers send no grid at all: the
  screen shows a name, an emblem and a count.
- `dropPreview` is sent early only between My Devices. To everyone else it goes
  after Accept. A preview that arrives too early closes the connection.
- `dropMotion` is only for drawing. It never starts, accepts or finishes a
  transfer. If it is late or lost, the receiver finishes the move with the
  Glide spring.
- Then the existing `fileOffer` … `fileDone` run unchanged.

### 3.4 Permission

Every offer calls `features::access(Feature::Drop, …)` on the **receiving**
device, before the first byte is accepted:

- `Auto`: accept. `Ask`: show the sheet, 60 seconds, no answer means no.
  `Never`: refuse, and tell the sender in plain words.
- A device paired "Just This Once" is treated as a stranger. The trust check
  accepts it while its visit lasts, so `oyna-drop` must refuse it explicitly.
- `view_only` and the one-off control delay are not touched: Drop grants nothing
  in a session, and a session grants nothing in Drop.
- A locked phone keeps the offer and shows it after unlock. For My Devices the
  file may finish saving first.
- Risky files keep their warning. Nothing received is ever opened by Oyna.
- One transfer at a time per sender, two in total, and five declines from one
  nearby key block it until the window closes.

### 3.5 Finding each other

- A separate Bonjour service, `_oyna-drop._tcp`. If phones used `_oyna._tcp`,
  older apps would list an iPhone as a device whose screen can be opened. It also
  tells the sender which devices are new enough for Drop.
- It carries the rotating id, the version, and `open=1` during the 10-minute
  window. The device's name is published only during that window.
- `dropHello` exchanges advertising keys **both ways** between trusted devices.
  For devices paired before this change, the sender connects once with
  `oyna-drop`; the handshake itself proves who it is, and the key is stored.
- The existing broadcast probe is the fallback on networks that block Bonjour.

### 3.6 Closeness

Bluetooth only orders the list. Turning it off leaves everything working.

- Listens only while a photo is looking for its device. Broadcasts while this
  device takes files, once Bluetooth is allowed. The system's question comes at
  the first Drop, and only to someone with more than one other device.
- Broadcasts a fixed Oyna prefix and a short id that changes every 15 minutes,
  made from the advertising key. No name.
- Picks a device only when it is clearly stronger than the next one, for a
  second. Otherwise nothing is preselected. With only one device ready, it is
  that one, without Bluetooth.
- Two devices a few centimetres apart can look the same, and direction can't be
  measured. So the photo always leaves by the top and arrives from the bottom.
- Windows can't broadcast in the same format, so it needs its own. If that
  proves unreliable, Windows devices stay in the list without being preselected.

### 3.7 Where files go

| Platform | Photos and videos | Everything else |
|---|---|---|
| iPhone, iPad | Photos, with add-only permission asked at the first one | The Oyna folder in Files |
| Android | Gallery (`Pictures/Oyna`) | `Downloads/Oyna` |
| Mac, Windows | `Downloads/Oyna`, as today | `Downloads/Oyna`, as today |

Phones receive into the app's private folder with the existing `UnixFileSink`,
then the app moves the finished file. Android
blocks the hard link the sink used for the final name; step 1 confirmed this and
added an exclusive rename as the fallback.

### 3.8 The moment

- One table of numbers for all platforms, `assets/brand/oyna/tokens/drop-motion.json`:
  ring size, pull distance, pinch, send point, the three springs, sound and touch
  timings. Taken from the prototype. `tools/design/check_tokens.py` reads only the
  UI tokens today and is extended to check this file too.
- Drawn natively: a Metal shader on Apple devices, `RuntimeShader` on Android 13
  and later, and Direct3D on Windows. Older Android gets the ring and the
  springs without the light on the tiles.
- Real haptics: Core Haptics on iPhone, `VibrationEffect` on Android. Computers
  use sound only. Sound follows the silent switch.
- The first ring appears on both screens together. If the other screen can't
  draw (locked, or no preview), the sender's half still completes by itself.

### 3.9 Where it lives in the apps

No new top-level place, as agreed in §4.

- **Devices**: Send files on a card opens the Drop screen instead of a session.
- **This device**: one new row, **Receiving**: My Devices and Saved / Everyone
  nearby for 10 minutes / Off. *This is an addition to the approved layout.*
- **Share sheet**: "Oyna" on every platform.
- All new text in English, Uzbek, Russian and Spanish, like the apps today.

### 3.10 Show my screen here

A screen can start from the device that has it, not only from the one that
watches.

1. ⋯ on a card → **Show my screen here**. This device starts sharing if it
   wasn't. Android and iOS ask their own question every time.
2. The other device asks "… wants to show you its screen": Accept or Decline.
   It asks even between My Devices, so a screen never opens by itself.
3. After a yes it opens a normal session to this device. The Drop connection
   carries only the question and the answer.

If the answer is no, or the person cancels, sharing that was started only for
this stops again. My Devices and Saved can be asked, strangers never.

The entry shows only once the two devices recognise each other on the network.
`identify_drop_device` asks an unknown id who it is up to three times, and
starts over whenever the trust list changes. So a device added while both apps
are open appears within seconds, without a restart.

## 4. What each platform can do

| | Windows | Mac | Android | iPhone, iPad |
|---|---|---|---|---|
| Receive with Oyna in the background | Yes | Yes | Yes, with a "Ready to receive" notification. Some brands also need a setting, see below | **No.** Oyna must be open |
| Finish a transfer after leaving the app | Yes | Yes | Yes | Yes, with the system's progress display (worked in step 1) |
| Preselect the closest device | Own format, to be proven | Yes | Yes | Yes, while open |
| Haptics | — | — | Yes | Yes |

- iPhone: Apple keeps the system-wide version for itself. If the target is an
  iPhone with Oyna closed, the sender sees "Open Oyna on your iPhone", not an
  error. Push wake would need a server and is not in this plan.
- Android's "Ready to receive" uses a `connectedDevice` foreground service.
  `dataSync` is limited to 6 hours a day and can't start after a reboot. It is a
  choice made at the first Drop, not silently switched on.
- Some brands freeze background apps on battery anyway. On the owner's Honor,
  Oyna is stopped within seconds unless the person sets it to manual in Honor's
  "App launch" settings. The notification, a wake lock and Android's own battery
  exemption did not help. So "Ready to receive" includes a short guide for such
  phones, and says "Open Oyna to receive" to anyone who skips it. Other brands
  are not tested.
- When the Android app moves to target SDK 37, it must ask for local network
  access. It targets 36 today.

## 5. Steps

Each step ends with something to hold and try. Nothing ships until all five
platforms have it (`native-experience.md` §8).

1. **Proof on real devices.** A bare Rust listener on the iPhone and the Honor.
   - A 100 MB file arrives on both, byte for byte, from the Mac.
   - The final file name works on Android (3.7).
   - The Honor still receives after an hour with its screen off.
   - An iPhone transfer finishes after leaving the app.
   - Stop and rethink if a phone can't receive reliably in the foreground.
2. **Core.** `crates/drop`, the two server names, the four messages, the policy
   call, key exchange both ways, `_oyna-drop._tcp`. No screens.
3. **The first real Drop.** One photo between iPhone, Honor and Mac, My Devices
   only, with the full moment, sound and haptics. **The owner tries it here and
   decides whether the feel is right** before it spreads.
4. **Everyday use.** Any file and many files, Saved with Accept, share sheets,
   Android in the background, locked devices, cancel, lost Wi-Fi, no space.
5. **Closeness.** Preselect the nearest device.
6. **Windows and iPad.** The same moment, built and tried on a real PC.
7. **Everyone nearby.** The 10-minute window, its sheet and its limits.
8. **Finish.** Measurements, accessibility, languages, a security review of the
   new entry point, the "New in Oyna" card, and a week of daily use.

Windows normally comes first in a phase. This plan starts with iPhone, Honor and
Mac because phone receiving is the biggest unknown and those devices are here.

The iPhone share extension is a separate process that can't use the app's
identity as it is stored now. Step 4 first lets it hand the files to the app
through the shared app group, and the person opens Oyna to send.

## 6. How we know it works

| Measure | Target |
|---|---|
| A nearby device appears | ≤ 2 s (roadmap) |
| Finger moves → the photo moves on the other screen, 5 GHz, p95 | ≤ 50 ms |
| Animation | No missed frames at the screen's own rate, on the iPhone and the Honor |
| 5 MB photo between My Devices, flick → "Saved", 5 GHz | ≤ 1.5 s |
| Large files | ≥ 80% of what a plain TCP copy reaches on the same Wi-Fi |
| Closest device preselected correctly, 20 tries with three devices | ≥ 18, and never a send without a flick or tap |
| Android ready to receive all day | ≤ 1% battery an hour (roadmap) |

Except where marked "roadmap", these are proposals.

**Automatic tests**

- Every row of the tier table, on the receiving side, through a real connection.
- A stranger is refused on `oyna-drop`, and on `oyna-drop-nearby` when the window
  is closed. A device removed between two connections is refused on the second.
- A Drop connection that sends a hello, input or clipboard message is closed.
- Early preview, oversized counts, bad lengths and too many `dropMotion`
  messages are refused without a large allocation. The decoders are fuzzed.
- Cancel and a lost connection at every stage leave no partial file.
- An old Oyna refuses Drop cleanly, and is never offered as a target.

**By hand on the rig:** all sender and receiver pairs among iPhone, iPad, Honor,
Mac and PC; Reduce Motion; VoiceOver and TalkBack; silent mode; one-handed use.

Run all checks in `AGENTS.md` that apply, plus the transport benchmarks, because
a file transfer can run beside a live screen.

## 7. Not in this plan

- Sending over the internet, or keeping files for a device that is off.
- AirDrop or Quick Share compatibility. Neither offers what this needs.
- Folders (send a zip), and starting a transfer by knocking devices together.
- Universal clipboard: the next task, and it can reuse 3.5.

## 8. Owner's decisions

Approving the plan accepts the suggestions below unless you change one.

| # | Question | Suggestion |
|---|---|---|
| 1 | The roadmap finishes the quality work and Phase 4 before Drop. Start now? | Yes for steps 1–3. Shipping still waits for Phase 4, because Drop depends on its tiers |
| 2 | Add the **Receiving** row to This device? | Yes. People need one place to turn it off |
| 3 | Android's permanent "Ready to receive" notification | Ask at the first Drop. Off means it receives only while Oyna is open |
| 4 | Show the real preview before the flick, between My Devices only? | Yes. It is what makes the photo appear to come out of the other phone |
