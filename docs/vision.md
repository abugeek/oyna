# Oyna — product vision

Status: agreed 2026-10-31, rewritten 2026-11-16 around continuity between your
own devices (classroom casting retired). The product name is **Oyna** (store
name "Oyna Share") once the trademark and domain checks are done.

## In one line

**The way Apple devices work together, for every device you own** — Windows,
macOS, Android, iPhone, iPad and later Linux — free, with no account, and with
no server in the middle of your data.

## Why this exists

It started with a headless Mac mini controlled from a Windows PC. TightVNC and
TigerVNC looked or felt bad; macOS Screen Sharing felt right but only works
from another Mac. Underneath was a bigger wish: copy on the phone and paste on
the laptop, drop a photo from an iPhone to an Android tablet, push the mouse off
the edge of one screen onto the next — the things Apple users take for granted,
for people whose devices don't all come from one company.

## Who it is for

- People with a mix of their own computers, phones and tablets.
- People who reach their own machines remotely (a headless Mac, a home PC).
- People who help someone else's device now and then.
- People playing games on another device with low latency.

## Principles

Every feature is checked against these.

1. **Instant.** Launch under 300 ms, tray under 50 ms, connect to one of your
   devices on the LAN in under a second. When something takes time, show honest
   progress.
2. **Never broken.** A short Wi-Fi drop keeps the last frame, dims it softly and
   resumes by itself. Users should rarely read the word "error".
3. **Zero settings for most people.** Quality, touch mode and game mode are
   chosen automatically. Settings exist; nobody needs them.
4. **Your devices, your data.** Traffic goes device to device, end-to-end
   encrypted. Oyna runs no server that sees it, collects no usage data, and
   needs no account.
5. **Physical motion.** Springs, interruptible, growing from what you touched.
6. **Honest state.** It is always clear what is shared, with whom, and who has
   control. Unsupported options are never shown as if they worked.

## Three ways to connect

Every connection is one of these. Design and rules:
[tasks/27-device-tiers-once-saved-my-devices](tasks/27-device-tiers-once-saved-my-devices/IMPLEMENTATION_PLAN.md).

| | Just This Once | Saved | My Devices |
|---|---|---|---|
| For | A quick visit, helping someone | A work PC, a friend's or family laptop | Only your own devices |
| Stored | No | On this device only | Across all your devices |
| Asks before connecting | Yes | Yes by default, switchable per device | No |
| Screen view and control | Yes, visitor rules | Yes | Yes |
| Drop files | — | Asks each time | Lands directly |
| Continuity features | — | — | Yes |

Pairing compares a code and an emblem on both screens. If the two people pick
different options, the lower one wins; a device joins My Devices only when both
say it is theirs and both unlock.

## What it does

### Screen sharing and remote control

| | Share screen | Be controlled | View and control others |
|---|---|---|---|
| Windows, macOS | yes | yes | yes |
| Android | yes | yes (accessibility service) | yes |
| iPhone, iPad | yes, view only | no (Apple does not allow it) | yes |
| Linux | after the four core platforms | | |

- Lives in the Windows tray and the Mac menu bar; starts quietly with the
  computer once a device is paired.
- Each session opens in its **own native window**, with an option to dock
  several into a grid or picture in picture.
- One small session pill (clipboard, keys, quality, full screen, disconnect)
  that hides itself.
- The controlled computer shows who is viewing, with **Pause** and **Stop**.
- Headless hosts use a virtual display whose size follows the viewer window.

### Continuity between My Devices

What each feature needs, per tier and per platform:
[FEATURE_MATRIX.md](tasks/27-device-tiers-once-saved-my-devices/FEATURE_MATRIX.md).

- **Universal clipboard** with a short shared history: copy anything (text,
  images, files) on one device, paste on another. Only a note travels on copy;
  the content moves when you paste. Passwords are skipped.
- **Drop** — an AirDrop for every platform. Lands directly on My Devices, asks
  on Saved devices, and an optional 10-minute "Everyone nearby" window.
- **Shared mouse and keyboard** — push the pointer off a screen edge onto the
  next computer; arrange devices by dragging, like display settings. Android
  can be a target through its accessibility service; iPhone and iPad cannot
  (Apple does not allow it) but can be a trackpad.
- **Second display** — a tablet or laptop becomes an extra monitor. The device
  being used as the display always starts it.
- **Handoff** — continue a link, a document or a live session on another device.
- **Phone as webcam, phone as trackpad, notification mirroring, find and ring.**
- **Wake-on-LAN** for sleeping computers.

### Phones and tablets

- Touch adapts to the device: phone portrait is a small laptop (screen above a
  trackpad and key row); phone landscape is direct touch with a magnifier;
  tablets get real touch. A connected mouse and keyboard just work.
- Sharing from a phone ends with the session; your devices can ask again.

### Games

A separate track that keeps going alongside continuity work.

- Game mode turns on when a controller connects or a full-screen game runs, with
  a manual Desk/Game switch.
