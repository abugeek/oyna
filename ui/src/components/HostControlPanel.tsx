import { useState, useEffect, useCallback, type FC } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { DisplayInfo, HostAuthMode, HostStatus } from "../types/ipc";
import { warnOnReject } from "../lib/ipc";

const StreamHostCard: FC = () => {
  const [running, setRunning] = useState<boolean>(false);
  const [maxViewers, setMaxViewers] = useState<number>(4);
  const [askFirst, setAskFirst] = useState<boolean>(true);
  const [viewOnly, setViewOnly] = useState<boolean>(false);
  const [busy, setBusy] = useState<boolean>(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const poll = () => {
      invoke<boolean>("orchard_windows_host_running")
        .then(setRunning)
        .catch((err: unknown) => {
          console.warn("Failed to poll stream host:", err);
        });
    };
    poll();
    const timer = window.setInterval(poll, 3000);
    return () => window.clearInterval(timer);
  }, []);

  const toggle = async () => {
    setBusy(true);
    setError(null);
    try {
      if (running) {
        await invoke("stop_orchard_windows_host");
        setRunning(false);
      } else {
        await invoke("start_orchard_windows_host", {
          port: 5901,
          maxViewers,
          requireConsent: askFirst,
          viewOnly,
        });
        setRunning(true);
      }
    } catch (err: unknown) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div style={{ backgroundColor: "#111827", border: running ? "1px solid #10b981" : "1px solid #374151", borderRadius: "12px", padding: "24px", marginBottom: "24px", maxWidth: "600px" }}>
      <h3 style={{ margin: "0 0 6px 0", fontSize: "1.125rem", color: "#fff" }}>Low-latency stream (recommended)</h3>
      <p style={{ margin: "0 0 16px 0", color: "#9ca3af", fontSize: "0.8125rem" }}>
        H.264 / HEVC / AV1 on port 5901. Works with this app, Android and iOS. Each viewer gets its own encoder.
      </p>
      {error && <div style={{ color: "#fecaca", fontSize: "0.8125rem", marginBottom: "12px" }}>{error}</div>}
      <div style={{ display: "flex", flexDirection: "column", gap: "10px", marginBottom: "16px", opacity: running ? 0.6 : 1 }}>
        <label style={{ display: "flex", alignItems: "center", gap: "10px", fontSize: "0.875rem", color: "#d1d5db" }}>
          Max viewers
          <input
            type="number"
            min={1}
            max={8}
            value={maxViewers}
            disabled={running}
            onChange={(e) => setMaxViewers(Math.min(8, Math.max(1, Number(e.target.value) || 1)))}
            style={{ width: "64px", padding: "4px 8px", backgroundColor: "#1f2937", color: "#fff", border: "1px solid #4b5563", borderRadius: "6px" }}
          />
        </label>
        <label style={{ display: "flex", alignItems: "center", gap: "10px", fontSize: "0.875rem", color: "#d1d5db" }}>
          <input type="checkbox" checked={askFirst} disabled={running} onChange={(e) => setAskFirst(e.target.checked)} />
          Ask me before each viewer connects
        </label>
        <label style={{ display: "flex", alignItems: "center", gap: "10px", fontSize: "0.875rem", color: "#d1d5db" }}>
          <input type="checkbox" checked={viewOnly} disabled={running} onChange={(e) => setViewOnly(e.target.checked)} />
          Watch only (block remote mouse, keyboard and clipboard)
        </label>
      </div>
      <button
        onClick={() => void toggle()}
        disabled={busy}
        style={{ width: "100%", padding: "12px", backgroundColor: running ? "#dc2626" : "#2563eb", color: "#fff", border: "none", borderRadius: "8px", fontWeight: 600, fontSize: "1rem", cursor: "pointer" }}
      >
        {running ? "Stop sharing" : "Start sharing"}
      </button>
    </div>
  );
};

