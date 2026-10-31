# Oyna — logo guidelines

## 1. The logo

**Twin Shutters.** Two mirror-image halves of one window close around a shared **O**. *Oyna* means window and mirror; each half holds half of the O, the way each paired device holds half of the trust. The square module echoes the brick tilework (banna'i) of Samarkand.

| Version | File | Use |
|---|---|---|
| Horizontal (primary) | `oyna-horizontal.svg` | Website header, README, store listings, documents |
| Stacked | `oyna-stacked.svg` | Square spaces: splash screens, stickers, social cards |
| Symbol | `oyna-symbol.svg` | App icon art, avatars, anywhere the name is already nearby |
| Symbol, small sizes | `oyna-symbol-small.svg` | **Below 48 px**: favicons, tray/menu-bar icons, notifications |
| Wordmark | `oyna-wordmark.svg` | Only when the symbol is already on screen |
| On dark | `*-reversed.svg` | Dark backgrounds (shapes are slightly thinner to stay balanced) |
| One colour | `horizontal/`, `stacked/`, `symbol/` → `-black`, `-white`, `-mono-0e7872` | One-ink print, engraving, embroidery |
| App icon | `symbol/oyna-symbol-app-icon.svg` (+ PNG 64–1024) | Store and OS icons |
| Web icons | `web/` (favicon.ico/svg/PNG, apple-touch, PWA icons, manifest, `head-snippet.html`) | Website |
| 24 px cut | `oyna-symbol-24px.svg` | Exactly 24 px (Windows taskbar, toolbars): drawn on a 24-px grid |
| App-icon masters | `app-icons/app-icon-{macos,desktop,square}.svg` | Source for every native app icon; see `src-tauri/icons/PROVENANCE.md` |

The small-size version is drawn on a 16-pixel grid (3 px frame, 2 px seam, 6 px O), so it stays sharp at 16, 32 and 48 px. Don't scale the large master down for those sizes.

## 2. Clear space

Keep empty space of at least **1 × F** on every side, where **F** is the thickness of the symbol's frame (¼ of the symbol's width). It scales with the logo.

## 3. Minimum size

| Version | Screen | Print |
|---|---|---|
| Horizontal | 100 px wide | 25 mm wide |
| Stacked | 64 px wide | 16 mm wide |
| Symbol | 16 px (small-size file) | 5 mm |

## 4. Colour

| Name | HEX | RGB | Role |
|---|---|---|---|
| Firuza (turquoise) | `#0E7872` | 14 120 114 | Symbol on light backgrounds; app-icon tile |
| Firuza light | `#55C6BE` | 85 198 190 | Symbol on dark backgrounds |
| Night | `#0C141D` | 12 20 29 | Wordmark on light backgrounds; dark canvas |
| Ganch ivory | `#F4EFE6` | 244 239 230 | Wordmark on dark; mark on the turquoise tile |

These colours match the app's approved colour system (light-mode accent and dark-mode accent).

**Contrast:** Firuza on white 5.3 : 1 · Firuza light on Night 9.0 : 1 · Ivory on Firuza 4.6 : 1.

**Print:** approximate CMYK for Firuza is C88 M22 Y56 K10. Match it on a Pantone bridge guide before the first print run (candidates: 7718 C, 3292 C). These are estimates, not proofed values.

**Approved pairs:**
- Firuza + Night on white or ivory
- Firuza light + Ivory on Night
- Ivory on Firuza
- Black on white
- White on black

On photos, use the one-colour white or black version on a calm area.

## 5. Typography

- The wordmark is custom-drawn geometry (flat terminals, single-storey *a*). Never retype it in a font.
- The app and website use **Onest** (SIL Open Font License), bundled.

## 6. Don'ts

- Don't stretch, rotate, or add shadows, outlines, gradients or glow.
- Don't close the seam or join the two halves of the O. The gap is the idea.
- Don't put the symbol in a circle or any other shape except the app-icon tile.
- Don't change the size or spacing between the symbol and the wordmark in a lockup.
- Don't use colours outside the palette, or put Firuza on a busy background.
- Don't use the large master below 48 px; use the small-size file.

## 7. Source

- All artwork is generated from one script, so the geometry is exact and repeatable. The symbol is a 256-unit square: frame 36–220, frame thickness 46, seam 12, O radius 30.
- Presentation with mockups: `presentation/oyna-board.html` (PNG slides in `presentation/slides/`).
- The browser-tab mockup shows `oyna.com` as a placeholder. Your planned domain is "Oyna Share".
- Trademark: no formal search has been done. Run a professional trademark search and a reverse-image search before launch.
