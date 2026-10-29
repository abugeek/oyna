import { useState, useEffect, useRef, useCallback } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { UnifiedStreamPlayer } from "./components/UnifiedStreamPlayer";
import { ConnectModal, ConnectFormValues } from "./components/ConnectModal";
import { HostControlPanel } from "./components/HostControlPanel";
import { CommandPalette } from "./components/CommandPalette";
import { FloatingHud } from "./components/FloatingHud";
import { NavigationRail } from "./components/NavigationRail";
import { DeviceToolbar, DeviceFilter, ViewMode } from "./components/DeviceToolbar";
import { DeviceCard } from "./components/DeviceCard";
import { DeviceTableRow } from "./components/DeviceTableRow";
import { SettingsView } from "./components/SettingsView";
import { tokens } from "./design/tokens";
import { useI18n } from "./design/i18n";
import { DevicesIcon } from "./design/icons";
import type {
  MacSystemGesture,
  OrchardHostInfo,
  PeerDevice,
  SavedPeerProfile,
  PeerOsKind,
} from "./types/ipc";
import { ipc, useIpcEvent, warnOnReject } from "./lib/ipc";

function detectOsKind(isApple: boolean, desktopName: string, selectedKind: PeerOsKind): PeerOsKind {
  if (selectedKind !== "unknown") return selectedKind;
  if (isApple) return "macos";
  const lower = desktopName.toLowerCase();
  if (lower.includes("windows") || lower.includes("tightvnc") || lower.includes("ultravnc")) {
    return "windows";
  }
  if (
    lower.includes("linux") ||
    lower.includes("x11vnc") ||
    lower.includes("tigervnc") ||
    lower.includes("wayvnc") ||
    lower.includes("gnome")
  ) {
    return "linux";
  }
  return "unknown";
}

function getOsBadge(osKind?: PeerOsKind) {
  switch (osKind) {
    case "macos":
      return "🍎 macOS";
    case "windows":
      return "🪟 Windows";
    case "linux":
      return "🐧 Linux";
    default:
      return "🖥️ Host";
  }
}

// Auto-reconnect policy: exponential backoff, capped at 10s between attempts.
const MAX_AUTO_RECONNECT_ATTEMPTS = 6;
const AUTO_RECONNECT_BASE_DELAY_MS = 1000;
const AUTO_RECONNECT_MAX_DELAY_MS = 10_000;

