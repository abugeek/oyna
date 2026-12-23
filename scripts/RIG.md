# Rig settings

The rig scripts no longer carry the test machines' addresses, names or device
ids. Set these in the environment of the machine that runs the script. A
script that needs one of them and doesn't find it stops and names it.

| Variable | What it holds | Used by |
|---|---|---|
| `OYNA_MAC_HOST` | The Mac host's LAN address | `rig-e2e-full.py`, `android-stream-probe.py`, `test-android-back-to-back.py`, `test-cross-host-motion.py`, `test-ipad-back-to-back.py`, `reconnect-test.ps1`, `windows-app/scripts/connect-rig.ps1`, `windows-app/scripts/pair-rig.ps1`, `viewer` example `device_probe` |
| `OYNA_WIN_HOST` | The Windows PC's LAN address | `test-cross-host-motion.py`, `ios-client/run-device.sh` (when no HOST argument is given), `rig-e2e-full.py` (only when it can't detect the address), `host-ffi` example `mac_viewer_probe` |
| `OYNA_ANDROID_HOST` | The Android phone's LAN address, when the phone is the host | `pair-and-test-android.py`, `test-android-to-mac-back-to-back.py`, `win-open-android.ps1`, `win-to-android-reconnect.ps1` |
| `OYNA_ANDROID_SERIAL` | The phone's adb serial | `rig-e2e-full.py` |
| `OYNA_IPAD_UDID`, `OYNA_IPHONE_UDID` | The iPad's and iPhone's device ids | `rig-e2e-full.py` (unless `--skip-ios`), `test-ipad-back-to-back.py` |
| `OYNA_MAC_SSH` | The ssh alias for the Mac (default `macmini-lan`) | `rig-e2e-full.py` |
| `OYNA_WIN_SSH` | The ssh alias for the Windows PC | `test-cross-host-motion.py` |
| `OYNA_CLIENT_HOST` | The ssh alias for the Windows PC (or pass `--no-client`) | `soak-session.sh` |
| `HOST` | The host address the iPhone connects to | `smoke-ios-real-device.sh` |

On the Windows PC, scripts that run as scheduled tasks read the user's
environment, so set the values there once, for example
`setx OYNA_MAC_HOST <mac-address>`.

The screen-capture scripts (`capture-oyna.ps1`, `win-capture.ps1`,
`win-capture-oyna-windows.ps1`) now save to `%TEMP%` or `%USERPROFILE%` when
no path is given.

The Android app connects to `127.0.0.1:5901` when it is launched without a
`host` extra, and a new host on iPhone or iPad starts at `127.0.0.1`. Pass the
host's address as before.
