import { useState, useEffect, type FC, type SyntheticEvent } from "react";
import type { PeerOsKind, PeerProtocol } from "../types/ipc";
import { ipc } from "../lib/ipc";

export interface ConnectFormValues {
  name: string;
  host: string;
  port: number;
  username: string;
  password: string;
  osKind: PeerOsKind;
  rememberPassword: boolean;
  protocol: PeerProtocol;
}

interface Props {
  initial?: Partial<ConnectFormValues> & { peerId?: string; hasSavedPassword?: boolean };
  onClose: () => void;
  onSubmit: (values: ConnectFormValues) => Promise<void>;
}

export const ConnectModal: FC<Props> = ({ initial, onClose, onSubmit }) => {
  const [name, setName] = useState(initial?.name ?? "");
  const [host, setHost] = useState(initial?.host ?? "");
  const [port, setPort] = useState(initial?.port ?? 5900);
  const [osKind, setOsKind] = useState<PeerOsKind>(initial?.osKind ?? "unknown");
  const [username, setUsername] = useState(initial?.username ?? "");
  const [password, setPassword] = useState(initial?.password ?? "");
  const [rememberPassword, setRememberPassword] = useState(true);
  const [protocol, setProtocol] = useState<PeerProtocol>("rfb");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (initial?.peerId && initial.hasSavedPassword) {
      ipc("get_saved_password", { peerId: initial.peerId })
        .then((saved) => {
          if (saved) {
            setPassword(saved);
          }
        })
        .catch((err: unknown) => {
          console.warn("Failed to load saved password from keychain:", err);
        });
    }
  }, [initial?.peerId, initial?.hasSavedPassword]);

  const handleSubmit = async (e: SyntheticEvent) => {
    e.preventDefault();
    setLoading(true);
    setError(null);
    try {
      const finalName = name.trim() || host || "Remote Host";
      await onSubmit({
        name: finalName,
        host: host.trim(),
        port,
        username: username.trim(),
        password,
        osKind,
        rememberPassword,
        protocol,
      });
      onClose();
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  };

  const isReconnecting = Boolean(initial?.name);

  return (
    <div
      style={{
        position: "fixed",
        inset: 0,
        background: "rgba(0,0,0,0.72)",
        display: "grid",
        placeItems: "center",
        zIndex: 100,
      }}
    >
      <form
        onSubmit={handleSubmit}
        style={{
          width: 440,
          background: "#121723",
          border: "1px solid #283147",
          borderRadius: 12,
          padding: 22,
          display: "flex",
          flexDirection: "column",
          gap: 14,
        }}
      >
        <div style={{ fontSize: 16, fontWeight: 700 }}>
          {isReconnecting ? `Connect to ${initial?.name}` : "Connect to Remote Device"}
        </div>
        <div style={{ fontSize: 12, color: "#9ca3af", lineHeight: 1.45 }}>
          Connect to any Windows PC, macOS Mac, Linux workstation, or VNC server. Enter account
          credentials for native Apple Remote Desktop (ARD Type 30 DH) or standard VNC
          authentication.
        </div>

        {!isReconnecting && (
          <div style={{ display: "flex", gap: 8 }}>
            {(["rfb", "orchard-stream"] as const).map((kind) => (
              <button
                key={kind}
                type="button"
                onClick={() => {
                  setProtocol(kind);
                  setPort(kind === "rfb" ? 5900 : 5901);
                }}
                className={protocol === kind ? "primary" : undefined}
                style={{ flex: 1 }}
              >
                {kind === "rfb" ? "Screen Sharing / VNC" : "OrchardStream (low latency)"}
              </button>
            ))}
          </div>
        )}

        <div>
          <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>
            Device Label
          </label>
          <input
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="e.g. Studio Workstation, Living Room PC, Mac Mini"
          />
        </div>

        <div style={{ display: "flex", gap: 10 }}>
          <div style={{ flex: 1 }}>
            <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>
              Hostname or IP
            </label>
            <input
              value={host}
              onChange={(e) => setHost(e.target.value)}
              placeholder="192.168.1.50 or workstation.local"
              required
            />
          </div>
          <div style={{ width: 90 }}>
            <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>
              Port
            </label>
            <input
              type="number"
              value={port}
              onChange={(e) => setPort(Number(e.target.value))}
              required
            />
          </div>
        </div>

        {protocol === "rfb" && (
          <div>
            <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>
              Target OS Profile
            </label>
            <select
              value={osKind}
              onChange={(e) => setOsKind(e.target.value as PeerOsKind)}
              style={{
                width: "100%",
                background: "#090c14",
                border: "1px solid #283044",
                color: "#fff",
                padding: "7px 9px",
                borderRadius: 6,
                fontSize: 12,
              }}
            >
              <option value="unknown">Auto-Detect (Recommended)</option>
              <option value="macos">macOS (Apple Screen Sharing / ARD)</option>
              <option value="windows">Windows PC (VNC / RDP / Host)</option>
              <option value="linux">Linux (WayVNC / x11vnc / TigerVNC)</option>
            </select>
          </div>
        )}

        {protocol === "rfb" && (
          <div>
            <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>
              Username (Required for macOS ARD / OS Login, optional for standard VNC)
            </label>
            <input
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              placeholder="e.g. alex (leave blank for VNC-only)"
            />
          </div>
        )}

        <div>
          <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>
            {protocol === "rfb"
              ? "Password / Access PIN (Optional for Open Hosts)"
              : "Pairing code (only for hosts started with a pairing key; kept in memory)"}
          </label>
          <input
            type="password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder="Enter password/PIN, or leave blank for No Auth (Open)"
          />
        </div>

        {protocol === "rfb" && (
          <div style={{ display: "flex", alignItems: "center", gap: 8, marginTop: -4 }}>
            <input
              id="remember-keychain"
              type="checkbox"
              checked={rememberPassword}
              onChange={(e) => setRememberPassword(e.target.checked)}
              style={{ width: "auto", cursor: "pointer" }}
            />
            <label
              htmlFor="remember-keychain"
              style={{ fontSize: 12, color: "#d1d5db", cursor: "pointer" }}
            >
              Remember credentials in native OS Keychain
            </label>
          </div>
        )}

        {error && (
          <div
            style={{
              padding: 10,
              borderRadius: 8,
              background: "rgba(239,68,68,0.16)",
              border: "1px solid #ef4444",
              color: "#fca5a5",
              fontSize: 12,
            }}
          >
            {error}
          </div>
        )}

        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 6 }}>
          <button type="button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary" disabled={loading}>
            {loading ? "Connecting & Handshaking..." : "Connect"}
          </button>
        </div>
      </form>
    </div>
  );
};
