# Application icon source

The icon set is deterministically rendered from `ui/public/favicon.svg`, the same two-pane OrchardPane mark used in the interface. Generate it with the installed Tauri CLI:

```powershell
& './ui/node_modules/.bin/tauri.cmd' icon 'ui/public/favicon.svg' --output '.tmp/brand-icons'
```

Existing desktop, Android-wrapper and iOS-wrapper icon variants are copied from that output to matching paths here. PNGs embed their vector origin; ICO and ICNS use the same generated source. No image-generation model produced these application icons. Rebuild the native application to update embedded icons and window metadata.
