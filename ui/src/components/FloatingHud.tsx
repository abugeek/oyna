import { useState, useEffect, useRef, type FC } from "react";
import type { MacSystemGesture, MediaPathStats, PeerDevice } from "../types/ipc";
import { useI18n } from "../design/i18n";

interface Props {
  visible: boolean;
  peers: PeerDevice[];
  activePeer: PeerDevice | null;
  layoutMode: "1x1" | "1x2" | "2x2" | "pip";
  onSelectPeer: (peerId: string) => void;
  onSelectLayout: (layout: "1x1" | "1x2" | "2x2" | "pip") => void;
  onTriggerGesture: (gesture: MacSystemGesture) => void;
  onExitFullscreen: () => void;
  onTakeSnapshot?: () => void;
  paused?: boolean;
  onTogglePause?: () => void;
  mediaPath?: MediaPathStats;
}

export const FloatingHud: FC<Props> = ({
  visible,
  peers,
  activePeer,
  layoutMode,
  onSelectPeer,
  onSelectLayout,
  onTriggerGesture,
  onExitFullscreen,
  onTakeSnapshot,
  paused = false,
  onTogglePause,
  mediaPath,
}) => {
  const { t } = useI18n();
  const [hovered, setHovered] = useState(false);
  const [showPill, setShowPill] = useState(true);
  const hideTimerRef = useRef<number | null>(null);

  useEffect(() => {
    if (!visible) return;

    // Reset pill to visible asynchronously on mount/visibility change and start auto-hide
    const initialTimer = window.setTimeout(() => {
      setShowPill(true);
      if (!hovered) {
        if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
        hideTimerRef.current = window.setTimeout(() => {
          setShowPill(false);
        }, 2500);
      }
    }, 0);

    const handleMouseMove = (e: globalThis.MouseEvent) => {
      if (e.clientY <= 24) {
        setShowPill(true);
        if (hideTimerRef.current) {
          window.clearTimeout(hideTimerRef.current);
        }
        if (!hovered) {
          hideTimerRef.current = window.setTimeout(() => {
            setShowPill(false);
          }, 2500);
        }
      }
    };

    window.addEventListener("mousemove", handleMouseMove);

    return () => {
      window.clearTimeout(initialTimer);
      window.removeEventListener("mousemove", handleMouseMove);
      if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
    };
  }, [visible, hovered]);

  if (!visible) return null;

  return (
    <div
      onMouseEnter={() => {
        setHovered(true);
        setShowPill(true);
        if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
      }}
      onMouseLeave={() => {
        setHovered(false);
        if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
        hideTimerRef.current = window.setTimeout(() => {
          setShowPill(false);
        }, 2500);
      }}
      style={{
        position: "fixed",
        top: showPill ? 12 : -70,
        left: "50%",
        transform: "translateX(-50%)",
        background: "rgba(15, 23, 42, 0.92)",
        backdropFilter: "blur(16px)",
        border: "1px solid rgba(59, 130, 246, 0.35)",
        borderRadius: 30,
        boxShadow: "0 15px 40px rgba(0,0,0,0.7)",
        padding: "6px 14px",
        display: "flex",
        alignItems: "center",
        gap: 10,
        zIndex: 9000,
        transition: "top 0.25s cubic-bezier(0.16, 1, 0.3, 1), opacity 0.25s ease",
        opacity: showPill ? 1 : 0,
        pointerEvents: showPill ? "auto" : "none",
      }}
    >
      {/* Machine switcher pills */}
      <div
        style={{ display: "flex", gap: 4, borderRight: "1px solid var(--border)", paddingRight: 8 }}
      >
        {peers.map((peer) => {
          const isActive = peer.id === activePeer?.id;
          return (
            <button
              key={peer.id}
              onClick={() => onSelectPeer(peer.id)}
              style={{
                background: isActive ? "var(--accent)" : "rgba(30, 41, 59, 0.6)",
                border: "none",
                borderRadius: 16,
                padding: "3px 10px",
                color: isActive ? "#ffffff" : "var(--text-secondary)",
                fontSize: 11,
                fontWeight: 600,
                cursor: "pointer",
                transition: "all 0.15s ease",
              }}
            >
              {peer.name || peer.host}
            </button>
          );
        })}
      </div>

      {/* Layout selector */}
      <div
        style={{ display: "flex", gap: 3, borderRight: "1px solid var(--border)", paddingRight: 8 }}
      >
        {(["1x1", "1x2", "2x2", "pip"] as const).map((l) => (
          <button
            key={l}
            onClick={() => onSelectLayout(l)}
            style={{
              background: layoutMode === l ? "#1e293b" : "transparent",
              border: layoutMode === l ? "1px solid var(--accent)" : "1px solid transparent",
              borderRadius: 6,
              padding: "2px 6px",
              color: layoutMode === l ? "var(--accent)" : "var(--text-muted)",
              fontSize: 10,
              fontWeight: 700,
              cursor: "pointer",
            }}
            title={`Layout: ${l}`}
          >
            {l}
          </button>
        ))}
      </div>

      {/* OS gestures */}
      <div style={{ display: "flex", gap: 4 }}>
        {activePeer?.osKind === "macos" ? (
          <>
            <button
              onClick={() => onTriggerGesture("MissionControl")}
              style={actionBtnStyle}
              title="Mission Control (⌃↑)"
            >
              ⌃↑ {t.hud.missionControl}
            </button>
            <button
              onClick={() => onTriggerGesture("Spotlight")}
              style={actionBtnStyle}
              title="Spotlight (⌘Space)"
            >
              ⌘ {t.hud.spotlight}
            </button>
          </>
        ) : (
          <>
            <button
              onClick={() => onTriggerGesture("WinTaskView")}
              style={actionBtnStyle}
              title="Task View (Win+Tab)"
            >
              {t.hud.taskView}
            </button>
            <button
              onClick={() => onTriggerGesture("WinShowDesktop")}
              style={actionBtnStyle}
              title="Show Desktop (Win+D)"
            >
              {t.hud.desktop}
            </button>
            <button
              onClick={() => onTriggerGesture("WinLock")}
              style={actionBtnStyle}
              title="Lock Screen (Win+L)"
            >
              {t.hud.lock}
            </button>
            <button
              onClick={() => onTriggerGesture("CtrlAltDel")}
              style={actionBtnStyle}
              title="Security Screen (Ctrl+Alt+Del)"
            >
              {t.hud.securityScreen}
            </button>
          </>
        )}
      </div>

      {/* Lossless Snapshot button */}
      {onTakeSnapshot && (
        <button
          onClick={onTakeSnapshot}
          style={{
            background: "rgba(59, 130, 246, 0.2)",
            border: "1px solid rgba(59, 130, 246, 0.4)",
            borderRadius: 14,
            padding: "3px 10px",
            color: "#93c5fd",
            fontSize: 11,
            fontWeight: 600,
            cursor: "pointer",
          }}
          title={t.hud.snapshot}
        >
          {t.hud.snapshot}
        </button>
      )}

      {/* Pause / Resume button */}
      {onTogglePause && (
        <button
          onClick={onTogglePause}
          style={{
            background: paused ? "rgba(234, 179, 8, 0.25)" : "rgba(30, 41, 59, 0.7)",
            border: paused ? "1px solid rgba(234, 179, 8, 0.6)" : "1px solid var(--border)",
            borderRadius: 14,
            padding: "3px 10px",
            color: paused ? "#fef08a" : "#cbd5e1",
            fontSize: 11,
            fontWeight: 600,
            cursor: "pointer",
            transition: "all 0.15s ease",
          }}
          title={paused ? t.hud.resume : t.hud.pause}
        >
          {paused ? `▶ ${t.hud.resume}` : `⏸ ${t.hud.pause}`}
        </button>
      )}

      {/* Zero-Copy / Efficiency status pill */}
      {mediaPath && (
        <span
          title={`Zero-copy pipeline: ${mediaPath.cpuPixelBytes} B CPU copies, ${mediaPath.gpuCopies} GPU copies, ${mediaPath.droppedFrames} dropped frames`}
          style={{
            fontSize: 10,
            color: mediaPath.cpuPixelBytes === 0 ? "#4ade80" : "#f59e0b",
            background: "rgba(15, 23, 42, 0.8)",
            padding: "2px 8px",
            borderRadius: 10,
            border: "1px solid rgba(255, 255, 255, 0.1)",
            display: "inline-flex",
            alignItems: "center",
            gap: 4,
          }}
        >
          <span
            style={{
              width: 6,
              height: 6,
              borderRadius: "50%",
              background: mediaPath.cpuPixelBytes === 0 ? "#4ade80" : "#f59e0b",
            }}
          />
          {mediaPath.cpuPixelBytes === 0 ? "Zero-Copy" : `${mediaPath.cpuPixelBytes}B CPU`}
        </span>
      )}

      {/* Exit fullscreen button */}
      <button
        onClick={onExitFullscreen}
        style={{
          background: "rgba(239, 68, 68, 0.2)",
          border: "1px solid rgba(239, 68, 68, 0.4)",
          borderRadius: 14,
          padding: "3px 10px",
          color: "#fca5a5",
          fontSize: 11,
          fontWeight: 600,
          cursor: "pointer",
        }}
        title="Exit Fullscreen (F11)"
      >
        ✕ {t.hud.exitFullscreen}
      </button>
    </div>
  );
};

const actionBtnStyle: React.CSSProperties = {
  background: "rgba(30, 41, 59, 0.7)",
  border: "1px solid var(--border)",
  borderRadius: 14,
  padding: "3px 9px",
  color: "#cbd5e1",
  fontSize: 11,
  cursor: "pointer",
};
