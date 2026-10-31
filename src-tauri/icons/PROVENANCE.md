# Application icon source

These icons use the Oyna "Twin Shutters" mark. Every file is generated from code in `assets/brand/oyna/source/`; no image-generation model produced them. Usage rules are in `assets/brand/oyna/GUIDELINES.md`, and how to change the logo is in `assets/brand/oyna/source/README.md`.

| File | Made by |
|---|---|
| `icon.ico` | `build_platform_assets.py --install`: pixel-grid cuts at 16/24/32 px, the tile at 48/64/256 px |
| `AppIcon.icon` | `build_platform_assets.py --install`: Icon Composer document (Liquid Glass, macOS 26+) |
| `icon.icns` | `actool` on a Mac, from `AppIcon.icon`; the fallback for macOS 13–15 |
| PNGs, `Square*Logo.png`, `android/`, `ios/` | Tauri CLI, from the app-icon masters (below) |

Tauri compiles `AppIcon.icon` into `Assets.car` when it bundles for macOS, and keeps `icon.icns` as the fallback. Both are listed in `bundle.icon` in `tauri.conf.json`.

## Rebuild

```powershell
cd assets/brand/oyna/source
python build_logo.py ..
python build_app_icons.py .. ../app-icons
python build_platform_assets.py .. --install
cd ../../../..
foreach ($k in 'desktop','square') { & './ui/node_modules/.bin/tauri.cmd' icon "assets/brand/oyna/app-icons/app-icon-$k.svg" --output ".tmp/oyna-icons/$k" }
```

Copy from the Tauri output into this folder:
- `*.png` and `Square*Logo.png`: from `desktop`. Don't take `icon.ico` or `icon.icns`; those come from the brand build.
- `android/` and `ios/`: from `square`. Set `android/values/ic_launcher_background.xml` to `#0E7872`.

Rebuild the native application to update the embedded icons.
