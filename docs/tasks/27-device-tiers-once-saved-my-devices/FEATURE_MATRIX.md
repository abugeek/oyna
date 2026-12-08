# 27b — What each connection tier can do

Companion to [IMPLEMENTATION_PLAN.md](./IMPLEMENTATION_PLAN.md). Decisions
locked 2026-11-16. This is the product contract every future cross-device
feature must follow; individual features get their own task folders.

Goal: the Apple-ecosystem "it just works between my devices" experience
(Universal Clipboard, AirDrop, Universal Control, Handoff, Sidecar, Continuity
Camera, Find My), but across Windows, macOS, Linux, Android and iOS.

## 1. Tiers recap

- **Just This Once** — one visit, memory only.
- **Saved** — remembered by this one device; a friend's, work or shared device.
- **My Devices** — the person's own group; the only tier with personal features.
- **Everyone nearby** — not a tier: an opt-in, 10-minute receive window for
  Drop only. Nothing is stored.
- Room mode (classroom panels) is removed; see the implementation plan 3.5.

Saved devices connect only after an Allow prompt unless their
"Connect without asking" switch is on; the matrix below shows what they may
do once connected.

## 2. Feature matrix

`Auto` = works without asking. `Ask` = the receiving person confirms each time.
`Toggle` = off by default, can be enabled per device. `—` = never.

| Feature | Just This Once | Saved | My Devices | Everyone nearby |
| :--- | :--- | :--- | :--- | :--- |
| Screen view | Auto (visitor rules) | Auto | Auto | — |
| Remote control | After 10 s, host can keep view-only | Auto | Auto | — |
| In-session clipboard (manual) | — | Toggle | Auto | — |
| In-session file transfer | — | Toggle | Auto | — |
| **Drop** (AirDrop-like) | — | Ask | Auto (lands in Downloads) | Ask + emblem, if receive window open |
| Wake-on-LAN | — | Auto | Auto | — |
| Phone as trackpad / keyboard | — | Auto | Auto | — |
| Second display (Sidecar-like) | — | Only the display side starts it ("Use as display for …") | Only the display side starts it | — |
| **Universal clipboard** + shared history | — | — | Auto | — |
| **Shared pointer & keyboard** (Universal Control-like) | — | — | Auto | — |
| Handoff (link, document, live session) | — | — | Auto | — |
| Phone as webcam / mic | — | — | Auto | — |
| Notification mirroring | — | — | Auto (per-device toggle) | — |
| Find / ring a lost device | — | — | Auto | — |
| Sign introductions, revocations, approvals | — | — | Auto | — |

Rule of thumb: **Saved = things you do *to* or *with* someone's device while
you are looking at it. My Devices = things that happen by themselves in the
background.** Anything ambient, automatic or always-listening is My Devices only.

## 3. Conditions (apply on top of the matrix)

### 3.1 Lock state — "sender unlocked"

- A feature can only **start** from a device that is unlocked and in use.
- The **target** may be locked:
  - shared pointer/keyboard may reach a My Device's lock screen (so you can
    type its password);
  - Drop to a locked device queues and is shown after unlock;
  - clipboard announcements wait; nothing is pulled while locked.
- Second display, webcam and remote control need the target unlocked (OS
  limits capture/camera on the lock screen anyway).

### 3.2 Reach

| Feature | Same LAN | Nearby (Bluetooth LE) | Internet via relay |
| :--- | :--- | :--- | :--- |
| Universal clipboard | Yes | Yes (announce only, bytes over LAN/relay) | Yes |
| Drop | Yes | Discovery only | My Devices only |
| Shared pointer & keyboard | Yes | Discovery/proximity hint | No (latency) |
| Second display | Yes | — | No |
| Phone as trackpad | Yes | — | Yes |
| Phone as webcam | Yes | — | No |
| Handoff | Yes | Yes | Yes |
| Notifications, find | Yes | Yes | Yes |

### 3.3 Universal clipboard rules

