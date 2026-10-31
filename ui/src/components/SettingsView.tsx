import { useEffect, useState } from "react";
import { useI18n } from "../design/i18n";
import { useConsoleCopy } from "../design/consoleCopy";
type Appearance = "dark" | "light" | "system";
export function SettingsView() {
  const { t, locale, setLocale, supportedLocales } = useI18n();
  const c = useConsoleCopy();
  const [appearance, setAppearance] = useState<Appearance>(() => {
    try {
      const value = localStorage.getItem("orchardpane_appearance");
      return value === "light" || value === "system" ? value : "dark";
    } catch (error: unknown) {
      console.warn("Could not read appearance", error);
      return "dark";
    }
  });
  useEffect(() => {
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const apply = () => {
      document.documentElement.dataset.theme =
        appearance === "system" ? (media.matches ? "dark" : "light") : appearance;
    };
    apply();
    media.addEventListener("change", apply);
    try {
      localStorage.setItem("orchardpane_appearance", appearance);
    } catch (error: unknown) {
      console.warn("Could not save appearance", error);
    }
    return () => media.removeEventListener("change", apply);
  }, [appearance]);
  return (
    <div className="settings-page">
      <div className="settings-content">
        <h1>{c.settings}</h1>
        <section className="settings-section">
          <div className="settings-row">
            <div>
              <h3>{c.language}</h3>
              <p>{t.settings.languageDesc}</p>
            </div>
            <select
              aria-label={c.language}
              value={locale}
              onChange={(e) => {
                const selected = supportedLocales.find(
                  (language) => language.id === e.target.value,
                );
                if (selected) setLocale(selected.id);
              }}
            >
              {supportedLocales.map((language) => (
                <option key={language.id} value={language.id}>
                  {language.nativeName}
                </option>
              ))}
            </select>
          </div>
          <div className="settings-row">
            <div>
              <h3>{c.appearance}</h3>
              <p>{c.themeHint}</p>
            </div>
            <select
              aria-label={c.appearance}
              value={appearance}
              onChange={(e) =>
                setAppearance(
                  e.target.value === "light"
                    ? "light"
                    : e.target.value === "system"
                      ? "system"
                      : "dark",
                )
              }
            >
              <option value="dark">{c.dark}</option>
              <option value="light">{c.light}</option>
              <option value="system">{c.system}</option>
            </select>
          </div>
        </section>
        <section className="settings-section">
          <h2>{c.shortcuts}</h2>
          <div className="shortcut-list">
            {[
              ["Ctrl + K", t.settings.hotkeyCommand],
              ["Ctrl + `", t.settings.hotkeyCycle],
              ["Alt + 1", t.settings.hotkeySingle],
              ["Alt + 2", t.settings.hotkeyDual],
              ["Alt + 3", t.settings.hotkeyQuad],
              ["Alt + 4 / Alt + P", "Picture in picture"],
              ["F11", "Full screen"],
            ].map(([key, label]) => (
              <div key={key}>
                <span>{label}</span>
                <kbd>{key}</kbd>
              </div>
            ))}
          </div>
        </section>
      </div>
    </div>
  );
}
