import { useState, useEffect, useCallback, type FC } from "react";
import type { DisplayInfo, HostAddressInfo, HostStatus } from "../types/ipc";
import { ipc, useIpcEvent, warnOnReject } from "../lib/ipc";
import { generatePin } from "../lib/pin";

export const HostControlPanel: FC = () => {
  const [running, setRunning] = useState<boolean>(false);
  const [displays, setDisplays] = useState<DisplayInfo[]>([]);
  const [hostAddresses, setHostAddresses] = useState<HostAddressInfo[]>([]);
  const [selectedDisplayId, setSelectedDisplayId] = useState<number>(1);
  const [initialPin, setInitialPin] = useState<string>(() => generatePin());
  const [livePin, setLivePin] = useState<string | null>(null);
  const [pinActive, setPinActive] = useState<boolean>(false);
  const [attemptsRemaining, setAttemptsRemaining] = useState<number | null>(null);
  const [expiresAtMs, setExpiresAtMs] = useState<number | null>(null);
  const [currentTime, setCurrentTime] = useState<number>(() => Date.now());
  const [copiedPin, setCopiedPin] = useState<boolean>(false);
  const [copiedLink, setCopiedLink] = useState<boolean>(false);
  const [askFirst, setAskFirst] = useState<boolean>(false);
  const [viewOnly, setViewOnly] = useState<boolean>(false);
  const [modePreset, setModePreset] = useState<"desk" | "game">("desk");
  const [busy, setBusy] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);
  const [hostStatus, setHostStatus] = useState<HostStatus | null>(null);

  const clearPanelState = useCallback(() => {
    setRunning(false);
    setHostStatus(null);
    setLivePin(null);
    setPinActive(false);
    setExpiresAtMs(null);
    setAttemptsRemaining(null);
    setCopiedPin(false);
    setCopiedLink(false);
    setInitialPin(generatePin());
  }, []);

  useEffect(() => {
    if (expiresAtMs === null) {
      return;
    }
    const interval = window.setInterval(() => {
      setCurrentTime(Date.now());
    }, 1000);
    return () => {
      window.clearInterval(interval);
    };
  }, [expiresAtMs]);

  const remainingSeconds =
    expiresAtMs !== null ? Math.max(0, Math.ceil((expiresAtMs - currentTime) / 1000)) : null;

  const refreshStatus = useCallback(async () => {
    try {
      const status = await ipc("get_host_status");
      setHostStatus(status);
      setRunning(status.is_hosting);
    } catch (err: unknown) {
      console.warn("Failed to get host status:", err);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;

    ipc("get_host_status")
      .then((status) => {
        if (!cancelled) {
          setHostStatus(status);
          setRunning(status.is_hosting);
        }
      })
      .catch((err: unknown) => {
        console.warn("Failed to get initial host status:", err);
      });

    ipc("list_local_displays")
      .then((res) => {
        if (cancelled) return;
        setDisplays(res);
        const primary = res.find((d) => d.is_primary);
        if (primary) {
          setSelectedDisplayId(primary.id);
        } else if (res[0]) {
          setSelectedDisplayId(res[0].id);
        }
      })
      .catch((err: unknown) => {
        console.warn("Failed to list local displays:", err);
      });

    ipc("get_host_addresses")
      .then((addrs) => {
        if (!cancelled) setHostAddresses(addrs);
      })
      .catch((err: unknown) => {
        console.warn("Failed to get host addresses:", err);
      });

    return () => {
      cancelled = true;
    };
  }, [refreshStatus]);

  useIpcEvent(
    "host-started",
    () => {
      void refreshStatus().catch(warnOnReject("refreshStatus"));
    },
    [refreshStatus],
  );

  useIpcEvent(
    "host-stopped",
    () => {
      clearPanelState();
      void refreshStatus().catch(warnOnReject("refreshStatus"));
    },
    [clearPanelState, refreshStatus],
  );

  useIpcEvent(
    "host-guest-connected",
    () => {
      void refreshStatus().catch(warnOnReject("refreshStatus"));
    },
    [refreshStatus],
  );

  useIpcEvent(
    "host-guest-disconnected",
    () => {
      void refreshStatus().catch(warnOnReject("refreshStatus"));
    },
    [refreshStatus],
  );

  useIpcEvent(
    "host-display-switched",
    () => {
      void refreshStatus().catch(warnOnReject("refreshStatus"));
    },
    [refreshStatus],
  );

  useIpcEvent("host-pin-updated", (payload) => {
    if (payload.active && payload.pin) {
      setCurrentTime(Date.now());
      setLivePin(payload.pin);
      setPinActive(true);
      setAttemptsRemaining(payload.attempts_remaining);
      setExpiresAtMs(payload.expires_at_ms);
    } else {
      setLivePin(null);
      setPinActive(false);
      setAttemptsRemaining(null);
      setExpiresAtMs(null);
    }
  });

  const handleKickGuest = async (guestId: string) => {
    setError(null);
    try {
      await ipc("kick_guest", { guestId });
      await refreshStatus();
    } catch (err: unknown) {
      setError(String(err));
    }
  };

  const handleToggleGuestPermission = async (guestId: string, currentViewOnly: boolean) => {
    setError(null);
    try {
      await ipc("set_guest_permission", {
        guestId,
        viewOnly: !currentViewOnly,
      });
      await refreshStatus();
    } catch (err: unknown) {
      setError(String(err));
    }
  };

  const handleSwitchDisplay = async (newId: number) => {
    if (running) {
      setError(null);
      try {
        await ipc("switch_host_display", { displayId: newId });
        setSelectedDisplayId(newId);
        await refreshStatus();
      } catch (err: unknown) {
        setError(String(err));
        // Reset selected display back to the active one; do not leave optimistic UI state
        if (hostStatus) {
          const active = displays.find((d) => d.name === hostStatus.display_name);
          if (active) setSelectedDisplayId(active.id);
        }
      }
    } else {
      setSelectedDisplayId(newId);
    }
  };

  const handleSendHostClipboard = async () => {
    setError(null);
    try {
      const text = await navigator.clipboard.readText();
      await ipc("send_host_clipboard", { text });
    } catch (err: unknown) {
      setError(String(err));
    }
  };

  const toggleHosting = async () => {
    setBusy(true);
    setError(null);
    try {
      if (running) {
        await ipc("stop_hosting");
        clearPanelState();
      } else {
        const fps = modePreset === "game" ? 120 : 60;
        const bitrateKbps = modePreset === "game" ? 80_000 : 50_000;
        const status = await ipc("start_hosting", {
          req: {
            display_id: selectedDisplayId,
            auth_mode: { Pin: initialPin },
            port: 5901,
            default_view_only: viewOnly,
            mode: modePreset,
            fps,
            bitrate_kbps: bitrateKbps,
          },
        });
        setHostStatus(status);
        setRunning(true);
        console.info(`Started hosting at ${fps}fps / ${bitrateKbps}kbps`);
      }
    } catch (err: unknown) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  const copyPin = async () => {
    if (!livePin) return;
    try {
      await navigator.clipboard.writeText(livePin);
      setCopiedPin(true);
      setTimeout(() => setCopiedPin(false), 2000);
    } catch (err: unknown) {
      console.warn("Failed to copy PIN:", err);
    }
  };

  const handleRotatePin = async () => {
    setError(null);
    try {
      await ipc("rotate_host_pin");
    } catch (err: unknown) {
      setError(String(err));
    }
  };

  const copyInviteLink = async () => {
    if (!livePin) return;
    const bestIp =
      hostAddresses.find((a) => a.is_vpn_or_tailscale)?.ip || hostAddresses[0]?.ip || "127.0.0.1";
    const port = hostStatus?.bound_port || 5901;
    const invite = `orchardpane://${bestIp}:${port}?pin=${livePin}`;
    try {
      await navigator.clipboard.writeText(invite);
      setCopiedLink(true);
      setTimeout(() => setCopiedLink(false), 2000);
    } catch (err: unknown) {
      console.warn("Failed to copy invite link:", err);
    }
  };

  return (
    <div
      style={{
        display: "flex",
        flexDirection: "column",
        height: "100%",
        padding: "32px",
        color: "#f3f4f6",
        overflowY: "auto",
        maxWidth: "720px",
        margin: "0 auto",
      }}
    >
      <div style={{ marginBottom: "28px" }}>
        <h2 style={{ fontSize: "1.75rem", fontWeight: "700", margin: "0 0 8px 0", color: "#fff" }}>
          Share This Screen
        </h2>
        <p style={{ margin: 0, color: "#94a3b8", fontSize: "0.9375rem", lineHeight: 1.5 }}>
          Broadcast your display with ultra-low latency hardware encoding. Macs, Windows PCs, and
          mobile devices on your Wi-Fi can view and optionally control this machine.
        </p>
      </div>

      {error && (
        <div
          style={{
            padding: "12px 16px",
            backgroundColor: "rgba(239, 68, 68, 0.15)",
            border: "1px solid rgba(239, 68, 68, 0.4)",
            color: "#fca5a5",
            borderRadius: "8px",
            marginBottom: "24px",
            fontSize: "0.875rem",
          }}
        >
          {error}
        </div>
      )}

      {/* Hero Hosting Card */}
      <div
        style={{
          backgroundColor: "#0d131f",
          border: running ? "2px solid #10b981" : "1px solid #1e293b",
          borderRadius: "16px",
          padding: "28px",
          marginBottom: "28px",
          boxShadow: running ? "0 0 30px rgba(16, 185, 129, 0.15)" : "none",
          transition: "border-color 0.3s, box-shadow 0.3s",
        }}
      >
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            marginBottom: "20px",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: "12px" }}>
            <span
              style={{
                display: "inline-block",
                width: "12px",
                height: "12px",
                borderRadius: "50%",
                backgroundColor: running ? "#10b981" : "#64748b",
                boxShadow: running ? "0 0 10px #10b981" : "none",
              }}
            />
            <strong style={{ fontSize: "1.125rem", color: "#f8fafc" }}>
              {running ? "Screen Sharing Active" : "Screen Sharing Idle"}
            </strong>
          </div>
          <span
            style={{
              padding: "4px 10px",
              borderRadius: "6px",
              background: running ? "rgba(16, 185, 129, 0.2)" : "rgba(100, 116, 139, 0.2)",
              color: running ? "#34d399" : "#94a3b8",
              fontSize: "0.75rem",
              fontWeight: 700,
              letterSpacing: "0.5px",
            }}
          >
            {running ? `PORT ${hostStatus?.bound_port || 5901}` : "OFFLINE"}
          </span>
        </div>

        {/* 6-Digit PIN Display */}
        <div
          style={{
            background: "#080c14",
            border: "1px solid #1e293b",
            borderRadius: "12px",
            padding: "16px 20px",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            marginBottom: "24px",
          }}
        >
          {pinActive && livePin ? (
            <>
              <div>
                <div
                  style={{
                    fontSize: "0.75rem",
                    color: "#64748b",
                    fontWeight: 600,
                    textTransform: "uppercase",
                    letterSpacing: "0.5px",
                  }}
                >
                  Pairing PIN (Give to viewer)
                </div>
                <div
                  style={{
                    fontSize: "1.75rem",
                    fontWeight: 800,
                    color: "#38bdf8",
                    letterSpacing: "4px",
                    fontFamily: "monospace",
                    marginTop: "4px",
                  }}
                >
                  {livePin.slice(0, 3)} {livePin.slice(3)}
                </div>
                <div
                  style={{
                    fontSize: "0.75rem",
                    color: "#94a3b8",
                    marginTop: "4px",
                    display: "flex",
                    gap: "10px",
                  }}
                >
                  {remainingSeconds !== null && (
                    <span>
                      expires in {String(Math.floor(remainingSeconds / 60)).padStart(2, "0")}:
                      {String(remainingSeconds % 60).padStart(2, "0")}
                    </span>
                  )}
                  {attemptsRemaining !== null && (
                    <span>
                      {attemptsRemaining} attempt{attemptsRemaining === 1 ? "" : "s"} remaining
                    </span>
                  )}
                </div>
              </div>
              <div style={{ display: "flex", gap: "8px" }}>
                <button
                  onClick={() => void copyPin()}
                  style={{
                    padding: "8px 14px",
                    backgroundColor: copiedPin ? "#10b981" : "#1e293b",
                    color: "#fff",
                    border: "1px solid #334155",
                    borderRadius: "8px",
                    fontSize: "0.8125rem",
                    fontWeight: 600,
                    cursor: "pointer",
                    transition: "background-color 0.2s",
                  }}
                >
                  {copiedPin ? "✓ Copied" : "Copy PIN"}
                </button>
                <button
                  onClick={() => void handleRotatePin()}
                  style={{
                    padding: "8px 12px",
                    backgroundColor: "#1e293b",
                    color: "#94a3b8",
                    border: "1px solid #334155",
                    borderRadius: "8px",
                    fontSize: "0.8125rem",
                    cursor: "pointer",
                  }}
                  title="Generate new PIN"
                  aria-label="Generate new PIN"
                >
                  🔄
                </button>
              </div>
            </>
          ) : (
            <div>
              <div
                style={{
                  fontSize: "0.75rem",
                  color: "#64748b",
                  fontWeight: 600,
                  textTransform: "uppercase",
                  letterSpacing: "0.5px",
                }}
              >
                Pairing PIN
              </div>
              <div style={{ fontSize: "0.875rem", color: "#94a3b8", marginTop: "6px" }}>
                Pairing PIN is not active.
              </div>
            </div>
          )}
        </div>

        {/* Network Addresses & Invite Link */}
        {hostAddresses.length > 0 && (
          <div style={{ marginBottom: "20px" }}>
            <div
              style={{
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
                marginBottom: "8px",
              }}
            >
              <span
                style={{
                  fontSize: "0.75rem",
                  color: "#64748b",
                  fontWeight: 600,
                  textTransform: "uppercase",
                  letterSpacing: "0.5px",
                }}
              >
                Network IP Addresses
              </span>
              <div style={{ display: "flex", gap: "8px" }}>
                {pinActive && livePin && (
                  <button
                    onClick={() => void copyInviteLink()}
                    style={{
                      background: copiedLink ? "#10b981" : "rgba(59, 130, 246, 0.15)",
                      border: copiedLink
                        ? "1px solid #10b981"
                        : "1px solid rgba(59, 130, 246, 0.3)",
                      color: copiedLink ? "#fff" : "#60a5fa",
                      borderRadius: "6px",
                      padding: "4px 10px",
                      fontSize: "0.75rem",
                      fontWeight: 600,
                      cursor: "pointer",
                    }}
                  >
                    {copiedLink ? "✓ Invite Copied" : "📋 Copy Invite Link"}
                  </button>
                )}
                {running && (
                  <button
                    onClick={() => void handleSendHostClipboard()}
                    style={{
                      background: "rgba(59, 130, 246, 0.15)",
                      border: "1px solid rgba(59, 130, 246, 0.3)",
                      color: "#60a5fa",
                      borderRadius: "6px",
                      padding: "4px 10px",
                      fontSize: "0.75rem",
                      fontWeight: 600,
                      cursor: "pointer",
                    }}
                  >
                    📋 Send Clipboard to Viewers
                  </button>
                )}
              </div>
            </div>
            <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
              {hostAddresses.map((addr) => (
                <span
                  key={addr.ip}
                  style={{
                    background: addr.is_vpn_or_tailscale ? "rgba(168, 85, 247, 0.15)" : "#080c14",
                    border: addr.is_vpn_or_tailscale
                      ? "1px solid rgba(168, 85, 247, 0.3)"
                      : "1px solid #1e293b",
                    color: addr.is_vpn_or_tailscale ? "#c084fc" : "#94a3b8",
                    padding: "4px 8px",
                    borderRadius: "6px",
                    fontSize: "0.75rem",
                    fontFamily: "monospace",
                    display: "flex",
                    alignItems: "center",
                    gap: "6px",
                  }}
                >
                  <span style={{ color: addr.is_vpn_or_tailscale ? "#a855f7" : "#3b82f6" }}>●</span>
                  <span>{addr.ip}</span>
                  {addr.is_vpn_or_tailscale && (
                    <span style={{ fontSize: "0.6875rem", opacity: 0.8 }}>({addr.name})</span>
                  )}
                </span>
              ))}
            </div>
          </div>
        )}

        {/* Connected Viewers */}
        {running && hostStatus && hostStatus.guests.length > 0 && (
          <div style={{ marginBottom: "20px" }}>
            <div
              style={{
                fontSize: "0.75rem",
                color: "#64748b",
                fontWeight: 600,
                textTransform: "uppercase",
                letterSpacing: "0.5px",
                marginBottom: "8px",
              }}
            >
              Connected Viewers ({hostStatus.guests.length})
            </div>
            <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
              {hostStatus.guests.map((guest) => (
                <div
                  key={guest.id}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    padding: "10px 14px",
                    backgroundColor: "#080c14",
                    border: "1px solid #1e293b",
                    borderRadius: "8px",
                  }}
                >
                  <div>
                    <div style={{ fontWeight: 600, color: "#f8fafc", fontSize: "0.875rem" }}>
                      {guest.id}
                    </div>
                    <div style={{ fontSize: "0.75rem", color: "#64748b" }}>IP: {guest.addr}</div>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
                    <button
                      onClick={() => void handleToggleGuestPermission(guest.id, guest.view_only)}
                      style={{
                        backgroundColor: guest.view_only ? "#1e293b" : "#2563eb",
                        color: "#fff",
                        border: "1px solid #334155",
                        borderRadius: "6px",
                        padding: "6px 10px",
                        fontSize: "0.75rem",
                        fontWeight: 600,
                        cursor: "pointer",
                      }}
                    >
                      {guest.view_only ? "View Only" : "Control Allowed"}
                    </button>
                    <button
                      onClick={() => void handleKickGuest(guest.id)}
                      style={{
                        backgroundColor: "#1e293b",
                        color: "#f87171",
                        border: "1px solid #334155",
                        borderRadius: "6px",
                        padding: "6px 10px",
                        fontSize: "0.75rem",
                        fontWeight: 600,
                        cursor: "pointer",
                      }}
                    >
                      Kick
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}

        {/* Primary Toggle Action */}
        <button
          onClick={() => void toggleHosting()}
          disabled={busy}
          style={{
            width: "100%",
            padding: "14px",
            backgroundColor: running ? "#dc2626" : "#2563eb",
            color: "#fff",
            border: "none",
            borderRadius: "10px",
            fontWeight: 700,
            fontSize: "1.0625rem",
            cursor: busy ? "not-allowed" : "pointer",
            boxShadow: running
              ? "0 4px 16px rgba(220, 38, 38, 0.3)"
              : "0 4px 16px rgba(37, 99, 235, 0.3)",
            transition: "all 0.2s",
          }}
        >
          {busy ? "Updating..." : running ? "Stop Sharing Screen" : "Start Sharing Screen"}
        </button>
      </div>

      {/* Hosting Configuration Options */}
      <div
        style={{
          backgroundColor: "#0d131f",
          border: "1px solid #1e293b",
          borderRadius: "16px",
          padding: "24px",
          display: "flex",
          flexDirection: "column",
          gap: "20px",
          opacity: running ? 0.6 : 1,
          pointerEvents: running ? "none" : "auto",
        }}
      >
        <h3 style={{ margin: "0 0 4px 0", fontSize: "1rem", color: "#f8fafc" }}>
          Stream Configuration
        </h3>

        {/* Monitor Selector */}
        {displays.length > 1 && (
          <div>
            <label
              style={{
                display: "block",
                fontSize: "0.8125rem",
                color: "#94a3b8",
                marginBottom: "8px",
                fontWeight: 600,
              }}
            >
              Select Monitor
            </label>
            <select
              value={selectedDisplayId}
              onChange={(e) => void handleSwitchDisplay(Number(e.target.value))}
              style={{
                width: "100%",
                padding: "10px 14px",
                backgroundColor: "#080c14",
                color: "#f8fafc",
                border: "1px solid #334155",
                borderRadius: "8px",
                fontSize: "0.875rem",
                pointerEvents: "auto",
                cursor: "pointer",
              }}
            >
              {displays.map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name} ({d.width}×{d.height}) {d.is_primary ? "· Primary" : ""}
                </option>
              ))}
            </select>
          </div>
        )}

        {/* Mode Preset Selector */}
        <div>
          <label
            style={{
              display: "block",
              fontSize: "0.8125rem",
              color: "#94a3b8",
              marginBottom: "8px",
              fontWeight: 600,
            }}
          >
            Optimization Preset
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: "10px" }}>
            <button
              type="button"
              onClick={() => setModePreset("desk")}
              style={{
                padding: "12px",
                borderRadius: "8px",
                border: modePreset === "desk" ? "2px solid #3b82f6" : "1px solid #334155",
                background: modePreset === "desk" ? "rgba(59, 130, 246, 0.15)" : "#080c14",
                color: modePreset === "desk" ? "#60a5fa" : "#94a3b8",
                textAlign: "left",
                cursor: "pointer",
              }}
            >
              <div style={{ fontWeight: 700, fontSize: "0.875rem" }}>💼 Desk Mode</div>
              <div style={{ fontSize: "0.75rem", marginTop: "4px", color: "#64748b" }}>
                60fps · Razor-sharp text for coding and reading
              </div>
            </button>
            <button
              type="button"
              onClick={() => setModePreset("game")}
              style={{
                padding: "12px",
                borderRadius: "8px",
                border: modePreset === "game" ? "2px solid #ec4899" : "1px solid #334155",
                background: modePreset === "game" ? "rgba(236, 72, 153, 0.15)" : "#080c14",
                color: modePreset === "game" ? "#f472b6" : "#94a3b8",
                textAlign: "left",
                cursor: "pointer",
              }}
            >
              <div style={{ fontWeight: 700, fontSize: "0.875rem" }}>🎮 Game Mode</div>
              <div style={{ fontSize: "0.75rem", marginTop: "4px", color: "#64748b" }}>
                120fps · Ultra-low latency for games & high refresh
              </div>
            </button>
          </div>
        </div>

        {/* Security / Permission Checkboxes */}
        <div style={{ display: "flex", flexDirection: "column", gap: "12px", paddingTop: "8px" }}>
          <label
            style={{
              display: "flex",
              alignItems: "center",
              gap: "12px",
              fontSize: "0.875rem",
              color: "#cbd5e1",
              cursor: "pointer",
            }}
          >
            <input
              type="checkbox"
              checked={askFirst}
              onChange={(e) => setAskFirst(e.target.checked)}
              style={{ width: "16px", height: "16px", accentColor: "#2563eb" }}
            />
            Ask for approval before each viewer connects
          </label>
          <label
            style={{
              display: "flex",
              alignItems: "center",
              gap: "12px",
              fontSize: "0.875rem",
              color: "#cbd5e1",
              cursor: "pointer",
            }}
          >
            <input
              type="checkbox"
              checked={viewOnly}
              onChange={(e) => setViewOnly(e.target.checked)}
              style={{ width: "16px", height: "16px", accentColor: "#2563eb" }}
            />
            View-only (guests cannot control mouse, keyboard, or clipboard)
          </label>
        </div>
      </div>
    </div>
  );
};
