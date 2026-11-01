# Setting up a headless Mac mini

This is the one-page flow from a new Mac mini with no monitor to a Mac that
Oyna reaches after every restart. It assumes macOS 27 and the Oyna Host app.

## 1. Make the Mac reachable once

- Connect the Mac to Ethernet if you can. Wi-Fi works, but Ethernet is what
  makes wake-on-LAN reliable.
- On the Mac (once, with a keyboard or over SSH):
  System Settings > General > Sharing > **Screen Sharing** on.
  Over SSH the same switch is:
  `sudo launchctl enable system/com.apple.screensharing` then
  `sudo launchctl kickstart -k system/com.apple.screensharing`.
- Note the Mac's Local Host Name on the same page. It is published on the
  network by macOS itself; rename it if it contains a person's name.

## 2. Reach it from the Windows PC with any VNC viewer

Oyna does not ship a VNC client. Any viewer works for this one-time step:

- Apple's Screen Sharing authentication uses the Mac account's password.
- Viewers without it need **VNC viewers may control screen with password**
  turned on in the Screen Sharing options; the guide names no specific viewer
  on purpose.

Open `vnc://<the Mac's address>` and sign in. Everything below happens inside
that window.

## 3. Install Oyna Host and grant the two permissions

1. Copy `Oyna Host.app` to `/Applications` and open it.
2. The onboarding window explains and asks for **Screen Recording** and
   **Accessibility**. Grant both in System Settings > Privacy & Security.
3. Leave **Start Oyna Host when I sign in** on so it runs after a restart.

The menu bar shows "Serving on port 5901" and "Permissions granted" when it is
ready.

## 4. Allow access at the login window (recommended)

The login-window helper runs in its own root-owned identity in
`/Library/Application Support/Oyna/loginwindow`; the app reaches it through a
privileged daemon that accepts only a signed Oyna Host app.

1. Open the Oyna Host menu and turn on **Allow access at the login window**.
2. macOS asks you to approve the item in System Settings > General > Login
   Items; the app offers to open that page.
3. Approve it, then turn the switch on again. The menu says "The Mac can be
   reached at the login window".
4. Pair the Windows device with **Pair a Device…** (compare the six digits and
   the four shapes on both screens) while you are signed in. The pairing is
   shared with the login-window helper automatically.

After a restart or sign-out the Windows app lists the Mac as "At the login
window"; connecting shows the login screen, and after you sign in the session
returns to your desktop.

## 5. Energy and FileVault

- **Wake for network access** must be on for a sleeping Mac to answer. The Oyna
  Host menu shows its state and offers **Allow waking from the network** (one
  admin action).
- **FileVault** asks for the password at the Mac after a power loss or a hard
  restart. That cannot be done remotely. For a planned restart, run
  `sudo fdesetup authrestart` from a terminal and the Mac reboots with the disk
  already unlocked.
- **Prevent automatic sleeping when the display is off** (Energy settings) is a
  reasonable choice for a Mac mini that is only used remotely.

## 6. Turn Screen Sharing off again

Once Oyna is paired and serving, Screen Sharing is no longer needed. You can
turn it off in Sharing settings; Oyna keeps its own port (5901, and 5902 for
the login window) and does not depend on it.

## If something does not work

| Symptom | What to check |
|---|---|
| The Mac is not in the Windows app's list | Same network? Local Network permission granted to the app? Try the address `vnc://` used above; the menu bar shows the port. |
| "The Mac is at the login window, but Oyna needs permission there" | The helper could not capture. Sign in, open the app, re-grant Screen Recording to Oyna Host, then sign out and try again. |
| The switch says "Approve in Login Items" | The daemon is not approved yet. System Settings > General > Login Items; then toggle again. |
| The Mac is asleep and the list is empty | Wake for network access must be on, and Ethernet is the reliable path. Apple TV/HomePod sleep proxies can also wake a Wi-Fi Mac. |
| "This host is running an old, insecure version" | The Mac's Oyna Host predates device TLS. Update it; plaintext sessions are refused by design. |
