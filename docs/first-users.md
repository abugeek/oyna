# Oyna — first-user guide (internal pilot)

This is for the first small group using Oyna: one **Mac** that is shared and
one **Windows PC** that views and controls it. `Oyna Host` runs on the Mac;
`Oyna` (the WinUI app) runs on the PC. Both must be on the same network.

The pilot builds are **not code-signed yet**, so macOS and Windows will warn the
first time. That is expected; the steps below say how to get past the warning.

## 1. Install Oyna Host on the Mac

1. Open `OynaHost-<version>.dmg` and drag **Oyna Host** onto **Applications**.
2. The first launch is blocked by Gatekeeper:
   - Right-click **Oyna Host** in Applications → **Open** → **Open** again, or
   - System Settings → **Privacy & Security** → scroll down → **Open Anyway**.
   - If macOS still refuses: `xattr -dr com.apple.quarantine "/Applications/Oyna Host.app"`
     in Terminal, then open it.
3. The welcome window explains the two permissions. Grant both:
   - **Screen Recording** — sends this Mac's screen to viewers.
   - **Accessibility** — lets an allowed viewer move the pointer and type.
   After granting, quit and reopen Oyna Host if the window asks you to.
4. Leave **Start Oyna Host when I sign in** on.
5. Optional but recommended: open the Oyna menu (the screen icon in the menu
   bar) and turn on **Allow access at the login window**, so the Mac is still
   reachable after a restart or while nobody is signed in. macOS asks for your
   password once while installing it.
6. **FileVault:** after a power loss or restart, FileVault asks for the password
   at the Mac before Oyna can start. That cannot be done remotely. A planned
   restart can type it once with `sudo fdesetup authrestart`.

## 2. Install Oyna on the Windows PC

1. Run `Oyna-beta-Setup.exe`.
2. SmartScreen says *Windows protected your PC*: **More info** → **Run anyway**.
   (The pilot build is unsigned.)
3. The installer adds Start Menu and Desktop shortcuts. Start **Oyna**.
4. Leave the default **Sign in as: This device (already paired)** until you
   have paired.

## 3. Pair once

1. On the **Mac**: Oyna menu → **Pair a Device…**. A window with a six-digit
   code and four colored shapes opens; it is valid for two minutes.
2. On the **PC**: select the Mac in the list (or type its address) and press
   **Pair…**.
3. Both screens show a code and four shapes. **Compare them**: the digits must
   match (read them aloud) and the shapes must be in the same order and colors.
4. Press **Pair** on the Mac and **Codes match, accept pairing** on the PC.
5. The PC says *Paired with …*. Select the Mac and press **Connect**.

After this, the PC connects without a prompt. The Mac shows a floating banner
with **Pause** and **Stop** while someone is watching.

## Using a session

- **Pause** keeps the last frame; **Resume** brings the stream back.
- **Stop** ends the session; the PC returns to the computer list.
- Drag a file from the PC onto the session window to send it to the Mac; it
  lands in `~/Downloads/Oyna` and is quarantined.
- Clipboard copy/paste works in both directions (⌘C/⌘V on the Mac,
  Ctrl+C/Ctrl+V on the PC).
- An **unknown device** gets a consent prompt, ten seconds of view-only time,
  and a separate per-file prompt; it is never saved unless someone pairs it.
- To remove a device: Oyna menu → **Trusted Devices…** → Revoke. macOS asks for
  your password (this Mac mini has no Touch ID sensor).

## Troubleshooting

| Symptom | Try |
|---|---|
| The Mac is not in the PC's list | Both on the same network; press **Refresh**; or type the Mac's address (`System Settings → Network`). A guest Wi-Fi that blocks mDNS will need the address. |
| `AccessDenied` on connect | The device was revoked. Pair again (step 3). |
| "That computer is running an old, insecure version" | Update the Mac app from the latest DMG. |
| Black or frozen screen | Screen Recording is missing on the Mac. Oyna menu shows **Permissions** and a **Grant Screen Recording…** button. |
| Pointer or typing does nothing | Accessibility is missing on the Mac. Oyna menu → **Grant Accessibility…**. |
| No sound from the Mac | Known pilot limitation: on macOS 27.2 the system-audio tap stops after about 1.3 s while the screen continues. The video is unaffected. |
| The picture is soft after scrolling stops | The still frame arrives within ~0.5 s; text at 13 px is still softer than the local screen at the default window size. |
| The Mac sleeps and cannot be reached | Open the Oyna menu and check **Wake for network access**; enable it. |

## Diagnostics

Both apps have **Copy diagnostics**:

- **Mac:** Oyna menu → **Copy Diagnostics…** (state, permissions, log paths and
  the last 30 lines of the host log).
- **PC:** the **Copy diagnostics** button under the computer list (version, OS,
  state, log paths and the recent error lines).

Paste the text into a message when something goes wrong. Nothing is uploaded.

Logs live at:

- Mac: `~/Library/Logs/Oyna Host/host.log` and `engine.log`
- PC: `%LOCALAPPDATA%\Oyna\logs\winui.log`

## Known pilot limitations

- Unsigned builds (SmartScreen/Gatekeeper warnings).
- No automatic updates: install a newer DMG or `Setup.exe` over the old one.
  Pairing and the device identity survive, including the PC's record.
- macOS system audio stops after ~1.3 s on macOS 27.2 (OS bug, tracked).
- Text sharpness is measured against a 1:1 pixel grid the 1440p panel cannot
  provide at the default window size (see the phase report).
- Revoke takes effect when the password prompt returns; a reconnect that lands
  while the prompt is still open succeeds.

## What to send back

During the pilot week, note: what you did, what Oyna said (screenshot or the
diagnostics text), and whether the Mac was reachable at the login window and
after a restart. That is the input for the 2026-11-09 close-out.