- **Lazy pull everywhere**: copying only announces `{type, size, source,
  expires}` to My Devices; bytes move end-to-end encrypted (LAN or relay) when
  someone pastes. Announcements expire after 2 minutes.
- **Shared history**: the last 20 items, kept on each My Device, synced as
  announcements; old payloads are pulled from the source on demand and dropped
  when the source is offline.
- All content types: text, rich text/HTML, images, files, file lists.
- **Secrets are skipped by default**: items marked concealed/transient by the
  OS or a password manager are never announced, synced or kept in history.
  Markers to honour: Windows `ExcludeClipboardContentFromMonitorProcessing`,
  `CanIncludeInClipboardHistory = 0`, `CanUploadToCloudClipboard = 0`; macOS
  `org.nspasteboard.ConcealedType` / `TransientType`; Android
  `ClipDescription.EXTRA_IS_SENSITIVE` (13+); iOS `UIPasteboard` items set
  `localOnly`. A per-person switch "Include passwords" can turn this off.
- **Large items over the relay ask first**: when a paste would pull more than
  `RELAY_PULL_ASK_BYTES = 25 MB` through the relay, show "Paste 300 MB video
  from Mac mini over the internet?" with Paste / Cancel. On the LAN there is
  no limit. The same threshold applies to Drop between My Devices over the
  relay.

### 3.4 Per-device switches

Each My Device row has switches for: universal clipboard, shared pointer,
handoff, notifications, webcam, find. All default **on** for My Devices.
Each Saved row has: clipboard, files (default off), second display, trackpad,
wake (default on), and Drop (Ask, can be set to Never).

## 4. Platform reality (do not promise what the OS forbids)

Per `PRODUCT.md`: never imply support we have not verified.

| Capability | Windows | macOS | Linux | Android | iOS / iPadOS |
| :--- | :--- | :--- | :--- | :--- | :--- |
| Shared pointer: **source** | Yes | Yes | Yes (X11; Wayland via portal) | Phone-as-trackpad | Phone-as-trackpad |
| Shared pointer: **target** | Yes (`SendInput`) | Yes (Accessibility permission) | X11 yes; Wayland via RemoteDesktop portal | Via accessibility service: taps, swipes, text; clunky | **No** (no system input injection) |
| Universal clipboard: read on copy | Yes (listener) | Yes (poll `changeCount`) | Yes | Only while Oyna is foreground, or via Oyna keyboard / share sheet / quick tile (Android 10+ blocks background reads) | Only while Oyna is foreground, or via share sheet / keyboard extension |
| Universal clipboard: write on paste | Yes | Yes | Yes | Yes | Yes (foreground) |
| Drop receive in background | Yes | Yes | Yes | Yes (foreground service) | Limited: needs push wake (APNs) or app open |
| Second display (as the extra monitor) | Yes | Yes | Yes | Yes | Yes |
| Second display (host creates virtual monitor) | IddCx driver (`windows-driver/`) | `CGVirtualDisplay` (private API risk) | Xrandr/virtual output | — | — |
| Phone as webcam (consumer side) | MF virtual camera (Win 11) | Camera extension (CMIO) | v4l2loopback | — | — |
| Notification mirroring (source) | — | — | — | NotificationListenerService | Only via BLE ANCS to a desktop, complex |
| Find / ring | Yes | Yes | Yes | Yes (FCM wake) | Yes while reachable (APNs) |

Each feature task must include its platform row and an honest "not
available on X because Y" UI string.

## 5. How it is enforced in code

One policy table, in the core, so no platform reinvents it:

```rust
// crates/core/src/features.rs
pub enum Feature {
    ScreenView, RemoteControl, SessionClipboard, SessionFiles,
    Drop, WakeOnLan, Trackpad, SecondDisplay,
    UniversalClipboard, SharedPointer, Handoff, Webcam,
    Notifications, Find,
}

pub enum Access { Auto, Ask, Never }

pub enum Reach { Lan, Nearby, Relay }

pub struct FeatureContext {
    pub reach: Reach,
    pub sender_unlocked: bool,
    pub target_locked: bool,
}

/// The single source of truth for section 2 + section 3.
pub fn access(kind: Option<DeviceKind>, feature: Feature, ctx: &FeatureContext,
              switches: &FeatureSwitches) -> Access;
```

