import { useState, useEffect, useRef, useCallback } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { MacViewport } from "./components/MacViewport";
import { StreamView } from "./components/StreamView";
import { StreamTile } from "./components/StreamTile";
import { ConnectModal, ConnectFormValues } from "./components/ConnectModal";
import { HostControlPanel } from "./components/HostControlPanel";
import { CommandPalette } from "./components/CommandPalette";
import { FloatingHud } from "./components/FloatingHud";
import type {
  DiscoveredPeer,
  OrchardHostInfo,
  ServerInit,
  PeerDevice,
  SavedPeerProfile,
  PeerOsKind,
  PeerResizedPayload,
  PeerDisconnectedPayload,
  ClipboardPayload,
} from "./types/ipc";
import { warnOnReject } from "./lib/ipc";

function detectOsKind(isApple: boolean, desktopName: string, selectedKind: PeerOsKind): PeerOsKind {
  if (selectedKind && selectedKind !== "unknown") return selectedKind;
  if (isApple) return "macos";
  const lower = desktopName.toLowerCase();
  if (lower.includes("windows") || lower.includes("tightvnc") || lower.includes("ultravnc")) {
    return "windows";
  }
  if (lower.includes("linux") || lower.includes("x11vnc") || lower.includes("tigervnc") || lower.includes("wayvnc") || lower.includes("gnome")) {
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
  const [peers, setPeers] = useState<PeerDevice[]>([]);
  const [activePeerId, setActivePeerId] = useState<string | null>(null);
  const [manualPassthroughMap, setManualPassthroughMap] = useState<Record<string, boolean>>({});
  const [edgePortal, setEdgePortal] = useState<boolean>(false);
  const [mainTab, setMainTab] = useState<"viewer" | "host">("viewer");
  const [connectTarget, setConnectTarget] = useState<PeerDevice | null>(null);
  const [streamOpen, setStreamOpen] = useState(false);
  const [streamTarget, setStreamTarget] = useState<{ host: string; port: number } | null>(null);
  /** Pairing codes for OrchardStream hosts, kept in memory only. */
  const [streamPairing, setStreamPairing] = useState<Record<string, string>>({});
  const [pairingPeer, setPairingPeer] = useState<PeerDevice | null>(null);
  const [pairingInput, setPairingInput] = useState<string>("");

  // Automation hook: `ORCHARD_AUTO_STREAM=1` opens the OrchardStream panel at
  // startup so an end-to-end test can run without clicking the floating button.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    const open = () => setStreamOpen(true);
    window.addEventListener("orchard-open-stream", open);
    listen("orchard-open-stream", open)
      .then((fn) => {
        unlisten = fn;
      })
      .catch(warnOnReject("event unlisten"));
    void invoke("ui_trace", { event: "app-mounted" }).catch(warnOnReject("ui_trace"));
    void invoke<{ autoOpen?: boolean }>("stream_test_config")
      .then((config) => {
        if (config.autoOpen) {
          setStreamOpen(true);
        }
      })
      .catch(warnOnReject("stream_test_config"));
    return () => {
      window.removeEventListener("orchard-open-stream", open);
      unlisten?.();
    };
  }, []);
  const [scanning, setScanning] = useState<boolean>(false);
  const [layoutMode, setLayoutMode] = useState<"1x1" | "1x2" | "2x2">("1x1");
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

  const triggerGesture = useCallback((gesture: string) => {
    const currentActive = activePeerIdRef.current;
    if (!currentActive) return;
    invoke("trigger_mac_gesture", { macId: currentActive, gesture }).catch((err: unknown) => {
      console.warn("Failed to trigger gesture:", err);
    });
  }, []);

  // Auto-reconnect: Rust suppresses `peer-disconnected` for locally-initiated
  // disconnects, so any event that reaches the UI is an unexpected drop.
  // Retry with exponential backoff using the stored credential (RustDesk-style).
  const autoReconnectRef = useRef<Map<string, { attempts: number; timer: number | null }>>(new Map());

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
      password = await invoke<string | null>("get_saved_password", { peerId });
    } catch (err: unknown) {
      console.warn("Auto-reconnect: failed to read saved password:", err);
    }
    if (!password) {
      autoReconnectRef.current.delete(peerId);
      setConnectionError(`Connection to ${peer.name} lost. No saved password for auto-reconnect.`);
      return;
    }

    try {
      const info = await invoke<ServerInit>("connect_mac", {
        macId: peerId,
        host: peer.host,
        port: peer.port,
        username: peer.savedUsername?.trim() ? peer.savedUsername.trim() : null,
        password,
      });
      const detectedOs = detectOsKind(info.is_apple_server, info.desktop_name, peer.osKind ?? "unknown");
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
            : p
        )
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
          `Auto-reconnect to ${peer.name} failed after ${next.attempts} attempts: ${errMsg}`
        );
        return;
      }
      const delay = Math.min(
        AUTO_RECONNECT_BASE_DELAY_MS * 2 ** (next.attempts - 1),
        AUTO_RECONNECT_MAX_DELAY_MS
      );
      next.timer = window.setTimeout(() => {
        void attempt(peerId);
      }, delay);
      setConnectionError(
        `Reconnecting to ${peer.name} (attempt ${next.attempts + 1}/${MAX_AUTO_RECONNECT_ATTEMPTS})…`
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
        AUTO_RECONNECT_MAX_DELAY_MS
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
        `Connection to ${peer.name} lost — reconnecting (attempt ${state.attempts}/${MAX_AUTO_RECONNECT_ATTEMPTS})…`
      );
    },
    [performAutoReconnect]
  );

  // Load saved peers from local disk on startup
  useEffect(() => {
    invoke<SavedPeerProfile[]>("list_saved_peers")
      .then((saved) => {
        if (saved && saved.length > 0) {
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
            osKind: (p.osKind as PeerOsKind) || "macos",
          }));
          setPeers(mapped);
          const first = mapped[0];
          if (first) {
            setActivePeerId(first.id);
          }
        }
      })
      .catch((err: unknown) => {
        console.warn("Failed to load saved peers on startup:", err);
      });
  }, []);

  // Listen to remote resize, disconnect, and clipboard updates
  useEffect(() => {
    const unlistenResized = listen<PeerResizedPayload>("peer-resized", (event) => {
      const { mac_id, width, height } = event.payload;
      setPeers((prev) =>
        prev.map((p) => (p.id === mac_id ? { ...p, width, height } : p))
      );
    });

    const unlistenDisconnected = listen<PeerDisconnectedPayload>("peer-disconnected", (event) => {
      const { mac_id, reason } = event.payload;
      setPeers((prev) =>
        prev.map((p) => (p.id === mac_id ? { ...p, connected: false } : p))
      );
      if (reason && !reason.includes("cleanly")) {
        setConnectionError(`Peer ${mac_id} disconnected: ${reason}`);
      }
      scheduleAutoReconnect(mac_id);
    });

    const unlistenClipboard = listen<ClipboardPayload>("mac-clipboard-update", (event) => {
      if (event.payload.text) {
        lastCopiedTextRef.current = event.payload.text;
        navigator.clipboard.writeText(event.payload.text).catch((err: unknown) => {
          console.warn("Failed to write to local clipboard:", err);
        });
      }
    });

    interface HostClipboardPayload {
      guest_id: string;
      text: string;
    }

    const unlistenHostClipboard = listen<HostClipboardPayload>("host-clipboard-update", (event) => {
      if (event.payload.text) {
        lastCopiedTextRef.current = event.payload.text;
        navigator.clipboard.writeText(event.payload.text).catch((err: unknown) => {
          console.warn("Failed to write to local clipboard from host update:", err);
        });
      }
    });

    interface HookKeyPayload {
      type: "gesture" | "key";
      gesture?: string;
      dom_code?: string;
      down?: boolean;
    }

    const unlistenHook = listen<HookKeyPayload>("hook-key-event", (event) => {
      const payload = event.payload;
      const currentActive = activePeerIdRef.current;
      if (!currentActive) return;
      if (payload.type === "gesture" && payload.gesture) {
        const peerOs = peersRef.current.find((p) => p.id === currentActive)?.osKind;
        let mappedGesture = payload.gesture;
        if (peerOs === "windows" || peerOs === "linux") {
          if (payload.gesture === "Spotlight") mappedGesture = "WinSearch";
          if (payload.gesture === "AppSwitcherNext") mappedGesture = "WinTaskView";
        }
        triggerGesture(mappedGesture);
      } else if (payload.type === "key" && payload.dom_code !== undefined && payload.down !== undefined) {
        invoke("send_windows_key", {
          macId: currentActive,
          domCode: payload.dom_code,
          keyChar: null,
          down: payload.down,
        }).catch(warnOnReject("send_windows_key"));
      }
    });

    return () => {
      unlistenResized.then((fn) => fn()).catch((err: unknown) => {
        console.warn("Failed to unlisten from peer-resized:", err);
      });
      unlistenDisconnected.then((fn) => fn()).catch((err: unknown) => {
        console.warn("Failed to unlisten from peer-disconnected:", err);
      });
      unlistenClipboard.then((fn) => fn()).catch((err: unknown) => {
        console.warn("Failed to unlisten from mac-clipboard-update:", err);
      });
      unlistenHostClipboard.then((fn) => fn()).catch((err: unknown) => {
        console.warn("Failed to unlisten from host-clipboard-update:", err);
      });
      unlistenHook.then((fn) => fn()).catch((err: unknown) => {
        console.warn("Failed to unlisten from hook-key-event:", err);
      });
    };
  }, [triggerGesture, scheduleAutoReconnect]);

  const activePeer = peers.find((p) => p.id === activePeerId) ?? peers[0] ?? null;
  const isWindowsOrLinux = activePeer?.osKind === "windows" || activePeer?.osKind === "linux";
  const terminalPassthrough = activePeer ? (manualPassthroughMap[activePeer.id] ?? isWindowsOrLinux) : false;

  // Auto-sync terminal passthrough (Ctrl vs Cmd swap) to native backend
  useEffect(() => {
    invoke("set_terminal_passthrough", { enabled: terminalPassthrough }).catch(warnOnReject("set_terminal_passthrough"));
  }, [terminalPassthrough]);

  // Sync local clipboard to remote peer on window focus
  useEffect(() => {
    const syncLocalClipboard = async () => {
      if (!activePeer || !activePeer.connected) return;
      try {
        const text = await navigator.clipboard.readText();
        if (text && text !== lastCopiedTextRef.current) {
          lastCopiedTextRef.current = text;
          invoke("send_clipboard_to_mac", { macId: activePeer.id, text }).catch((err: unknown) => {
            console.warn("Failed to send clipboard to peer:", err);
          });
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
        if (currentActive) {
          invoke("release_all_keys", { macId: currentActive }).catch(warnOnReject("release_all_keys"));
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
      }
    };

    window.addEventListener("keydown", handleGlobalKeyDown);
    return () => window.removeEventListener("keydown", handleGlobalKeyDown);
  }, [toggleFullscreen]);

  const handleScanLan = async () => {
    setScanning(true);
    try {
      // Run the two mDNS browses one after the other: started together, the
      // second one can miss hosts (a freshly registered Android phone, for one).
      const discovered = await invoke<DiscoveredPeer[]>("discover_macs");
      const orchardHosts = await invoke<OrchardHostInfo[]>("discover_orchard_hosts", { timeoutMs: 3500 }).catch(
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
              nextList[idx] = { ...existing, name: h.name || existing.name, paired: h.paired ?? false };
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
                (d.alternate_ips && d.alternate_ips.includes(p.host))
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
                name: d.instance_name || (d.is_apple_screen_sharing ? `macOS Host (${d.ip})` : `Remote Host (${d.ip})`),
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
        if (!activePeerId && discovered.length > 0) {
          const firstDiscovered = discovered[0];
          if (firstDiscovered) {
            setActivePeerId(`peer-${(firstDiscovered.hostname || firstDiscovered.ip).replace(/[^a-zA-Z0-9]/g, "-")}:${firstDiscovered.port || 5900}`);
          }
        }
      }
    } catch (err: unknown) {
      console.error("Failed to discover LAN peers:", err);
    } finally {
      setScanning(false);
    }
  };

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
      const info = await invoke<ServerInit>("connect_mac", {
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
        return exists ? prev.map((p) => (p.id === targetId ? updatedPeer : p)) : [...prev, updatedPeer];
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

      invoke<SavedPeerProfile>("upsert_saved_peer", {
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
      await invoke("disconnect_mac", { macId: peerId });
      setPeers((prev) =>
        prev.map((p) => (p.id === peerId ? { ...p, connected: false } : p))
      );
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

  /** Advanced: the full-screen overlay with codec, native video and tuning options. */
  const openStreamOverlay = (peer: PeerDevice) => {
    setStreamTarget({ host: peer.host, port: peer.port });
    setStreamOpen(true);
  };

  const renderViewport = (peer: PeerDevice, onEdgePortalTrigger?: () => void) => {
    if (peer.protocol === "orchard-stream") {
      return (
        <StreamTile
          key={peer.id}
          streamId={`tile-${peer.id}`}
          name={peer.name}
          host={peer.host}
          port={peer.port}
          pairingCode={streamPairing[peer.id]}
          focused={peer.id === activePeerId}
          onFocus={() => setActivePeerId(peer.id)}
          onClose={() => void handleDisconnectPeer(peer.id)}
        />
      );
    }
    return (
      <MacViewport
        macId={peer.id}
        width={peer.width}
        height={peer.height}
        connected={peer.connected}
        onEdgePortalTrigger={onEdgePortalTrigger}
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
      await invoke("disconnect_mac", { macId: peerId }).catch(warnOnReject("disconnect_mac"));
      await invoke("remove_saved_peer", { peerId });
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
      invoke("release_all_keys", { macId: activePeer.id }).catch((err: unknown) => {
        console.warn("Failed to release keys on terminal mode toggle:", err);
      });
      const next = !terminalPassthrough;
      setManualPassthroughMap((prev) => ({ ...prev, [activePeer.id]: next }));
      try {
        await invoke("set_terminal_passthrough", { enabled: next });
      } catch (err: unknown) {
        console.warn("Failed to set terminal passthrough mode:", err);
      }
    }
  };

  return (
    <div style={{ display: "flex", height: "100vh", width: "100vw", background: "#06080c", overflow: "hidden" }}>
      <aside
        style={{
          width: 285,
          borderRight: "1px solid #1e2536",
          background: "#0d111a",
          padding: 14,
          display: isFullscreen || sidebarCollapsed ? "none" : "flex",
          flexDirection: "column",
          gap: 10,
          userSelect: "none",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <div style={{ fontWeight: 700, fontSize: 16 }}>OrchardPane</div>
          <button onClick={handleScanLan} disabled={scanning}>
            {scanning ? "Scanning..." : "Scan LAN"}
          </button>
        </div>

        <div style={{ display: "flex", gap: 4, backgroundColor: "#111824", padding: 3, borderRadius: 8 }}>
          <button
            type="button"
            onClick={() => setMainTab("viewer")}
            style={{
              flex: 1,
              padding: "6px 8px",
              fontSize: 12,
              borderRadius: 6,
              border: "none",
              backgroundColor: mainTab === "viewer" ? "#2563eb" : "transparent",
              color: mainTab === "viewer" ? "#fff" : "#9ca3af",
              cursor: "pointer",
              fontWeight: 600,
            }}
          >
            Remote Viewer
          </button>
          <button
            type="button"
            onClick={() => setMainTab("host")}
            style={{
              flex: 1,
              padding: "6px 8px",
              fontSize: 12,
              borderRadius: 6,
              border: "none",
              backgroundColor: mainTab === "host" ? "#2563eb" : "transparent",
              color: mainTab === "host" ? "#fff" : "#9ca3af",
              cursor: "pointer",
              fontWeight: 600,
            }}
          >
            Share Screen
          </button>
        </div>

        <div style={{ fontSize: 11, color: "#9ca3af" }}>
          Press <code>Ctrl + `</code> to cycle active device
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 8, flex: 1, overflowY: "auto" }}>
          {peers.length === 0 ? (
            <div style={{ padding: "24px 12px", textAlign: "center", color: "#6b7280", fontSize: 12 }}>
              No devices added yet.
              <br />
              Scan your network or click below to connect.
            </div>
          ) : (
            peers.map((peer) => {
              const isActive = activePeer ? peer.id === activePeer.id : false;
              return (
                <div
                  key={peer.id}
                  onClick={() => setActivePeerId(peer.id)}
                  style={{
                    padding: 12,
                    borderRadius: 10,
                    border: isActive ? "1px solid #3b82f6" : "1px solid #22293a",
                    background: isActive ? "rgba(37, 99, 235, 0.16)" : "#131824",
                    cursor: "pointer",
                    position: "relative",
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      <span style={{ fontSize: 12 }}>{getOsBadge(peer.osKind)}</span>
                      <span style={{ fontWeight: 600, fontSize: 13 }}>{peer.name}</span>
                      <span
                        title={peer.protocol === "orchard-stream" ? "Low-latency OrchardStream (H.264/HEVC/AV1)" : "RFB / VNC / Apple Screen Sharing"}
                        style={{ fontSize: 9, padding: "1px 5px", borderRadius: 4, background: "rgba(59,130,246,0.18)", color: "#93c5fd" }}
                      >
                        {peer.protocol === "orchard-stream" ? (peer.paired ? "STREAM · PAIRED" : "STREAM") : "RFB"}
                      </span>
                    </div>
                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      <span style={{ fontSize: 10, padding: "2px 6px", borderRadius: 4, background: peer.connected ? "rgba(16,185,129,0.2)" : "rgba(107,114,128,0.2)", color: peer.connected ? "#34d399" : "#9ca3af" }}>
                        {peer.connected ? "LIVE" : "IDLE"}
                      </span>
                      <button
                        onClick={(e) => {
                          e.stopPropagation();
                          handleRemovePeer(peer.id);
                        }}
                        style={{
                          background: "transparent",
                          border: "none",
                          color: "#6b7280",
                          cursor: "pointer",
                          padding: "0 2px",
                          fontSize: 14,
                        }}
                        title="Remove device"
                      >
                        ×
                      </button>
                    </div>
                  </div>
                  <div style={{ fontSize: 11, color: "#9ca3af", marginTop: 4 }}>
                    {peer.host}:{peer.port} {peer.rttMs !== null ? `• ${peer.rttMs} ms` : ""}
                  </div>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginTop: 8 }}>
                    <span style={{ fontSize: 11, color: "#60a5fa" }}>{peer.width}×{peer.height}</span>
                    <div style={{ display: "flex", gap: 5 }}>
                      {peer.connected ? (
                        <>
                          <button
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleDisconnectPeer(peer.id);
                            }}
                            style={{
                              padding: "3px 7px",
                              fontSize: 11,
                              background: "rgba(239, 68, 68, 0.2)",
                              color: "#fca5a5",
                              border: "1px solid rgba(239, 68, 68, 0.4)",
                              borderRadius: 4,
                              cursor: "pointer",
                            }}
                            title="Disconnect Session"
                          >
                            Disconnect
                          </button>
                          <button
                            hidden={peer.protocol === "orchard-stream"}
                            onClick={(e) => {
                              e.stopPropagation();
                              setConnectTarget(peer);
                            }}
                            style={{
                              padding: "3px 7px",
                              fontSize: 11,
                              background: "#374151",
                              color: "#e5e7eb",
                              border: "1px solid #4b5563",
                              borderRadius: 4,
                              cursor: "pointer",
                            }}
                          >
                            Reconnect
                          </button>
                        </>
                      ) : (
                        <>
                        {peer.protocol === "orchard-stream" && (
                          <button
                            onClick={(e) => {
                              e.stopPropagation();
                              openStreamOverlay(peer);
                            }}
                            style={{ padding: "3px 7px", fontSize: 11, background: "#374151", color: "#e5e7eb", border: "1px solid #4b5563", borderRadius: 4, cursor: "pointer" }}
                            title="Full-screen viewer with codec, native video and tuning options"
                          >
                            Full
                          </button>
                        )}
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            openPeer(peer);
                          }}
                          style={{
                            padding: "3px 9px",
                            fontSize: 11,
                            background: "#2563eb",
                            color: "#ffffff",
                            border: "none",
                            borderRadius: 4,
                            cursor: "pointer",
                          }}
                        >
                          Connect
                        </button>
                        </>
                      )}
                    </div>
                  </div>
                </div>
              );
            })
          )}
        </div>

        <button
          className="primary"
          onClick={() =>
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
        >
          + Add Remote Device
        </button>
      </aside>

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
              title="Dismiss error"
            >
              ×
            </button>
          </div>
        )}
        {mainTab === "host" ? (
          <HostControlPanel />
        ) : activePeer ? (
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
                  title="Toggle Sidebar (Ctrl+B)"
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
                  title="Open Quick Command Palette (Ctrl+K)"
                >
                  <span>🔍</span>
                  <span>Commands</span>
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
                  {(["1x1", "1x2", "2x2"] as const).map((l) => (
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
                      title={`Switch Layout: ${l} (Alt+${l === "1x1" ? "1" : l === "1x2" ? "2" : "3"})`}
                    >
                      {l}
                    </button>
                  ))}
                </div>

                <button onMouseDown={(e) => e.preventDefault()} onClick={toggleTerminalMode}>
                  {terminalPassthrough ? "Ctrl Passthrough" : "Ctrl ⌘ Swap"}
                </button>
                <button onMouseDown={(e) => e.preventDefault()} onClick={() => setEdgePortal(!edgePortal)}>
                  {edgePortal ? "Edge Portal: ON" : "Edge Portal: OFF"}
                </button>

                {activePeer.osKind === "macos" ? (
                  <>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("MissionControl")} title="Mission Control (⌃↑)">⌃↑</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("AppExpose")} title="App Exposé (⌃↓)">⌃↓</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("Spotlight")} title="Spotlight (⌘Space)">⌘Space</button>
                  </>
                ) : (
                  <>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("WinTaskView")} title="Task View (Win+Tab)">Task View</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("WinShowDesktop")} title="Show Desktop (Win+D)">Desktop</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("WinLock")} title="Lock Screen (Win+L)">Lock</button>
                    <button onMouseDown={(e) => e.preventDefault()} onClick={() => triggerGesture("CtrlAltDel")} title="Security Screen (Ctrl+Alt+Del)">Ctrl+Alt+Del</button>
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
                  title="Toggle Immersive Fullscreen Mode (F11)"
                >
                  ⛶
                </button>
              </div>
            </header>

            {/* One stable grid for every layout. OrchardStream tiles stay mounted
                (hidden with display:none) when a layout does not show them, so
                switching between 1x1, 1x2 and 2x2 never drops a live stream. */}
            {(() => {
              const slots = layoutMode === "1x1" ? 1 : layoutMode === "1x2" ? 2 : 4;
              const visible = [activePeer, ...peers.filter((p) => p.id !== activePeer.id && p.connected)].slice(0, slots);
              const visibleIds = new Set(visible.map((p) => p.id));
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
          <div style={{ flex: 1, display: "flex", flexDirection: "column", alignItems: "center", justifyContent: "center", color: "#9ca3af", gap: 16 }}>
            <div style={{ fontSize: 48 }}>🖥️</div>
            <div style={{ fontSize: 18, fontWeight: 600, color: "#f3f4f6" }}>No Active Device Selected</div>
            <div style={{ fontSize: 13, maxWidth: 420, textAlign: "center", lineHeight: 1.6, color: "#9ca3af" }}>
              Welcome to OrchardPane. Scan your local network to discover Screen Sharing peers, or add a device manually by IP or hostname.
            </div>
            <div style={{ display: "flex", gap: 12, marginTop: 8 }}>
              <button
                className="primary"
                onClick={handleScanLan}
                disabled={scanning}
                style={{ padding: "8px 18px", fontSize: 13 }}
              >
                {scanning ? "Scanning..." : "Scan Local Network (LAN)"}
              </button>
              <button
                onClick={() =>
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
                style={{ padding: "8px 18px", fontSize: 13 }}
              >
                + Add Device by IP
              </button>
            </div>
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
              setStreamPairing((prev) => ({ ...prev, [target.id]: code }));
              setPairingPeer(null);
              setPeers((prev) => prev.map((p) => (p.id === target.id ? { ...p, connected: true } : p)));
              setActivePeerId(target.id);
            }}
            style={{ background: "#111827", border: "1px solid #374151", borderRadius: 12, padding: 20, width: 340, display: "flex", flexDirection: "column", gap: 12 }}
          >
            <strong style={{ fontSize: 14 }}>Pairing code for {pairingPeer.name}</strong>
            <span style={{ fontSize: 12, color: "#9ca3af" }}>
              This host requires a pairing code. It is kept in memory only and asked again after a restart.
            </span>
            <input
              autoFocus
              type="password"
              value={pairingInput}
              onChange={(e) => setPairingInput(e.target.value)}
              placeholder="Paste the pairing code"
              style={{ padding: "8px 10px", background: "#1f2937", color: "#fff", border: "1px solid #4b5563", borderRadius: 6 }}
            />
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button type="button" onClick={() => setPairingPeer(null)}>Cancel</button>
              <button type="submit" className="primary">Connect</button>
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

      <button
        onClick={() => setStreamOpen(true)}
        title="Direct H.264 stream from the OrchardPane macOS host"
        style={{
          position: "fixed",
          right: 18,
          bottom: 18,
          zIndex: 1500,
          padding: "8px 14px",
          borderRadius: 999,
          border: "1px solid #33425f",
          background: "#1b2335",
          color: "#dbe2f0",
          fontSize: 12,
          letterSpacing: 0.3,
          cursor: "pointer",
          boxShadow: "0 8px 24px rgba(0,0,0,0.45)",
        }}
      >
        OrchardStream β
      </button>

      {streamOpen && (
        <StreamView
          target={streamTarget}
          onClose={() => {
            setStreamOpen(false);
            setStreamTarget(null);
          }}
        />
      )}
    </div>
  );
}
