# Oyna for Windows (WinUI 3)

The Windows viewer: a tray app that discovers Macs on the LAN, pairs by
comparing a code and emblem, and opens one native window per session. The
protocol lives in Rust; this project is the shell.

## What it is

- `Oyna.WinUI/Oyna.WinUI.csproj` — unpackaged WinUI 3 on .NET 8. Tray icon,
  single instance, device list, pairing window, session window.
- `crates/oyna-win-ffi` (in the repository root) — the C ABI it loads:
  discovery, this device's identity, sessions, input, clipboard/notices and
  the native presenter. The header is
  `crates/oyna-win-ffi/include/oyna_win_ffi.h`; layout is pinned by tests.
- `crates/win-presenter` — the D3D11 + Media Foundation presenter (shared with
  the Tauri app). The presenter's popup also receives pointer/key input, so
  the shell never maps a key.

## Build (Windows, x64)

```powershell
# From the repository root. Requires the MSVC toolchain, .NET 8 SDK,
# Visual Studio 2022+ with the Windows App SDK workload, and the
# Windows App Runtime installed (or publish self-contained).
cargo build -p oyna-win-ffi --release
Copy-Item target\release\oyna_win_ffi.dll `
  windows-app\Oyna.WinUI\bin\x64\Release\net8.0-windows10.0.19041.0\ -Force
dotnet build windows-app\Oyna.WinUI.sln -c Release
```

Run `windows-app\Oyna.WinUI\bin\x64\Release\net8.0-windows10.0.19041.0\Oyna.WinUI.exe`.

## Use

1. Open Oyna on the Mac and choose **Pair a Device…**.
2. On Windows, the Mac shows up under **Devices → Nearby**. Click its card and
   compare the six digits and four-slot emblem. Answer **Yes, They Match**,
   then approve the Windows Hello prompt (that is how the host is written to
   this PC's trust store).
   An offer lasts **two minutes** and works **once**. If pairing reports that
   the Mac closed the connection, the offer expired or was already used:
   choose **Pair a Device…** on the Mac again and retry within two minutes.
3. The Mac moves to **Your devices**; click its card to open it. Right-click a
   nearby card → **Help someone (view only)**, or the **Help someone** button on the Devices page, asks the other side for one-time,
   view-only access. **Settings → Advanced** opens a device by address, with a
   long code for older hosts, and pins the picture format (codec).

The window has two places, **Devices** and **This PC** (the share switch and
trusted devices), plus **Settings**; see `docs/design/native-experience.md` §4.

Audio is 48 kHz stereo PCM through a WinUI `AudioGraph`; Opus waits for the
native player in plan 04. Release builds exclude the video surface from screen
capture (privacy); a **debug** DLL accepts `OYNA_PRESENTER_CAPTURABLE=1` for
the QA rig.

## Drop, Show my screen here and the clipboard

While Oyna runs, this PC takes files from My Devices, and asks first for Saved
ones (**This PC → Receiving**). They land in `Downloads\Oyna`. To send, use
**Send files** on a card, swipe the card to the right, or drop files on it. Show
my screen here asks the other device, turns sharing on here if it is off, and
opens there. `DropCenter.cs` and `DropWindow.xaml` are the shell of it; the
rules, the drawing and the sounds are in `crates/drop` and
`crates/oyna-win-ffi/src/drop*`.

In a session with one of My Devices the clipboard follows the window: coming back
to it sends what was copied here, leaving it gets what was copied there, text or
a picture.

`scripts/try-app.ps1` opens two copies of the app on one desktop and tries all of
this; CI runs it on every pull request and keeps its screenshots.

## Package

```powershell
$env:PATH += ";$env:USERPROFILE\.dotnet\tools"   # vpk
dotnet tool install --global vpk
powershell -File windows-app\scripts\release-windows.ps1 -Unsigned -Channel beta
```

`dist/windows` gets `Oyna-beta-Setup.exe`, the portable zip and
`SHA256SUMS`. A real release needs `WINDOWS_CERT_THUMBPRINT`; the script
refuses to build without a signature unless `-Unsigned` is passed.

## Rig scripts

`scripts/pair-rig.ps1`, `connect-rig.ps1`, `input-rig.ps1`,
`close-session.ps1` and `probe-desktop.ps1` drive the app through UI
Automation from a scheduled task running in the interactive session. They are
how the ledger's rig numbers were taken. Pass `-TargetAddress host:port` and
`-AuthMode device|oneoff`; `-KeepExisting` opens a second window.
