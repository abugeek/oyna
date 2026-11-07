# Oyna — first-user guide (internal pilot, 0.3.4)

This pilot has **one app per platform**, and each app can both **share its own
screen** and **view another computer**. Install Oyna on the Mac and on the PC;
which direction you use is a choice inside the app, not a different download.

The builds are **not code-signed yet**, so macOS and Windows warn the first
time. That is expected; the steps below say how to get past the warning.

## 1. Install on the Mac

1. Open `Oyna-0.3.4.dmg` and drag **Oyna** onto **Applications**.
2. The first launch is blocked by Gatekeeper:
   - Right-click **Oyna** in Applications → **Open** → **Open** again, or
   - System Settings → **Privacy & Security** → scroll down → **Open Anyway**.
   - If macOS still refuses: `xattr -dr com.apple.quarantine "/Applications/Oyna.app"`
     in Terminal, then open it.
3. The welcome window explains the two permissions. Grant both:
   - **Screen Recording** — needed only when this Mac shares its screen.
   - **Accessibility** — needed only when someone controls this Mac.
4. Leave **Start Oyna when I sign in** on.
5. **FileVault:** after a power loss or restart, FileVault asks for the password
   at the Mac before Oyna can start. That cannot be done remotely.

## 2. Install on the Windows PC

1. Run `Oyna-Setup.exe`.
2. SmartScreen says *Windows protected your PC*: **More info** → **Run anyway**.
3. The installer adds Start Menu and Desktop shortcuts. Start **Oyna**.
   It does not add itself to Windows startup yet, so start it after signing in.
   The installer carries the .NET 8 and Windows App SDK runtimes inside it;
   there is no separate runtime to install first.
4. The app keeps `oyna-win-host.exe` beside itself. That helper is the screen
   capture worker; do not delete or move it.

## 3. Share this Mac, view it on the PC

1. On the **Mac**: Oyna menu → **Pair a Device…**. A window with a six-digit
   code and four colored shapes opens; it is valid for two minutes.
2. On the **PC**: the Mac appears under **Devices → Nearby** by itself.
   Click its card. (If it never appears: **Settings → Advanced**, type its
   address and press **Add…**.)
3. Both screens show a code and four shapes. Compare them: the digits must
   match and the shapes must have the same order and colors.
4. Press **Pair** on the Mac and **Yes, They Match** on the PC.
5. The Mac moves to **Your devices**. Click its card to open it.

## 4. Share this PC, view it on the Mac

1. On the **PC**: open **This PC** in the left column and turn **Share this
   PC** on. A device you haven't added has to ask first: Oyna shows a full
   sheet, "A device you haven't added wants to see your screen", with
   **Allow Viewing** and **Don't Allow** (**Allow Control Too** appears after
   ten seconds). That sheet is the protection, not an error. While someone
   watches, a small banner at the top of the screen has **Pause** and
   **Stop**.
2. Under **Trusted devices**, press **Allow a new device…**. This opens the
   two-minute pairing offer.
3. On the **Mac**: Oyna menu → **Devices…**, press **Refresh**, select the PC,
   and press **Pair…**.
4. The PC shows **Add <the Mac's name>?** with the six digits and four
   shapes. Compare them with the Mac and press **Yes, They Match** on both.
   The PC asks for **Windows Hello (PIN)** once, to save the Mac as a trusted
   device.
5. Back in **Devices…**, select the PC and press **Connect**. The session
   window shows the PC screen; the pointer, keyboard and wheel go to the PC.

Both directions can run at the same time: the Mac can share its screen while
its Devices window is watching the PC, and the PC can keep its viewer open
while sharing.

## Using a session

- **Pause** keeps the last frame; **Resume** brings the stream back.
- **Stop** ends the session; the viewer returns to its window.
- **Mac viewer:** ⌘-shortcuts are sent to the remote computer, so ⌘C/⌘V act
  there. The host's clipboard arrives in this Mac's clipboard, and the host's
  audio plays on this Mac (48 kHz stereo).
