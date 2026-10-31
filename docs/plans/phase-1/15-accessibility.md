# 15 — Accessibility (English first, ready for translation)

Owner decision (2026-10-31): full accessibility in Phase 1 for the new apps;
languages later (before public release). Strings are prepared for
translation now so adding Russian, Uzbek and Spanish later is cheap.
Applies to: the Mac menu-bar app (01, 02), the WinUI app (03, 06, 10, 16, 17),
and every prompt from plans 06, 13 and 14.

## Goal

Everything in the new apps works with a screen reader, a keyboard alone,
large text, reduced motion and high contrast. Status is never colour alone
(brand rule).

**Non-goals:** making the *remote* desktop accessible to a local screen reader
(the remote screen is video; the Mac's own VoiceOver works inside it as on any
remote session); translations (later); Tauri (bug fixes only).

## Current state (verified)

No Phase 1 plan covered accessibility or localisation before this one. The
Tauri UI has `ui/src/design/i18n.ts` with four languages, but the new apps
start from nothing.

## Rules

1. **Screen readers.** Every control has an accessible name, role and state
   (WinUI `AutomationProperties.Name/HelpText/LiveSetting`; SwiftUI
   `accessibilityLabel/Value/Hint`). Connection state changes, pairing results,
   transfer progress and prompts are announced (WinUI live regions,
   `NSAccessibility.post(.announcementRequested)`).
2. **Pairing emblem.** Each of the four emblem slots has a spoken name
   ("blue circle, green square…") from the same tables as the visual emblem, so
   a blind person can compare codes by ear; the six digits are read digit by digit.
3. **Keyboard only.** Every flow (pair, connect, consent prompts, file and
   clipboard prompts, settings, forget everything) works with Tab/arrows/Enter/
   Esc, with a visible focus ring. In a session window, while keys go to the
   Mac, one reserved shortcut (default Ctrl+Alt+Shift+Space, configurable)
   releases the keyboard to Windows and focuses the session pill; it is
   announced and shown in the pill.
4. **Text size.** Respect Windows "Text size" and the macOS system text
   settings; layouts reflow up to 200% without clipping (Onest is bundled and
   scales).
5. **Reduced motion.** `UISettings.AnimationsEnabled` on Windows and
   `NSWorkspace.accessibilityDisplayShouldReduceMotion` on the Mac turn the
   three springs into 150 ms crossfades (vision). The video itself never animates.
6. **Contrast and colour.** High-contrast themes on Windows, "Increase
   contrast" on the Mac; all status uses icon + text, not colour alone; text
   contrast ≥ 4.5:1 in both light and dark.
7. **Prompts are reachable.** Consent, pairing and file/clipboard prompts take
   focus when they appear, announce themselves, and never act on a timeout in a
   way a slow reader cannot prevent: timeouts that refuse (e.g. 25 s consent)
   are announced with the remaining time and extend once on any key press.
8. **Translation-ready.** No user-facing string in code: WinUI `.resw`
   resources, Mac String Catalog (`.xcstrings`), Rust error kinds mapped to
   string keys by the apps. Layouts use leading/trailing, never left/right, so
   right-to-left works later. A pseudo-locale build (accented, 40% longer,
   mirrored) is part of UI checks.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| AX1 | String resources and pseudo-locale for both apps from their first UI milestone (01-A3, 03-M5) | Pseudo-locale screenshots of every view | No truncation or clipped text |
| AX2 | Names, roles, announcements and keyboard flows for the Mac app (01-A3..A6, 02, 14 prompts) | Xcode Accessibility Inspector audit with no warnings | VoiceOver-only run: pair, consent, revoke, forget everything |
| AX3 | Same for WinUI (03-M5..M8, 06, 10, 16, 17 views); reserved keyboard-release shortcut | Accessibility Insights for Windows FastPass on every view, zero failures | Narrator-only and keyboard-only runs of: pair, connect, file drop, clipboard prompt, disconnect |
| AX4 | Spoken emblem names, digit-by-digit code reading | Unit: names match `docs/design/emblem.md` vectors | Pair two devices by ear with screen readers on both |
| AX5 | Text size 200%, reduced motion, high contrast in both apps | Snapshot tests at 100/200% and high contrast | Visual check |

## File map

New: `windows-app/OrchardPane.WinUI/Strings/en-US/Resources.resw`,
`windows-app/OrchardPane.WinUI/Accessibility/*.cs`;
`macos-host/App/Resources/Localizable.xcstrings`;
`docs/verification/phase-1-accessibility.md` (audit results).

Modified: every view file in `windows-app/` and `macos-host/App/`.

## Test plan

Accessibility Insights FastPass and Xcode Accessibility Inspector per UI
milestone (local); a manual Narrator/VoiceOver/keyboard-only script per release
(plan 08 manual checks).

## Open questions / decisions for the user

None; translations are scheduled before the public release.
