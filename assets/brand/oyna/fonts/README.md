# Onest

The interface typeface for titles and the pairing digits (GUIDELINES.md).
Body text stays in each platform's system font.

- `Onest[wght].ttf`: the variable font from google/fonts (`ofl/onest`), 100 to 900.
- `Onest-SemiBold.ttf`: its 600 instance, made with
  `fontTools.varLib.instancer.instantiateVariableFont(font, {"wght": 600}, updateFontNames=True)`.
  PostScript name `Onest-SemiBold`, typographic family `Onest`. Latin, Cyrillic and
  the Uzbek o‘ and g‘ are covered, and `tnum` keeps the digits one width.
- `OFL.txt`: the SIL Open Font License 1.1, which allows bundling it in the apps.

The apps carry copies of `Onest-SemiBold.ttf` (iOS `Sources/Resources/Fonts`, macOS
`Resources/Fonts`, Windows `Assets/Fonts`, Android `res/font/onest_semibold.ttf`).
`tools/design/check_tokens.py` fails when a copy differs from this one.