- On-screen gamepad on phones; controller rumble passes through.
- HDR when host, network and viewer all support it.

## Beyond the local network

No traffic goes through Oyna. In order, devices try: the same network; a
direct internet path (IPv6, router port mapping, hole punching); the person's
own VPN (Tailscale, ZeroTier, WireGuard); one of their own devices as relay;
a relay they host themselves. A tiny rendezvous service, run free by Oyna and
self-hostable, only tells devices each other's addresses, under rotating keys
it cannot link to a device.

## The magic

- **Pair once.** Your own devices introduce new ones to the rest of the group.
  No account, ever.
- **Pairing you can check by eye.** Both screens show the same code and the same
  emblem made from the shared secret.
- **It just follows you.** Copy here, paste there; push the mouse across; drop
  a file without choosing how.
- **Grow into the session.** A device card expands into the session window and
  shrinks back on disconnect.
- **Weak Wi-Fi grace.** The picture softens instead of freezing, then recovers
  without a jump.

## Onboarding

Under a minute, the same on every app, defined once and drawn natively:
[tasks/28-onboarding-and-device-names](tasks/28-onboarding-and-device-names/IMPLEMENTATION_PLAN.md).

1. Welcome.
2. **Name this device** — a friendly guess ("Ali's Laptop", "Galaxy S23"),
   editable. Renames reach your other devices.
3. What you'll do here: share this screen, view others, or both.
4. The three ways to connect.
5. Only the permissions that role needs, each explained first and detected the
   moment it is granted. A missing permission never blocks finishing.
6. Pair your first device (QR or code), or skip.

Afterwards: a "Get to know Oyna" page, one-time tips the first time a feature
appears, the tour replayable from Settings, and one "New in Oyna" card after big
updates. Known traps are removed in advance: the Windows firewall rule is added
by the installer; the iPhone local-network prompt is explained before iOS shows
it. **Headless Mac first setup** goes through macOS Screen Sharing once to grant
Screen Recording and Accessibility, and explains the login-window helper and
FileVault's pre-boot unlock.

## Brand

- **Name:** Oyna (Uzbek for window and mirror). Store and domain use
  "Oyna Share".
- **Logo:** a pointed Timurid arch; one half solid (your screen), one half
  outlined (its reflection). Drafts in `assets/brand/oyna-*.svg`.
- **Colour:** Samarkand tilework. Firuza turquoise is the brand and action
  colour (`#0E7872` light, `#55C6BE` dark), lojuvard lapis gives depth, ganch
  ivory is the light canvas (`#F4EFE6`), the dark mode is a lapis-tinted night
  (`#0C141D`), anor pomegranate means stop, zafar saffron means warning. Status
  is never colour alone.
- **Type:** Onest everywhere in the app, bundled, still honouring the platform's
  text-size settings.
- **Motion:** three springs only. Snap (0.25 s, no bounce) for presses, Glide
  (0.4 s, damping 0.88) for panels and windows, Bloom (0.6 s, damping 0.75)
  only for pairing success and first launch. Reduce motion turns them into
  150 ms crossfades. The video itself never animates.
- **Sound:** five quiet sounds, on by default; the pairing signature is a single
  dutar pluck. The access-request sound is never silenced.
- **Haptics:** trackpad clicks, magnifier ticks, pairing success, stop sharing,
  mapped to each platform's own haptics.
- **Look:** Apple first-party restraint. No boxes around everything, no icon
  fonts, one accent, no technical numbers unless asked.

## Safety and privacy

- My Devices connect with no friction. Saved devices ask first unless you
  switch that off for them. Anyone else who asks for control gets a clear
  warning ("Did someone call or message you asking for this?"), view-only by
  default, a 10-second wait before control, a one-hour limit, and banking apps
  hidden on Android.
- Continuity features exist only between My Devices; nothing ambient ever
  reaches a Saved or one-time device.
- Removing a device from My Devices removes it from all of them.
- No analytics. Crash reports are opt-in: you see the report, then it opens a
  prefilled GitHub issue. Nothing is sent by the app itself.

## Project

- **License:** moving from MIT to AGPL-3.0 with an app-store permission, plus a
  contributor agreement so store releases stay possible.
- **Funding:** fully free, donations only (GitHub Sponsors or Open Collective),
  spent in the open. No paid tier; the only service Oyna runs is the
  rendezvous.
- **Distribution:** every free channel: Microsoft Store, Mac App Store (viewer
  build), App Store, Google Play, direct download with auto-update, winget,
  Homebrew, F-Droid. Store builds may be trimmed where store rules demand it,
  and say so.
- **Languages:** English, Uzbek (Latin) and Russian first; Spanish and others
  through community translations on Weblate; right-to-left ready.
- **Accessibility:** full app accessibility in v1: screen readers, keyboard-only
  use, large text, reduced motion.

See [architecture.md](architecture.md) for how it is built and
[roadmap.md](roadmap.md) for the order of work.
