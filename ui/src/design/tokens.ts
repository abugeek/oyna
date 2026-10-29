import { currentPlatform, Platform } from "./platform";

export interface DesignTokens {
  fontFamily: string;
  radius: {
    xs: string;
    sm: string;
    md: string;
    lg: string;
    pill: string;
  };
  spacing: {
    xxs: string;
    xs: string;
    sm: string;
    md: string;
    lg: string;
    xl: string;
    xxl: string;
  };
  colors: {
    bgCanvas: string;
    bgSidebar: string;
    bgSurface: string;
    bgSurfaceSubtle: string;
    bgSurfaceHover: string;
    bgSurfaceActive: string;
    borderSubtle: string;
    borderDefault: string;
    borderHover: string;
    borderFocus: string;
    textPrimary: string;
    textSecondary: string;
    textMuted: string;
    accent: string;
    accentHover: string;
    accentSubtle: string;
    accentText: string;
    statusOnline: string;
    statusConnecting: string;
    statusWarning: string;
    statusOffline: string;
    statusBadgeBg: string;
  };
  shadows: {
    sm: string;
    md: string;
    elevated: string;
  };
}

const sharedColors = {
  bgCanvas: "#090d16",
  bgSidebar: "#0d121e",
  bgSurface: "#121826",
  bgSurfaceSubtle: "#161e30",
  bgSurfaceHover: "#1c263c",
  bgSurfaceActive: "#222f4b",
  borderSubtle: "rgba(255, 255, 255, 0.06)",
  borderDefault: "rgba(255, 255, 255, 0.10)",
  borderHover: "rgba(255, 255, 255, 0.18)",
  borderFocus: "#3b82f6",
  textPrimary: "#f8fafc",
  textSecondary: "#cbd5e1",
  textMuted: "#64748b",
  accent: "#2563eb",
  accentHover: "#1d4ed8",
  accentSubtle: "rgba(37, 99, 235, 0.16)",
  accentText: "#60a5fa",
  statusOnline: "#10b981",
  statusConnecting: "#f59e0b",
  statusWarning: "#ef4444",
  statusOffline: "#64748b",
  statusBadgeBg: "rgba(16, 185, 129, 0.14)",
};

const windowsTokens: DesignTokens = {
  fontFamily: '"Segoe UI Variable Text", "Segoe UI", system-ui, -apple-system, sans-serif',
  radius: {
    xs: "4px",
    sm: "6px",
    md: "8px",
    lg: "10px",
    pill: "9999px",
  },
  spacing: {
    xxs: "4px",
    xs: "6px",
    sm: "10px",
    md: "14px",
    lg: "20px",
    xl: "28px",
    xxl: "36px",
  },
  colors: sharedColors,
  shadows: {
    sm: "0 1px 3px rgba(0, 0, 0, 0.3)",
    md: "0 4px 12px rgba(0, 0, 0, 0.45)",
    elevated: "0 12px 28px rgba(0, 0, 0, 0.55)",
  },
};

const macosTokens: DesignTokens = {
  fontFamily: '-apple-system, BlinkMacSystemFont, "SF Pro Text", "Helvetica Neue", sans-serif',
  radius: {
    xs: "5px",
    sm: "8px",
    md: "12px",
    lg: "14px",
    pill: "9999px",
  },
  spacing: {
    xxs: "4px",
    xs: "8px",
    sm: "12px",
    md: "16px",
    lg: "24px",
    xl: "32px",
    xxl: "40px",
  },
  colors: sharedColors,
  shadows: {
    sm: "0 1px 2px rgba(0, 0, 0, 0.25)",
    md: "0 4px 16px rgba(0, 0, 0, 0.4)",
    elevated: "0 16px 36px rgba(0, 0, 0, 0.6)",
  },
};

export function getTokens(platform: Platform = currentPlatform): DesignTokens {
  return platform === "macos" ? macosTokens : windowsTokens;
}

export const tokens: DesignTokens = getTokens();
