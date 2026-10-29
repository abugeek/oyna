import React from "react";
import { DevicesIcon, BroadcastIcon, SettingsIcon, ScanIcon, PlusIcon } from "../design/icons";
import { tokens } from "../design/tokens";
import { useI18n } from "../design/i18n";
import { OrchardMark, OrchardLogo } from "../design/BrandLogo";

export type MainNavTab = "devices" | "host" | "settings";

interface NavigationRailProps {
  currentTab: MainNavTab;
  onSelectTab: (tab: MainNavTab) => void;
  onlineCount: number;
  scanning: boolean;
  onScan: () => void;
  onAddDevice: () => void;
  collapsed?: boolean;
}

export const NavigationRail: React.FC<NavigationRailProps> = ({
  currentTab,
  onSelectTab,
  onlineCount,
  scanning,
  onScan,
  onAddDevice,
  collapsed = false,
}) => {
  const { t } = useI18n();

  const navItems = [
    {
      id: "devices" as MainNavTab,
      label: t.nav.devices,
      icon: <DevicesIcon size={18} />,
      badge: onlineCount > 0 ? onlineCount : undefined,
    },
    {
      id: "host" as MainNavTab,
      label: t.nav.broadcast,
      icon: <BroadcastIcon size={18} />,
    },
    {
      id: "settings" as MainNavTab,
      label: t.nav.settings,
      icon: <SettingsIcon size={18} />,
    },
  ];

  return (
    <aside
      style={{
        width: collapsed ? 68 : 220,
        backgroundColor: tokens.colors.bgSidebar,
        borderRight: `1px solid ${tokens.colors.borderSubtle}`,
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        padding: `${tokens.spacing.md} ${tokens.spacing.sm}`,
        userSelect: "none",
        transition: "width 0.2s ease",
      }}
    >
      {/* Top Header / Brand */}
      <div>
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 10,
            padding: `6px ${tokens.spacing.xs}`,
            marginBottom: tokens.spacing.lg,
            minHeight: 36,
          }}
        >
          {collapsed ? <OrchardMark size={28} /> : <OrchardLogo size={26} badge="PRO" />}
        </div>

        {/* Navigation Items */}
        <nav style={{ display: "flex", flexDirection: "column", gap: 4 }}>
          {navItems.map((item) => {
            const isActive = currentTab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                onClick={() => onSelectTab(item.id)}
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 10,
                  width: "100%",
                  padding: `${tokens.spacing.xs} 12px`,
                  borderRadius: tokens.radius.sm,
                  backgroundColor: isActive ? tokens.colors.accentSubtle : "transparent",
                  color: isActive ? tokens.colors.accentText : tokens.colors.textSecondary,
                  border: isActive ? `1px solid rgba(59, 130, 246, 0.3)` : "1px solid transparent",
                  cursor: "pointer",
                  fontSize: 13,
                  fontWeight: isActive ? 600 : 500,
                  transition: "all 0.15s ease",
                  textAlign: "left",
                }}
              >
                <span style={{ display: "flex", alignItems: "center" }}>{item.icon}</span>
                {!collapsed && <span style={{ flex: 1 }}>{item.label}</span>}
                {!collapsed && item.badge !== undefined && (
                  <span
                    style={{
                      fontSize: 11,
                      fontWeight: 700,
                      padding: "1px 6px",
                      borderRadius: tokens.radius.pill,
                      backgroundColor: tokens.colors.statusBadgeBg,
                      color: tokens.colors.statusOnline,
                    }}
                  >
                    {item.badge}
                  </span>
                )}
              </button>
            );
          })}
        </nav>
      </div>

      {/* Quick Footer Action */}
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          gap: 8,
          paddingTop: tokens.spacing.md,
          borderTop: `1px solid ${tokens.colors.borderSubtle}`,
        }}
      >
        <button
          type="button"
          onClick={onScan}
          disabled={scanning}
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: collapsed ? "center" : "flex-start",
            gap: 8,
            width: "100%",
            padding: `${tokens.spacing.xs} 10px`,
            borderRadius: tokens.radius.sm,
            backgroundColor: tokens.colors.bgSurface,
            color: tokens.colors.textSecondary,
            border: `1px solid ${tokens.colors.borderDefault}`,
            fontSize: 12,
            fontWeight: 500,
            cursor: scanning ? "not-allowed" : "pointer",
            opacity: scanning ? 0.7 : 1,
          }}
          title={t.nav.scanLan}
        >
          <span
            style={{
              display: "inline-block",
              animation: scanning ? "spin 1s linear infinite" : "none",
            }}
          >
            <ScanIcon size={14} />
          </span>
          {!collapsed && <span>{scanning ? t.nav.scanning : t.nav.scanLan}</span>}
        </button>

        <button
          type="button"
          onClick={onAddDevice}
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: collapsed ? "center" : "flex-start",
            gap: 8,
            width: "100%",
            padding: `${tokens.spacing.xs} 10px`,
            borderRadius: tokens.radius.sm,
            backgroundColor: tokens.colors.accent,
            color: "#ffffff",
            border: "none",
            fontSize: 12,
            fontWeight: 600,
            cursor: "pointer",
          }}
          title={t.nav.addDevice}
        >
          <PlusIcon size={14} color="#ffffff" />
          {!collapsed && <span>{t.nav.addDevice}</span>}
        </button>
      </div>
    </aside>
  );
};