export const HostControlPanel: FC = () => {
  const [displays, setDisplays] = useState<DisplayInfo[]>([]);
  const [selectedDisplayId, setSelectedDisplayId] = useState<number>(0);
  const [authType, setAuthType] = useState<"Pin" | "Password" | "None">("Pin");
  const [pinValue, setPinValue] = useState<string>(() =>
    Math.floor(100000 + Math.random() * 900000).toString()
  );
  const [passwordValue, setPasswordValue] = useState<string>("");
  const [defaultViewOnly, setDefaultViewOnly] = useState<boolean>(false);
  const [hostStatus, setHostStatus] = useState<HostStatus | null>(null);
  const [copiedPin, setCopiedPin] = useState<boolean>(false);
  const [loading, setLoading] = useState<boolean>(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [hostSupported, setHostSupported] = useState<boolean>(true);

  // Generate random 6-digit PIN
  const generateNewPin = useCallback(() => {
    const num = Math.floor(100000 + Math.random() * 900000);
    setPinValue(num.toString());
  }, []);

  const refreshStatus = useCallback(async () => {
    try {
      const status = await invoke<HostStatus>("get_host_status");
      setHostStatus(status);
    } catch (err: unknown) {
      console.warn("Failed to get host status:", err);
    }
  }, []);

  useEffect(() => {
    invoke<boolean>("is_host_supported")
      .then(setHostSupported)
      .catch((err: unknown) => {
        console.warn("Failed to query host support:", err);
      });

    invoke<DisplayInfo[]>("list_local_displays")
      .then((res) => {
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

    invoke<HostStatus>("get_host_status")
      .then((status) => {
        setHostStatus(status);
      })
      .catch((err: unknown) => {
        console.warn("Failed to get initial host status:", err);
      });

    const unlistenConnected = listen("host-guest-connected", () => {
      void refreshStatus();
    });
    const unlistenDisconnected = listen("host-guest-disconnected", () => {
      void refreshStatus();
    });
    const unlistenSwitched = listen("host-display-switched", () => {
      void refreshStatus();
    });

    return () => {
      unlistenConnected.then((fn) => fn()).catch(warnOnReject("get_host_status"));
      unlistenDisconnected.then((fn) => fn()).catch(warnOnReject("event unlisten"));
      unlistenSwitched.then((fn) => fn()).catch(warnOnReject("event unlisten"));
    };
  }, [refreshStatus]);

  const handleStartHosting = async () => {
    setLoading(true);
    setErrorMsg(null);
    try {
      let auth_mode: HostAuthMode = "None";
      if (authType === "Pin") {
        auth_mode = { Pin: pinValue };
      } else if (authType === "Password") {
        auth_mode = { Password: passwordValue };
      }

      const status = await invoke<HostStatus>("start_hosting", {
        req: {
          display_id: selectedDisplayId,
          auth_mode,
          port: 5900,
          default_view_only: defaultViewOnly,
        },
      });
      setHostStatus(status);
    } catch (err: unknown) {
      setErrorMsg(String(err));
    } finally {
      setLoading(false);
    }
  };

  const handleStopHosting = async () => {
    setLoading(true);
    try {
      await invoke("stop_hosting");
      void refreshStatus();
    } catch (err: unknown) {
      setErrorMsg(String(err));
    } finally {
      setLoading(false);
    }
  };

  const handleKickGuest = async (guestId: string) => {
    try {
      await invoke("kick_guest", { guestId });
      void refreshStatus();
    } catch (err: unknown) {
      console.warn("Failed to kick guest:", err);
    }
  };

  const handleToggleGuestPermission = async (guestId: string, currentViewOnly: boolean) => {
    try {
      await invoke("set_guest_permission", {
        guestId,
        viewOnly: !currentViewOnly,
      });
      void refreshStatus();
    } catch (err: unknown) {
      console.warn("Failed to toggle guest permission:", err);
    }
  };

  const copyPinToClipboard = async () => {
    try {
      await navigator.clipboard.writeText(pinValue);
      setCopiedPin(true);
      setTimeout(() => setCopiedPin(false), 2000);
    } catch (err: unknown) {
      console.warn("Failed to copy PIN:", err);
    }
  };

  const isHosting = hostStatus?.is_hosting ?? false;

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", padding: "24px", color: "#f3f4f6", overflowY: "auto" }}>
      <div style={{ marginBottom: "24px" }}>
        <h2 style={{ fontSize: "1.5rem", fontWeight: "700", margin: "0 0 6px 0", color: "#fff" }}>
          Host This PC (Share Screen)
        </h2>
        <p style={{ margin: 0, color: "#9ca3af", fontSize: "0.875rem" }}>
          Allow Macs, PCs, or any VNC client on your local network to discover, view, and remotely control this display.
        </p>
      </div>

      {errorMsg && (
        <div style={{ padding: "12px 16px", backgroundColor: "#7f1d1d", color: "#fecaca", borderRadius: "8px", marginBottom: "20px", fontSize: "0.875rem" }}>
          {errorMsg}
        </div>
      )}

      <StreamHostCard />

      {!hostSupported ? (
        <div style={{ backgroundColor: "#111827", border: "1px solid #374151", borderRadius: "12px", padding: "24px", maxWidth: "600px", color: "#d1d5db", fontSize: "0.875rem", lineHeight: 1.6 }}>
          Classic VNC-style sharing is only available on Windows. Use the low-latency stream card above to share this
          computer; macOS needs Screen Recording permission for the OrchardPane host the first time.
        </div>
      ) : isHosting ? (
        // LIVE HOSTING STATUS CARD
        <div style={{ backgroundColor: "#111827", border: "1px solid #10b981", borderRadius: "12px", padding: "24px", marginBottom: "24px" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: "16px" }}>
            <div style={{ display: "flex", alignItems: "center", gap: "12px" }}>
              <span style={{ width: "12px", height: "12px", borderRadius: "50%", backgroundColor: "#10b981", boxShadow: "0 0 10px #10b981" }} />
              <span style={{ fontWeight: "700", fontSize: "1.125rem", color: "#fff" }}>
                Screen Sharing Active
              </span>
            </div>
            <button
              onClick={() => void handleStopHosting()}
              disabled={loading}
              style={{
                backgroundColor: "#dc2626",
                color: "#fff",
                border: "none",
                borderRadius: "8px",
                padding: "8px 16px",
                fontWeight: "600",
                cursor: "pointer",
              }}
            >
              Stop Sharing
            </button>
          </div>

          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(200px, 1fr))", gap: "16px", backgroundColor: "#1f2937", padding: "16px", borderRadius: "8px", marginBottom: "20px" }}>
            <div>
              <span style={{ fontSize: "0.75rem", color: "#9ca3af", textTransform: "uppercase" }}>Display</span>
              {displays.length > 1 ? (
                <div style={{ marginTop: "4px" }}>
                  <select
                    value={displays.find((d) => d.name === hostStatus?.display_name)?.id ?? ""}
                    onChange={async (e) => {
                      const newId = Number(e.target.value);
                      if (newId) {
                        try {
                          await invoke("switch_host_display", { displayId: newId });
                          void refreshStatus();
                        } catch (err: unknown) {
                          console.warn("Failed to switch host display:", err);
                        }
                      }
                    }}
                    style={{
                      backgroundColor: "#374151",
                      color: "#f3f4f6",
                      border: "1px solid #4b5563",
                      borderRadius: "6px",
                      padding: "4px 8px",
                      fontSize: "0.875rem",
                      fontWeight: "600",
                      width: "100%",
                      outline: "none",
                    }}
                  >
                    {displays.map((disp) => (
                      <option key={disp.id} value={disp.id}>
                        {disp.name} ({disp.width}x{disp.height}){disp.is_primary ? " [Primary]" : ""}
                      </option>
                    ))}
                  </select>
                </div>
              ) : (
                <div style={{ fontWeight: "600", color: "#f3f4f6", marginTop: "4px" }}>
                  {hostStatus?.display_name} ({hostStatus?.display_width}x{hostStatus?.display_height})
                </div>
              )}
            </div>
            <div>
              <span style={{ fontSize: "0.75rem", color: "#9ca3af", textTransform: "uppercase" }}>Port / Protocol</span>
              <div style={{ fontWeight: "600", color: "#f3f4f6", marginTop: "4px" }}>
                :{hostStatus?.bound_port} (RFB 3.8 + mDNS)
              </div>
            </div>
            <div>
              <span style={{ fontSize: "0.75rem", color: "#9ca3af", textTransform: "uppercase" }}>Anti-Mirror Guard</span>
              <div style={{ fontWeight: "600", color: "#10b981", marginTop: "4px" }}>
                Enabled (WDA Excluded)
              </div>
            </div>
          </div>

          {/* Connected Viewers */}
          <div>
            <h4 style={{ fontSize: "0.875rem", fontWeight: "600", color: "#d1d5db", margin: "0 0 12px 0" }}>
              Connected Viewers ({hostStatus?.guests.length ?? 0})
            </h4>
            {hostStatus && hostStatus.guests.length > 0 ? (
              <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
                {hostStatus.guests.map((guest) => (
                  <div
                    key={guest.id}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      padding: "12px 16px",
                      backgroundColor: "#1f2937",
                      borderRadius: "8px",
                    }}
                  >
                    <div>
                      <div style={{ fontWeight: "600", color: "#f3f4f6" }}>{guest.id}</div>
                      <div style={{ fontSize: "0.75rem", color: "#9ca3af" }}>IP: {guest.addr}</div>
                    </div>
                    <div style={{ display: "flex", alignItems: "center", gap: "12px" }}>
                      <button
                        onClick={() => void handleToggleGuestPermission(guest.id, guest.view_only)}
                        style={{
                          backgroundColor: guest.view_only ? "#374151" : "#2563eb",
                          color: "#fff",
                          border: "none",
                          borderRadius: "6px",
                          padding: "6px 12px",
                          fontSize: "0.75rem",
                          fontWeight: "500",
                          cursor: "pointer",
                        }}
                      >
                        {guest.view_only ? "View Only" : "Control Allowed"}
                      </button>
                      <button
                        onClick={() => void handleKickGuest(guest.id)}
                        style={{
                          backgroundColor: "#4b5563",
                          color: "#fecaca",
                          border: "none",
                          borderRadius: "6px",
                          padding: "6px 12px",
                          fontSize: "0.75rem",
                          fontWeight: "500",
                          cursor: "pointer",
                        }}
                      >
                        Kick
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            ) : (
              <div style={{ padding: "16px", backgroundColor: "#1f2937", borderRadius: "8px", color: "#9ca3af", fontSize: "0.875rem" }}>
                Waiting for remote peers to connect via Apple Screen Sharing or OrchardPane...
              </div>
            )}
          </div>
        </div>
      ) : (
        // CONFIGURATION & SETUP PANEL
        <div style={{ backgroundColor: "#111827", border: "1px solid #374151", borderRadius: "12px", padding: "24px", maxWidth: "600px" }}>
          {/* Display Selection */}
          <div style={{ marginBottom: "20px" }}>
            <label style={{ display: "block", fontSize: "0.875rem", fontWeight: "600", color: "#d1d5db", marginBottom: "8px" }}>
              Select Monitor to Share
            </label>
            <select
              value={selectedDisplayId}
              onChange={(e) => setSelectedDisplayId(Number(e.target.value))}
              style={{
                width: "100%",
                padding: "10px 12px",
                backgroundColor: "#1f2937",
                color: "#fff",
                border: "1px solid #4b5563",
                borderRadius: "8px",
                fontSize: "0.875rem",
              }}
            >
              {displays.map((disp) => (
                <option key={disp.id} value={disp.id}>
                  {disp.name} ({disp.width}x{disp.height}){disp.is_primary ? " — Primary" : ""}
                </option>
              ))}
            </select>
          </div>

          {/* Security & Authentication */}
          <div style={{ marginBottom: "20px" }}>
            <label style={{ display: "block", fontSize: "0.875rem", fontWeight: "600", color: "#d1d5db", marginBottom: "8px" }}>
              Access Security
            </label>
            <div style={{ display: "flex", gap: "12px", marginBottom: "12px" }}>
              <button
                type="button"
                onClick={() => setAuthType("Pin")}
                style={{
                  flex: 1,
                  padding: "8px 12px",
                  borderRadius: "6px",
                  border: authType === "Pin" ? "1px solid #3b82f6" : "1px solid #4b5563",
                  backgroundColor: authType === "Pin" ? "#1e3a8a" : "#1f2937",
                  color: "#fff",
                  fontWeight: "500",
                  cursor: "pointer",
                }}
              >
                6-Digit PIN
              </button>
              <button
                type="button"
                onClick={() => setAuthType("Password")}
                style={{
                  flex: 1,
                  padding: "8px 12px",
                  borderRadius: "6px",
                  border: authType === "Password" ? "1px solid #3b82f6" : "1px solid #4b5563",
                  backgroundColor: authType === "Password" ? "#1e3a8a" : "#1f2937",
                  color: "#fff",
                  fontWeight: "500",
                  cursor: "pointer",
                }}
              >
                Password
              </button>
              <button
                type="button"
                onClick={() => setAuthType("None")}
                style={{
                  flex: 1,
                  padding: "8px 12px",
                  borderRadius: "6px",
                  border: authType === "None" ? "1px solid #3b82f6" : "1px solid #4b5563",
                  backgroundColor: authType === "None" ? "#1e3a8a" : "#1f2937",
                  color: "#fff",
                  fontWeight: "500",
                  cursor: "pointer",
                }}
              >
                No Auth (Open)
              </button>
            </div>

            {authType === "Pin" && (
              <div style={{ display: "flex", gap: "10px", alignItems: "center" }}>
                <input
                  type="text"
                  readOnly
                  value={pinValue}
                  style={{
                    flex: 1,
                    padding: "10px 14px",
                    backgroundColor: "#1f2937",
                    border: "1px solid #4b5563",
                    borderRadius: "8px",
                    fontSize: "1.25rem",
                    fontWeight: "700",
                    letterSpacing: "4px",
                    color: "#60a5fa",
                    textAlign: "center",
                  }}
                />
                <button
                  type="button"
                  onClick={() => void copyPinToClipboard()}
                  style={{
                    padding: "10px 16px",
                    backgroundColor: "#374151",
                    color: "#fff",
                    border: "none",
                    borderRadius: "8px",
                    cursor: "pointer",
                    fontWeight: "500",
                  }}
                >
                  {copiedPin ? "Copied!" : "Copy PIN"}
                </button>
                <button
                  type="button"
                  onClick={generateNewPin}
                  style={{
                    padding: "10px 16px",
                    backgroundColor: "#374151",
                    color: "#fff",
                    border: "none",
                    borderRadius: "8px",
                    cursor: "pointer",
                    fontWeight: "500",
                  }}
                >
                  Regenerate
                </button>
              </div>
            )}

            {authType === "Password" && (
              <input
                type="password"
                placeholder="Enter connection password"
                value={passwordValue}
                onChange={(e) => setPasswordValue(e.target.value)}
                style={{
                  width: "100%",
                  padding: "10px 12px",
                  backgroundColor: "#1f2937",
                  color: "#fff",
                  border: "1px solid #4b5563",
                  borderRadius: "8px",
                  fontSize: "0.875rem",
                }}
              />
            )}
          </div>

          {/* Control Mode */}
          <div style={{ marginBottom: "24px" }}>
            <label style={{ display: "flex", alignItems: "center", gap: "10px", cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={defaultViewOnly}
                onChange={(e) => setDefaultViewOnly(e.target.checked)}
                style={{ width: "16px", height: "16px", cursor: "pointer" }}
              />
              <span style={{ fontSize: "0.875rem", color: "#d1d5db" }}>
                Screen Share Only (Block remote mouse & keyboard by default)
              </span>
            </label>
          </div>

          {/* Action Button */}
          <button
            onClick={() => void handleStartHosting()}
            disabled={loading}
            style={{
              width: "100%",
              padding: "12px",
              backgroundColor: "#2563eb",
              color: "#fff",
              border: "none",
              borderRadius: "8px",
              fontWeight: "600",
              fontSize: "1rem",
              cursor: "pointer",
            }}
          >
            {loading ? "Starting Host..." : "Start Hosting (Share Screen)"}
          </button>
        </div>
      )}
    </div>
  );
};
