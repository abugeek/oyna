import { useState, useEffect, useCallback, type FC } from "react";
import type { DisplayInfo, HostAddressInfo, HostStatus } from "../types/ipc";
import { ipc, onIpcEvent, warnOnReject } from "../lib/ipc";
import { useI18n } from "../design/i18n";

export const HostControlPanel: FC = () => {
  const { t } = useI18n();
  const [running, setRunning] = useState<boolean>(false);
  const [displays, setDisplays] = useState<DisplayInfo[]>([]);
  const [hostAddresses, setHostAddresses] = useState<HostAddressInfo[]>([]);
  const [selectedDisplayId, setSelectedDisplayId] = useState<number>(1);
  const [pinValue, setPinValue] = useState<string>(() =>
    Math.floor(100000 + Math.random() * 900000).toString(),
  );
  const [copiedPin, setCopiedPin] = useState<boolean>(false);
  const [copiedLink, setCopiedLink] = useState<boolean>(false);
  const [askFirst, setAskFirst] = useState<boolean>(false);
  const [viewOnly, setViewOnly] = useState<boolean>(false);
  const [modePreset, setModePreset] = useState<"desk" | "game">("desk");
  const [busy, setBusy] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);
  const [hostStatus, setHostStatus] = useState<HostStatus | null>(null);

  const refreshStatus = useCallback(async () => {
    try {
      const status = await ipc("get_host_status");
      setHostStatus(status);
      setRunning(status.is_hosting);
      if (status.is_hosting && typeof status.auth_mode === "object" && "Pin" in status.auth_mode) {
        setPinValue(status.auth_mode.Pin);
      }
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
          if (status.is_hosting && typeof status.auth_mode === "object" && "Pin" in status.auth_mode) {
            setPinValue(status.auth_mode.Pin);
          }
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

    const unlistenStarted = onIpcEvent("host-started", () => {
      void refreshStatus();
    });
    const unlistenStopped = onIpcEvent("host-stopped", () => {
      void refreshStatus();
    });

    return () => {
      cancelled = true;
      unlistenStarted.then((fn) => fn()).catch(warnOnReject("unlisten host-started"));
      unlistenStopped.then((fn) => fn()).catch(warnOnReject("unlisten host-stopped"));
    };
  }, [refreshStatus]);

  const toggleHosting = async () => {
    setBusy(true);
    setError(null);
    try {
      if (running) {
        await ipc("stop_hosting");
        setRunning(false);
        setHostStatus(null);
      } else {
        const fps = modePreset === "game" ? 120 : 60;
        const bitrateKbps = modePreset === "game" ? 80_000 : 50_000;
        const status = await ipc("start_hosting", {
          req: {
            display_id: selectedDisplayId,
            auth_mode: { Pin: pinValue },
            port: 5901,
            default_view_only: viewOnly,
            mode: modePreset,
            fps,
            bitrate_kbps: bitrateKbps,
          },
        });
        setHostStatus(status);
        setRunning(true);
        console.info(`Started hosting at ${fps}fps / ${bitrateKbps}kbps with PIN ${pinValue}`);
      }
    } catch (err: unknown) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  const copyPin = async () => {
    try {
      await navigator.clipboard.writeText(pinValue);
      setCopiedPin(true);
      setTimeout(() => setCopiedPin(false), 2000);
    } catch (err: unknown) {
      console.warn("Failed to copy PIN:", err);
    }
  };

  const generateNewPin = () => {
    const num = Math.floor(100000 + Math.random() * 900000);
    setPinValue(num.toString());
  };

  const copyInviteLink = async () => {
    const bestIp = hostAddresses.find((a) => a.is_vpn_or_tailscale)?.ip || hostAddresses[0]?.ip || "127.0.0.1";
    const port = hostStatus?.bound_port || 5901;
    const invite = `orchardpane://${bestIp}:${port}?pin=${pinValue}`;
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
          {t.host.title}
        </h2>
        <p style={{ margin: 0, color: "#94a3b8", fontSize: "0.9375rem", lineHeight: 1.5 }}>
          {t.host.subtitle}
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
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: "20px" }}>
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
              {running ? t.host.statusActive : t.host.statusStopped}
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
          <div>
            <div style={{ fontSize: "0.75rem", color: "#64748b", fontWeight: 600, textTransform: "uppercase", letterSpacing: "0.5px" }}>
              {t.host.pairingPin}
            </div>
            <div style={{ fontSize: "1.75rem", fontWeight: 800, color: "#38bdf8", letterSpacing: "4px", fontFamily: "monospace", marginTop: "4px" }}>
              {pinValue.slice(0, 3)} {pinValue.slice(3)}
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
              {copiedPin ? t.host.pinCopied : t.host.copyPin}
            </button>
            {!running && (
              <button
                onClick={generateNewPin}
                style={{
                  padding: "8px 12px",
                  backgroundColor: "#1e293b",
                  color: "#94a3b8",
                  border: "1px solid #334155",
                  borderRadius: "8px",
                  fontSize: "0.8125rem",
                  cursor: "pointer",
                }}
                title={t.host.generateNewPin}
              >
                🔄
              </button>
            )}
          </div>
        </div>

        {/* Network Addresses & Invite Link */}
        {hostAddresses.length > 0 && (
          <div style={{ marginBottom: "20px" }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: "8px" }}>
              <span style={{ fontSize: "0.75rem", color: "#64748b", fontWeight: 600, textTransform: "uppercase", letterSpacing: "0.5px" }}>
                {t.host.networkIps}
              </span>
              <button
                onClick={() => void copyInviteLink()}
                style={{
                  background: copiedLink ? "#10b981" : "rgba(59, 130, 246, 0.15)",
                  border: copiedLink ? "1px solid #10b981" : "1px solid rgba(59, 130, 246, 0.3)",
                  color: copiedLink ? "#fff" : "#60a5fa",
                  borderRadius: "6px",
                  padding: "4px 10px",
                  fontSize: "0.75rem",
                  fontWeight: 600,
                  cursor: "pointer",
                }}
              >
                {copiedLink ? t.host.inviteCopied : t.host.copyInviteLink}
              </button>
            </div>
            <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
              {hostAddresses.map((addr) => (
                <span
                  key={addr.ip}
                  style={{
                    background: addr.is_vpn_or_tailscale ? "rgba(168, 85, 247, 0.15)" : "#080c14",
                    border: addr.is_vpn_or_tailscale ? "1px solid rgba(168, 85, 247, 0.3)" : "1px solid #1e293b",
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
            boxShadow: running ? "0 4px 16px rgba(220, 38, 38, 0.3)" : "0 4px 16px rgba(37, 99, 235, 0.3)",
            transition: "all 0.2s",
          }}
        >
          {busy ? t.host.updating : running ? t.host.stopHost : t.host.startHost}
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
          {t.host.streamConfig}
        </h3>

        {/* Monitor Selector */}
        {displays.length > 1 && (
          <div>
            <label style={{ display: "block", fontSize: "0.8125rem", color: "#94a3b8", marginBottom: "8px", fontWeight: 600 }}>
              {t.host.selectMonitor}
            </label>
            <select
              value={selectedDisplayId}
              onChange={(e) => setSelectedDisplayId(Number(e.target.value))}
              style={{
                width: "100%",
                padding: "10px 14px",
                backgroundColor: "#080c14",
                color: "#f8fafc",
                border: "1px solid #334155",
                borderRadius: "8px",
                fontSize: "0.875rem",
              }}
            >
              {displays.map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name} ({d.width}×{d.height}) {d.is_primary ? `· ${t.host.primaryBadge}` : ""}
                </option>
              ))}
            </select>
          </div>
        )}

        {/* Mode Preset Selector */}
        <div>
          <label style={{ display: "block", fontSize: "0.8125rem", color: "#94a3b8", marginBottom: "8px", fontWeight: 600 }}>
            {t.host.optimizationPreset}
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
              <div style={{ fontWeight: 700, fontSize: "0.875rem" }}>{t.host.deskMode}</div>
              <div style={{ fontSize: "0.75rem", marginTop: "4px", color: "#64748b" }}>
                {t.host.deskModeDesc}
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
              <div style={{ fontWeight: 700, fontSize: "0.875rem" }}>{t.host.gameMode}</div>
              <div style={{ fontSize: "0.75rem", marginTop: "4px", color: "#64748b" }}>
                {t.host.gameModeDesc}
              </div>
            </button>
          </div>
        </div>

        {/* Security / Permission Checkboxes */}
        <div style={{ display: "flex", flexDirection: "column", gap: "12px", paddingTop: "8px" }}>
          <label style={{ display: "flex", alignItems: "center", gap: "12px", fontSize: "0.875rem", color: "#cbd5e1", cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={askFirst}
              onChange={(e) => setAskFirst(e.target.checked)}
              style={{ width: "16px", height: "16px", accentColor: "#2563eb" }}
            />
            {t.host.askApproval}
          </label>
          <label style={{ display: "flex", alignItems: "center", gap: "12px", fontSize: "0.875rem", color: "#cbd5e1", cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={viewOnly}
              onChange={(e) => setViewOnly(e.target.checked)}
              style={{ width: "16px", height: "16px", accentColor: "#2563eb" }}
            />
            {t.host.viewOnly}
          </label>
        </div>
      </div>
    </div>
  );
};
