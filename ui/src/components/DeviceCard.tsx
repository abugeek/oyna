import React, { useState } from "react";
import {
  AppleIcon,
  WindowsIcon,
  LinuxIcon,
  LaptopIcon,
  MacMiniIcon,
  MonitorIcon,
  ConnectIcon,
  MoreVerticalIcon,
  TrashIcon,
} from "../design/icons";
import { tokens } from "../design/tokens";
import { useI18n } from "../design/i18n";
import { ipc, warnOnReject } from "../lib/ipc";
import type { PeerDevice } from "../types/ipc";

interface DeviceCardProps {
  device: PeerDevice;
  onConnect: (device: PeerDevice) => void;
  onRemove?: (id: string) => void;
  connecting?: boolean;
}

export const DeviceCard: React.FC<DeviceCardProps> = ({
  device,
  onConnect,
  onRemove,
  connecting = false,
}) => {
  const { t } = useI18n();
  const [hovered, setHovered] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);

  const getOsIcon = () => {
    switch (device.osKind) {
      case "macos":
        return <AppleIcon size={18} color="#e2e8f0" />;
      case "windows":
        return <WindowsIcon size={18} color="#60a5fa" />;
      case "linux":
        return <LinuxIcon size={18} color="#f59e0b" />;
      default:
        return <MonitorIcon size={18} color="#94a3b8" />;
    }
  };

  const getDeviceGlyph = () => {
    const nameLower = device.name.toLowerCase();
    if (nameLower.includes("macbook") || nameLower.includes("laptop")) {
      return <LaptopIcon size={15} color={tokens.colors.textMuted} />;
    }
    if (nameLower.includes("mini") || nameLower.includes("studio")) {
      return <MacMiniIcon size={15} color={tokens.colors.textMuted} />;
    }
    return <MonitorIcon size={15} color={tokens.colors.textMuted} />;
  };

  const isOnline = device.connected || device.rttMs !== null;
  const isStream = device.protocol === "oyna-stream";

  const handleFocusOrHover = () => {
    setHovered(true);
    if (isStream && isOnline) {
      ipc("pre_connect_oyna_stream", {
        host: device.host,
        port: device.port,
      }).catch(warnOnReject("pre_connect_oyna_stream"));
    }
  };

  const handleBlurOrLeave = () => {
    setHovered(false);
    setMenuOpen(false);
    if (isStream) {
      ipc("cancel_pre_connect_oyna_stream", {
        host: device.host,
        port: device.port,
      }).catch(warnOnReject("cancel_pre_connect_oyna_stream"));
    }
  };

  return (
    <div
      tabIndex={0}
      onMouseEnter={handleFocusOrHover}
      onMouseLeave={handleBlurOrLeave}
      onFocus={handleFocusOrHover}
      onBlur={handleBlurOrLeave}
      onDoubleClick={() => onConnect(device)}
      style={{
        backgroundColor: tokens.colors.bgSurface,
        border: `1px solid ${hovered ? tokens.colors.borderHover : tokens.colors.borderSubtle}`,
        borderRadius: tokens.radius.md,
        padding: tokens.spacing.md,
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        minHeight: 154,
        position: "relative",
        cursor: "default",
        boxShadow: hovered ? tokens.shadows.md : tokens.shadows.sm,
        transition: "all 0.18s ease",
      }}
    >
      {/* Top Header: Device Name & Status */}
      <div>
        <div
          style={{
            display: "flex",
            alignItems: "flex-start",
            justifyContent: "space-between",
            gap: 10,
            marginBottom: 8,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
            <div
              style={{
                width: 34,
                height: 34,
                borderRadius: tokens.radius.sm,
                backgroundColor: tokens.colors.bgSurfaceSubtle,
                border: `1px solid ${tokens.colors.borderSubtle}`,
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
                flexShrink: 0,
              }}
            >
              {getOsIcon()}
            </div>
            <div>
              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <h4
                  style={{
                    margin: 0,
                    fontSize: 14,
                    fontWeight: 600,
                    color: tokens.colors.textPrimary,
                    letterSpacing: "-0.01em",
                  }}
                >
                  {device.name}
                </h4>
                {getDeviceGlyph()}
              </div>
              <p
                style={{
                  margin: "2px 0 0 0",
                  fontSize: 12,
                  color: tokens.colors.textMuted,
                  fontFamily: "monospace",
                }}
              >
                {device.host}:{device.port}
              </p>
            </div>
          </div>

          {/* Context Menu Button */}
          <div style={{ position: "relative" }}>
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                setMenuOpen(!menuOpen);
              }}
              style={{
                background: "transparent",
                border: "none",
                color: tokens.colors.textMuted,
                padding: 4,
                borderRadius: tokens.radius.xs,
                cursor: "pointer",
                display: "flex",
                alignItems: "center",
                opacity: hovered || menuOpen ? 1 : 0.4,
              }}
              title="Options"
            >
              <MoreVerticalIcon size={14} />
            </button>

            {menuOpen && (
              <div
                style={{
                  position: "absolute",
                  right: 0,
                  top: 24,
                  backgroundColor: tokens.colors.bgSurfaceActive,
                  border: `1px solid ${tokens.colors.borderDefault}`,
                  borderRadius: tokens.radius.sm,
                  boxShadow: tokens.shadows.elevated,
                  zIndex: 20,
                  minWidth: 120,
                  overflow: "hidden",
                }}
              >
                {onRemove && (
                  <button
                    type="button"
                    onClick={(e) => {
                      e.stopPropagation();
                      setMenuOpen(false);
                      onRemove(device.id);
                    }}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                      width: "100%",
                      padding: "8px 12px",
                      backgroundColor: "transparent",
                      border: "none",
                      color: tokens.colors.statusWarning,
                      fontSize: 12,
                      cursor: "pointer",
                      textAlign: "left",
                    }}
                  >
                    <TrashIcon size={13} color={tokens.colors.statusWarning} />
                    <span>{t.devices.removeDevice}</span>
                  </button>
                )}
              </div>
            )}
          </div>
        </div>

        {/* Badges / Specs Row */}
        <div
          style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap", marginTop: 10 }}
        >
          {/* Online Dot & Latency */}
          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: 5,
              fontSize: 11,
              fontWeight: 500,
              color: isOnline ? tokens.colors.statusOnline : tokens.colors.statusOffline,
              backgroundColor: isOnline ? tokens.colors.statusBadgeBg : "rgba(100, 116, 139, 0.12)",
              padding: "2px 7px",
              borderRadius: tokens.radius.pill,
            }}
          >
            <span
              style={{
                width: 6,
                height: 6,
                borderRadius: "50%",
                backgroundColor: isOnline
                  ? tokens.colors.statusOnline
                  : tokens.colors.statusOffline,
              }}
            />
            <span>
              {device.rttMs !== null
                ? `${device.rttMs.toFixed(1)} ms`
                : isOnline
                  ? t.devices.idle
                  : t.devices.offline}
            </span>
          </div>

          {/* Protocol Badge */}
          <span
            style={{
              fontSize: 11,
              color: isStream ? tokens.colors.accentText : tokens.colors.textSecondary,
              backgroundColor: isStream
                ? tokens.colors.accentSubtle
                : tokens.colors.bgSurfaceSubtle,
              border: `1px solid ${isStream ? "rgba(59, 130, 246, 0.25)" : tokens.colors.borderSubtle}`,
              padding: "2px 7px",
              borderRadius: tokens.radius.pill,
              fontWeight: 500,
            }}
          >
            {isStream ? "OynaStream" : "RFB"}
          </span>

          {/* Resolution Badge */}
          {device.width && device.height && (
            <span
              style={{
                fontSize: 11,
                color: tokens.colors.textMuted,
                backgroundColor: tokens.colors.bgSurfaceSubtle,
                padding: "2px 7px",
                borderRadius: tokens.radius.pill,
              }}
            >
              {device.width}×{device.height}
            </span>
          )}
        </div>
      </div>

      {/* Bottom Connect Action */}
      <div style={{ marginTop: 14, display: "flex", justifyContent: "flex-end" }}>
        <button
          type="button"
          onClick={() => onConnect(device)}
          disabled={connecting}
          style={{
            display: "flex",
            alignItems: "center",
            gap: 6,
            padding: "6px 14px",
            backgroundColor: device.connected ? tokens.colors.statusBadgeBg : tokens.colors.accent,
            color: device.connected ? tokens.colors.statusOnline : "#ffffff",
            border: device.connected ? `1px solid rgba(16, 185, 129, 0.3)` : "none",
            borderRadius: tokens.radius.sm,
            fontSize: 12,
            fontWeight: 600,
            cursor: connecting ? "wait" : "pointer",
            transition: "background-color 0.14s ease",
          }}
        >
          <ConnectIcon
            size={12}
            color={device.connected ? tokens.colors.statusOnline : "#ffffff"}
          />
          <span>
            {connecting
              ? t.devices.connecting
              : device.connected
                ? t.devices.connected
                : t.devices.connect}
          </span>
        </button>
      </div>
    </div>
  );
};
