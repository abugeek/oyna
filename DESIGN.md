---
name: OrchardPane
description: A connection console with charcoal surfaces, sage actions, and native controls.
colors:
  accent: "#a9b998"
  accent-hover: "#c2d2b0"
  on-accent: "#172014"
  canvas: "#222725"
  sidebar: "#202523"
  surface: "#272d2a"
  hover: "#303832"
  text-primary: "#f3f5f1"
  text-secondary: "#c0c7c1"
  text-muted: "#a7b1a9"
  border: "#454e47"
  danger: "#f4b1a8"
  focus: "#c4d9ad"
  light-canvas: "#f3f5ef"
  light-sidebar: "#e9ede4"
  light-surface: "#f9faf7"
  light-hover: "#e3e9dd"
  light-text-primary: "#242b23"
  light-text-secondary: "#44503f"
  light-text-muted: "#576250"
  light-border: "#a9b5a1"
  light-accent: "#496238"
  light-accent-hover: "#385029"
  light-on-accent: "#fff"
  light-danger: "#a6342a"
typography:
  headline:
    fontFamily: '"Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif'
    fontSize: "clamp(30px,3.25vw,52px)"
    fontWeight: 650
    lineHeight: 1.15
    letterSpacing: "-.025em"
  title:
    fontSize: "clamp(23px,2.2vw,34px)"
    fontWeight: 650
    lineHeight: 1.25
    letterSpacing: "-.02em"
  body:
    fontFamily: '"Segoe UI Variable Text", "Segoe UI", system-ui, sans-serif'
    fontSize: "15px"
    lineHeight: 1.5
  label:
    fontSize: "19px"
    fontWeight: 500
rounded:
  compact: "4px"
  control: "6px"
  device: "8px"
  dialog: "12px"
spacing:
  icon-gap: "8px"
  field-gap: "14px"
  row-gap: "16px"
  compact-page: "20px"
  dialog: "28px"
  desktop-page: "44px"
components:
  button-primary:
    backgroundColor: "{colors.accent}"
    textColor: "{colors.on-accent}"
    rounded: "{rounded.control}"
    padding: "8px 15px"
    height: "40px"
  button-primary-hover:
    backgroundColor: "{colors.accent-hover}"
  button-secondary:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.text-primary}"
    rounded: "{rounded.control}"
    padding: "8px 15px"
  button-quiet:
    textColor: "{colors.accent}"
    backgroundColor: "transparent"
    rounded: "{rounded.control}"
  field:
    backgroundColor: "{colors.surface}"
    textColor: "{colors.text-primary}"
    rounded: "{rounded.control}"
    padding: "10px 14px"
  device-row:
    rounded: "{rounded.device}"
    padding: "20px 24px"
---

# Design System: OrchardPane

## Overview

**Creative North Star: "Connection console"**

The user selected the Connection console world and its original split composition. Charcoal green-gray surfaces, off-white system text, muted sage actions, thin separators, outline icons, and an authored two-pane mark define the implemented identity. Broad desktop work areas and native mobile controls express the same system at different densities.

This document records built styles, not a universal cross-platform pixel specification. CSS custom properties in `ui/src/styles.css` govern the web console; `ui/src/design/tokens.ts` also supplies platform-specific session components. Android uses Material 3 resources and components; Apple uses semantic SwiftUI roles.

**Key Characteristics:**

- Sage identifies primary actions and selected controls.
- Boundaries and tonal surfaces organize working regions.
- System typography and native components adapt to the platform.

## Colors

### Primary

Sage accent fills Connect, Start sharing, and the selected access segment. Its hover token brightens on dark surfaces; on-accent supplies dark lettering. Light appearance uses a deeper green with white lettering. The focus token outlines keyboard focus.

### Neutral

Canvas is the working background; sidebar supplies the app bar. Surface fills fields and secondary controls; hover provides state feedback. Primary, secondary, and muted text separate titles, explanation, and secondary status. Border draws separators and device outlines. Danger identifies errors and destructive actions.

Android shares the dark canvas, primary text and accent but uses surface `#2C342D`; its light surface is `#E7ECDD`, muted text `#52604C`. These are native resource values, not aliases for the web surface. Apple backgrounds use systemBackground and secondarySystemBackground; the accent follows appearance through a UIColor provider. Do not hardcode the desktop canvas into Apple forms.

## Typography

Windows web uses Segoe UI Variable Text, Segoe UI, then system sans. The macOS web override uses the Apple system stack and SF Pro Text. There is no downloaded display face. The headline/title/body/label roles above describe the console; device titles use 20px/600, while pairing codes use 36px tabular numerals and .1em tracking.

Android uses sans and Material3 HeadlineSmall, BodyLarge, and LabelLarge via ConsoleStyle. Apple uses system semantic fonts, including title2 semibold branding and footnote status. SwiftUI source preserves Dynamic Type rather than fixed desktop font sizes; this has not been compiled or visually verified on Apple hardware.