- `kind == None` means a stranger (Just This Once or Everyone nearby).
- `FeatureSwitches` are stored per device in the trust store (a `u32` bitset
  next to `Permissions`); existing `Permissions` bits keep governing in-session
  view/control/clipboard/files.
- Every feature's session dispatcher calls `access(...)` before acting and logs
  refusals with `tracing::info!(feature = ?f, kind = ?k, "feature refused")`.
- Table-driven tests cover every row of section 2 and every condition of
  section 3.

## 6. Suggested build order

Each item becomes its own `docs/tasks/NN-*` folder after task 27 lands.
Platforms first: Windows, macOS, Android, iOS/iPadOS. The Linux app comes
after all of these; Linux rows in section 4 are for that later work.

1. **Feature policy module** (section 5) + per-device switches UI.
2. **Drop** — reuses in-session file transfer; adds discovery, receive prompt,
   Everyone-nearby window.
3. **Universal clipboard** + history — LAN first, then relay.
4. **Wake-on-LAN & Find/ring** — small, uses existing wake details.
5. **Phone as trackpad/keyboard** — reuses the input path.
6. **Shared pointer & keyboard** — desktop ↔ desktop, drag-to-arrange layout,
   edge crossing, clipboard/file drag across the edge.
7. **Second display** — Windows IddCx first.
8. **Handoff** — links and documents, then "continue this live session".
9. **Phone as webcam**.
10. **Notification mirroring** (Android first).
11. **Android as shared-pointer target** (accessibility service).

## 7. Internet connectivity: no traffic through Oyna (decided)

Oyna does not run a server that carries people's traffic. "Via relay" in
section 3.2 means one of the paths below, tried in this order:

1. **Same LAN**: free, works today.
2. **Direct over the internet**: IPv6 when both sides have it, router port
   mapping (UPnP-IGD / NAT-PMP / PCP), then UDP hole punching. Works for most
   home networks; often fails when both sides are on mobile carrier NAT.
3. **The person's own VPN**: if Tailscale, ZeroTier, Headscale or plain
   WireGuard is running, Oyna stores and tries the device's VPN addresses
   (e.g. Tailscale `100.x`). Costs us nothing; Tailscale's own relays cover the
   hard cases on its free personal plan.
4. **One of My Devices as relay**: an always-on own PC that is reachable
   (port mapped or on the VPN) forwards encrypted bytes for the others.
5. **Self-hosted relay**: one Docker container on the person's own server.

**Finding each other: a tiny rendezvous (decided).** Devices register their
current candidate addresses (LAN, public, IPv6, VPN) and look up a peer's
before steps 2–5. It carries only addresses, never traffic, so one small
server or a serverless function is enough. Oyna runs a free public instance;
the same binary is self-hostable and its URL is a setting.

- Lookup keys are not device IDs: each pair of Saved/My Devices derives a
  rotating key from a secret they share since pairing (like the daily `rid`
  in `advertising.rs`), so the server cannot tell who talks to whom over time.
- Entries are signed by the device key and expire after a few minutes.
- Rate limits per source IP; no accounts.
- If the rendezvous is down, devices still try their last known addresses
  and VPN addresses.

Everything is end-to-end encrypted with device keys, so any relay sees only
ciphertext. Oyna is fully free (donations / sponsors), so there is no paid
hosted relay; the only Oyna-run service is the tiny rendezvous.
This replaces the "public relay" plan in `docs/design/relay-and-linux.md`,
which needs updating. Worth a spike: the Rust library `iroh` already does
hole punching, relay fallback, self-hostable relays and DHT discovery.
