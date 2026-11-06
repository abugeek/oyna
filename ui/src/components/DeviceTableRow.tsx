import React, { useState } from "react";
import {
  AppleIcon,
  WindowsIcon,
  LinuxIcon,
  MonitorIcon,
  ConnectIcon,
  TrashIcon,
} from "../design/icons";
import { tokens } from "../design/tokens";
import { useI18n } from "../design/i18n";
import { ipc, warnOnReject } from "../lib/ipc";
import type { PeerDevice } from "../types/ipc";

interface DeviceTableRowProps {
  device: PeerDevice;
  onConnect: (device: PeerDevice) => void;
  onRemove?: (id: string) => void;
  connecting?: boolean;
}

export const DeviceTableRow: React.FC<DeviceTableRowProps> = ({
  device,
  onConnect,
  onRemove,
  connecting = false,
}) => {
  const { t } = useI18n();
  const [hovered, setHovered] = useState(false);

  const getOsIcon = () => {
    switch (device.osKind) {
      case "macos":
        return <AppleIcon size={16} color="#e2e8f0" />;
      case "windows":
        return <WindowsIcon size={16} color="#60a5fa" />;
      case "linux":
        return <LinuxIcon size={16} color="#f59e0b" />;
      default:
        return <MonitorIcon size={16} color="#94a3b8" />;
    }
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
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        padding: "10px 14px",
        backgroundColor: hovered ? tokens.colors.bgSurfaceHover : tokens.colors.bgSurface,
        borderBottom: `1px solid ${tokens.colors.borderSubtle}`,
        borderRadius: tokens.radius.xs,
        transition: "background-color 0.12s ease",
        cursor: "default",
      }}
    >
      {/* Device Name & OS */}
      <div style={{ display: "flex", alignItems: "center", gap: 12, flex: "1 1 240px" }}>
        <div
          style={{
            width: 28,
            height: 28,
            borderRadius: tokens.radius.xs,
            backgroundColor: tokens.colors.bgSurfaceSubtle,
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            flexShrink: 0,
          }}
        >
          {getOsIcon()}
        </div>
        <div>
          <span style={{ fontSize: 13, fontWeight: 600, color: tokens.colors.textPrimary }}>
            {device.name}
          </span>
          <div style={{ fontSize: 11, color: tokens.colors.textMuted, fontFamily: "monospace" }}>
            {device.host}:{device.port}
          </div>
        </div>
      </div>

      {/* Protocol & Resolution */}
      <div style={{ display: "flex", alignItems: "center", gap: 10, flex: "0 0 200px" }}>
        <span
          style={{
            fontSize: 11,
            color: tokens.colors.textSecondary,
            backgroundColor: tokens.colors.bgSurfaceSubtle,
            padding: "2px 8px",
            borderRadius: tokens.radius.pill,
          }}
        >
          {device.protocol === "oyna-stream" ? "OynaStream" : "RFB"}
        </span>
        {device.width && device.height && (
          <span style={{ fontSize: 11, color: tokens.colors.textMuted }}>
            {device.width}×{device.height}
          </span>
        )}
      </div>

      {/* Latency / Status */}
      <div style={{ display: "flex", alignItems: "center", gap: 6, flex: "0 0 120px" }}>
        <span
          style={{
            width: 6,
            height: 6,
            borderRadius: "50%",
            backgroundColor: isOnline ? tokens.colors.statusOnline : tokens.colors.statusOffline,
          }}
        />
        <span
          style={{
            fontSize: 12,
            color: isOnline ? tokens.colors.statusOnline : tokens.colors.statusOffline,
          }}
        >
          {device.rttMs !== null
            ? `${device.rttMs.toFixed(1)} ms`
            : isOnline
              ? t.devices.idle
              : t.devices.offline}
        </span>
      </div>

      {/* Actions */}
      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
        {onRemove && hovered && (
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              onRemove(device.id);
            }}
            style={{
              background: "transparent",
              border: "none",
              color: tokens.colors.textMuted,
              padding: 4,
              cursor: "pointer",
              display: "flex",
              alignItems: "center",
            }}
            title={t.devices.removeDevice}
          >
            <TrashIcon size={14} color={tokens.colors.statusWarning} />
          </button>
        )}

        <button
          type="button"
          onClick={() => onConnect(device)}
          disabled={connecting}
          style={{
            display: "flex",
            alignItems: "center",
            gap: 6,
            padding: "5px 12px",
            backgroundColor: device.connected ? tokens.colors.statusBadgeBg : tokens.colors.accent,
            color: device.connected ? tokens.colors.statusOnline : "#ffffff",
            border: device.connected ? `1px solid rgba(16, 185, 129, 0.3)` : "none",
            borderRadius: tokens.radius.sm,
            fontSize: 12,
            fontWeight: 600,
            cursor: connecting ? "wait" : "pointer",
          }}
        >
          <ConnectIcon
            size={11}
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
