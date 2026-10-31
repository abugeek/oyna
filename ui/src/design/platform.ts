export type Platform = "windows" | "macos" | "linux" | "web";

export function detectPlatform(): Platform {
  if (typeof window === "undefined" || !navigator) return "windows";
  const ua = navigator.userAgent.toLowerCase();
  const platform =
    (
      navigator as unknown as { userAgentData?: { platform?: string } }
    ).userAgentData?.platform?.toLowerCase() || navigator.platform.toLowerCase();

  if (platform.includes("win") || ua.includes("windows")) return "windows";
  if (platform.includes("mac") || ua.includes("macintosh") || ua.includes("mac os")) return "macos";
  if (platform.includes("linux") || ua.includes("linux")) return "linux";
  return "web";
}

export const currentPlatform: Platform = detectPlatform();

export function applyPlatformClass(doc: Document = document): void {
  const root = doc.documentElement;
  root.classList.remove("platform-windows", "platform-macos", "platform-linux", "platform-web");
  root.classList.add(`platform-${currentPlatform}`);
}