- **Windows viewer:** drag a file onto the session window to send it to the
  Mac; it lands in `~/Downloads/Oyna` and is quarantined. Clipboard copy/paste
  works in both directions.
- **Windows sound:** the host captures the endpoint that actually renders the
  mix. If a virtual mixer (SteelSeries Sonar, NVIDIA Broadcast, VoiceMeeter)
  is the Windows default, Oyna finds the physical device behind it instead of
  recording silence; the endpoint name is in the PC's `ffi.log`.
- An **unknown device** gets a consent prompt, ten seconds of view-only time,
  and a separate per-file prompt; it is never saved unless someone pairs it.
- To remove a device: Mac menu → **Trusted Devices…** → Revoke. The PC's
  **This PC** page shows how many devices it trusts; removing one there is not
  built yet. On the PC's **Devices** page, right-click a card →
  **Remove from this list** forgets the card only. macOS asks for your password
  (this Mac mini has no Touch ID sensor).

## Troubleshooting

| Symptom | Try |
|---|---|
| The Mac is not on the PC's Devices page, or the PC is not in the Mac's Devices window | Both on the same network; the lists update by themselves every few seconds. Otherwise type the address (PC: **Settings → Advanced**; Mac: `System Settings → Network` shows it). A guest Wi-Fi that blocks mDNS needs the address. |
| `AccessDenied` on connect | The device was revoked. Pair again. |
| "That computer is running an old, insecure version" | Update the other app from the latest installer. |
| Black or frozen screen on the PC viewer | Screen Recording is missing on the Mac. Oyna menu shows **Permissions** and a **Grant Screen Recording…** button. |
| Person at the PC cannot be controlled | On the Mac, grant **Accessibility**; the menu shows **Grant Accessibility…** when missing. |
| PC viewer keeps saying it is reconnecting | The Mac slept or lost Wi-Fi. Open the Oyna menu and check **Wake for network access**. |
| Mac Devices window connects but shows black | Report it with **Copy Diagnostics** from both apps. The Windows host now captures with Windows Graphics Capture and ships `oyna-win-host.exe` for it; a missing helper is named in the PC's `winui.log`. |
| PC asks for Windows Hello when pairing | Expected: saving a new trusted device needs the PC user's approval once. |
| The Mac sleeps and cannot be reached | Open the Oyna menu and check **Wake for network access**; enable it. |

## Diagnostics

Both apps can copy a short report:

- **Mac:** Oyna menu → **Copy Diagnostics…** (state, permissions, log paths and
  the last 30 lines of the host log).
- **PC:** **Settings → Help → Send a report…** (version, OS, state, log paths
  and the recent error lines).

Paste the text into a message when something goes wrong. Nothing is uploaded.

Logs live at:

- Mac: `~/Library/Logs/Oyna/host.log` and `engine.log`
- PC: `%LOCALAPPDATA%\Oyna\logs\winui.log` and `ffi.log`

## Known pilot limitations

- Unsigned builds (SmartScreen/Gatekeeper warnings).
- No automatic updates: install a newer DMG or `Setup.exe` over the old one.
  Pairing and the device identity survive.
- Windows does not start Oyna automatically yet; the Mac app does (menu bar →
  **Start when I sign in**).
- File drop from the Mac viewer is not wired yet; the Windows viewer can send
  files to the Mac.
- When the **Mac is the host**, its system audio stops after ~1.3 s on
  macOS 27.2 (an OS bug, tracked). Sound played on a Windows host reaches the
  Mac viewer normally.
- The product is named **Oyna** on every platform; internal paths such as the
  macOS bundle id stay `dev.oyna.hostapp` so permissions and pairing survive.
- Text sharpness is measured against a 1:1 pixel grid the 1440p panel cannot
  provide at the default window size (see the phase report).
- Revoke takes effect when the password prompt returns; a reconnect that lands
  while the prompt is still open succeeds.

## What to send back

During the pilot week, note: what you did, what Oyna said (screenshot or the
diagnostics text), which direction you used (Mac→PC or PC→Mac), and whether
the Mac was reachable at the login window and after a restart. That is the
input for the close-out.
