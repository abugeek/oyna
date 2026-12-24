# Native experience: flows, components and platform availability

Status: **draft for the owner, 2026-11-04; shared layout (§4) approved
2026-12-22.** Companion to
[phase-2-effortless-connection.md](phase-2-effortless-connection.md). Scope is
the native apps only: WinUI 3 on Windows, SwiftUI on macOS, iOS and iPadOS, and
Android. The Tauri app is out of scope and gets no new UI. Visual wireframes
(one tab per platform plus classroom):
[Oyna native wireframes](https://claude.ai/artifact/1NxURWVbcBEQqHDsqffhg8),
private to the owner until shared. The approved screens for all five platforms
are in [Oyna — one app, five native platforms](https://claude.ai/artifact/99yv5P59Qp7rdSPxr6jTyz),
also private to the owner. Where an older flow or table below disagrees with
§4, §4 wins.

## 1. Why this exists

The apps work, but they don't feel like anything yet. Evidence from
`screenshots/` (2026-11-04):

| Where | What a person sees | Problem |
|---|---|---|
| Windows main window | "One-off guest (view only)", "Video codec H.264", Refresh, Pair…, Connect, Copy diagnostics | Five buttons of equal weight; two are for developers. Codec choice is our job. |
| Mac Devices window | An IP address field, "Pairing code (only for an older host)", Refresh, Pair…, Connect, "No computers found" | The first thing asked for is an IP address. |
| Mac menu bar | 18 items incl. "Open Identity Folder", "Copy Diagnostics", "Grant Accessibility…", "Wake for network access is on" | Every internal state is a menu item. |
| Android | "IP address or invite", "Code, if required", "Ask for one-off access", "Connection parameters", "Forget everything" on one screen | A form, not a product. Old two-bar logo in the header. |
| iPad | A big card titled "MAC_IP · Remembered"; "Connect by address", "Connection options", "Stream settings", "The host chooses the final size and frame rate." | The device is named by its address. |

Two brand defects on top:

- **Logo.** The approved mark is **Twin Shutters**
  (`assets/brand/oyna/GUIDELINES.md`). Android's in-app header still draws an
  old two-bar mark (`res/drawable/ic_console_mark.xml`). The Windows tray uses
  the generic Windows application icon (`TrayIcon.cs:115`, `IDI_APPLICATION`)
  and the executable has no icon. The macOS app has no app icon at all.
  Android and iOS launcher icons are correct.
- **Colour.** The logo guidelines and the vision use **Firuza** turquoise
  (`#0E7872` / `#55C6BE`) as the brand and action colour. `DESIGN.md` (written
  for the Tauri console) and the Android and iOS apps used a sage/olive accent
  (`#496238` / `#A9B998`). Decision N1 chose Firuza for the native apps.

## 2. The bar: Parsec

Parsec is the product to beat (studied on parsec.app, 2026-11-04).

**What it promises:** 4K and 4:4:4 colour for "crisp image quality", up to
240 fps ("high-speed streaming"), "fewer dropped frames" through peer-to-peer
connections, "near-zero latency", single-link sharing, controllers, Wacom pens,
installs in seconds.

**Where it is weak, and where we win:**

| Parsec | Oyna |
|---|---|
| Needs an account and a sign-in before anything works. | No account, ever. Pair once by comparing a code and an emblem. |
| No iPhone or iPad app (downloads page: Windows, macOS, Android, Linux, web). | First-class iPhone and iPad viewer, built for touch and Apple Pencil. |
| 4:4:4 colour, multi-monitor, privacy mode and pen support cost $9.99 a month (Warp). | All of it is free and open source. |
| Hosting only on Windows and macOS. | Windows, macOS and Android can share; iPhone and iPad can show their screen. |
| Gaming UI: friends, Arcade, Discord. The settings page is a wall of decoder, bandwidth and codec options. | Zero settings for most people. Quality, codec and touch mode are chosen automatically. |
| Built for the internet first; LAN discovery is secondary. | Nearby devices appear by themselves and connect in under a second. |
| Generic desktop UI on every platform. | Each app uses its platform's own design: Liquid Glass, Material 3 Expressive, Fluent. |
| No classroom casting. | One-click casting to a classroom panel, with touch back. |

**Claims we are allowed to make** are only the ones the rig has measured
(principle "Honest state"). The website comparison follows Parsec's format
(crisp, fast, smooth), with our numbers: text sharp within 0.5 s of the screen
going still, ≤ 35 ms glass to glass, no freeze longer than 200 ms at 3% loss.
Each claim links to the phase report that measured it.

Where Parsec is still ahead, and when we catch up: 240 fps and controllers
(Phase 3), internet connections and relay (Phase 4), 4:4:4 colour
(Phase 3, from plan 11 P2).

## 3. Words

People never see protocol words. The apps ship a word list, checked in review.

| Never show | Show instead |
|---|---|
| IP address, port, host, viewer, server, client | the device's name: "Aziza's MacBook", "Living-room PC" |
| codec, H.264, HEVC, AV1, bitrate, fps, RTT | nothing; on request, one plain line: "Sharp · Smooth · Fast" |
| pairing code, fingerprint, certificate, TLS, identity | "Check that both screens show the same code" |
| one-off guest, one-off access | "Help someone" / "Get help" |
| diagnostics, identity folder, logs | Help menu → "Send a report…" (one item, last) |
| Grant Screen Recording / Accessibility | Shown once at the moment it is needed, explained first |
| Refresh | nothing: lists update by themselves |
| Error, failed | What happened and what to do: "Your Mac went to sleep. Waking it…" |

Technical details stay one deliberate step away: Option-click on Mac, a
"Details" disclosure in a session's info panel, and a developer toggle in
Settings → About (tap the version five times on mobile).

## 4. Shape of every app

Approved by the owner on 2026-12-22. Places, order, words, gestures and
features are the same everywhere. Buttons, sheets, materials and motion come
from each platform's own controls.

**Three places, in this order.** A sidebar (or Android rail) on wide windows, a
bottom bar on phones. Nothing else is top level.

1. **Devices** (home): My Devices with live pictures, then Saved, then Nearby.
   On phones the first device is large and the rest are rows.
2. **This device** (This Mac, This PC, This iPad, This iPhone, This phone): the
   share switch, Watching now with Pause and Stop, My Devices, Saved, Recent
   sessions. iPhone and iPad have no Pause, and say that others can only watch.
3. **Settings**, in the main window on every platform: General, In a session,
   Startup (computers), Privacy, Help, About.

**Add a device** is one button at the top right of Devices. It holds, in order:
scan or show a code, Nearby, Help someone once, Open by address. Android also
has Show my code, because it can be opened.

**A session** opens from a device card. Its bar sits at the top centre, hides
itself after 2 s, and keeps one order: name and quality · Keyboard · Touch mode
(touch) · Send files · Full screen (computers) · More · End session. What does
not apply is left out; on phones Send files is in More. More has one order too:
Touch mode or Full screen, Send files, Clipboard, Display, Sound, Picture, Game
mode, Gestures or Shortcuts, Pause picture.

**Device options** are behind a visible ⋯ on every card, and on right-click or
touch and hold: Open, Wake, Send files, Show my screen here, Rename, Access,
Remove. Show my screen here is there only while the device can be asked. On
iPhone and iPad Apple's own window asks first, each time.

**Swiping a card** is a shortcut to the same list. To the right: Send files, Show
my screen here. To the left: Rename, Remove, with Remove at the edge. Removing a
paired device still asks first. One card is open at a time, and a nearby device
that isn't added has nothing to swipe to. On a Mac it is two fingers sideways
(macOS 27); on Windows a finger, a pen, or two fingers on a touchpad.

**The clipboard** carries text and pictures between My Devices while a session is
open. Text comes first when a copy holds both. iPhone and iPad send with one tap
on Paste, because iOS asks before an app reads the clipboard.

**Outside the app**, the Mac menu bar and the Windows tray show the same list:
share switch, Watching now, My Devices, Open Oyna, Settings, Quit. Android uses
its sharing notification with Pause and Stop.

**The welcome tour** has the steps in `docs/onboarding/steps.json`: welcome,
name, permissions, first device. It does not ask what the device is for: every
device can both view and share (owner, 2026-12-23). "Three ways to
connect" moves to Settings → Help → Get to know Oyna.

**Order of two buttons** follows the platform: primary first on Windows, last
everywhere else.

### What each app has to change

| App | Moves and removals | New work |
|---|---|---|
| Mac | Settings into the main window; trusted devices and Recent sessions onto This Mac; address button into Add a device | Help someone once. In the code since 2026-12-22 |
| Windows | Settings up to third place; three buttons into Add a device; filter box removed; tray menu in the shared order; "Disconnect" becomes "End session" | What Oyna stores; Forget everything; Access in device options. Written on 2026-12-22 without a Windows PC: not yet built or run. Live pictures on cards are left out, because the native library has no call for them |
| iPhone and iPad | Address and scan into Add a device; Game and Hide out of the bar; "Disconnect" becomes "End session" | Help someone once; What Oyna stores; Forget everything; Send files, Rename and Access in device options. In the code since 2026-12-22 |
| Android | "Your devices" split into My Devices and Saved; scan and address into Add a device; Game, Mouse and Hide out of the bar; quality word next to the dot | What Oyna stores; Send files, Rename and Access in device options. In the code since 2026-12-22, except a live camera inside Add a device (it opens the full-screen scanner), a separate trackpad area under the picture, and Pause picture |

## 5. Flows

Each flow names the target number of steps. A "step" is a decision or an
action by the person; waiting is not a step.

### F1. First launch (≤ 2 steps, ≤ 30 s)

1. The app opens to a welcome card with the logo, one sentence ("See and use
   your other devices as if you were there.") and **Continue**. The device
   names itself from the OS ("Aziza's MacBook").
2. If no other Oyna device is nearby: a QR code and a short link,
   "Open this on your other device." The card keeps watching and moves on by
   itself when a device appears (F2).
3. Permissions are not asked here. Screen Recording, Accessibility, local
   network and notifications are asked at the moment they are needed, after a
   one-sentence explanation.

### F2. Add your second device (≤ 3 steps)

1. A nearby unpaired device slides into Devices as a dimmed card:
   "Living-room PC is nearby". Tap it.
2. Both screens show the same six digits and four emblems. "Same on both
   screens?" **Yes** on one, **Yes** on the other.
3. Bloom animation and the dutar pluck. The card becomes a live card. Every
   other device in your group learns about it (Phase 0 introductions).

Headless Mac: a Mac with no screen shows up as "Mac mini (needs setup)". Tapping
it starts the guided setup that already exists (Screen Sharing once, then Oyna).

### F3. Open one of your devices (1 step, picture ≤ 1 s)

1. Tap or click the card. The card grows into the session window (Glide spring,
   "grow from what you touched"). The connection started when the pointer
   rested on the card (pre-connect, Phase 2 D8).

If the device is asleep: the card says "Waking…" and Wake-on-LAN runs by
itself. If it is not reachable: "Living-room PC is turned off or on another
network", with no button to retry, because the card will update when it comes
back.

### F4. Help someone (≤ 3 steps)

1. Devices → **Add a device** → **Help someone once**. Shows a six-digit code and a link to share.
2. The other person opens Oyna (or the link) and enters the code.
3. Their screen asks first (F5). You see their screen, view only. Control
   arrives after their consent and a ten-second wait. A one-hour limit is
   shown as a quiet countdown in the session control.

### F5. Get help / someone asks for your screen (1 step)

1. A full-width sheet, never a small toast: "Aziza wants to see your screen.
   Did someone call or message you asking for this?" **Allow viewing** (primary)
   and **Don't allow**. "Allow control too" is a second, separate choice that
   comes after ten seconds. While shared, the screen shows a small banner with a
   live preview, **Pause** and **Stop**.

### F6. Cast to a room (first time ≤ 3 steps, then 1 click)

1. Tray or menu bar → **Cast to…** lists rooms nearby: "Room 204".
2. Compare the code on the laptop and the panel; Yes on the laptop.
3. The panel shows the laptop. The tray's first item becomes
   **Cast to Room 204**, and a shortcut recasts. Touch on the panel controls the
   laptop; sound plays on the panel; **Pause** freezes the panel.

### F7. During a session

- One **session control**: a small capsule at the top edge that hides after
  2 s and comes back on a hover at the edge, a three-finger tap on touch, or a
  shortcut. What it holds, and in which order, is in §4.
- Quality is automatic. The quality dot is green, amber or grey, with a word
  ("Sharp", "Adjusting for Wi-Fi", "Paused"). Details open a small panel with
  plain numbers on request.
- Drag files onto the window to send them. Copy on one, paste on the other.
- Touch devices pick the touch mode by form factor: phone portrait = trackpad
  under the picture, phone landscape = direct touch with a magnifier, tablet =
  direct touch, Pencil = pen.

### F8. When the network drops

The last frame stays, dims softly and shows "Reconnecting…" after 300 ms. The
picture returns without a jump. After 30 s: "Living-room PC isn't reachable
right now. Oyna will reconnect when it's back." The session window stays open.

### F9. Move a session to another device (1 step)

Open the same device on your iPad while the PC is viewing it: "Move here?"
**Move**. The PC session closes with "Moved to Aziza's iPad".

### F10. Stop sharing (1 step, always reachable)

The sharing banner, the tray or menu-bar icon and the notification all have
**Stop**. Stopping is never behind a confirmation.

### F11. Set up a room panel (admin, once)

On the panel: Settings → **Use as a classroom panel** → name the room ("Room
204") → set an admin PIN. The panel shows the idle cast card from then on.
Settings need the PIN.

## 6. Components

Each component is built from the platform's own controls. Shared behaviour,
native look. "Glass" means Apple's Liquid Glass (`glassEffect`,
`GlassEffectContainer`, `.buttonStyle(.glass)` and `.glassProminent`); M3E means
Material 3 Expressive in Jetpack Compose (`MotionScheme.expressive()`,
`MaterialShapes`, `ButtonGroup`, `FloatingToolbar`, `LoadingIndicator`); Fluent
means WinUI 3 on the Windows App SDK (Mica, Acrylic, `TitleBar`,
`NavigationView`, `InfoBar`, `TeachingTip`).

| Component | Purpose | Windows (WinUI 3) | macOS (SwiftUI) | iPhone and iPad (SwiftUI) | Android (Compose, M3E) |
|---|---|---|---|---|---|
| **App shell** | Window frame | Mica Alt backdrop, `TitleBar` with the 24-px mark | `NavigationSplitView`, glass sidebar, unified toolbar | iPad: `NavigationSplitView` with glass sidebar; iPhone: `TabView` (Devices, This device, Settings) with the tab bar that minimises on scroll | `NavigationSuiteScaffold`: bottom bar on phones, rail on tablets and panels |
| **Device card** | One of your devices, live | `ItemsView` card: live thumbnail, name, status line; hover = pre-connect; reveal highlight | Grid card in a `LazyVGrid`, glass label plate over the thumbnail | Same as macOS; context menu with preview | `ElevatedCard` with an expressive shape that morphs on press; long-press menu |
| **Nearby card** | Unpaired device found | Dimmed card, "Nearby" tag | Dimmed card | Dimmed card | Outlined card |
| **Room card** | A classroom panel you can cast to | Card with a cast glyph | Card with a cast glyph | Not shown (iOS can't cast) | Card with a cast glyph |
| **Pairing sheet** | Compare code and emblems | `ContentDialog` on Mica: six digits, four emblems, Yes and No | Sheet with glass, same content | `.sheet` with glass; large digits | `ModalBottomSheet`, emblems as `MaterialShapes` |
| **Consent sheet** | Someone asks for your screen | Full-window `ContentDialog`, warning line, two buttons | Floating panel above all windows | Full-screen sheet | Full-screen dialog plus a heads-up notification |
| **Session window** | The remote screen | Own top-level window, D3D11 swap chain, no chrome in full screen | Own `NSWindow`, Metal layer | Full screen, safe areas honoured | Full screen `SurfaceView` |
| **Session control** | In-session actions | Acrylic capsule at the top edge; `CommandBarFlyout` for ⋯ | Glass capsule (`GlassEffectContainer`) that merges and splits as items appear | Glass capsule; three-finger tap shows it | `HorizontalFloatingToolbar` with a `ButtonGroup`; hides on idle |
| **Quality dot** | Honest stream state | `InfoBadge` colour plus word | Symbol plus word | Symbol plus word | Badge plus word |
| **Sharing banner** | You are being viewed | Small always-on-top window, live preview, Pause, Stop | Menu-bar icon turns Firuza, glass popover with preview | Live Activity and Dynamic Island while broadcasting | Ongoing notification with Pause and Stop; status-bar chip |
| **Tray / menu bar** | Quick actions | Tray flyout (WinUI island, Acrylic): your devices, Cast to…, This PC is shared ✓, Settings | `MenuBarExtra(.window)` glass popover, not a long `NSMenu` | — | Quick Settings tile "Share screen" |
| **Connect progress** | Waiting honestly | `ProgressRing` on the card, label "Waking…" | Same | Same | `LoadingIndicator` (morphing shape) on the card |
| **Empty state** | No devices yet | QR code plus short link, watches for devices | Same | Same plus "Scan with your camera" | Same |
| **Files** | Drop and progress | Drag onto the window; `InfoBar` progress | Drag; progress in the session control | Share sheet "Send to Oyna"; Files app | Share target; progress notification |
| **Settings** | Rare choices | `SettingsCard` and `SettingsExpander` (Windows Community Toolkit) | Third place in the main window, `Form` | Third place, `Form` | Third place, `ListItem` groups |
| **Room idle screen** | Panel waiting for a cast | — | — | — | Full-screen: room name, "Cast from Oyna on your laptop", nothing else |

Motion uses the three brand springs (Snap, Glide, Bloom) mapped to each
platform: `.spring` on Apple, `MotionScheme.expressive()` on Android, the
WinUI connected-animation and spring APIs on Windows. Reduce motion turns them
into 150 ms crossfades. The video itself never animates.

## 7. Features by platform

Legend: ● works today · ◐ partial or behind a flag · ○ planned (phase) · — not
possible on that platform.

### Seeing and controlling another device

| Feature | Windows | macOS | iPhone | iPad | Android |
|---|---|---|---|---|---|
| View and control your devices | ● | ● | ◐ old pairing | ◐ old pairing | ◐ Kotlin path |
| Find devices nearby by themselves | ● | ● | ● | ● | ● |
| Pair by comparing a code and emblems | ● | ● | ○ P2 | ○ P2 | ● |
| Connect in under a second | ○ P2 | ○ P2 | ○ P2 | ○ P2 | ○ P2 |
| Session window per remote display | ◐ | ◐ | — | — | — |
| Audio from the other device | ● | ● | ● | ● | ● |
| Clipboard, text | ● | ◐ | ○ P2 | ○ P2 | ○ P2 |
| Send files by dragging | ● to Mac | ○ P2 | ○ P2 | ○ P2 | ○ P2 |
| Touch modes (trackpad, direct, magnifier) | — | — | ● | ● | ◐ |
| Pen and Apple Pencil to the other device | ○ P2 | — | ○ P2 | ○ P2 | ○ P2 |
| Wake a sleeping device | ● Mac only | ◐ | ○ P2 | ○ P2 | ○ P2 |
| Reconnect after a drop | ● | ● | ● | ● | ● |
| Move a session to another device | ○ P2 | ○ P2 | ○ P2 | ○ P2 | ○ P2 |
| Game controllers | ○ P3 | ○ P3 | ○ P3 | ○ P3 | ○ P3 |
| 120 fps and HDR | ○ P3 | ○ P3 | ○ P3 | ○ P3 | ○ P3 |
| Over the internet | ○ P4 | ○ P4 | ○ P4 | ○ P4 | ○ P4 |

### Sharing this device

| Feature | Windows | macOS | iPhone | iPad | Android |
|---|---|---|---|---|---|
| Share the screen | ● | ● | ● view only | ● view only | ● |
| Be controlled | ● | ● | — Apple does not allow it | — | ● Accessibility service |
| Share at the login screen | ● | ● | — | — | — |
| Starts with the computer | ● | ● | — | — | — |
| Display that follows the viewer's window | ○ P2 IddCx | ○ P2 | — | — | — |
| Sharing banner with Pause and Stop | ○ P2 | ◐ | ○ P2 Live Activity | ○ P2 | ◐ notification |
| Help someone / get help (one-off visitor) | ● | ● | — | — | ● |

### Classroom

| Feature | Windows | macOS | iPhone | iPad | Android |
|---|---|---|---|---|---|
| Cast to a room | ○ P2 | ○ P2 | — | — | ○ P2 |
| Be a room panel | — | — | — | — | ○ P2 (exists in the wrong direction) |
| Touch on the panel controls the laptop | ○ P2 | ◐ P2 pointer only | — | — | — |

## 8. Every platform equal

The first wireframes gave the Mac more care than the others. From here on:

- **Same moments, same release.** Every moment below ships on every platform
  in the same release, unless the operating system forbids it (the "—" cells).
  A platform is never the "port".
- **Each one gets its own best.** Parity means the same moment, not the same
  look. Each platform uses its own strongest mechanism for it, listed in the
  table.
- **Review gate.** A pull request that adds a moment on one platform names the
  issue for each of the others; a release does not ship with a cell left empty.

| Moment | Windows | Mac | iPad | iPhone | Android |
|---|---|---|---|---|---|
| First launch (F1) | Welcome in a Mica window, QR code | Welcome window, QR code | Welcome sheet, QR code | Welcome, **scan to pair** with the camera | Welcome, **scan to pair** with the camera |
| Devices (F3) | `NavigationView` rail, live cards | Glass sidebar, live cards | Glass sidebar, live cards | Glass tab bar, live cards | Navigation bar or rail, live cards |
| Add a device (F2) | `ContentDialog` | Glass sheet | Glass sheet | Glass sheet | `ModalBottomSheet` |
| Session (F7) | Acrylic capsule, Snap layouts | Glass capsule, own window per display | Glass capsule, Pencil, Stage Manager | Trackpad mode or direct touch | `FloatingToolbar`, trackpad or direct touch |
| Wi-Fi drop (F8) | `InfoBar` over the last frame | Glass capsule over the last frame | Same | Same | Wavy progress over the last frame |
| Someone asks (F5) | Full dialog plus an actionable app notification | Floating panel plus a notification | Full-screen sheet | Full-screen sheet | Full-screen dialog plus a heads-up notification |
| You are shared (F10) | Banner window with preview, tray icon turns Firuza | Banner with preview, menu-bar icon turns Firuza | Status-bar indicator and an in-app banner with Stop | Live Activity in the Dynamic Island | Live Update notification, status-bar chip |
| Move here (F9) | "Move here?" dialog | **Handoff** icon in the Dock | **Handoff** in the Dock and app switcher | **Handoff** in the app switcher | "Move here?" sheet |
| Quick access | Tray flyout, taskbar **jump list** | `MenuBarExtra`, Dock menu, Control Center control | Control Center control, widgets | Control Center control, Lock Screen widget, Action button | Quick Settings tile, launcher shortcuts, home-screen widget |
| Ask by voice or search | `oyna://` links from Start search and jump list | Spotlight, Siri and Shortcuts (App Intents) | Same as Mac | Same as Mac | Launcher shortcuts, Assistant through app actions |
| Send a file | Share sheet "Send to Oyna" | Share menu | Share sheet | Share sheet | Share sheet, direct share to a device |
| Feel | Sounds | Sounds, trackpad haptics | Sounds, haptics, Pencil haptics | Sounds, haptics | Sounds, haptics |

Honest limits: the iPhone and iPad cannot be controlled (Apple), and they
cannot cast to a room. A Windows share target and Windows widgets need package
identity (MSIX or a sparse package), so they arrive with the Store build.
Windows has no general haptics.

## 9. More magic still to add

These were missing from the first draft.

1. **Scan to pair.** On a phone, scanning the QR code on the first device's
   screen pairs the two with no code to compare. The camera is the second
   channel: the QR carries a one-time offer secret and the first device's key
   hash, expires after two minutes, and only works once. Typing or comparing
   the code stays for devices without a camera. Approved as N8; design in
   [scan-to-pair.md](scan-to-pair.md).
2. **Apple Handoff for sessions.** A session on the Mac advertises itself as an
   `NSUserActivity`; the iPad shows the Oyna Handoff icon and continues the same
   session in one tap. Android and Windows get the "Move here?" sheet (F9).
3. **Quick access from the system.** One tap from outside the app on every
   platform: jump list and tray on Windows; Control Center controls and widgets
   on Apple; Quick Settings tile, launcher shortcuts and a Glance widget on
   Android. Each lists your two most recent devices and the last room.
4. **Voice and search.** App Intents on Apple ("Open Mac mini", "Stop sharing"),
   launcher shortcuts on Android, `oyna://` links on Windows. Every intent
   maps to an action that already exists; none skips consent.
5. **Live thumbnails that cost nothing.** Device cards refresh a small
   thumbnail every few seconds, only for trusted devices on mains power and
   only while the Devices view is on screen.
6. **Sound and haptics on every platform.** The five brand sounds everywhere;
   haptics through Core Haptics (iPhone, iPad), `NSHapticFeedbackManager` (Mac
   trackpads) and `HapticFeedbackConstants` (Android) for pairing success, a
   trackpad click, a magnifier tick and Stop.
7. **Big screens.** Android tablets, foldables and panels get a navigation rail
   and two-pane Devices; iPad supports Stage Manager and an external display;
   Windows sessions work with Snap layouts.
8. **The same languages everywhere.** iPhone, iPad and Android ship English,
   Russian, Uzbek and Spanish today; the Mac ships English only, and the
   Windows app has no string resources. All four reach the same four languages.
9. **Accessibility parity.** VoiceOver, TalkBack and Narrator read every moment
   in the table; every moment has a keyboard path on desktop and iPad.
10. **Colour on Android.** Material You can tint apps from the wallpaper. Oyna
    keeps Firuza by default (one brand), with dynamic colour as a setting
    (decision N9).

## 10. Brand alignment work

- **Done in this change:** the Twin Shutters mark in the Android header
  (replaces the two-bar mark), the Windows executable and tray icon
  (`Oyna.ico`), and the macOS app icon (`AppIcon.icon` from
  `assets/brand/oyna/platforms/apple/`).
- **Accent colour (N1, Firuza), done in this change:**
  - Android: ivory and Night palette in `res/values*/colors.xml`, Firuza
    overlay buttons and pairing digits.
  - iPhone and iPad: `Color.oynaAccent` in `OynaBrand.swift`.
  - Mac: an `AccentColor` asset, used while the system accent is Multicolor.
  - Windows: `SystemAccentColor*` overrides in `App.xaml`.
- **Fonts:** the vision says Onest everywhere. Native apps currently use system
  fonts. Proposal: system fonts for body text (SF Pro, Segoe UI Variable,
  Roboto Flex) so Dynamic Type and accessibility come for free, and Onest only
  for the wordmark and large titles.

## 11. Order of work

1. Word list and the three-place shape (§3, §4) in all four apps: mostly
   deletions and moves. The highest value per hour.
2. Device cards with live thumbnails and pre-connect (F3).
3. Pairing and consent sheets (F2, F5) with the emblems.
4. Session control (F7) per platform.
5. Tray flyout and `MenuBarExtra` popover replacing long menus.
6. Android to Jetpack Compose with M3E (today it builds views by hand in
   `Activity.addView`), together with the Rust viewer move (Phase 2 D2).
7. iPhone and iPad onto the shared core and Phase 0 pairing.
8. Casting (F6, F11) with Phase 2 track A.
9. Quick access, voice and search, share targets (§9 items 3, 4) on all
   platforms in one release.
10. Scan to pair and Apple Handoff (§9 items 1, 2), after N8.
11. Windows and Mac string tables for the four languages.

## 12. Decisions for the owner

- [x] **N1 Accent colour: Firuza turquoise** (owner, 2026-11-04). The four
      native apps use `#0E7872` / `#55C6BE`; the sage/olive in `DESIGN.md`
      stays only for the Tauri app until it is retired.
- [ ] **N2** The word list in §3 is binding, checked in review.
- [x] **N3 One shared layout** (owner, 2026-12-22): three places (Devices, This
      device, Settings) and the rest of §4. Replaces the earlier proposal that
      made Session a place and Settings a sheet.
- [ ] **N4** Android moves to Jetpack Compose with Material 3 Expressive.
- [ ] **N5** System fonts for body text, Onest for the wordmark and titles.
- [ ] **N6** Developer details hidden behind Option-click and a developer toggle.
- [ ] **N7** Website comparison with Parsec using only measured numbers.
- [x] **N8 Scan to pair** (owner, 2026-11-04): a camera scan of the QR replaces
      the code comparison for your own devices. Design:
      [scan-to-pair.md](scan-to-pair.md).
- [ ] **N9** Android keeps Firuza by default; wallpaper colour is an option.
- [ ] **N10** The equal-platform rule in §8 is a release gate.