export function App() {
  const { t } = useI18n();
  const [peers, setPeers] = useState<PeerDevice[]>([]);
  const [activePeerId, setActivePeerId] = useState<string | null>(null);
  const [manualPassthroughMap, setManualPassthroughMap] = useState<Record<string, boolean>>({});
  const [edgePortal, setEdgePortal] = useState<boolean>(false);
  const [mainTab, setMainTab] = useState<"viewer" | "host" | "settings">("viewer");
  const [deviceSearchQuery, setDeviceSearchQuery] = useState<string>("");
  const [deviceFilter, setDeviceFilter] = useState<DeviceFilter>("all");
  const [deviceViewMode, setDeviceViewMode] = useState<ViewMode>("grid");
  const [connectTarget, setConnectTarget] = useState<PeerDevice | null>(null);
  /** Pairing codes for OrchardStream hosts, kept in memory only. */
  const [streamPairing, setStreamPairing] = useState<Record<string, string>>({});
  const [pairingPeer, setPairingPeer] = useState<PeerDevice | null>(null);
  const [pairingInput, setPairingInput] = useState<string>("");

  useEffect(() => {
    void ipc("ui_trace", { event: "app-mounted" }).catch(warnOnReject("ui_trace"));
  }, []);
  const [scanning, setScanning] = useState<boolean>(false);
  const [layoutMode, setLayoutMode] = useState<"1x1" | "1x2" | "2x2" | "pip">("1x1");
  const [isFullscreen, setIsFullscreen] = useState<boolean>(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(false);
  const [showCommandPalette, setShowCommandPalette] = useState<boolean>(false);
  const [connectionError, setConnectionError] = useState<string | null>(null);
  const lastCopiedTextRef = useRef<string>("");

  const peersRef = useRef(peers);
  const activePeerIdRef = useRef(activePeerId);

  useEffect(() => {
    peersRef.current = peers;
  }, [peers]);

  useEffect(() => {
    activePeerIdRef.current = activePeerId;
  }, [activePeerId]);

  const filteredPeers = peers.filter((p) => {
    const q = deviceSearchQuery.trim().toLowerCase();
    if (q) {
      const matchName = p.name.toLowerCase().includes(q);
      const matchHost = p.host.toLowerCase().includes(q);
      const matchProtocol = (p.protocol || "").toLowerCase().includes(q);
      if (!matchName && !matchHost && !matchProtocol) return false;
    }
    if (deviceFilter === "macos" && p.osKind !== "macos") return false;
    if (deviceFilter === "windows" && p.osKind !== "windows") return false;
    if (deviceFilter === "saved" && !p.hasSavedPassword && !p.savedUsername) return false;
    return true;
  });

  const toggleFullscreen = useCallback(() => {
    setIsFullscreen((prev) => {
      const next = !prev;
      getCurrentWindow()
        .setFullscreen(next)
        .catch((err: unknown) => {
          console.warn("Failed to set native window fullscreen:", err);
        });
      return next;
    });
  }, []);

  const triggerGesture = useCallback((gesture: MacSystemGesture) => {
    const currentActive = activePeerIdRef.current;
    if (!currentActive) return;
    ipc("trigger_mac_gesture", { macId: currentActive, gesture }).catch((err: unknown) => {
      console.warn("Failed to trigger gesture:", err);
    });
  }, []);

  // Auto-reconnect: Rust suppresses `peer-disconnected` for locally-initiated
  // disconnects, so any event that reaches the UI is an unexpected drop.
  // Retry with exponential backoff using the stored credential (RustDesk-style).
  const autoReconnectRef = useRef<Map<string, { attempts: number; timer: number | null }>>(
    new Map(),
  );

  const cancelAutoReconnect = useCallback((peerId: string) => {
    const state = autoReconnectRef.current.get(peerId);
    if (state?.timer != null) {
      window.clearTimeout(state.timer);
    }
    autoReconnectRef.current.delete(peerId);
  }, []);

  const performAutoReconnect = useCallback(async function attempt(peerId: string): Promise<void> {
    const peer = peersRef.current.find((p) => p.id === peerId);
    const state = autoReconnectRef.current.get(peerId);
    if (!peer) {
      autoReconnectRef.current.delete(peerId);
      return;
    }
    if (!state) return;

    let password: string | null = null;
    try {
      password = await ipc("get_saved_password", { peerId });
    } catch (err: unknown) {
      console.warn("Auto-reconnect: failed to read saved password:", err);
    }
    if (!password) {
      autoReconnectRef.current.delete(peerId);
      setConnectionError(`Connection to ${peer.name} lost. No saved password for auto-reconnect.`);
      return;
    }

    try {
      const info = await ipc("connect_mac", {
        macId: peerId,
        host: peer.host,
        port: peer.port,
        username: peer.savedUsername?.trim() ? peer.savedUsername.trim() : null,
        password,
      });
      const detectedOs = detectOsKind(
        info.is_apple_server,
        info.desktop_name,
        peer.osKind ?? "unknown",
      );
      setPeers((prev) =>
        prev.map((p) =>
          p.id === peerId
            ? {
                ...p,
                connected: true,
                width: info.width || p.width,
                height: info.height || p.height,
                isAppleServer: info.is_apple_server,
                osKind: detectedOs,
              }
            : p,
        ),
      );
      setConnectionError(null);
      autoReconnectRef.current.delete(peerId);
      console.info(`Auto-reconnected to ${peer.name}`);
    } catch (err: unknown) {
      const errMsg = err instanceof Error ? err.message : String(err);
      const next = autoReconnectRef.current.get(peerId);
      if (!next) return;
      if (next.attempts >= MAX_AUTO_RECONNECT_ATTEMPTS) {
        autoReconnectRef.current.delete(peerId);
        setConnectionError(
          `Auto-reconnect to ${peer.name} failed after ${next.attempts} attempts: ${errMsg}`,
        );
        return;
      }
      const delay = Math.min(
        AUTO_RECONNECT_BASE_DELAY_MS * 2 ** (next.attempts - 1),
        AUTO_RECONNECT_MAX_DELAY_MS,
      );
      next.timer = window.setTimeout(() => {
        void attempt(peerId);
      }, delay);
      setConnectionError(
        `Reconnecting to ${peer.name} (attempt ${next.attempts + 1}/${MAX_AUTO_RECONNECT_ATTEMPTS})…`,
      );
    }
  }, []);

  const scheduleAutoReconnect = useCallback(
    (peerId: string) => {
      const peer = peersRef.current.find((p) => p.id === peerId);
      if (!peer) return;
      if (!peer.hasSavedPassword) {
        // Without a stored credential a silent retry can never authenticate.
        return;
      }
      const state = autoReconnectRef.current.get(peerId) ?? { attempts: 0, timer: null };
      const delay = Math.min(
        AUTO_RECONNECT_BASE_DELAY_MS * 2 ** state.attempts,
        AUTO_RECONNECT_MAX_DELAY_MS,
      );
      state.attempts += 1;
      if (state.timer != null) {
        window.clearTimeout(state.timer);
      }
      state.timer = window.setTimeout(() => {
        void performAutoReconnect(peerId);
      }, delay);
      autoReconnectRef.current.set(peerId, state);
      setConnectionError(
        `Connection to ${peer.name} lost — reconnecting (attempt ${state.attempts}/${MAX_AUTO_RECONNECT_ATTEMPTS})…`,
      );
    },
    [performAutoReconnect],
  );

  const handleScanLan = useCallback(async () => {
    setScanning(true);
    try {
      // Run the two mDNS browses one after the other: started together, the
      // second one can miss hosts (a freshly registered Android phone, for one).
      const discovered = await ipc("discover_macs");
      const orchardHosts = await ipc("discover_orchard_hosts", { timeoutMs: 3500 }).catch(
        (err: unknown) => {
          console.warn("OrchardStream discovery failed:", err);
          return [] as OrchardHostInfo[];
        },
      );
      if (orchardHosts.length > 0) {
        setPeers((prev) => {
          const nextList = [...prev];
          for (const h of orchardHosts) {
            const id = `orchard-${h.ip}:${h.port}`;
            const idx = nextList.findIndex((p) => p.id === id);
            const existing = idx >= 0 ? nextList[idx] : undefined;
            if (existing) {
              nextList[idx] = {
                ...existing,
                name: h.name || existing.name,
                paired: h.paired ?? false,
              };
            } else {
              nextList.push({
                id,
                name: h.name || `OrchardPane Host (${h.ip})`,
                host: h.ip,
                port: h.port,
                width: 1920,
                height: 1080,
                rttMs: null,
                connected: false,
                osKind: "unknown",
                protocol: "orchard-stream",
                paired: h.paired ?? false,
              });
            }
          }
          return nextList;
        });
      }
      if (discovered.length > 0) {
        setPeers((prev) => {
          const nextList = [...prev];
          for (const d of discovered) {
            const osKind: PeerOsKind = d.is_apple_screen_sharing ? "macos" : "unknown";
            const canonicalId = `peer-${(d.hostname || d.ip).replace(/[^a-zA-Z0-9]/g, "-")}:${d.port || 5900}`;
            const existingIdx = nextList.findIndex(
              (p) =>
                p.id === canonicalId ||
                p.host === d.ip ||
                (d.hostname && p.host.toLowerCase() === d.hostname.toLowerCase()) ||
                (d.alternate_ips && d.alternate_ips.includes(p.host)),
            );

            if (existingIdx >= 0) {
              const existing = nextList[existingIdx];
              if (existing) {
                nextList[existingIdx] = {
                  ...existing,
                  rttMs: d.rtt_ms ?? existing.rttMs,
                  isAppleServer: d.is_apple_screen_sharing,
                  osKind: existing.osKind !== "unknown" ? existing.osKind : osKind,
                };
              }
            } else {
              const newPeer: PeerDevice = {
                id: canonicalId,
                name:
                  d.instance_name ||
                  (d.is_apple_screen_sharing ? `macOS Host (${d.ip})` : `Remote Host (${d.ip})`),
                host: d.ip,
                port: d.port || 5900,
                width: 1920,
                height: 1080,
                rttMs: d.rtt_ms ?? null,
                connected: false,
                isAppleServer: d.is_apple_screen_sharing,
                osKind,
              };
              nextList.push(newPeer);
            }
          }
          return nextList;
        });
        if (!activePeerIdRef.current && discovered.length > 0) {
          const firstDiscovered = discovered[0];
          if (firstDiscovered) {
            setActivePeerId(
              `peer-${(firstDiscovered.hostname || firstDiscovered.ip).replace(/[^a-zA-Z0-9]/g, "-")}:${firstDiscovered.port || 5900}`,
            );
          }
        }
      }
    } catch (err: unknown) {
      console.error("Failed to discover LAN peers:", err);
    } finally {
      setScanning(false);
    }
  }, []);

  // Load saved peers from local disk on startup and auto-scan LAN
  useEffect(() => {
    let cancelled = false;
    ipc("list_saved_peers")
      .then((saved) => {
        if (cancelled) return;
        if (saved.length > 0) {
          const mapped: PeerDevice[] = saved.map((p) => ({
            id: p.id,
            name: p.name,
            host: p.host,
            port: p.port,
            connected: false,
            width: p.width || 1920,
            height: p.height || 1080,
            rttMs: p.rttMs ?? null,
            hasSavedPassword: p.hasSavedPassword,
            savedUsername: p.savedUsername,
            osKind: p.osKind === "unknown" ? "macos" : p.osKind,
          }));
          setPeers(mapped);
          const first = mapped[0];
          if (first) {
            setActivePeerId(first.id);
          }
        }
        void handleScanLan();
      })
      .catch((err: unknown) => {
        console.warn("Failed to load saved peers on startup:", err);
        if (!cancelled) void handleScanLan();
      });

    return () => {
      cancelled = true;
    };
  }, [handleScanLan]);

  // Listen to remote resize, disconnect, and clipboard updates
  useIpcEvent(
    "peer-resized",
    (payload) => {
      const { mac_id, width, height } = payload;
      setPeers((prev) => prev.map((p) => (p.id === mac_id ? { ...p, width, height } : p)));
    },
    [],
  );

  useIpcEvent(
    "peer-disconnected",
    (payload) => {
      const { mac_id, reason } = payload;
      setPeers((prev) => prev.map((p) => (p.id === mac_id ? { ...p, connected: false } : p)));
      if (reason && !reason.includes("cleanly")) {
        setConnectionError(`Peer ${mac_id} disconnected: ${reason}`);
      }
      scheduleAutoReconnect(mac_id);
    },
    [scheduleAutoReconnect],
  );

  useIpcEvent(
    "mac-clipboard-update",
    (payload) => {
      if (payload.text) {
        lastCopiedTextRef.current = payload.text;
        navigator.clipboard.writeText(payload.text).catch((err: unknown) => {
          console.warn("Failed to write to local clipboard:", err);
        });
      }
    },
    [],
  );

  useIpcEvent(
    "host-clipboard-update",
    (payload) => {
      if (payload.text) {
        lastCopiedTextRef.current = payload.text;
        navigator.clipboard.writeText(payload.text).catch((err: unknown) => {
          console.warn("Failed to write to local clipboard from host update:", err);
        });
      }
    },
    [],
  );

  useIpcEvent(
    "hook-key-event",
    (payload) => {
      const currentActive = activePeerIdRef.current;
      if (!currentActive) return;
      if (payload.type === "gesture" && payload.gesture) {
        const peerOs = peersRef.current.find((p) => p.id === currentActive)?.osKind;
        let mappedGesture: MacSystemGesture = payload.gesture;
        if (peerOs === "windows" || peerOs === "linux") {
          if (payload.gesture === "Spotlight") mappedGesture = "WinSearch";
          if (payload.gesture === "AppSwitcherNext") mappedGesture = "WinTaskView";
        }
        triggerGesture(mappedGesture);
      } else if (
        payload.type === "key" &&
        payload.dom_code !== undefined &&
        payload.down !== undefined
      ) {
        ipc("send_windows_key", {
          macId: currentActive,
          domCode: payload.dom_code,
          keyChar: null,
          down: payload.down,
        }).catch(warnOnReject("send_windows_key"));
      }
    },
    [triggerGesture],
  );

  const activePeer = peers.find((p) => p.id === activePeerId) ?? peers[0] ?? null;
  const isWindowsOrLinux = activePeer?.osKind === "windows" || activePeer?.osKind === "linux";
  const terminalPassthrough = activePeer
    ? (manualPassthroughMap[activePeer.id] ?? isWindowsOrLinux)
    : false;

  // Auto-sync terminal passthrough (Ctrl vs Cmd swap) to native backend
  useEffect(() => {
    ipc("set_terminal_passthrough", { enabled: terminalPassthrough }).catch(
      warnOnReject("set_terminal_passthrough"),
    );
  }, [terminalPassthrough]);

  // Sync local clipboard to remote peer on window focus
  useEffect(() => {
    const syncLocalClipboard = async () => {
      if (!activePeer || !activePeer.connected) return;
      try {
        const text = await navigator.clipboard.readText();
        if (text && text !== lastCopiedTextRef.current) {
          lastCopiedTextRef.current = text;
          ipc("send_clipboard_to_mac", { macId: activePeer.id, text }).catch((err: unknown) => {
            console.warn("Failed to send clipboard to peer:", err);
          });
        }
      } catch (err: unknown) {
        // Clipboard read may be blocked if document focus is restricted
        console.debug("Clipboard sync on focus ignored:", err);
      }
    };

    const onFocus = () => {
      void syncLocalClipboard();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [activePeer]);

  // Global Studio shortcuts (Ctrl+K palette, Ctrl+B sidebar, F11 fullscreen, Alt+1/2/3 layout, Ctrl+` cycle)
  useEffect(() => {
    const handleGlobalKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.ctrlKey && e.code === "Backquote") {
        e.preventDefault();
        const currentActive = activePeerIdRef.current;
        if (currentActive) {
          ipc("release_all_keys", { macId: currentActive }).catch(warnOnReject("release_all_keys"));
        }
        const currentPeers = peersRef.current;
        if (currentPeers.length > 0) {
          const idx = currentPeers.findIndex((p) => p.id === currentActive);
          const next = currentPeers[(idx + 1) % currentPeers.length];
          if (next) {
            setActivePeerId(next.id);
          }
        }
        return;
      }

      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setShowCommandPalette((prev) => !prev);
      } else if (e.key === "F11") {
        e.preventDefault();
        toggleFullscreen();
      } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "b") {
        e.preventDefault();
        setSidebarCollapsed((prev) => !prev);
      } else if (e.altKey && e.key === "1") {
        e.preventDefault();
        setLayoutMode("1x1");
      } else if (e.altKey && e.key === "2") {
        e.preventDefault();
        setLayoutMode("1x2");
      } else if (e.altKey && e.key === "3") {
        e.preventDefault();
        setLayoutMode("2x2");
      } else if (e.altKey && (e.key === "4" || e.key.toLowerCase() === "p")) {
        e.preventDefault();
        setLayoutMode("pip");
      } else if (
        (e.ctrlKey || e.metaKey) &&
        ["1", "2", "3", "4"].includes(e.key) &&
        !e.shiftKey &&
        !e.altKey
      ) {
        const targetIdx = parseInt(e.key, 10) - 1;
        const connectedPeers = peersRef.current.filter((p) => p.connected);
        if (connectedPeers[targetIdx]) {
          e.preventDefault();
          setActivePeerId(connectedPeers[targetIdx].id);
        }
      }
    };

    window.addEventListener("keydown", handleGlobalKeyDown);
    return () => window.removeEventListener("keydown", handleGlobalKeyDown);
  }, [toggleFullscreen]);

  const handleConnectSubmit = async (values: ConnectFormValues) => {
    if (values.protocol === "orchard-stream") {
      const id = `orchard-${values.host}:${values.port}`;
      const code = values.password.trim();
      setPeers((prev) =>
        prev.some((p) => p.id === id)
          ? prev.map((p) => (p.id === id ? { ...p, connected: true, paired: code.length > 0 } : p))
          : [
              ...prev,
              {
                id,
                name: values.name || values.host,
                host: values.host,
                port: values.port,
                width: 1920,
                height: 1080,
                rttMs: null,
                connected: true,
                osKind: values.osKind,
                protocol: "orchard-stream",
                paired: code.length > 0,
              },
            ],
      );
      if (code) {
        setStreamPairing((prev) => ({ ...prev, [id]: code }));
      }
      setActivePeerId(id);
      return;
    }
    const targetId = connectTarget?.id ?? `peer-${Date.now()}`;
    cancelAutoReconnect(targetId);
    try {
      const info = await ipc("connect_mac", {
        macId: targetId,
        host: values.host,
        port: values.port,
        username: values.username.trim() ? values.username.trim() : null,
        password: values.password,
      });

      const detectedOs = detectOsKind(info.is_apple_server, info.desktop_name, values.osKind);
      const passwordPersisted = values.rememberPassword && values.password.length > 0;
      const updatedPeer: PeerDevice = {
        id: targetId,
        name: values.name || info.desktop_name || values.host,
        host: values.host,
        port: values.port,
        width: info.width || 1920,
        height: info.height || 1080,
        rttMs: connectTarget?.rttMs ?? 0.5,
        connected: true,
        isAppleServer: info.is_apple_server,
        osKind: detectedOs,
        hasSavedPassword: passwordPersisted,
        savedUsername: values.username,
      };

      setPeers((prev) => {
        const exists = prev.some((p) => p.id === targetId);
        return exists
          ? prev.map((p) => (p.id === targetId ? updatedPeer : p))
          : [...prev, updatedPeer];
      });
      setActivePeerId(targetId);

      // Save to persistent storage and keychain
      const profile: SavedPeerProfile = {
        id: updatedPeer.id,
        name: updatedPeer.name,
        host: updatedPeer.host,
        port: updatedPeer.port,
        osKind: detectedOs,
        protocol: "rfb",
        width: updatedPeer.width,
        height: updatedPeer.height,
        rttMs: updatedPeer.rttMs,
        savedUsername: values.username || null,
        hasSavedPassword: passwordPersisted,
        isFavorite: false,
        lastConnectedAt: Date.now(),
      };

      ipc("upsert_saved_peer", {
        profile,
        password: passwordPersisted ? values.password : null,
      }).catch((err: unknown) => {
        console.warn("Failed to persist peer profile:", err);
      });
    } catch (err: unknown) {
      console.error("Failed to connect to peer:", err);
      const errMsg = err instanceof Error ? err.message : String(err);
      setConnectionError(`Connection to ${values.host} failed: ${errMsg}`);
      throw err;
    }
  };

  const handleDisconnectPeer = async (peerId: string) => {
    cancelAutoReconnect(peerId);
    if (peersRef.current.find((p) => p.id === peerId)?.protocol === "orchard-stream") {
      // The tile disconnects its own stream when it unmounts.
      setPeers((prev) => prev.map((p) => (p.id === peerId ? { ...p, connected: false } : p)));
      return;
    }
    try {
      await ipc("disconnect_mac", { macId: peerId });
      setPeers((prev) => prev.map((p) => (p.id === peerId ? { ...p, connected: false } : p)));
    } catch (err: unknown) {
      console.warn("Failed to disconnect peer:", err);
    }
  };

  const triggerSnapshot = () => {
    window.dispatchEvent(new CustomEvent("orchard-snapshot"));
  };

  /** One entry point for every device: OrchardStream hosts become tiles in the grid, RFB hosts open the connect dialog. */
  const openPeer = (peer: PeerDevice) => {
    if (peer.protocol === "orchard-stream") {
      if (peer.paired && !streamPairing[peer.id]) {
        setPairingInput("");
        setPairingPeer(peer);
        return;
      }
      setPeers((prev) => prev.map((p) => (p.id === peer.id ? { ...p, connected: true } : p)));
      setActivePeerId(peer.id);
      return;
    }
    setConnectTarget(peer);
  };

  const handleQuickConnect = (inputStr: string) => {
    const raw = inputStr.trim();
    if (!raw) return;

    let host = raw;
    let port = 5901;
    let pin: string | null = null;

    if (raw.startsWith("orchardpane://")) {
      try {
        const url = new URL(raw);
        host = url.hostname;
        port = url.port ? parseInt(url.port, 10) : 5901;
        pin = url.searchParams.get("pin");
      } catch {
        const withoutProto = raw.replace("orchardpane://", "");
        const [hp, query] = withoutProto.split("?");
        if (hp) {
          const parts = hp.split(":");
          host = parts[0] || "";
          port = parts[1] ? parseInt(parts[1], 10) : 5901;
        }
        if (query) {
          const params = new URLSearchParams(query);
          pin = params.get("pin");
        }
      }
    } else if (raw.includes(":")) {
      const parts = raw.split(":");
      host = parts[0] || "";
      port = parseInt(parts[1] || "5901", 10) || 5901;
    }

    if (!host) return;

    const id = `orchard-${host}:${port}`;
    if (pin) {
      setStreamPairing((prev) => ({ ...prev, [id]: pin }));
    }

    const newPeer: PeerDevice = {
      id,
      name: host,
      host,
      port,
      width: 1920,
      height: 1080,
      rttMs: null,
      connected: true,
      protocol: "orchard-stream",
      paired: pin !== null,
      osKind: "unknown",
    };

    setPeers((prev) => {
      const existing = prev.find((p) => p.id === id);
      if (existing) {
        return prev.map((p) =>
          p.id === id ? { ...p, connected: true, paired: pin !== null || p.paired } : p,
        );
      }
      return [newPeer, ...prev];
    });

    setActivePeerId(id);
  };

  const renderViewport = (peer: PeerDevice, onEdgePortalTrigger?: () => void) => {
    return (
      <UnifiedStreamPlayer
        key={peer.id}
        peer={peer}
        streamId={peer.protocol === "orchard-stream" ? `tile-${peer.id}` : peer.id}
        pairingCode={streamPairing[peer.id]}
        focused={peer.id === activePeerId}
        onFocus={() => setActivePeerId(peer.id)}
        onClose={() => void handleDisconnectPeer(peer.id)}
        onEdgePortalTrigger={onEdgePortalTrigger ? () => onEdgePortalTrigger() : undefined}
        onToggleFullscreen={toggleFullscreen}
        isFullscreen={isFullscreen}
      />
    );
  };

  const handleRemovePeer = async (peerId: string) => {
    cancelAutoReconnect(peerId);
    const removed = peersRef.current.find((p) => p.id === peerId);
    if (removed?.protocol === "orchard-stream") {
      // Discovered, never saved or connected through the RFB session layer.
      setPeers((prev) => prev.filter((p) => p.id !== peerId));
      if (activePeerId === peerId) {
        setActivePeerId(null);
      }
      return;
    }
    try {
      await ipc("disconnect_mac", { macId: peerId }).catch(warnOnReject("disconnect_mac"));
      await ipc("remove_saved_peer", { peerId });
      setPeers((prev) => prev.filter((p) => p.id !== peerId));
      if (activePeerId === peerId) {
        setActivePeerId(null);
      }
    } catch (err: unknown) {
      console.warn("Failed to remove peer:", err);
    }
  };

  const toggleTerminalMode = async () => {
    if (activePeer) {
      ipc("release_all_keys", { macId: activePeer.id }).catch((err: unknown) => {
        console.warn("Failed to release keys on terminal mode toggle:", err);
      });
      const next = !terminalPassthrough;
      setManualPassthroughMap((prev) => ({ ...prev, [activePeer.id]: next }));
      try {
        await ipc("set_terminal_passthrough", { enabled: next });
      } catch (err: unknown) {
        console.warn("Failed to set terminal passthrough mode:", err);
      }
    }
  };

  return (
    <div
      style={{
        display: "flex",
        height: "100vh",
        width: "100vw",
        background: "#06080c",
        overflow: "hidden",
      }}
    >
      <NavigationRail
        currentTab={mainTab === "viewer" ? "devices" : mainTab}
        onSelectTab={(tab) => setMainTab(tab === "devices" ? "viewer" : tab)}
        onlineCount={peers.filter((p) => p.connected || p.rttMs !== null).length}
        scanning={scanning}
        onScan={handleScanLan}
        onAddDevice={() =>
          setConnectTarget({
            id: `peer-${Date.now()}`,
            name: "",
            host: "",
            port: 5900,
            width: 1920,
            height: 1080,
            rttMs: null,
            connected: false,
            osKind: "unknown",
          })
        }
        collapsed={sidebarCollapsed || isFullscreen}
      />

      <main
        style={{
          flex: 1,
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
          position: "relative",
        }}
      >
        {connectionError && (
          <div
            style={{
              background: "rgba(239, 68, 68, 0.2)",
              borderBottom: "1px solid rgba(239, 68, 68, 0.4)",
              color: "#fca5a5",
              padding: "8px 16px",
              fontSize: 12,
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              zIndex: 100,
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <span>⚠️</span>
              <span>{connectionError}</span>
            </div>
            <button
              onClick={() => setConnectionError(null)}
              style={{
                background: "transparent",
                border: "none",
                color: "#fca5a5",
                cursor: "pointer",
                fontSize: 16,
                padding: "0 4px",
              }}
              title={t.session.dismissError}
            >
              ×
            </button>
          </div>
        )}
        {mainTab === "host" ? (
          <HostControlPanel />
        ) : mainTab === "settings" ? (
          <SettingsView />
        ) : activePeer && activePeer.connected ? (
          <>
            <header
              style={{
                height: 50,
                borderBottom: "1px solid #1e2536",
                background: "#0f1420",
                display: isFullscreen ? "none" : "flex",
                alignItems: "center",
                justifyContent: "space-between",
                padding: "0 14px",
                gap: 8,
              }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <button
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => setSidebarCollapsed(!sidebarCollapsed)}
                  style={{
                    background: "transparent",
                    border: "1px solid #263047",
                    color: "#94a3b8",
                    padding: "4px 8px",
                    borderRadius: 6,
                    cursor: "pointer",
                  }}
                  title={t.session.sidebarToggle}
                >
                  ☰
                </button>
                <button
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => setShowCommandPalette(true)}
                  style={{
                    background: "#182133",
                    border: "1px solid #2a354d",
                    color: "#93c5fd",
                    padding: "4px 10px",
                    borderRadius: 6,
                    cursor: "pointer",
                    fontSize: 12,
                    display: "flex",
                    alignItems: "center",
                    gap: 6,
                  }}
                  title={t.commands.title}
                >
                  <span>🔍</span>
                  <span>{t.session.commandsButton}</span>
                  <kbd
                    style={{
                      fontSize: 10,
                      background: "#253147",
                      padding: "1px 5px",
                      borderRadius: 4,
                    }}
                  >
                    Ctrl+K
                  </kbd>
                </button>
                <div
                  style={{
                    fontSize: 13,
                    display: "flex",
                    alignItems: "center",
                    gap: 6,
                    marginLeft: 6,
                  }}
                >
                  <span>{getOsBadge(activePeer.osKind)}</span>
                  <strong>{activePeer.name}</strong>
                  <span style={{ color: "#64748b", fontSize: 11 }}>
                    ({activePeer.host}:{activePeer.port})
                  </span>
                </div>
              </div>

              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                {/* Multi-layout switcher */}
                <div
                  style={{
                    display: "flex",
                    background: "#151d2e",
                    borderRadius: 6,
                    padding: 2,
                    border: "1px solid #243048",
                  }}
                >
                  {(["1x1", "1x2", "2x2", "pip"] as const).map((l) => (
                    <button
                      key={l}
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => setLayoutMode(l)}
                      style={{
                        background: layoutMode === l ? "#3b82f6" : "transparent",
                        color: layoutMode === l ? "#ffffff" : "#64748b",
                        border: "none",
                        borderRadius: 4,
                        padding: "3px 8px",
                        fontSize: 11,
                        fontWeight: 600,
                        cursor: "pointer",
                      }}
                      title={l === "pip" ? t.hud.pip : `${t.commands.layoutCategory}: ${l}`}
                    >
                      {l === "pip" ? t.hud.pip : l}
                    </button>
                  ))}
                </div>

                <button onMouseDown={(e) => e.preventDefault()} onClick={toggleTerminalMode}>
                  {terminalPassthrough ? t.session.ctrlPassthrough : t.session.ctrlCmdSwap}
                </button>
                <button
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={() => setEdgePortal(!edgePortal)}
                >
                  {edgePortal ? t.session.edgePortalOn : t.session.edgePortalOff}
                </button>

                {activePeer.osKind === "macos" ? (
                  <>
                    <button
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => triggerGesture("MissionControl")}
                      title="Mission Control (⌃↑)"
                    >
                      ⌃↑
                    </button>
                    <button
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => triggerGesture("AppExpose")}
                      title="App Exposé (⌃↓)"
                    >
                      ⌃↓
                    </button>
                    <button
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => triggerGesture("Spotlight")}
                      title="Spotlight (⌘Space)"
                    >
                      ⌘Space
                    </button>
                  </>
                ) : (
                  <>
                    <button
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => triggerGesture("WinTaskView")}
                      title="Task View (Win+Tab)"
                    >
                      {t.hud.taskView}
                    </button>
                    <button
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => triggerGesture("WinShowDesktop")}
                      title="Show Desktop (Win+D)"
                    >
                      {t.hud.desktop}
                    </button>
                    <button
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => triggerGesture("WinLock")}
                      title="Lock Screen (Win+L)"
                    >
                      {t.hud.lock}
                    </button>
                    <button
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => triggerGesture("CtrlAltDel")}
                      title="Security Screen (Ctrl+Alt+Del)"
                    >
                      {t.hud.securityScreen}
                    </button>
                  </>
                )}

                <button
                  onMouseDown={(e) => e.preventDefault()}
                  onClick={toggleFullscreen}
                  style={{
                    background: "#1e293b",
                    border: "1px solid #334155",
                    color: "#cbd5e1",
                    padding: "4px 8px",
                    borderRadius: 6,
                    cursor: "pointer",
                    fontSize: 12,
                  }}
                  title={isFullscreen ? t.hud.exitFullscreen : t.hud.toggleFullscreen}
                >
                  ⛶
                </button>
              </div>
            </header>

            {/* One stable grid for every layout. OrchardStream tiles stay mounted
                (hidden with display:none) when a layout does not show them, so
                switching between 1x1, 1x2 and 2x2 never drops a live stream. */}
            {(() => {
              const isPip = layoutMode === "pip";
              const slots =
                layoutMode === "1x1" ? 1 : layoutMode === "1x2" ? 2 : layoutMode === "2x2" ? 4 : 2;
              const otherConnected = peers.filter((p) => p.id !== activePeer.id && p.connected);
              const visible = [activePeer, ...otherConnected].slice(0, slots);
              const visibleIds = new Set(visible.map((p) => p.id));
              const secondaryPeer = isPip ? (otherConnected[0] ?? null) : null;
              const mounted = peers.filter(
                (p) => visibleIds.has(p.id) || (p.protocol === "orchard-stream" && p.connected),
              );
              const edgePortalTrigger = edgePortal
                ? () => {
                    const idx = peers.findIndex((p) => p.id === activePeer.id);
                    const next = peers[(idx + 1) % peers.length];
                    if (next) setActivePeerId(next.id);
                  }
                : undefined;

              if (isPip) {
                return (
                  <div
                    style={{
                      flex: 1,
                      minHeight: 0,
                      position: "relative",
                      overflow: "hidden",
                      display: "flex",
                      flexDirection: "column",
                    }}
                  >
                    {/* Primary Active Stream */}
                    <div
                      style={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }}
                    >
                      {renderViewport(activePeer, edgePortalTrigger)}
                    </div>

                    {/* Floating Picture-in-Picture Secondary Stream */}
                    {secondaryPeer && (
                      <div
                        style={{
                          position: "absolute",
                          bottom: 24,
                          right: 24,
                          width: 360,
                          height: 225,
                          zIndex: 100,
                          borderRadius: 12,
                          overflow: "hidden",
                          boxShadow: "0 12px 36px rgba(0,0,0,0.85), 0 0 0 2px #3b82f6",
                          background: "#080c14",
                          display: "flex",
                          flexDirection: "column",
                        }}
                      >
                        <div
                          style={{
                            height: 28,
                            background: "rgba(15, 23, 42, 0.95)",
                            backdropFilter: "blur(8px)",
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            padding: "0 10px",
                            fontSize: 11,
                            borderBottom: "1px solid #1e293b",
                            userSelect: "none",
                          }}
                        >
                          <span
                            style={{
                              fontWeight: 600,
                              color: "#f8fafc",
                              display: "flex",
                              alignItems: "center",
                              gap: 6,
                            }}
                          >
                            <span>{getOsBadge(secondaryPeer.osKind)}</span>
                            <span>{secondaryPeer.name}</span>
                          </span>
                          <div style={{ display: "flex", gap: 4 }}>
                            <button
                              onClick={() => setActivePeerId(secondaryPeer.id)}
                              style={{
                                background: "#2563eb",
                                border: "none",
                                borderRadius: 4,
                                color: "#fff",
                                fontSize: 10,
                                fontWeight: 700,
                                padding: "2px 6px",
                                cursor: "pointer",
                              }}
                              title={t.session.swapToPrimary}
                            >
                              ⇄ {t.hud.swap}
                            </button>
                            <button
                              onClick={() => {
                                setActivePeerId(secondaryPeer.id);
                                setLayoutMode("1x1");
                              }}
                              style={{
                                background: "#1e293b",
                                border: "1px solid #334155",
                                borderRadius: 4,
                                color: "#94a3b8",
                                fontSize: 10,
                                padding: "2px 6px",
                                cursor: "pointer",
                              }}
                              title={t.hud.toggleFullscreen}
                            >
                              ⛶
                            </button>
                          </div>
                        </div>
                        <div style={{ flex: 1, minHeight: 0, position: "relative" }}>
                          {renderViewport(secondaryPeer)}
                        </div>
                      </div>
                    )}
                  </div>
                );
              }

              return (
                <div
                  style={{
                    flex: 1,
                    minHeight: 0,
                    display: "grid",
                    gridTemplateColumns: layoutMode === "1x1" ? "1fr" : "1fr 1fr",
                    gridTemplateRows: layoutMode === "2x2" ? "1fr 1fr" : "1fr",
                    gap: layoutMode === "1x1" ? 0 : 6,
                    padding: layoutMode === "1x1" ? 0 : 6,
                    background: layoutMode === "1x1" ? undefined : "#06080c",
                  }}
                >
                  {mounted.map((peer) => (
                    <div
                      key={peer.id}
                      onClick={() => setActivePeerId(peer.id)}
                      style={{
                        display: visibleIds.has(peer.id) ? "flex" : "none",
                        flexDirection: "column",
                        minHeight: 0,
                        border:
                          layoutMode === "1x1"
                            ? "none"
                            : peer.id === activePeer.id
                              ? "2px solid #3b82f6"
                              : "1px solid #1e2536",
                        borderRadius: layoutMode === "1x1" ? 0 : 8,
                        overflow: "hidden",
                        position: "relative",
                        background: "#0c101a",
                      }}
                    >
                      {layoutMode !== "1x1" && (
                        <div
                          style={{
                            height: 26,
                            background: "#0f172a",
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            padding: "0 10px",
                            fontSize: 11,
                            borderBottom: "1px solid #1e2536",
                          }}
                        >
                          <span>
                            {getOsBadge(peer.osKind)} <strong>{peer.name}</strong>
                          </span>
                          <span style={{ color: "#64748b" }}>
                            {peer.width}×{peer.height}
                          </span>
                        </div>
                      )}
                      <div
                        style={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }}
                      >
                        {renderViewport(peer, layoutMode === "1x1" ? edgePortalTrigger : undefined)}
                      </div>
                    </div>
                  ))}
                </div>
              );
            })()}
          </>
        ) : (
          <div
            style={{
              flex: 1,
              display: "flex",
              flexDirection: "column",
              padding: `${tokens.spacing.lg} ${tokens.spacing.xl}`,
              overflowY: "auto",
              background: tokens.colors.bgCanvas,
            }}
          >
            <DeviceToolbar
              searchQuery={deviceSearchQuery}
              onSearchChange={setDeviceSearchQuery}
              filter={deviceFilter}
              onFilterChange={setDeviceFilter}
              viewMode={deviceViewMode}
              onViewModeChange={setDeviceViewMode}
              scanning={scanning}
              onScan={handleScanLan}
              onAddDevice={() =>
                setConnectTarget({
                  id: `peer-${Date.now()}`,
                  name: "",
                  host: "",
                  port: 5900,
                  width: 1920,
                  height: 1080,
                  rttMs: null,
                  connected: false,
                  osKind: "unknown",
                })
              }
              onDirectConnectSubmit={handleQuickConnect}
            />

            {filteredPeers.length === 0 ? (
              <div
                style={{
                  padding: "64px 24px",
                  textAlign: "center",
                  color: tokens.colors.textMuted,
                  display: "flex",
                  flexDirection: "column",
                  alignItems: "center",
                  justifyContent: "center",
                }}
              >
                <div style={{ marginBottom: 14 }}>
                  <DevicesIcon size={40} color={tokens.colors.borderFocus} />
                </div>
                <h3
                  style={{
                    fontSize: 16,
                    fontWeight: 600,
                    color: tokens.colors.textPrimary,
                    margin: "0 0 6px 0",
                  }}
                >
                  {t.devices.noDevicesFound}
                </h3>
                <p style={{ fontSize: 13, margin: "0 0 20px 0", maxWidth: 440, lineHeight: 1.5 }}>
                  {t.devices.noDevicesHint}
                </p>
                <button
                  type="button"
                  onClick={handleScanLan}
                  disabled={scanning}
                  style={{
                    padding: "8px 18px",
                    borderRadius: tokens.radius.sm,
                    backgroundColor: tokens.colors.accent,
                    color: "#ffffff",
                    border: "none",
                    fontWeight: 600,
                    cursor: scanning ? "not-allowed" : "pointer",
                  }}
                >
                  {scanning ? t.nav.scanning : t.devices.rescan}
                </button>
              </div>
            ) : deviceViewMode === "grid" ? (
              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fill, minmax(310px, 1fr))",
                  gap: 16,
                  paddingBottom: 24,
                }}
              >
                {filteredPeers.map((peer) => (
                  <DeviceCard
                    key={peer.id}
                    device={peer}
                    onConnect={openPeer}
                    onRemove={(id) => void handleRemovePeer(id)}
                  />
                ))}
              </div>
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: 6, paddingBottom: 24 }}>
                {filteredPeers.map((peer) => (
                  <DeviceTableRow
                    key={peer.id}
                    device={peer}
                    onConnect={openPeer}
                    onRemove={(id) => void handleRemovePeer(id)}
                  />
                ))}
              </div>
            )}
          </div>
        )}
      </main>

      {/* Floating HUD in Fullscreen Mode */}
      <FloatingHud
        visible={isFullscreen && mainTab === "viewer"}
        peers={peers.filter((p) => p.connected)}
        activePeer={activePeer}
        layoutMode={layoutMode}
        onSelectPeer={(id) => setActivePeerId(id)}
        onSelectLayout={(l) => setLayoutMode(l)}
        onTriggerGesture={(g) => triggerGesture(g)}
        onExitFullscreen={toggleFullscreen}
        onTakeSnapshot={triggerSnapshot}
      />

      {/* Quick Command Palette (Ctrl+K) */}
      <CommandPalette
        open={showCommandPalette}
        peers={peers}
        activePeerId={activePeerId}
        onClose={() => setShowCommandPalette(false)}
        onSelectPeer={(id) => setActivePeerId(id)}
        onTriggerGesture={(g) => triggerGesture(g)}
        onToggleLayout={(l) => setLayoutMode(l)}
        onToggleFullscreen={toggleFullscreen}
        onToggleHostMode={() => setMainTab((prev) => (prev === "host" ? "viewer" : "host"))}
        onDisconnectPeer={handleDisconnectPeer}
        onTakeSnapshot={triggerSnapshot}
        onOpenConnectModal={() =>
          setConnectTarget({
            id: `peer-${Date.now()}`,
            name: "",
            host: "",
            port: 5900,
            width: 1920,
            height: 1080,
            rttMs: null,
            connected: false,
            osKind: "unknown",
          })
        }
      />

      {pairingPeer && (
        <div
          style={{
            position: "fixed",
            inset: 0,
            zIndex: 2000,
            background: "rgba(0,0,0,0.6)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
          }}
          onClick={() => setPairingPeer(null)}
        >
          <form
            onClick={(e) => e.stopPropagation()}
            onSubmit={(e) => {
              e.preventDefault();
              const code = pairingInput.trim();
              if (!code) return;
              const target = pairingPeer;
              setStreamPairing((prev) => ({ ...prev, [target.id]: code }));
              setPairingPeer(null);
              setPeers((prev) =>
                prev.map((p) => (p.id === target.id ? { ...p, connected: true } : p)),
              );
              setActivePeerId(target.id);
            }}
            style={{
              background: "#111827",
              border: "1px solid #374151",
              borderRadius: 12,
              padding: 20,
              width: 340,
              display: "flex",
              flexDirection: "column",
              gap: 12,
            }}
          >
            <strong style={{ fontSize: 15, color: "#f8fafc" }}>
              {t.session.pairingModalTitle} {pairingPeer.name}
            </strong>
            <span style={{ fontSize: 12, color: "#94a3b8" }}>{t.session.pairingModalDesc}</span>
            <input
              autoFocus
              type="text"
              maxLength={6}
              value={pairingInput}
              onChange={(e) => setPairingInput(e.target.value.replace(/[^0-9]/g, ""))}
              placeholder={t.session.pairingModalPlaceholder}
              style={{
                padding: "10px 14px",
                background: "#080c14",
                color: "#38bdf8",
                border: "1px solid #334155",
                borderRadius: 8,
                fontSize: 18,
                letterSpacing: 4,
                fontFamily: "monospace",
                textAlign: "center",
              }}
            />
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button type="button" onClick={() => setPairingPeer(null)}>
                {t.common.cancel}
              </button>
              <button type="submit" className="primary">
                {t.devices.connect}
              </button>
            </div>
          </form>
        </div>
      )}

      {connectTarget && (
        <ConnectModal
          initial={{
            peerId: connectTarget.id,
            name: connectTarget.name,
            host: connectTarget.host,
            port: connectTarget.port,
            osKind: connectTarget.osKind,
            username: connectTarget.savedUsername ?? "",
            hasSavedPassword: connectTarget.hasSavedPassword,
          }}
          onClose={() => setConnectTarget(null)}
          onSubmit={handleConnectSubmit}
        />
      )}
    </div>
  );
}