## Layout

The desktop console has a 72px app bar, connection and sharing regions, and a minimum 66px footer. Above 820px, the final CSS cascade uses `minmax(0,1.85fr) minmax(310px,1fr)` with 28px gap. Normal horizontal padding is 44px. From 821–1150px the earlier compact padding applies except for the final 44px right override. The local column has a separating left border and 34px inset, reduced to 28px below 1151px.

At 820px and below the regions stack; the local separator moves to the top and settings rows become vertical. At 480px and below the app bar wraps navigation onto a second row, the page uses 24px 20px padding, and the address action retains an 88px minimum width. Device identities wrap long text and row contents wrap on narrow screens. Do not force native mobile into this web grid: Android has its own compact and expanded configurations; Apple uses NavigationStack and Form.

Verification scope: the approved hero comparison passed at 83.41%; the 1440×900 responsive comparison remains OPEN at 75.7%. Manual review found the flagged regions present, with density/displacement drift. This records a limitation, not a mechanical pass or authorization to rebuild the composition. The final `.impeccable/review/verdict.md` resolves all four finish findings and grants SHIP for the reviewed visual scope only. It leaves the responsive gate OPEN. Web session captures use an IPC fixture with blank video; Android session evidence is a disconnected attempt. Active Android pairing lock is source-reviewed, not runtime-certified. No end-to-end streaming, consent, input lifecycle, hardware performance, physical-tablet or Apple runtime verification follows from the visual verdict.

## Elevation & Depth

The connection console is flat: borders and tonal changes establish depth. Dialogs use a `#0009` scrim and a bordered canvas-colored panel. Session components supplied by tokens.ts retain platform shadows: Windows small `0 1px 3px rgba(0, 0, 0, 0.3)`, medium `0 4px 12px rgba(0, 0, 0, 0.45)`, elevated `0 12px 28px rgba(0, 0, 0, 0.55)`; macOS small `0 1px 2px rgba(0, 0, 0, 0.25)`, medium `0 4px 16px rgba(0, 0, 0, 0.4)`, elevated `0 16px 36px rgba(0, 0, 0, 0.6)`. Do not spread those shadows onto connection rows.

## Shapes

Controls use modest rounded corners, devices a slightly softer outline, and dialogs the largest console radius. Segmented buttons have square inner corners inside one rounded border. The mark is two upright geometric panes with sloping tops, rendered as vector geometry in each platform. Android Material buttons retain native rounded silhouettes. Platform session radii in tokens.ts differ: Windows 4/6/8/10px, macOS 5/8/12/14px, with 9999px pills on both.

## Components

Buttons have a 40px minimum web height, 8px gap and a 140ms background transition. Primary actions use semibold type; disabled primary actions retain the accent with saturation .65, while other disabled buttons use .5 opacity. Quiet actions have transparent borders and sage text; destructive controls use a danger outline. Keyboard focus is a 2px outline offset 4px.

Fields use a 46px minimum height. The address field increases to 62px with 20px type, reducing to 50px and 16px on narrow screens. Sharing selects and the sharing action are at least 58px tall. Access segments are at least 54px, with the selected option filled in sage. Do not substitute a second sharing switch for the single sharing action.

Device rows are bordered, at least 100px high, with 26px internal gap and 16px separation. Titles and addresses wrap; status combines words with a dot. App navigation uses an underline 3px high on the current page, rather than filled tabs. Session counts use a compact tonal badge.

Android uses MaterialButton, MaterialCheckBox and Material text fields under Theme.Material3.DayNight.NoActionBar (dependency 1.14.0). ConsoleStyle enforces minimum 48dp button dimensions and applies system-bar, cutout and keyboard insets. Apple uses Form, native fields, Picker, Toggle, DisclosureGroup, sheets, SF Symbols and semantic foreground roles. These native behaviors take precedence over copying web button dimensions.

Scanning rotates once per second; reduced-motion preference disables web animations and transitions. Generated concept images remain development references. Shipping app-icon rasters in src-tauri/icons are deterministic derivatives of the authored ui/public/favicon.svg: a charcoal rounded square and sage two-pane mark. The installed Tauri CLI regenerated PNG sizes plus ICO/ICNS containers; PNGs embed origin metadata. Regenerate these derivatives from that SVG when changing the mark, and rebuild the packaged desktop app to apply icons. The desktop window title is OrchardPane. No AI-generated concept image is bundled in the UI.

## Do's and Don'ts

- Do preserve the shared two-pane mark and appearance-aware sage accent.
- Do keep status and access meaning explicit in text.
- Do use native controls and semantic typography on mobile.
- Don't duplicate the sharing action with a decorative switch.
- Don't use generated concept imagery as shipping interface assets.
- Don't claim Apple runtime verification or a passed responsive comparison from source inspection.

