import { useState, type FC } from "react";
import type { MacSystemGesture, PeerDevice } from "../types/ipc";

interface Props {
  open: boolean;
  peers: PeerDevice[];
  activePeerId: string | null;
  onClose: () => void;
  onSelectPeer: (peerId: string) => void;
  onTriggerGesture: (gesture: MacSystemGesture) => void;
  onToggleLayout: (layout: "1x1" | "1x2" | "2x2") => void;
  onToggleFullscreen: () => void;
  onToggleHostMode: () => void;
  onOpenConnectModal: () => void;
  onDisconnectPeer?: (peerId: string) => void;
  onTakeSnapshot?: () => void;
}

interface CommandItem {
  id: string;
  title: string;
  category: "Peers" | "Gestures" | "Layout" | "Actions";
  shortcut?: string;
  run: () => void;
}

export const CommandPalette: FC<Props> = ({
  open,
  peers,
  activePeerId,
  onClose,
  onSelectPeer,
  onTriggerGesture,
  onToggleLayout,
  onToggleFullscreen,
  onToggleHostMode,
  onOpenConnectModal,
  onDisconnectPeer,
  onTakeSnapshot,
}) => {
  const [query, setQuery] = useState("");
  const [selectedIndex, setSelectedIndex] = useState(0);

  const commands: CommandItem[] = [
    // Peer switches
    ...peers.map((peer) => ({
      id: `peer-${peer.id}`,
      title: `Switch to ${peer.name} (${peer.host})`,
      category: "Peers" as const,
      shortcut: peer.id === activePeerId ? "Active" : undefined,
      run: () => onSelectPeer(peer.id),
    })),
    // Layout switches
    {
      id: "layout-1x1",
      title: "Layout: Single Focus Mode (1×1)",
      category: "Layout",
      shortcut: "Alt+1",
      run: () => onToggleLayout("1x1"),
    },
    {
      id: "layout-1x2",
      title: "Layout: Side-by-Side Split View (1×2)",
      category: "Layout",
      shortcut: "Alt+2",
      run: () => onToggleLayout("1x2"),
    },
    {
      id: "layout-2x2",
      title: "Layout: Quad Matrix Wall (2×2)",
      category: "Layout",
      shortcut: "Alt+3",
      run: () => onToggleLayout("2x2"),
    },
    // Gestures
    {
      id: "gesture-mission-control",
      title: "macOS: Mission Control (⌃↑)",
      category: "Gestures",
      shortcut: "⌃↑",
      run: () => onTriggerGesture("MissionControl"),
    },
    {
      id: "gesture-app-expose",
      title: "macOS: App Exposé (⌃↓)",
      category: "Gestures",
      shortcut: "⌃↓",
      run: () => onTriggerGesture("AppExpose"),
    },
    {
      id: "gesture-spotlight",
      title: "macOS: Spotlight Search (⌘Space)",
      category: "Gestures",
      shortcut: "⌘Space",
      run: () => onTriggerGesture("Spotlight"),
    },
    {
      id: "gesture-screenshot",
      title: "macOS: Interactive Screenshot (⌘⇧4)",
      category: "Gestures",
      shortcut: "⌘⇧4",
      run: () => onTriggerGesture("ScreenshotArea"),
    },
    {
      id: "gesture-win-task-view",
      title: "Windows/Linux: Task View",
      category: "Gestures",
      shortcut: "Win+Tab",
      run: () => onTriggerGesture("WinTaskView"),
    },
    {
      id: "gesture-show-desktop",
      title: "Windows/Linux: Show Desktop",
      category: "Gestures",
      shortcut: "Win+D",
      run: () => onTriggerGesture("WinShowDesktop"),
    },
    {
      id: "gesture-lock-screen",
      title: "Windows/Linux: Lock Workstation",
      category: "Gestures",
      shortcut: "Win+L",
      run: () => onTriggerGesture("WinLock"),
    },
    {
      id: "gesture-ctrl-alt-del",
      title: "Windows/Linux: Security Screen",
      category: "Gestures",
      shortcut: "Ctrl+Alt+Del",
      run: () => onTriggerGesture("CtrlAltDel"),
    },
    // Global Actions
    {
      id: "action-fullscreen",
      title: "Toggle Immersive Fullscreen Mode",
      category: "Actions",
      shortcut: "F11",
      run: onToggleFullscreen,
    },
    {
      id: "action-host-mode",
      title: "Toggle Share This PC (Hosting Mode)",
      category: "Actions",
      run: onToggleHostMode,
    },
    {
      id: "action-add-device",
      title: "Add Remote Device by IP / Hostname",
      category: "Actions",
      run: onOpenConnectModal,
    },
    ...(onTakeSnapshot
      ? [
          {
            id: "action-snapshot",
            title: "Capture Lossless PNG Snapshot (📷)",
            category: "Actions" as const,
            shortcut: "📷",
            run: onTakeSnapshot,
          },
        ]
      : []),
    ...(onDisconnectPeer && activePeerId && peers.find((p) => p.id === activePeerId)?.connected
      ? [
          {
            id: "action-disconnect-peer",
            title: `Disconnect Active Device (${peers.find((p) => p.id === activePeerId)?.name || "Remote"})`,
            category: "Actions" as const,
            run: () => onDisconnectPeer(activePeerId),
          },
        ]
      : []),
  ];

  const filtered = commands.filter(
    (cmd) =>
      cmd.title.toLowerCase().includes(query.toLowerCase()) ||
      cmd.category.toLowerCase().includes(query.toLowerCase()),
  );

  const handleClose = () => {
    setQuery("");
    setSelectedIndex(0);
    onClose();
  };

  if (!open) return null;

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSelectedIndex((prev) => (prev + 1) % Math.max(filtered.length, 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelectedIndex((prev) => (prev - 1 + filtered.length) % Math.max(filtered.length, 1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (filtered[selectedIndex]) {
        filtered[selectedIndex].run();
        handleClose();
      }
    } else if (e.key === "Escape") {
      e.preventDefault();
      handleClose();
    }
  };

  return (
    <div
      onClick={handleClose}
      style={{
        position: "fixed",
        inset: 0,
        background: "rgba(0,0,0,0.65)",
        backdropFilter: "blur(8px)",
        zIndex: 9999,
        display: "flex",
        alignItems: "flex-start",
        justifyContent: "center",
        paddingTop: "12vh",
      }}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        style={{
          width: 580,
          maxHeight: "68vh",
          background: "#0f1420",
          border: "1px solid #2a354d",
          borderRadius: 12,
          boxShadow: "0 25px 60px rgba(0,0,0,0.7)",
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            padding: "12px 16px",
            borderBottom: "1px solid #1e2638",
          }}
        >
          <span style={{ fontSize: 16, marginRight: 10, color: "#60a5fa" }}>🔍</span>
          <input
            autoFocus
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={handleKeyDown}
            placeholder="Type a command, gesture, or machine name..."
            style={{
              flex: 1,
              background: "transparent",
              border: "none",
              outline: "none",
              color: "#f3f4f6",
              fontSize: 14,
            }}
          />
          <span
            style={{
              fontSize: 11,
              color: "#64748b",
              background: "#1a2233",
              padding: "2px 6px",
              borderRadius: 4,
            }}
          >
            ESC to close
          </span>
        </div>

        <div style={{ flex: 1, overflowY: "auto", padding: 8 }}>
          {filtered.length === 0 ? (
            <div style={{ padding: 24, textAlign: "center", color: "#64748b", fontSize: 13 }}>
              No matching commands found.
            </div>
          ) : (
            filtered.map((cmd, idx) => {
              const isSelected = idx === selectedIndex;
              return (
                <div
                  key={cmd.id}
                  onClick={() => {
                    cmd.run();
                    onClose();
                  }}
                  onMouseEnter={() => setSelectedIndex(idx)}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    padding: "10px 12px",
                    borderRadius: 8,
                    background: isSelected ? "#1e293b" : "transparent",
                    color: isSelected ? "#ffffff" : "#cbd5e1",
                    cursor: "pointer",
                    transition: "background 0.1s ease",
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                    <span
                      style={{
                        fontSize: 10,
                        textTransform: "uppercase",
                        letterSpacing: 0.5,
                        background: isSelected ? "#3b82f6" : "#222c40",
                        color: isSelected ? "#ffffff" : "#94a3b8",
                        padding: "2px 6px",
                        borderRadius: 4,
                        fontWeight: 600,
                      }}
                    >
                      {cmd.category}
                    </span>
                    <span style={{ fontSize: 13, fontWeight: 500 }}>{cmd.title}</span>
                  </div>
                  {cmd.shortcut && (
                    <span
                      style={{
                        fontSize: 11,
                        color: isSelected ? "#93c5fd" : "#64748b",
                        fontFamily: "monospace",
                      }}
                    >
                      {cmd.shortcut}
                    </span>
                  )}
                </div>
              );
            })
          )}
        </div>
      </div>
    </div>
  );
};
