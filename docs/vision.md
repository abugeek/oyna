# Oyna — product vision

Status: agreed 2026-10-31. The working name in code is still OrchardPane; the
product is being renamed to **Oyna** (store name "Oyna Share") once the
trademark and domain checks are done.

## Why this exists

Two real problems started it.

1. **A headless Mac mini, controlled from a Windows PC.** TightVNC and TigerVNC
   either looked bad or controlled badly. macOS Screen Sharing felt right, but it
   only works from another Mac.
2. **A teacher casting a Windows laptop to a classroom panel over 2.4 GHz
   Wi-Fi.** RustDesk and AnyDesk struggled with the picture or the connection.
   Parsec worked, but needed an account and costs $10 a month just to share a
   screen.

Oyna is free and open source, works between every major platform in both
directions, and should feel as effortless as Apple devices do with each other.

## Who it is for

- People moving between their own computers, phones and tablets.
- People presenting: teachers, meeting rooms, anyone casting to a big screen.
- People playing games on another device with low latency.

## Principles

Every feature is checked against these.

1. **Instant.** Launch under 300 ms, tray under 50 ms, connect to a trusted
   device on the LAN in under a second. When something takes time, show honest
   progress.
2. **Never broken.** A short Wi-Fi drop keeps the last frame, dims it softly and
   resumes by itself. Users should rarely read the word "error".
3. **Zero settings for most people.** Quality, touch mode and game mode are
   chosen automatically. Settings exist; nobody needs them.
4. **Physical motion.** Springs, interruptible, growing from what you touched.
5. **Honest state.** It is always clear what is shared, with whom, and who has
   control. Unsupported options are never shown as if they worked.

## What it does

| | Share screen | Be controlled | View and control others |
|---|---|---|---|
| Windows, macOS | yes | yes | yes |
| Android | yes | yes (accessibility service) | yes |
| iPhone, iPad | yes, view only | no (Apple does not allow it) | yes |
| Linux | after the four core platforms | | |

### Desktop

- Lives in the Windows tray and the Mac menu bar; starts quietly with the
  computer once a device is paired.
- Each session opens in its **own native window** (like macOS Screen Sharing),
  with an option to dock several into a grid or picture in picture.
- One small session pill (clipboard, keys, quality, full screen, disconnect)
  that hides itself.
- The controlled computer shows a small banner with a live preview, **Pause**
  and **Stop**.
- Headless hosts use a virtual display whose size follows the viewer window.
  Several host monitors mirror onto several viewer monitors when possible.

### Classroom

- The panel runs **Room mode**: it shows "Cast to Room 204" and a code, locked
  with an admin PIN so students cannot change settings.
- First cast: pick the room, confirm the code. After that: one click.
- Touching the panel controls the laptop (real multi-touch and pen on Windows).
- Laptop sound plays on the panel. **Pause** freezes the panel while the
  teacher prepares something.

### Phones and tablets

- Touch adapts to the device: phone portrait is a small laptop (screen above a
  trackpad and key row); phone landscape is direct touch with a magnifier;
  tablets and panels get real touch. A connected mouse and keyboard just work.
- Sharing from a phone ends with the session; trusted devices can ask again.

### Games

- Game mode turns on when a controller connects or a full-screen game runs, with
  a manual Desk/Game switch.
- On-screen gamepad on phones (edge zones first, custom layouts later);
  controller rumble passes through.
- HDR when host, network and viewer all support it.

### Features we want beyond the basics

Second monitor for any computer (Sidecar for everyone), shared mouse and
keyboard across devices, universal clipboard and file drop, handoff of a live
session between viewers, Wake-on-LAN, freeze panel, drawing on the panel, phone
as a slide clicker, a command palette.

## The magic

- **Pair once.** Devices trust each other permanently and introduce new devices
  to the rest of your group. No account, ever.
- **Pairing you can check by eye.** Both screens show the same code and the same
  emblem made from the shared secret.
- **Grow into the session.** A device card expands into the session window and
  shrinks back on disconnect.
- **Live device cards** show the real screen of each trusted device.
- **Weak Wi-Fi grace.** The picture softens instead of freezing, then recovers
  without a jump.

## Onboarding

- No accounts, no forms, no "choose your role". Devices name themselves.
- The first device shows a QR code and a short link, and finds the next device
  by itself when it comes online.
- Permissions are asked only when needed, explained first, and detected the
  moment they are granted.
- Known traps are removed in advance: the Windows firewall rule is added by the
  installer; the iPhone local-network prompt is explained before iOS shows it.
- **Headless Mac first setup:** the viewer opens the Mac's built-in Screen
  Sharing once so the user can grant Screen Recording and Accessibility, then
  Oyna takes over. The host also needs a login-window helper, and FileVault
  stops a remote reboot at pre-boot unlock; setup explains both.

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
  fonts, one accent, no technical numbers unless asked. UI references from
  Mobbin are listed in the design notes.

## Safety and privacy

- Your own devices connect with no friction. Anyone outside your group who asks
  for control gets a clear warning ("Did someone call or message you asking for
  this?"), view-only by default, a 10-second wait before control, a one-hour
  limit, and banking apps hidden on Android.
- Nothing leaves the device unless the user taps "Send report".

## Project

- **License:** moving from MIT to AGPL-3.0 with an app-store permission, plus a
  contributor agreement so store releases stay possible.
- **Funding:** donations only (GitHub Sponsors or Open Collective), spent in the
  open.
- **Distribution:** every free channel: Microsoft Store, Mac App Store (viewer
  build), App Store, Google Play, direct download with auto-update, winget,
  Homebrew, F-Droid. Store builds may be trimmed where store rules demand it,
  and say so.
- **Languages:** English, Russian, Uzbek and Spanish today; community
  translations through Weblate; right-to-left ready.
- **Accessibility:** full app accessibility in v1: screen readers, keyboard-only
  use, large text, reduced motion.

See [architecture.md](architecture.md) for how it is built and
[roadmap.md](roadmap.md) for the order of work.
