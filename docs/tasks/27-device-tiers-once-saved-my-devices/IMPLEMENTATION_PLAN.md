# 27 — Device tiers: Just This Once / Saved / My Devices

Status: planned (decisions locked 2026-11-16, no real users yet, so no backward
compatibility is kept).

## 1. Problem

Today the compare-codes screen offers two answers: **Trust It** and **Just This
Once**. "Trust It" always stores the peer as `DeviceKind::Personal`, which
means:

- every permission (`ALL_PERSONAL`: view, control, clipboard, files);
- the device joins the person's group, so signed introductions spread it to
  **every** other own device;
- it may sign introductions, revocations and headless approvals.

The app nudges people towards trusting, so a friend's laptop, a work PC or a
classroom machine end up in the personal group. That is fine for screen
sharing, but planned personal features (synced clipboard across own devices,
shared mouse/keyboard, handoff, etc.) would then leak to devices that are not
the person's. The remembered one-off visitor (`DeviceRuntime::remember_one_off`)
already stores as `Personal` (with view+control only), so a remembered stranger
can today sign introductions and approvals — a real hole.

## 2. Decisions

| Topic | Decision |
| :--- | :--- |
| Model | Three tiers: **Just This Once**, **Saved**, **My Devices**. Room mode and classroom casting are **removed** (section 3.5). |
| Saved consent | Per Saved device: "Ask me each time" (default) or "Connect without asking". My Devices never ask. A "<name> is viewing" banner always shows on the host. |
| Households | No family tier; family devices are Saved with switches. |
| Lost / stolen | Removing the device from My Devices everywhere is enough; no remote wipe. |
| UI name | "My Devices" list, "This is my own device" checkbox. Never "trusted". |
| Group sync | Unchanged: signed introduction spreads a new My Device, others show "X was added by Y" + Undo. |
| Guardrails | OS unlock on **both** sides to join My Devices; soft cap warning at 8; review prompt for My Devices unseen for 90 days. |
| Mismatch | Lower choice wins: `Once < Saved < Mine`. My Devices needs both people to tick it. |
| Saved default perms | View + control. Clipboard and files are per-device toggles, off by default. Never any personal feature. |
| Tier changes | Saved → My Device from the device page (unlock both sides, no new code). Removing a My Device revokes it everywhere (no demote to Saved). |
| Visitor "Remember" | Stores as **Saved**. |
| Headless approvals | Only My Devices may sign an `Approval`. |
| Migration | Bump trust-store format; old files are set aside, people re-pair. |

### Tier summary

| | Just This Once | Saved | My Devices |
| :--- | :--- | :--- | :--- |
| Stored | No (memory, ≤1 h) | Yes, this pair only | Yes, whole group |
| Unlock to add | No | Local unlock | Unlock on both devices |
| Default perms | Visitor rules | View + control | View, control, clipboard, files |
| Clipboard / files | No | Opt-in per device | Yes |
| Introduced to other devices | Never | Never | Yes (+ Undo notice) |
| Signs records / approvals | No | No | Yes |
| Personal features (sync clipboard, shared pointer, handoff…) | No | No | Yes |
| Wake details / advertising key | No | Yes | Yes |

## 3. Core (`crates/core`)

### 3.1 `DeviceKind`

`crates/core/src/trust/mod.rs`

```rust
pub enum DeviceKind {
    /// "My Devices": the person's own group. (Name kept to avoid churn.)
    Personal,
    /// Remembered one to one; never in the group.
    Saved,
}
```

- Add `Permissions::SAVED_DEFAULT = VIEW | CONTROL`.
- Add a per-device `ask_each_time: bool` (Saved default `true`, ignored for
  Personal). The host engine raises the normal Allow prompt for a Saved device
  with it set, skipping only the code comparison.
- Add `TrustedDevice::last_seen: u64` (unix seconds, 0 = never) for the review
  prompt.
- Add `TrustedDevice::is_mine(&self) -> bool { self.kind == Personal }` and use
  it everywhere personal-only behaviour is decided. **Personal features are
  gated on kind, not on permission bits**, so a Saved device cannot be widened
  into them by flipping a toggle.
- Update the module doc's "Rules" list with the Saved rules.

### 3.2 Pairing choice on the wire

`crates/core/src/pairing/message.rs`, `session.rs`

- Replace `Confirm { signature, once: bool }` with
  `Confirm { signature, tier: PairingTier }` where
  `enum PairingTier { Once = 1, Saved = 2, Mine = 3 }`. Always one trailing byte,
  covered by the signature as today. Unknown byte → `Malformed("confirm tier")`.
- Bump the pairing protocol version (v2 → v3). Peers on v2 are refused with a
  clear "update Oyna" error; no fallback (no users).
- `PairingSession`: replace `local_once`/`peer_once` with `local_tier` /
  `peer_tier`; result tier = `min(local, peer)`. Expose
  `PairingSession::tier()` (replaces `is_once()`).
