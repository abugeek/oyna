# Application icon source

The icons use the Oyna "Twin Shutters" mark. Every file is generated from vector sources in `assets/brand/oyna/`; no image-generation model produced them. See `assets/brand/oyna/GUIDELINES.md` for usage rules.

1. `assets/brand/oyna/source/build_logo.py` draws the logo masters (`oyna-symbol.svg`, the 16-px grid cut `oyna-symbol-small.svg`, and others).
2. `assets/brand/oyna/source/build_app_icons.py` builds three 1024-px app-icon masters in `assets/brand/oyna/app-icons/`:
   - `app-icon-macos.svg`: padded tile on Apple's icon grid
   - `app-icon-desktop.svg`: near full-size tile for Windows and Linux
   - `app-icon-square.svg`: full-bleed square for iOS and Android, which mask it themselves
3. The Tauri CLI renders each master:

```powershell
python assets/brand/oyna/source/build_app_icons.py assets/brand/oyna assets/brand/oyna/app-icons
foreach ($k in 'macos','desktop','square') { & './ui/node_modules/.bin/tauri.cmd' icon "assets/brand/oyna/app-icons/app-icon-$k.svg" --output ".tmp/oyna-icons/$k" }
```

Copy the results into this folder:
- PNGs and `Square*Logo.png`: from `desktop`
- `icon.icns`: from `macos`
- `android/` and `ios/`: from `square`. Set `android/values/ic_launcher_background.xml` to `#0E7872`.
- The same iOS PNGs also go to `docs/ios-client/Sources/Resources/Assets.xcassets/AppIcon.appiconset/`.

`icon.ico` is assembled by hand so small sizes stay sharp:
- 16 px and 32 px are rendered from `oyna-symbol-small.svg` (16-px grid).
- 24 px is rendered from `oyna-symbol-24px.svg` (24-px grid).
- 48, 64 and 256 px are rendered from `app-icon-desktop.svg`.

Each entry is stored as PNG inside the ICO. Rebuild the native application to update embedded icons.
