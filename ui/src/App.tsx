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
import type { MacSystemGesture, PeerDevice, PeerOsKind, SavedPeerProfile } from "./types/ipc";
import { ipc, onIpcEvent, warnOnReject } from "./lib/ipc";

const peerIdFor = (host: string, port: number) => `orchard-${host}:${port}`;
/** Stream id the viewer tile registers with the Rust stream manager. */
const streamIdFor = (peerId: string) => `tile-${peerId}`;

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
      if (!matchName && !matchHost) return false;
    }
    if (deviceFilter === "macos" && p.osKind !== "macos") return false;
    if (deviceFilter === "windows" && p.osKind !== "windows") return false;
    return true;
  });

  const toggleFullscreen = useCallback(async () => {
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
    ipc("send_orchard_gesture", { gesture, streamId: streamIdFor(currentActive) }).catch(
      warnOnReject("send_orchard_gesture"),
    );
  }, []);

  const handleScanLan = useCallback(async () => {
    setScanning(true);
    try {
      const orchardHosts = await ipc("discover_orchard_hosts", { timeoutMs: 3500 });
      if (orchardHosts.length > 0) {
        setPeers((prev) => {
          const nextList = [...prev];
          for (const h of orchardHosts) {
            const id = peerIdFor(h.ip, h.port);
            const idx = nextList.findIndex((p) => p.id === id);
            const existing = idx >= 0 ? nextList[idx] : undefined;
            if (existing) {
              nextList[idx] = { ...existing, name: h.name || existing.name, paired: h.paired ?? false, pairingUnknown: h.security === "unknown" };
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
                paired: h.paired ?? false,
                pairingUnknown: h.security === "unknown",
              });
            }
          }
          return nextList;
        });
      }
    } catch (err: unknown) {
      console.error("Failed to discover OrchardStream hosts:", err);
    } finally {
      setScanning(false);
    }
  }, []);

  // Show remembered devices first, then scan the LAN for hosts.
  useEffect(() => {
    let cancelled = false;
    const timer = window.setTimeout(() => {
      ipc("list_saved_peers")
        .then((saved) => {
          if (cancelled) return;
          const remembered = saved
            .filter((p) => p.protocol === "orchard-stream")
            .map<PeerDevice>((p) => ({
              id: peerIdFor(p.host, p.port),
              name: p.name,
              host: p.host,
              port: p.port,
              width: p.width || 1920,
              height: p.height || 1080,
              rttMs: null,
              connected: false,
              osKind: (p.osKind as PeerOsKind) || "unknown",
              saved: true,
              hasSavedCode: p.hasSavedPassword,
              paired: p.hasSavedPassword,
            }));
          setPeers((prev) => [...remembered.filter((r) => !prev.some((p) => p.id === r.id)), ...prev]);
        })
        .catch(warnOnReject("list_saved_peers"))
        .finally(() => {
          if (!cancelled) void handleScanLan();
        });
    }, 0);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [handleScanLan]);

  // Keys and system gestures caught by the Windows keyboard hook go to the focused stream.
  useEffect(() => {
    const unlistenHook = onIpcEvent("hook-key-event", (event) => {
      const payload = event.payload;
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
      } else if (payload.type === "key" && payload.dom_code !== undefined && payload.down !== undefined) {
        ipc("send_orchard_key", {
          domCode: payload.dom_code,
          keyChar: null,
          down: payload.down,
          streamId: streamIdFor(currentActive),
        }).catch(warnOnReject("send_orchard_key"));
      }
    });

    return () => {
      unlistenHook.then((fn) => fn()).catch((err: unknown) => {
        console.warn("Failed to unlisten from hook-key-event:", err);
      });
    };
  }, [triggerGesture]);

  const activePeer = peers.find((p) => p.id === activePeerId) ?? peers[0] ?? null;
  const isWindowsOrLinux = activePeer?.osKind === "windows" || activePeer?.osKind === "linux";
  const terminalPassthrough = activePeer ? (manualPassthroughMap[activePeer.id] ?? isWindowsOrLinux) : false;

  // Auto-sync terminal passthrough (Ctrl vs Cmd swap) to native backend
  useEffect(() => {
    ipc("set_terminal_passthrough", { enabled: terminalPassthrough }).catch(warnOnReject("set_terminal_passthrough"));
  }, [terminalPassthrough]);

  // Sync local clipboard to remote peer on window focus
  useEffect(() => {
    const syncLocalClipboard = async () => {
      if (!activePeer || !activePeer.connected) return;
      try {
        const text = await navigator.clipboard.readText();
        if (text && text !== lastCopiedTextRef.current) {
          lastCopiedTextRef.current = text;
          ipc("send_orchard_clipboard", { text, streamId: streamIdFor(activePeer.id) }).catch(
            warnOnReject("send_orchard_clipboard"),
          );
        }
      } catch {
        // Clipboard read may be blocked if document focus is restricted
      }
    };

    window.addEventListener("focus", syncLocalClipboard);
    return () => window.removeEventListener("focus", syncLocalClipboard);
  }, [activePeer]);

  // Global Studio shortcuts (Ctrl+K palette, Ctrl+B sidebar, F11 fullscreen, Alt+1/2/3 layout, Ctrl+` cycle)
  useEffect(() => {
    const handleGlobalKeyDown = (e: globalThis.KeyboardEvent) => {
      if (e.ctrlKey && e.code === "Backquote") {
        e.preventDefault();
        const currentActive = activePeerIdRef.current;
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
        void toggleFullscreen();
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
      } else if ((e.ctrlKey || e.metaKey) && ["1", "2", "3", "4"].includes(e.key) && !e.shiftKey && !e.altKey) {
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

  /** Remember a device (and its pairing code, in the OS keychain) so it can be reconnected in one click. */
  const rememberPeer = useCallback((peer: PeerDevice, code: string | null) => {
    const profile: SavedPeerProfile = {
      id: peer.id,
      name: peer.name,
      host: peer.host,
      port: peer.port,
      osKind: peer.osKind ?? "unknown",
      protocol: "orchard-stream",
      width: peer.width,
      height: peer.height,
      rttMs: peer.rttMs,
      savedUsername: null,
      hasSavedPassword: Boolean(code) || Boolean(peer.hasSavedCode),
      isFavorite: false,
      lastConnectedAt: Date.now(),
    };
    ipc("upsert_saved_peer", { profile, password: code })
      .then(() => {
        setPeers((prev) =>
          prev.map((p) => (p.id === peer.id ? { ...p, saved: true, hasSavedCode: profile.hasSavedPassword } : p)),
        );
      })
      .catch(warnOnReject("upsert_saved_peer"));
  }, []);

  /** Open a stream to the peer, optionally with a pairing code, and remember it. */
  const startStream = (peer: PeerDevice, code: string | null) => {
    if (code) {
      setStreamPairing((prev) => ({ ...prev, [peer.id]: code }));
    }
    setPeers((prev) =>
      prev.some((p) => p.id === peer.id)
        ? prev.map((p) => (p.id === peer.id ? { ...p, connected: true, paired: code ? true : p.paired } : p))
        : [{ ...peer, connected: true, paired: code ? true : peer.paired }, ...prev],
    );
    setActivePeerId(peer.id);
    rememberPeer(peer, code);
  };

  const handleConnectSubmit = async (values: ConnectFormValues) => {
    const code = values.password.trim();
    startStream(
      {
        id: peerIdFor(values.host, values.port),
        name: values.name || values.host,
        host: values.host,
        port: values.port,
        width: 1920,
        height: 1080,
        rttMs: null,
        connected: false,
        osKind: "unknown",
      },
      code || null,
    );
  };

  const handleDisconnectPeer = async (peerId: string) => {
    // The tile disconnects its own stream when it unmounts.
    setPeers((prev) => prev.map((p) => (p.id === peerId ? { ...p, connected: false } : p)));
  };

  const triggerSnapshot = () => {
    window.dispatchEvent(new CustomEvent("orchard-snapshot"));
  };

  /** One entry point for every device. Remembered pairing codes are used silently; otherwise ask for one only when the host needs it. */
  const openPeer = (peer: PeerDevice) => {
    if (streamPairing[peer.id] || !(peer.paired || peer.pairingUnknown)) {
      startStream(peer, null);
      return;
    }
    if (peer.hasSavedCode) {
      ipc("get_saved_password", { peerId: peer.id })
        .then((code) => {
          if (code) {
            startStream(peer, null);
            setStreamPairing((prev) => ({ ...prev, [peer.id]: code }));
          } else {
            setPairingInput("");
            setPairingPeer(peer);
          }
        })
        .catch((err: unknown) => {
          console.warn("Failed to read saved pairing code:", err);
          setPairingInput("");
          setPairingPeer(peer);
        });
      return;
    }
    setPairingInput("");
    setPairingPeer(peer);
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

    startStream(
      {
        id: peerIdFor(host, port),
        name: host,
        host,
        port,
        width: 1920,
        height: 1080,
        rttMs: null,
        connected: false,
        osKind: "unknown",
      },
      pin,
    );
  };

  const renderViewport = (peer: PeerDevice, onEdgePortalTrigger?: () => void) => {
    return (
      <UnifiedStreamPlayer
        key={peer.id}
        peer={peer}
        streamId={streamIdFor(peer.id)}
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

  const handleRemovePeer = (peerId: string) => {
    ipc("remove_saved_peer", { peerId }).catch(warnOnReject("remove_saved_peer"));
    setPeers((prev) => prev.filter((p) => p.id !== peerId));
    if (activePeerId === peerId) {
      setActivePeerId(null);
    }
  };

  const toggleTerminalMode = async () => {
    if (activePeer) {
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
    <div style={{ display: "flex", height: "100vh", width: "100vw", background: "#06080c", overflow: "hidden" }}>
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
            port: 5901,
            width: 1920,
            height: 1080,
            rttMs: null,
            connected: false,
            osKind: "unknown",
          })
        }
        collapsed={sidebarCollapsed || isFullscreen}
      />

      <main style={{ flex: 1, display: "flex", flexDirection: "column", overflow: "hidden", position: "relative" }}>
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
                  <kbd style={{ fontSize: 10, background: "#253147", padding: "1px 5px", borderRadius: 4 }}>Ctrl+K</kbd>
                </button>
                <div style={{ fontSize: 13, display: "flex", alignItems: "center", gap: 6, marginLeft: 6 }}>
                  <span>{getOsBadge(activePeer.osKind)}</span>
                  <strong>{activePeer.name}</strong>
                  <span style={{ color: "#64748b", fontSize: 11 }}>({activePeer.host}:{activePeer.port})</span>
                </div>
              </div>

              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                {/* Multi-layout switcher */}
                <div style={{ display: "flex", background: "#151d2e", borderRadius: 6, padding: 2, border: "1px solid #243048" }}>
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
                <button onMouseDown={(e) => e.preventDefault()} onClick={() => setEdgePortal(!edgePortal)}>
                  {edgePortal ? t.session.edgePortalOn : t.session.edgePortalOff}
                </button>

                {activePeer.osKind === "macos" ? (
                  <>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("MissionControl")} title="Mission Control (⌃↑)">⌃↑</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("AppExpose")} title="App Exposé (⌃↓)">⌃↓</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("Spotlight")} title="Spotlight (⌘Space)">⌘Space</button>
                  </>
                ) : (
                  <>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("WinTaskView")} title="Task View (Win+Tab)">{t.hud.taskView}</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("WinShowDesktop")} title="Show Desktop (Win+D)">{t.hud.desktop}</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("WinLock")} title="Lock Screen (Win+L)">{t.hud.lock}</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("CtrlAltDel")} title="Security Screen (Ctrl+Alt+Del)">{t.hud.securityScreen}</button>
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
              const slots = layoutMode === "1x1" ? 1 : layoutMode === "1x2" ? 2 : layoutMode === "2x2" ? 4 : 2;
              const otherConnected = peers.filter((p) => p.id !== activePeer.id && p.connected);
              const visible = [activePeer, ...otherConnected].slice(0, slots);
              const visibleIds = new Set(visible.map((p) => p.id));
              const secondaryPeer = isPip ? otherConnected[0] ?? null : null;
              const mounted = peers.filter(
                (p) => visibleIds.has(p.id) || p.connected,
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
                  <div style={{ flex: 1, minHeight: 0, position: "relative", overflow: "hidden", display: "flex", flexDirection: "column" }}>
                    {/* Primary Active Stream */}
                    <div style={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }}>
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
                          <span style={{ fontWeight: 600, color: "#f8fafc", display: "flex", alignItems: "center", gap: 6 }}>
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
                        <div style={{ height: 26, background: "#0f172a", display: "flex", alignItems: "center", justifyContent: "space-between", padding: "0 10px", fontSize: 11, borderBottom: "1px solid #1e2536" }}>
                          <span>{getOsBadge(peer.osKind)} <strong>{peer.name}</strong></span>
                          <span style={{ color: "#64748b" }}>{peer.width}×{peer.height}</span>
                        </div>
                      )}
                      <div style={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }}>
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
                  port: 5901,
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
                <h3 style={{ fontSize: 16, fontWeight: 600, color: tokens.colors.textPrimary, margin: "0 0 6px 0" }}>
                  {t.devices.noDevicesFound}
                </h3>
                <p style={{ fontSize: 13, margin: "0 0 20px 0", maxWidth: 440, lineHeight: 1.5 }}>
                  {t.devices.noDevicesHint}
                </p>
                <div
                  style={{
                    textAlign: "left",
                    maxWidth: 440,
                    margin: "0 0 22px 0",
                    padding: "14px 18px",
                    borderRadius: tokens.radius.md,
                    border: `1px solid ${tokens.colors.borderSubtle}`,
                    backgroundColor: tokens.colors.bgSurface,
                  }}
                >
                  <strong style={{ display: "block", marginBottom: 8, fontSize: 13, color: tokens.colors.textPrimary }}>
                    {t.devices.getStartedTitle}
                  </strong>
                  <ol style={{ margin: 0, paddingLeft: 18, fontSize: 12.5, lineHeight: 1.6 }}>
                    <li>{t.devices.getStartedHost}</li>
                    <li>{t.devices.getStartedViewer}</li>
                    <li>{t.devices.getStartedManual}</li>
                  </ol>
                </div>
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
                    onRemove={handleRemovePeer}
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
                    onRemove={handleRemovePeer}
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
            port: 5901,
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
          style={{ position: "fixed", inset: 0, zIndex: 2000, background: "rgba(0,0,0,0.6)", display: "flex", alignItems: "center", justifyContent: "center" }}
          onClick={() => setPairingPeer(null)}
        >
          <form
            onClick={(e) => e.stopPropagation()}
            onSubmit={(e) => {
              e.preventDefault();
              const code = pairingInput.trim();
              if (!code) return;
              const target = pairingPeer;
              setPairingPeer(null);
              startStream(target, code);
            }}
            style={{ background: "#111827", border: "1px solid #374151", borderRadius: 12, padding: 20, width: 340, display: "flex", flexDirection: "column", gap: 12 }}
          >
            <strong style={{ fontSize: 15, color: "#f8fafc" }}>{t.session.pairingModalTitle} {pairingPeer.name}</strong>
            <span style={{ fontSize: 12, color: "#94a3b8" }}>
              {pairingPeer.pairingUnknown
                ? "This host was found by IP, so its pairing requirement is unknown. Enter the PIN shown by the host, or continue without a PIN if the host does not use one."
                : t.session.pairingModalDesc}
            </span>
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
              <button type="button" onClick={() => setPairingPeer(null)}>{t.common.cancel}</button>
              {pairingPeer.pairingUnknown && (
                <button type="button" onClick={() => {
                  const target = pairingPeer;
                  setPairingPeer(null);
                  startStream(target, null);
                }}>Connect without PIN</button>
              )}
              <button type="submit" className="primary">{t.devices.connect}</button>
            </div>
          </form>
        </div>
      )}

      {connectTarget && (
        <ConnectModal
          initial={{
            name: connectTarget.name,
            host: connectTarget.host,
            port: connectTarget.port,
          }}
          onClose={() => setConnectTarget(null)}
          onSubmit={handleConnectSubmit}
        />
      )}
    </div>
  );
}