- `accept()` / `accept_once()` collapse into `accept(tier: PairingTier)`.

### 3.3 Trust store

`crates/core/src/trust/store.rs`

- `FORMAT_VERSION = 2`; serialise `kind` with the new `Saved` value and
  `last_seen`.
- Old-version file: rename to `trust.sealed.v1.bak`, log
  `tracing::warn!`, start empty. (Keeps the "never silently destroy" rule; the
  backup is just not read.) A *corrupt* v2 file keeps returning
  `TrustError::Unusable` as today.
- `add_paired(peer, platform, kind, now)`: Saved gets `SAVED_DEFAULT`,
  Personal gets `ALL_PERSONAL`.
- `records_for` / `records_for_without_prompt`: never include Saved devices,
  neither as subject nor as recipient.
- `apply_record`: signer must be `Personal` (Saved signer → `NotTrusted`).
  An introduction whose subject is locally Saved **upgrades** it to Personal
  (the person's own device vouched for it) and emits `Introduced`.
- Revocation from a My Device removes the subject regardless of local kind
  (a revocation is a "this key is lost/not mine" signal) and stays sticky.
- `approve` / `apply_approval`: approver must be `Personal`.
- New `promote_to_mine(&mut self, key, now) -> Result<DeviceEvent, TrustError>`
  (Saved → Personal, permissions → `ALL_PERSONAL`, then normal introduction
  flow). Refuses unknown keys.
- New `touch(key, now)` to update `last_seen` (batched write: at most once per
  hour per device to avoid sealing the file on every connect).
- New queries: `my_devices()`, `saved_devices()`, `stale_my_devices(now, max_age)`.
- Constants: `MY_DEVICES_SOFT_CAP: usize = 8`,
  `MY_DEVICES_REVIEW_AFTER: Duration = 90 days`.

### 3.5 Remove Room mode (decided 2026-11-16)

Classroom casting is no longer a goal. Delete, in this task:

- Core: `DeviceKind::Room`, `Permissions::CAST`, `TOUCH_BACK`, `ROOM`,
  `StoreMode` room mode, `room_devices`, `forget_room_device`,
  `clear_room_devices`, `TrustError::RoomDevice` / `RoomStore`, the room admin
  PIN storage, and their tests. Permission bits shrink to 4 (`& !15`).
- FFI: room functions and enum values in `core-ffi`, `host-ffi`,
  `oyna-win-ffi`; regenerate bindings.
- Host: `is_room` in `crates/host/src/engine.rs` and `admission.rs`.
- Android: `RoomPanelActivity.kt`, room identity/store in `DeviceCore.kt`,
  the "Set room admin PIN" buttons in `HostActivity.kt`, room bits in
  `ScreenHostService.kt`, `SettingsSheet.kt`, `ThisDevicePage.kt`.
- Windows: `RoomSettings.cs` and room/"Cast to" paths in `MainWindow`,
  `DeviceCard`, `SessionOptions`, `TrayIcon`.
- macOS: room bits in `WindowControllers.swift`.
- Docs: classroom sections in `docs/vision.md`, roadmap Phase 2, "Room trust"
  in `docs/design/phase-0-core-and-trust.md`.

Search `-i room` across the repo afterwards; only unrelated hits may remain.

### 3.4 Tests (`crates/core/src/trust/store/tests.rs`, pairing tests)

- Tier resolution table: every (local, peer) pair → `min`.
- Saved device: not in `records_for`, cannot sign records, cannot approve,
  default perms are view+control, `ask_each_time` defaults on.
- Introduction of a locally Saved key upgrades it; revocation removes a Saved key.
- `promote_to_mine` happy path + unknown-key refusal.
- v1 file is set aside and a fresh v2 store is created.
- Confirm encode/decode round trip for each tier; unknown tier byte refused;
  v2 peer refused.

## 4. Device runtime and host (`crates/device`, `crates/host`)

- `runtime.rs`
  - Pairing completion stores with the resolved tier (`Once` → `add_once`,
    `Saved`/`Mine` → `add_paired`). The unlock reason string differs:
    "Save this device" vs "Add to My Devices".
  - `remember_one_off` → `DeviceKind::Saved` (drop the manual
    `set_permissions` call; the kind default does it). Fix the test
    `a_remembered_visitor_can_look_and_control_but_not_share_clipboard_or_files`
    and add "a remembered visitor cannot sign an approval or introduction".
  - `add_upgraded` (legacy long-code `OPA2` upgrade) → `Saved`.
  - `add_local_sibling` (same Mac, login-window helper) stays `Personal`.
  - Call `trust.touch` when a session with a stored device starts.
- Upgrade flow (Saved → My Device), new control messages in the OYN control
  channel (`crates/oyna-transport/src/control.rs` / session dispatch):
  1. Device A: person taps "Make it my device" → local unlock → sends
     `TierUpgradeRequest { nonce }` over an open mutually-authenticated session.
  2. Device B shows "A wants to add this device to My Devices" → person
     unlocks → replies `TierUpgradeAccept { signature over (nonce, both keys) }`.
  3. Both call `promote_to_mine`; introductions then spread as usual.
  4. Decline / timeout (60 s) → nothing changes. Only one pending request per peer.
- `crates/host/src/engine.rs`: `is_owner` stays `kind == Personal`; Saved is
  treated like a non-owner for takeover rules in `admission.rs`.
- Headless approval requests (`TYPE_APPROVAL_REQUEST`) are only sent to
  connected My Devices.

## 5. FFI (`crates/core-ffi`, `crates/host-ffi`)

- `DeviceKind { Personal, Saved }` in UniFFI (Room removed).
- `PairingChoice { Once, Save, Mine }` replaces the accept / accept-once pair.
- `PairingHandle::tier()` replaces `is_once()`.
- New: `promote_to_mine`, `my_devices`, `saved_devices`, `stale_my_devices`,
  `my_devices_soft_cap`.
- Regenerate Kotlin (`android-client/.../uniffi/oyna_core_ffi`) and Swift
  bindings; update `windows-app` P/Invoke `Native` declarations.

## 6. Platform UI (all four, same copy)

Compare-codes sheet (Windows `PairingSheet.xaml`, macOS `DevicesView.swift` /
`PromptPanel.swift`, iOS `DevicesHome.swift`, Android pairing dialog):

```
  Do the codes match?

  [ Just This Once ]          [ Save Device ]  (primary)
  [ ] This is my own device
      Adds it to My Devices: your devices share clipboard,
      files and more, and learn about each other.

  Just This Once lets it in for this visit only. Nothing is saved.
```

- Ticking the checkbox changes the primary button to **Add to My Devices**.
- If the soft cap is reached, show inline: "You already have 8 devices in My
  Devices. Are all of them yours?" (does not block).
- After pairing, if the other person chose less, say so: "Saved. The other
  person did not add it to My Devices."

Devices screen on every platform:

- Two sections: **My Devices** and **Saved**.
- Saved row actions: "Ask me each time" switch, Clipboard toggle, Files toggle, **Make it my device**,
  Remove.
- My Device row actions: Remove ("Removes it from all your devices").
- Review banner when `stale_my_devices` is non-empty: "Not seen in 90 days:
  Old iPad, Work PC. Still yours?" → Keep / Remove.
- Upgrade prompt on the receiving device (section 4 step 2).
- Visitor prompt "Remember" text becomes "Save this device".

Order: Windows (WinUI) first since it is the main dev box, then macOS host,
iOS, Android. Each platform is an independent PR once FFI lands.

## 7. Docs

- `docs/design/phase-0-core-and-trust.md`: new subsection "Saved devices" and
  update "Just this once" / "Remember" paragraphs.
- New ADR in `docs/adr/` recording the three-tier decision and why personal
  features are gated on kind, not permission bits.
- `docs/design/threat-model.md`: note that a Saved device cannot sign records
  or approvals.
- **Rewrite `docs/vision.md` and `docs/roadmap.md`** around "Apple-style
  continuity for every platform": phases tiers + onboarding → Drop + universal
  clipboard → shared pointer → second display → handoff / webcam; game mode
  stays its own track; classroom content removed; Oyna is free (donations),
  peer-to-peer, no data collection; Linux app comes after the other four
  platforms.

## Queue (decided 2026-11-16)

Finish task 26 (quality overhaul, in progress) first, then this task, then
task 28 (onboarding and device names).

## 8. Delivery order

1. **Core** (3.1–3.4) — one PR, all tests green.
2. **Runtime + host + control messages** (section 4) — one PR.
3. **FFI + regenerated bindings** (section 5).
4. **Platform UIs** — four parallel PRs (Windows, macOS, iOS, Android).
5. **Guardrails UI** (soft cap, review banner) — can fold into step 4 per
   platform.
6. **Docs** (section 7).

## 9. Verification

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `dotnet build windows-app/Oyna.WinUI.sln`, `macos-host/build.sh`, Android
  Gradle build, iOS Simulator build.
- Manual matrix (Windows ↔ macOS, Windows ↔ Android):
  - Once/Once, Once/Save, Save/Mine, Mine/Mine → resulting tier on both sides.
  - Saved device: no clipboard until toggled; never appears on a third own
    device; cannot approve a headless visitor.
  - Promote Saved → Mine; third own device shows "added by" notice.
  - Remove a My Device; it disappears from every own device and re-pairing
    is required.
  - Remembered visitor shows under Saved.

## 10. Out of scope (future tasks that build on this)

- Personal features themselves (universal clipboard, shared pointer/keyboard
  across own devices, handoff). They must check `TrustedDevice::is_mine()`.
  What each tier may do, and the build order, is in
  [FEATURE_MATRIX.md](./FEATURE_MATRIX.md).
- Account/cloud-based group sync.
- Expiring Saved devices.
