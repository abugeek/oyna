# 30 — Universal clipboard on the LAN

Status: approved on 2027-01-01 with the recommended decisions in §7. Steps 1 and 2 merged. Steps 3 and 4 in progress. Device tests pending.

Copy a line on the PC. Press ⌘V in a Mac editor without opening Oyna or
sharing a screen. This needs the owner's decision 1.

- Goal and measures in [vision](../../vision.md#continuity-between-my-devices)
  and [roadmap](../../roadmap.md#quality-targets).
- Rules in [the feature matrix](../27-device-tiers-once-saved-my-devices/FEATURE_MATRIX.md)
  §§2–5. Layout in [native experience](../../design/native-experience.md) §4.

## 1. What the person does

### Which paste?

| Design | Ordinary paste and newer local copies | Managers, history and privacy | Battery and source loss | Matrix §3.3 |
|---|---|---|---|---|
| A. **Paste from …** in Oyna | Extra step. Replace local text only by choice. Cancel if it changes during fetch. | Only metadata leaves before the tap. Managers can see the result afterwards. | Notices on copy, fetch only on demand. Fails if the source leaves before fetch. | Yes. Lazy pull on explicit paste. |
| B. Windows delayed rendering / NSPasteboard data providers | Ordinary paste requests data. Installing the promise already replaces local content. A late notice can displace a newer copy. | A manager or history reader requesting text can trigger the same fetch as paste and keep it. | Reads can wake both ends even without paste. If the source leaves before rendering, the promise may be empty. | Lazy on first read. No guarantee of waiting for paste. |
| C. Deliver short text on copy | Ordinary paste once delivered. Late text can overwrite a newer copy. Guard changes (§3.2). | Every eligible recipient gets bytes. Managers or history may retain them without paste. | More bytes per copy, no network on paste. Delivered text survives source loss. | No. Sends before paste. |

**Recommend C for computer destinations, A for phones and tablets.**
C departs from both “lazy pull everywhere” and the vision's note-only rule.
It gives ordinary paste without waiting on a provider callback or a live
source. B still takes over the clipboard. Exact provider, history and
timeout behaviour on each OS is **to verify**.

1. Copy on a computer, or tap **Share copied text** in Oyna on a supported
   mobile device. Online, unlocked, eligible computers receive it now.
   Paste normally with Ctrl+V or ⌘V. Until delivery, paste uses the old copy.
2. On mobile, open **Devices** in Oyna. Add **Paste from …** under ⋯ on
   the source card. Show source and age only. After a successful write say
   “Copied here. Paste in your app.” No automatic mobile clipboard writes.
3. Turn **Universal clipboard** off per My Device under **Access**.
   Keep the session's **More → Clipboard** separate.

**First version.** One current item per source, for two minutes from copy.
One plain text representation, 1–65,536 UTF-8 bytes. Skip oversized text
whole. No conversion from a file path, URI, picture or HTML.

**Later.** The matrix calls for 20 shared notices, rich text, pictures and
files. Older copies need a separate decision on source storage and clearing.
No disk history, password override, extensions, Linux, Bluetooth announcements,
dedicated VPN support, internet, relay or wake in this task. Use Drop for files.

## 2. What exists today

Paths below start at the repo root. The Android files are under
`android-client/app/src/main/java/oyna/abugeek/mobile/`.

| Piece | What to reuse |
|---|---|
| Policy | `crates/core/src/features.rs:68-85,140-160,229-231,254-265` gives Personal devices the switch by default and checks tier, switch and locks. Universal clipboard passes `true` for reach. We must enforce LAN separately. |
| Discovery | `crates/core/src/advertising.rs:380` names `_oyna-drop._tcp`. `crates/drop/src/finding.rs:85-116` matches rotating IDs or meets a peer. Use the address and advertised port as hints. |
| Identity and listener | `crates/core-ffi/src/drop.rs:571-576,645-678` and `crates/oyna-win-ffi/src/drop.rs:457-462,628-638` share identity and trust with Drop and start its listener. Both omit the advert when Receiving is off (`:396-400` and `:752-756` respectively). |
| Trust | `crates/drop/src/lib.rs:125-148` looks up the key again and excludes revoked and one-time peers on the trusted path. `crates/drop/src/send.rs:261-289` checks the peer and optional expected key, then sends a Drop hello. Reuse the checks before the hello. |
| Session text | `crates/host/src/clipboard_sync.rs:73-97,109-125` reads on enable, polls and remembers text. `crates/host/src/session/extras.rs:96-119,139-152` handles reads and updates. Borrow echo suppression. Session sync sends content eagerly. |
| Limits and pictures | `crates/protocol/src/clipboard.rs:13,33-39` supplies the text cap but its encoder truncates. `crates/host/src/clipboard_pictures.rs:36-66` tracks own writes and checks pictures. Save that path for later. |
| PC | `crates/windows-host/src/clipboard.rs:25-48` reads the sequence and text. `windows-app/Oyna.WinUI/SessionWindow.xaml.cs:2068-2119` prefers text, remembers it and writes a DataPackage. |
| Mac | `crates/host-macos/src/clipboard.rs:17-39` wraps text, change count and pictures. `macos-host/Sources/OynaHostKit/HostClipboard.swift:4-12` reads and writes text. `macos-host/App/Sources/HostApp/ViewerModel.swift:869-905` checks for repeats. |
| Android | `MainActivity.kt:3418-3444` compares foreground text and can coerce other data to text. Read plain text directly here. `ClipboardPictures.kt:40-46,83-94` recognises its own picture URIs and writes through FileProvider. |
| iPhone and iPad | `ios-client/Sources/Input/ClipboardView.swift:21-33` has PasteButton and fetch. `ios-client/Sources/Connection/ClientSession.swift:646-664` writes text and tracks changes. `apple-client-core/Sources/OynaStreamCore/ClipboardPicture.swift:8-17` imports text or image data. None of those values proves a copy is safe to share. |

## 3. Design

### 3.1 One listener, separate connections

Add a TLS server name, `oyna-clipboard-v1`, to the standalone listener's
dispatch in `crates/drop/src/receive.rs:296-315`. Share its connection cap,
timeout and trusted mutual TLS setup (:335-369). Branch before Drop's hello.
Keep `oyna-drop` and the nearby path unchanged. Their reader limits packet
types (`crates/drop/src/wire.rs:45-60`, `crates/protocol/src/drop.rs:58-78`).
Keep the session clipboard rejection test in `crates/drop/src/tests.rs:873`.

Use short connections. Require the intended public key on every dial.
Both sides call `verify_peer` even on resumption. No early data, pairing
verifier, plaintext or fallback. An old listener rejects the new name.
Wait for Ready before sending metadata. Remember lack of support for this
discovery round. Never publish clipboard state in discovery.

Keep the codec in protocol and the exchange in a small module in crates/drop.
Expose notices, availability and paste through core-ffi and oyna-win-ffi.
Native apps own OS access. No UI dependency in Rust, second trust store,
screen slot, file sink or change to session control permissions.

Require Receiving on at both ends in v1. Off stops clipboard traffic too.
Say so beside the switch. Everyone nearby never widens clipboard access.

### 3.2 Copy and paste

1. Watch new copies only. Check privacy first (§4). Record an immutable
   snapshot in source memory, its local change token, a random 128-bit ID
   and a monotonic deadline. Any change, even a concealed copy or clear,
   invalidates the previous item locally. Send nothing for the hidden copy.
2. Connect to each eligible online peer. Wait for Ready before Announce.
   Serialize per peer and coalesce pending changes. Never read old content
   at startup. A computer immediately requests Text with Pull on this same
   connection. This moves bytes at copy time. No automatic replay on unlock
   or reconnect. On late discovery send notices only to mode 0 peers.
3. On desktop save the local change token before Ready. Skip automatic Pull
   if the clipboard changed in the last three seconds or its age is unknown.
   Reject simultaneous offers while busy. Check the token again just before
   writing. Cancel on any change. Never retry a skipped write. This favours
   recent local copies. It cannot order events across machines or close
   every OS write race.
4. Mobile keeps only the source key, ID, kind, size and deadline. Resolve
   names locally. Replace the previous notice per source. Ignore repeats
   without extending life. Keep at most 20 sources, evicting the oldest.
   A newly available mobile peer may get a notice with the remaining life.
   Only **Paste from …** opens a fresh connection for Ready then Pull.
   Cancel if the local clipboard changes while waiting.
5. Track grants by key and ID. Serve only the original snapshot to an
   offered key while token, ID, deadline and permissions still match.
   Match Text to the pending request. Recheck eligibility before OS write.
   Discard transfer buffers after use. Expiry never clears the OS clipboard.

**If the source goes away**, delivered desktop text stays pasteable until
replaced or cleared. Drop mobile notices on confirmed loss. On Gone, expiry,
disconnect, incomplete data or timeout (three seconds including connect),
leave the local clipboard untouched. For an explicit fetch say “Can't get
this copy. Open Oyna on PC and copy again.” No late write or substitute.

**No loops.** Never forward notices. Record each Oyna write before observers
run and suppress its resulting change token across both universal and session
watchers, including host processes. Use an OS origin marker where available
(to verify). A fresh local copy of identical text must still work. If origin
cannot be tracked reliably, pause universal capture and paste during sessions
and baseline the counter again afterwards. Test with OS clipboard sync on too.

### 3.3 Messages

Proposed OYN1 types after `ClipboardPicture` (55 in
`crates/protocol/src/header.rs:127`). Server sends Ready. Allow only these sequences,
then close. Flags and reserved fields zero. Integers big endian.

- Copy to computer (mode 1) — Announce, then if accepted, reverse Pull
  and a Text or Gone reply.
- Mobile notice (mode 0) — Announce only. Later mobile fetch (either
  mode) — Pull followed by Text or Gone.
- The receiver chooses its own mode locally. Reject unknown modes.

Sizes exclude the 16-byte header (`crates/protocol/src/header.rs:20`).

| Type | Name | Payload | Bytes |
|---|---|---|---|
| 56 | Ready | Checked caller. Mode (u8, 0 = notice or fetch, 1 = immediate delivery allowed) | 1 |
| 57 | Announce | ID (16), kind (u8, 1 = text), byte count (u32), seconds left (u8, 1–120) | 22 |
| 58 | Pull | ID | 16 |
| 59 | Text | ID, then exactly the announced UTF-8 bytes | 17–65,552 |
| 60 | Gone | Requested ID, no reason | 16 |

Read the header into fixed storage. Check magic, fields, direction, state,
type and exact length before reserving space. Use checked arithmetic.
Read fixed fields on the stack. Reject zero IDs, unknown kinds, invalid
lifetimes and counts outside 1–65,536. For Text check the ID and length
against the outstanding pull before allocating or copying any text. Reject
invalid UTF-8, embedded NUL, truncation and extra bytes in a frame.
Close on violations. No unsolicited Text. Limit to one pull per peer,
four total and five notices per peer per second. Bound all waits.

## 4. Rules that don't bend

- Require `reach_of(peer_addr.ip()) == Reach::Lan` on both ends of each
  socket (`crates/drop/src/receive.rs:551-557`). Public addresses and
  100.64.0.0/10 fail. A VPN using private ranges can count as LAN.
  Accept that limit in v1. Mutual TLS and device checks still apply.
- At handshake, announce, pull, serve and local write, re-read standing and
  require `features::access(kind, Feature::UniversalClipboard, &ctx, &switches)`
  to return `Access::Auto`. Personal only. Refuse Saved, Once, strangers,
  revoked keys and unreadable trust. Never use session permission as consent.
- Each end enforces its own live lock state. Only an unlocked, active sender
  starts work. Only an unlocked target sends Ready. Do not copy Drop's fixed
  lock values (`crates/drop/src/receive.rs:722-732`). Unknown means locked.
  A locked target gets nothing. Only mobile notices may wait at the source
  within their original lifetime. On lock or mobile backgrounding cancel
  work, hide notices and discard snapshots. Unlock never triggers a write.
- On removal, demotion or switch-off cancel in-flight work, purge that key's
  notices and grants and stop retries. Require a fresh copy after re-enabling.
  Recheck before releasing bytes and before OS write. Already delivered text
  cannot be recalled.
- **Never announce concealed or transient items.** Check markers before
  reading text, retaining it or issuing an ID. Check the change token again
  after reading. Skip mixed items with any exclusion, ambiguous reads and
  denied access. If a platform cannot inspect required markers, disable
  sending there, even on a tap. No content, fingerprints or IDs in logs.
  Unmarked passwords can look like ordinary text. Explain this limitation.

## 5. What each platform can do

Proposed paths. Marker visibility, lock events and change tracking are
**to verify** on real devices before enabling each path.

| Platform | Copy here | Paste here |
|---|---|---|
| Windows | Watch sequence changes. Skip `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory = 0` or `CanUploadToCloudClipboard = 0`. | Ctrl+V after delivery. |
| Mac | Poll `NSPasteboard.changeCount`. Skip `org.nspasteboard.ConcealedType` and `org.nspasteboard.TransientType`. | ⌘V after delivery. |
| Android 10+ | No background clipboard reads. Require Oyna in front and focused. Check `ClipDescription.EXTRA_IS_SENSITIVE` on 13+. Earlier marker support to verify. | Fetch and write in foreground only. |
| iPhone and iPad | No background clipboard reads. Whether PasteButton exposes `localOnly` is to verify. Receive only until exclusion is proven. | Fetch and write with Oyna open. |

“Open Oyna on your phone to share copied text. It can't read copies in the
background.” Where checks are missing, say “This device can receive text only.
Oyna can't tell which copies are private here.”

## 6. Steps and proof

1. **PC and Mac.** Copy both ways without a session, then use ordinary
   paste in a browser and editor. Disconnect the source after delivery and
   paste again. Cut Wi-Fi mid-transfer. Confirm no partial or late write.
   Check every exclusion marker and a password manager. Trace types and
   counts only. Hidden copies produce zero notices. Try history and a
   clipboard manager on and off. Record retention and extra traffic.
2. **Protect local copies.** On the same pair, copy simultaneously, again
   during transfer and twice with identical text. Test lock, clear, expiry,
   revoke, downgrade, Off and reconnect. Confirm no replay or echoes.
   Test all tiers, wrong key, resumption and old peers over real connections.
   Unit-test private, public, mapped and 100.64.0.0/10 addresses against
   `reach_of`. Fuzz lengths, IDs, modes, ordering, unsolicited Text and UTF-8.
3. **HONOR X8 and PC.** Verify zero Text to Android before **Paste from …**.
   Test loss before fetch, sensitive text, denial, focus loss and leaving
   Oyna. No background reads with Drop running. Where safe, share back and
   press Ctrl+V. Add the Mac and check three-way loops with session sync.
4. **iPhone and iPad.** Fetch from Mac on both. Test local-only copies,
   denied Paste and expiry. Enable sending only after proof. Repeat across
   supported pairs with sessions and OS clipboard sync on and off.
5. **Release check.** Run applicable AGENTS.md checks including bindings.
   Test keyboard, screen readers, large text and all app languages. Record
   50 trials of 1 KiB on 5 GHz per pair. Aim for p95 ≤ 300 ms from copy to
   desktop write or mobile tap to write. Count stale immediate pastes and
   skipped writes separately. Measure idle phone battery (≤ 1% per hour)
   and cost during rapid copies. Report gaps and a week of daily use.

## 7. Owner's decisions

| # | Question | Recommendation |
|---|---|---|
| 1 | Depart from matrix §3.3 and the vision's note-only rule? | Yes for short text to online, unlocked, eligible computers. Send on copy for ordinary paste. Keep mobile fetch explicit via the new card action. |
| 2 | How much local overwrite risk? | Skip recent or changing clipboards (§3.2). Explain that delivery replaces local content and history may keep it. |
| 3 | Start smaller than the matrix? | One current text item per source, two minutes, 64 KiB. Defer history and other formats. |
| 4 | Default and Receiving off? | Keep the My Devices default on. Explain automatic delivery and unmarked secrets. Off pauses both directions. |
| 5 | Missing privacy or origin checks? | Disable sending where exclusions cannot be checked. Pause universal clipboard during sessions if writes cannot be identified. |
| 6 | Accept Drop's LAN definition? | Yes, including its private-range VPN limitation. |
