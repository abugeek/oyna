import { useState, type FC, type FormEvent } from "react";

export interface ConnectFormValues {
  name: string;
  host: string;
  port: number;
  username: string;
  password: string;
}

interface Props {
  initial?: Partial<ConnectFormValues>;
  onClose: () => void;
  onSubmit: (values: ConnectFormValues) => Promise<void>;
}

export const ConnectModal: FC<Props> = ({ initial, onClose, onSubmit }) => {
  const [name, setName] = useState(initial?.name ?? "Mac Mini");
  const [host, setHost] = useState(initial?.host ?? "192.168.1.100");
  const [port, setPort] = useState(initial?.port ?? 5900);
  const [username, setUsername] = useState(initial?.username ?? "");
  const [password, setPassword] = useState(initial?.password ?? "");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setLoading(true);
    setError(null);
    try {
      await onSubmit({ name, host, port, username, password });
      onClose();
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  };

  return (
    <div style={{ position: "fixed", inset: 0, background: "rgba(0,0,0,0.72)", display: "grid", placeItems: "center", zIndex: 100 }}>
      <form
        onSubmit={handleSubmit}
        style={{ width: 420, background: "#121723", border: "1px solid #283147", borderRadius: 12, padding: 22, display: "flex", flexDirection: "column", gap: 14 }}
      >
        <div style={{ fontSize: 16, fontWeight: 700 }}>Connect Peer Device</div>
        <div style={{ fontSize: 12, color: "#9ca3af", lineHeight: 1.45 }}>
          Enter your remote account credentials for native <strong>Apple Remote Desktop (Security Type 30 DH)</strong> login, or leave Username blank for standard VNC Password auth.
        </div>

        <div>
          <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>Display Label</label>
          <input value={name} onChange={(e) => setName(e.target.value)} required />
        </div>

        <div style={{ display: "flex", gap: 10 }}>
          <div style={{ flex: 1 }}>
            <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>Hostname or IP</label>
            <input value={host} onChange={(e) => setHost(e.target.value)} placeholder="mac-mini-1.local or 192.168.1.50" required />
          </div>
          <div style={{ width: 90 }}>
            <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>Port</label>
            <input type="number" value={port} onChange={(e) => setPort(Number(e.target.value))} required />
          </div>
        </div>

        <div>
          <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>Username (Optional, for Apple ARD Type 30 Auth)</label>
          <input value={username} onChange={(e) => setUsername(e.target.value)} placeholder="e.g. alex (leave blank for VNC-only)" />
        </div>

        <div>
          <label style={{ fontSize: 11, color: "#9ca3af", display: "block", marginBottom: 4 }}>Password</label>
          <input type="password" value={password} onChange={(e) => setPassword(e.target.value)} required />
        </div>

        {error && (
          <div style={{ padding: 10, borderRadius: 8, background: "rgba(239,68,68,0.16)", border: "1px solid #ef4444", color: "#fca5a5", fontSize: 12 }}>
            {error}
          </div>
        )}

        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 6 }}>
          <button type="button" onClick={onClose}>Cancel</button>
          <button type="submit" className="primary" disabled={loading}>
            {loading ? "Connecting..." : "Connect Peer"}
          </button>
        </div>
      </form>
    </div>
  );
};
