import React from "react";
import { tokens } from "../design/tokens";
import { useI18n } from "../design/i18n";
import { currentPlatform } from "../design/platform";

export const SettingsView: React.FC = () => {
  const { t, locale, setLocale, supportedLocales } = useI18n();

  return (
    <div
      style={{
        flex: 1,
        padding: "28px 36px",
        overflowY: "auto",
        backgroundColor: tokens.colors.bgCanvas,
        maxWidth: 820,
      }}
    >
      <h2
        style={{
          fontSize: 20,
          fontWeight: 700,
          color: tokens.colors.textPrimary,
          margin: "0 0 4px 0",
        }}
      >
        {t.settings.title}
      </h2>
      <p style={{ fontSize: 13, color: tokens.colors.textMuted, margin: "0 0 24px 0" }}>
        {t.settings.subtitle}
      </p>

      {/* Language Section */}
      <section
        style={{
          marginBottom: 28,
          backgroundColor: tokens.colors.bgSurface,
          border: `1px solid ${tokens.colors.borderSubtle}`,
          borderRadius: tokens.radius.md,
          padding: 18,
        }}
      >
        <h3
          style={{
            fontSize: 14,
            fontWeight: 600,
            color: tokens.colors.textPrimary,
            margin: "0 0 6px 0",
          }}
        >
          {t.settings.language}
        </h3>
        <p style={{ fontSize: 12, color: tokens.colors.textMuted, margin: "0 0 14px 0" }}>
          {t.settings.languageDesc}
        </p>
        <div style={{ display: "flex", gap: 10, flexWrap: "wrap" }}>
          {supportedLocales.map((lang) => (
            <button
              key={lang.id}
              type="button"
              onClick={() => setLocale(lang.id)}
              style={{
                padding: "7px 16px",
                borderRadius: tokens.radius.sm,
                backgroundColor:
                  locale === lang.id ? tokens.colors.accentSubtle : tokens.colors.bgSurfaceSubtle,
                color: locale === lang.id ? tokens.colors.accentText : tokens.colors.textSecondary,
                border:
                  locale === lang.id
                    ? `1px solid rgba(59, 130, 246, 0.4)`
                    : `1px solid ${tokens.colors.borderSubtle}`,
                fontSize: 13,
                fontWeight: locale === lang.id ? 600 : 500,
                cursor: "pointer",
                display: "flex",
                alignItems: "center",
                gap: 8,
              }}
            >
              <span>{lang.nativeName}</span>
              {lang.id !== "en" && (
                <span style={{ fontSize: 11, color: tokens.colors.textMuted }}>({lang.name})</span>
              )}
            </button>
          ))}
        </div>
      </section>

      {/* Platform & Screen Capture Section */}
      <section
        style={{
          marginBottom: 28,
          backgroundColor: tokens.colors.bgSurface,
          border: `1px solid ${tokens.colors.borderSubtle}`,
          borderRadius: tokens.radius.md,
          padding: 18,
        }}
      >
        <h3
          style={{
            fontSize: 14,
            fontWeight: 600,
            color: tokens.colors.textPrimary,
            margin: "0 0 6px 0",
          }}
        >
          {t.settings.platform} ({currentPlatform.toUpperCase()})
        </h3>
        <div
          style={{
            display: "flex",
            alignItems: "flex-start",
            justifyContent: "space-between",
            gap: 16,
            marginTop: 12,
          }}
        >
          <div>
            <div style={{ fontSize: 13, fontWeight: 600, color: tokens.colors.textPrimary }}>
              {t.settings.antiMirrorTitle}
            </div>
            <p
              style={{
                fontSize: 12,
                color: tokens.colors.textMuted,
                margin: "4px 0 0 0",
                maxWidth: 520,
              }}
            >
              {t.settings.antiMirrorDesc}
            </p>
          </div>
          <span
            style={{
              fontSize: 11,
              fontWeight: 600,
              padding: "3px 8px",
              borderRadius: tokens.radius.pill,
              backgroundColor: tokens.colors.statusBadgeBg,
              color: tokens.colors.statusOnline,
              border: `1px solid rgba(16, 185, 129, 0.25)`,
              flexShrink: 0,
            }}
          >
            {t.settings.antiMirrorDisabled}
          </span>
        </div>
      </section>

      {/* Keyboard Shortcuts Reference */}
      <section
        style={{
          marginBottom: 28,
          backgroundColor: tokens.colors.bgSurface,
          border: `1px solid ${tokens.colors.borderSubtle}`,
          borderRadius: tokens.radius.md,
          padding: 18,
        }}
      >
        <h3
          style={{
            fontSize: 14,
            fontWeight: 600,
            color: tokens.colors.textPrimary,
            margin: "0 0 14px 0",
          }}
        >
          {t.settings.hotkeys}
        </h3>
        <div style={{ display: "flex", flexDirection: "column", gap: 10, fontSize: 12 }}>
          {[
            { key: "Ctrl + `", desc: t.settings.hotkeyCycle },
            { key: "Alt + 1", desc: t.settings.hotkeySingle },
            { key: "Alt + 2", desc: t.settings.hotkeyDual },
            { key: "Alt + 3 / 4", desc: t.settings.hotkeyQuad },
            { key: "Ctrl + K", desc: t.settings.hotkeyCommand },
          ].map((item) => (
            <div
              key={item.key}
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                borderBottom: `1px solid ${tokens.colors.borderSubtle}`,
                paddingBottom: 6,
              }}
            >
              <span style={{ color: tokens.colors.textSecondary }}>{item.desc}</span>
              <kbd
                style={{
                  backgroundColor: tokens.colors.bgSurfaceSubtle,
                  border: `1px solid ${tokens.colors.borderDefault}`,
                  padding: "2px 8px",
                  borderRadius: tokens.radius.xs,
                  color: tokens.colors.accentText,
                  fontFamily: "monospace",
                  fontSize: 11,
                }}
              >
                {item.key}
              </kbd>
            </div>
          ))}
        </div>
      </section>
    </div>
  );
};
