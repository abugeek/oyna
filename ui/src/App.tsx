import { useState, useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { MacViewport } from "./components/MacViewport";
import { ConnectModal, ConnectFormValues } from "./components/ConnectModal";
import type { DiscoveredPeer, ServerInit, PeerDevice } from "./types/ipc";

export function App() {
  const [macs, setMacs] = useState<PeerDevice[]>([
    {
      id: "mac-mini-1",
      name: "Mac Mini #1 (Primary)",
      host: "mac-mini-1.local",
      port: 5900,
      width: 1920,
      height: 1080,
      rttMs: 0.5,
      connected: false,
    },
    {
      id: "mac-mini-2",
      name: "Mac Mini #2 (Secondary)",
      host: "mac-mini-2.local",
      port: 5900,
      width: 1920,
      height: 1080,
      rttMs: 0.6,
      connected: false,
    },
  ]);
  const [activeMacId, setActiveMacId] = useState<string>("mac-mini-1");
  const [terminalPassthrough, setTerminalPassthrough] = useState<boolean>(false);
  const [edgePortal, setEdgePortal] = useState<boolean>(false);
  const [connectTarget, setConnectTarget] = useState<PeerDevice | null>(null);
  const [scanning, setScanning] = useState<boolean>(false);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.code === "Backquote") {
        e.preventDefault();
        setActiveMacId((prev) => {
          if (macs.length === 0) return prev;
          const idx = macs.findIndex((m) => m.id === prev);
          const next = macs[(idx + 1) % macs.length];
          return next ? next.id : prev;
        });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [macs]);

  const activeMac = macs.find((m) => m.id === activeMacId) ?? macs[0];

  const handleScanLan = async () => {
    setScanning(true);
    try {
      const discovered = await invoke<DiscoveredPeer[]>("discover_macs");
      if (discovered.length > 0) {
        const mapped: PeerDevice[] = discovered.map((d, idx) => ({
          id: `mac-lan-${idx + 1}`,
          name: d.instance_name || `Peer (${d.ip})`,
          host: d.ip,
          port: d.port || 5900,
          width: 1920,
          height: 1080,
          rttMs: d.rtt_ms ?? null,
          connected: false,
          isAppleServer: d.is_apple_screen_sharing,
        }));
        setMacs(mapped);
        const first = mapped[0];
        if (first) {
          setActiveMacId(first.id);
        }
      }
    } catch (err: unknown) {
      console.error("Failed to discover LAN peers:", err);
    } finally {
      setScanning(false);
    }
  };

  const handleConnectSubmit = async (values: ConnectFormValues) => {
    const targetId = connectTarget?.id ?? `peer-${Date.now()}`;
    try {
      const info = await invoke<ServerInit>("connect_mac", {
        macId: targetId,
        host: values.host,
        port: values.port,
        username: values.username.trim() ? values.username.trim() : null,
        password: values.password,
      });
      setMacs((prev) => {
        const exists = prev.some((m) => m.id === targetId);
        const updated: PeerDevice = {
          id: targetId,
          name: info.desktop_name || values.name,
          host: values.host,
          port: values.port,
          width: info.width || 1920,
          height: info.height || 1080,
          rttMs: connectTarget?.rttMs ?? 0.5,
          connected: true,
          isAppleServer: info.is_apple_server,
        };
        return exists ? prev.map((m) => (m.id === targetId ? updated : m)) : [...prev, updated];
      });
      setActiveMacId(targetId);
    } catch (err: unknown) {
      console.error("Failed to connect to peer:", err);
      throw err;
    }
  };

  const toggleTerminalMode = async () => {
    const next = !terminalPassthrough;
    setTerminalPassthrough(next);
    try {
      await invoke("set_terminal_passthrough", { enabled: next });
    } catch (err: unknown) {
      console.warn("Failed to set terminal passthrough mode:", err);
    }
  };

  const triggerGesture = (gesture: string) => {
    if (!activeMac) return;
    invoke("trigger_mac_gesture", { macId: activeMac.id, gesture }).catch((err: unknown) => {
      console.warn("Failed to trigger gesture:", err);
    });
  };

  return (
    <div style={{ display: "flex", height: "100vh", width: "100vw" }}>
      <aside style={{ width: 275, borderRight: "1px solid #1e2536", background: "#0d111a", padding: 14, display: "flex", flexDirection: "column", gap: 10 }}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <div style={{ fontWeight: 700, fontSize: 17 }}>🍎 OrchardPane</div>
          <button onClick={handleScanLan} disabled={scanning}>
            {scanning ? "Scanning..." : "Scan LAN"}
          </button>
        </div>
        <div style={{ fontSize: 11, color: "#9ca3af" }}>
          Press <code>Ctrl + `</code> to swap active peer
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 8, flex: 1, overflowY: "auto" }}>
          {macs.map((mac) => {
            const isActive = activeMac ? mac.id === activeMac.id : false;
            return (
              <div
                key={mac.id}
                onClick={() => setActiveMacId(mac.id)}
                style={{
                  padding: 12,
                  borderRadius: 10,
                  border: isActive ? "1px solid #3b82f6" : "1px solid #22293a",
                  background: isActive ? "rgba(37, 99, 235, 0.16)" : "#131824",
                  cursor: "pointer",
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <span style={{ fontWeight: 600, fontSize: 13 }}>{mac.name}</span>
                  <span style={{ fontSize: 10, padding: "2px 6px", borderRadius: 4, background: mac.connected ? "rgba(16,185,129,0.2)" : "rgba(107,114,128,0.2)", color: mac.connected ? "#34d399" : "#9ca3af" }}>
                    {mac.connected ? "LIVE" : "IDLE"}
                  </span>
                </div>
                <div style={{ fontSize: 11, color: "#9ca3af", marginTop: 4 }}>
                  {mac.host}:{mac.port} {mac.rttMs !== null ? `• ${mac.rttMs} ms` : ""}
                </div>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginTop: 8 }}>
                  <span style={{ fontSize: 11, color: "#60a5fa" }}>{mac.width}×{mac.height}</span>
                  <button
                    onClick={(e) => {
                      e.stopPropagation();
                      setConnectTarget(mac);
                    }}
                  >
                    {mac.connected ? "Reconnect" : "Connect"}
                  </button>
                </div>
              </div>
            );
          })}
        </div>

        <button
          className="primary"
          onClick={() =>
            setConnectTarget({
              id: `peer-${macs.length + 1}`,
              name: `Peer #${macs.length + 1}`,
              host: "",
              port: 5900,
              width: 1920,
              height: 1080,
              rttMs: null,
              connected: false,
            })
          }
        >
          + Add Peer by IP / Hostname
        </button>
      </aside>

      <main style={{ flex: 1, display: "flex", flexDirection: "column" }}>
        {activeMac ? (
          <>
            <header style={{ height: 50, borderBottom: "1px solid #1e2536", background: "#0f1420", display: "flex", alignItems: "center", justifyContent: "space-between", padding: "0 16px" }}>
              <div style={{ fontSize: 13 }}>
                <strong>{activeMac.name}</strong> ({activeMac.host}:{activeMac.port})
              </div>
              <div style={{ display: "flex", gap: 6 }}>
                <button onClick={toggleTerminalMode}>
                  {terminalPassthrough ? "Terminal Ctrl: ON" : "Mac ⌘ Swap: ON"}
                </button>
                <button onClick={() => setEdgePortal(!edgePortal)}>
                  {edgePortal ? "Edge Portal: ON" : "Edge Portal: OFF"}
                </button>
                <button onClick={() => triggerGesture("MissionControl")}>Mission Control (⌃↑)</button>
                <button onClick={() => triggerGesture("AppExpose")}>App Exposé (⌃↓)</button>
                <button onClick={() => triggerGesture("Spotlight")}>Spotlight (⌘Space)</button>
                <button onClick={() => triggerGesture("SpaceLeft")}>Space ◀</button>
                <button onClick={() => triggerGesture("SpaceRight")}>Space ▶</button>
                <button onClick={() => triggerGesture("ScreenshotArea")}>Screenshot (⌘⇧4)</button>
              </div>
            </header>

            <MacViewport
              macId={activeMac.id}
              width={activeMac.width}
              height={activeMac.height}
              connected={activeMac.connected}
              onEdgePortalTrigger={
                edgePortal
                  ? () => {
                      const idx = macs.findIndex((m) => m.id === activeMac.id);
                      const next = macs[(idx + 1) % macs.length];
                      if (next) setActiveMacId(next.id);
                    }
                  : undefined
              }
            />
          </>
        ) : (
          <div style={{ flex: 1, display: "flex", flexDirection: "column", alignItems: "center", justifyContent: "center", color: "#9ca3af", gap: 12 }}>
            <div style={{ fontSize: 28 }}>🖥️</div>
            <div style={{ fontSize: 16, fontWeight: 600, color: "#e5e7eb" }}>No Active Device Selected</div>
            <div style={{ fontSize: 13, maxWidth: 360, textAlign: "center", lineHeight: 1.5 }}>
              Scan your local network to discover peers or add a device manually using the button in the sidebar.
            </div>
          </div>
        )}
      </main>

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
