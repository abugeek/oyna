# Oyna brand sources

Every logo, icon and print file in `assets/brand/oyna` is generated from code in this folder. To change the logo, change the numbers here and rebuild. Don't edit the generated files by hand, or the next rebuild overwrites the edit.

## Where to change things

| You want to change | Edit |
|---|---|
| Logo geometry: frame, seam, O, small-size cuts | `CUTS` in `build_logo.py` |
| Wordmark letters, weight, spacing | `W`, `T/B/D`, `RO/RI`, `letter_*`, `LETTERS` in `build_logo.py` |
| Colours | the colour constants at the top of `build_logo.py` |
| Lockup proportions | `LOCKUP_*`, `STACK_*` in `build_logo.py` |
| App-icon tile size and corner radius | `icons` in `build_app_icons.py` |
| Liquid Glass look: layers, glass, shadow, dark and tinted fills | `apple_icon()` in `build_platform_assets.py` |
| Platform sizes and which cut each size uses | `windows_assets()`, `linux_assets()`, `android_assets()` |

## Rebuild

Needs Python 3 and Chrome or Edge. No Python packages.

```bash
cd assets/brand/oyna/source
python build_logo.py ..
python build_app_icons.py .. ../app-icons
python build_platform_assets.py .. --install
```

`--install` copies the icons into the app projects:
- `src-tauri/icons/icon.ico`, `icon.icns` and `AppIcon.icon`
- `docs/ios-client/Sources/Resources/AppIcon.icon`
- `android-client/.../drawable/ic_stat_orchardpane.xml`

Then rebuild the Tauri PNG set and the Android launcher vectors. `src-tauri/icons/PROVENANCE.md` has the commands.

### On a Mac: the macOS `.icns` fallback

`platforms/apple/AppIcon.icns` (macOS 13–15) is rendered by Apple's own tool from `AppIcon.icon`, so it only rebuilds on a Mac with Xcode:

```bash
xcrun actool platforms/apple/AppIcon.icon --compile /tmp/icon --platform macosx \
  --minimum-deployment-target 13.0 --app-icon AppIcon --output-partial-info-plist /tmp/icon.plist
cp /tmp/icon/AppIcon.icns platforms/apple/AppIcon.icns
```

To preview the Liquid Glass icon in every appearance (Default, Dark, TintedLight, TintedDark, ClearLight, ClearDark):

```bash
"/Applications/Xcode.app/Contents/Applications/Icon Composer.app/Contents/Executables/ictool" \
  platforms/apple/AppIcon.icon --export-image --output-file dark.png \
  --platform iOS --rendition Dark --width 512 --height 512 --scale 1
```

You can also open `AppIcon.icon` in Icon Composer and fine-tune the glass there. If you do, copy the changed `icon.json` settings back into `apple_icon()`, or the next rebuild undoes them.

## Files for designers

Open these in Figma, Illustrator, Affinity or Inkscape:
- `../editable/*-layers.svg`: named layers (Shutters, Centre O, Wordmark with one path per letter), plus hidden Construction and Clear-space guide layers.
- `../print/*.pdf`: vector PDFs. Colours are RGB; ask the printer to convert to CMYK, or to the Pantone match in `GUIDELINES.md`.
- `../tokens/`: colours as design tokens (`.tokens.json`, W3C format) and CSS custom properties.
- `../platforms/apple/AppIcon.icon`: the Icon Composer document.

No `.ai` or `.eps` files are included. Illustrator opens the SVG and PDF files with paths and layers intact.
