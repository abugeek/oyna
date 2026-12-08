# ADR 0006: Three Device Tiers (`Just This Once`, `Saved`, `My Devices`) and Personal Feature Gating

## Status

**Accepted.** Decisions locked 2026-11-16 (Task 27: `docs/tasks/27-device-tiers-once-saved-my-devices/IMPLEMENTATION_PLAN.md` and `FEATURE_MATRIX.md`). Implemented in `crates/core` (`trust`, `pairing`, `features`), `crates/device`, `crates/core-ffi`, and platform clients.

## Context

Previously, Oyna's compare-codes confirmation offered two answers: **Trust It** and **Just This Once**. Selecting **Trust It** always stored the peer as `DeviceKind::Personal`, which:

1. Granted `Permissions::ALL_PERSONAL` (view, control, clipboard, files).
2. Added the peer to the person's device group, causing signed introductions to propagate it to every other `Personal` device.
3. Allowed the peer to sign introductions, revocations, and headless `Approval`s.

In practice, users pair with friends' laptops, work PCs, or shared machines. Storing those peers as `Personal` is manageable for one-off screen sharing, but planned personal continuity features (Universal Clipboard with shared history, Shared Pointer & Keyboard, Handoff, Phone-as-Webcam, Notification Mirroring, and Find/Ring) would leak personal state to devices the person does not own. Moreover, `DeviceRuntime::remember_one_off` ("Remember this device") stored a visitor as `Personal` with narrowed permissions (`VIEW | CONTROL`), leaving a security hole where a remembered visitor could sign introductions and headless approvals.

Separately, Oyna carried a parallel **Room mode** (`DeviceKind::Room`, `Permissions::{CAST, TOUCH_BACK, ROOM}`, `StoreMode` room store, admin PIN, and per-platform room panels) for classroom panel casting, which is no longer a product goal.

## Decision

1. **Three Connection Tiers (`PairingTier` and `DeviceKind`):**
   - **Just This Once (`PairingTier::Once`):** In-memory only (`OnceList` in `crates/core/src/trust/once.rs`), no OS unlock, visitor rules (control after 10 s, no clipboard/files, one-hour cap), never listed, and forgotten after the session ends.
   - **Saved (`PairingTier::Saved` -> `DeviceKind::Saved`):** Remembered strictly **one to one** on this device (`ask_each_time = true` default, `Permissions::SAVED_DEFAULT = VIEW | CONTROL`, with in-session clipboard and files off by default as per-device toggles). Saved devices never join the My Devices introduction graph (`records_for` excludes them), never sign `SignedRecord`s (`TrustError::NotTrusted`) or headless `Approval`s, and never access personal continuity features. Remembering a one-off visitor ("Save this device") stores it as `Saved`, not `Personal`.
   - **My Devices (`PairingTier::Mine` -> `DeviceKind::Personal`):** The person's own device group (`Permissions::ALL_PERSONAL`, `ask_each_time = false`). Joins the signed introduction/revocation graph, may sign headless approvals, and enables personal continuity features. Entering My Devices—either during initial pairing or when promoting a `Saved` device via `TierUpgradeRequest`/`TierUpgradeAccept` and `TrustStore::promote_to_mine`—requires OS unlock on **both** devices. Guardrails warn at `MY_DEVICES_SOFT_CAP = 8` (non-blocking) and prompt a review after `MY_DEVICES_REVIEW_AFTER` (90 days unseen).
   - **Wire & store versioning:** Pairing protocol bumped to v3 (`Confirm { signature, tier: PairingTier }`) with mismatch resolution `min(local_tier, peer_tier)` (`Once < Saved < Mine`); v2 peers are refused with `Malformed("update Oyna")`. `TrustStore` bumped to `FORMAT_VERSION = 2`; existing v1 `trust.sealed` files are moved to `trust.sealed.v1.bak` with `tracing::warn!` and replaced by an empty v2 store.

2. **Retirement and Removal of Room Mode / Classroom Casting:**
   - Classroom casting is retired as a product goal. `DeviceKind::Room`, `Permissions::{CAST, TOUCH_BACK, ROOM}`, `StoreMode` room mode, `room_devices`/`forget_room_device`/`clear_room_devices`, `TrustError::{RoomDevice, RoomStore}`, room admin PIN storage, FFI bindings, and platform room panels are deleted across `crates/core`, `crates/host`, `crates/core-ffi`, `crates/host-ffi`, Windows, macOS, Android, and design documentation. Non-personal remembered pairings are served uniformly by the `Saved` tier (or `Just This Once`).

3. **Gate Personal Continuity Features on `DeviceKind::Personal` (`is_mine()`) and a Single Core Policy Table:**
   - All feature access rules live in one canonical policy table: `crates/core/src/features.rs` (`access(kind: Option<DeviceKind>, feature: Feature, ctx: &FeatureContext, switches: &FeatureSwitches) -> Access`), where `kind == None` represents a stranger (`Just This Once` or nearby Drop).
   - Ambient and personal continuity features (`UniversalClipboard`, `SharedPointer`, `Handoff`, `Webcam`, `Notifications`, `Find`) are gated on `DeviceKind::Personal` (`TrustedDevice::is_mine()`), **never** on `Permissions` bits or `FeatureSwitches`.
   - `Permissions` (`VIEW`, `CONTROL`, `CLIPBOARD`, `FILES`) and `FeatureSwitches` (`u32` bitset stored per device) govern per-device toggles only within what that device's `DeviceKind` allows; flipping a switch on a `Saved` device can never widen it into personal continuity behavior. Session dispatchers on every platform call `access(...)` rather than duplicating tier logic.

## Consequences

- **Positive:** Prevents accidental leakage of universal clipboard, shared pointer, handoff, webcam, and notifications to friends' or shared machines; closes the hole where remembered one-off visitors could sign introductions or approvals; eliminates the parallel Room-mode identity/store/PIN code paths; guarantees all platforms enforce identical tier rules through `crates/core/src/features.rs`.
- **Negative / trade-offs:** Existing v1 trust stores are moved aside to `trust.sealed.v1.bak`, requiring users to re-pair; pairing v2 peers are rejected with an upgrade prompt rather than silently downgraded; removing Room mode means shared displays use standard `Saved` or `Just This Once` sessions without an administrator PIN.

## Alternatives

- **Keep two tiers and represent personal features as `Permissions` bits:** Rejected. Permission bits and `FeatureSwitches` are user-editable toggles; gating personal features on bits risks widening a friend's or work device into ambient personal features and already caused the `remember_one_off` signing bug.
- **Keep Room mode as a fourth tier or separate store:** Rejected. Classroom casting is out of scope, and a dedicated room identity, store, and admin PIN duplicate the one-to-one `Saved` tier while adding cross-platform UI and FFI surface.
- **Add a fourth "Family" tier:** Rejected to keep the pairing prompt and trust graph simple; household devices use `Saved` with per-device switches.
