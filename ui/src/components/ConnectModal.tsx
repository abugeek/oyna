import { useState, type FC, type FormEvent } from "react";
import { useI18n } from "../design/i18n";
import { Modal } from "./Modal";
import { OrchardMark } from "../design/BrandLogo";

/** Port an OrchardStream host listens on unless told otherwise. */
export const DEFAULT_STREAM_PORT = 5901;

export interface ConnectFormValues {
  name: string;
  host: string;
  port: number;
  /** Pairing code shown by the host; empty for an open host. */
  password: string;
  /** Request a one-off, untrusted session; the host asks its person. */
  oneOff: boolean;
}

interface Props {
  initial?: Partial<Pick<ConnectFormValues, "name" | "host" | "port">>;
  onClose: () => void;
  onSubmit: (values: ConnectFormValues) => Promise<void>;
  /** Pairs as a trusted device first; the compare modal appears while this runs. */
  onPair?: (values: ConnectFormValues) => Promise<void>;
}

export const ConnectModal: FC<Props> = ({ initial, onClose, onSubmit, onPair }) => {
  const { t } = useI18n();
  const [name, setName] = useState(initial?.name ?? "");
  const [host, setHost] = useState(initial?.host ?? "");
  const [port, setPort] = useState(initial?.port ?? DEFAULT_STREAM_PORT);
  const [password, setPassword] = useState("");
  const [oneOff, setOneOff] = useState(false);
  const [loading, setLoading] = useState(false);
  const [pairing, setPairing] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const values = (): ConnectFormValues => ({
    name: name.trim() || host.trim() || "Remote Host",
    host: host.trim(),
    port,
    password: password.trim(),
    oneOff,
  });

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setLoading(true);
    setError(null);
    try {
      const final = values();
      await onSubmit(final);
      onClose();
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  };

  const handlePair = async () => {
    if (!onPair) return;
    setPairing(true);
    setError(null);
    try {
      const final = values();
      await onPair(final);
      // Pairing stored the host; connect without a long code.
      await onSubmit({ ...final, password: "" });
      onClose();
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setPairing(false);
    }
  };

  const isReconnecting = Boolean(initial?.name);

  return (
    <Modal titleId="connection-dialog-title" onClose={onClose}>
      <form onSubmit={handleSubmit} className="connection-dialog">
        <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
          <OrchardMark size={26} />
          <h2 id="connection-dialog-title" style={{ fontSize: 22, fontWeight: 600 }}>
            {isReconnecting ? `${t.modal.connectToPeer} ${initial?.name}` : t.modal.connectTitle}
          </h2>
        </div>
        <div style={{ fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.45 }}>
          {t.modal.connectDesc}
        </div>

        <div>
          <label
            style={{
              fontSize: 14,
              color: "var(--text-secondary)",
              display: "block",
              marginBottom: 4,
            }}
          >
            {t.modal.deviceLabel}
          </label>
          <input
            id="connect-name"
            aria-label={t.modal.deviceLabel}
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={t.modal.deviceLabelPlaceholder}
          />
        </div>

        <div style={{ display: "flex", gap: 10 }}>
          <div style={{ flex: 1 }}>
            <label
              style={{
                fontSize: 14,
                color: "var(--text-secondary)",
                display: "block",
                marginBottom: 4,
              }}
            >
              {t.modal.hostnameOrIp}
            </label>
            <input
              id="connect-host"
              aria-label={t.modal.hostnameOrIp}
              value={host}
              onChange={(e) => setHost(e.target.value)}
              placeholder={t.modal.hostnamePlaceholder}
              required
            />
          </div>
          <div style={{ width: 90 }}>
            <label
              style={{
                fontSize: 14,
                color: "var(--text-secondary)",
                display: "block",
                marginBottom: 4,
              }}
            >
              {t.modal.port}
            </label>
            <input
              type="number"
              id="connect-port"
              aria-label={t.modal.port}
              value={port}
              onChange={(e) => setPort(Number(e.target.value))}
              required
            />
          </div>
        </div>

        <div>
          <label
            style={{
              fontSize: 14,
              color: "var(--text-secondary)",
              display: "block",
              marginBottom: 4,
            }}
          >
            {t.modal.pairingCode}
          </label>
          <input
            type="password"
            id="connect-password"
            aria-label={t.modal.pairingCode}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            placeholder={t.modal.passwordPlaceholder}
          />
        </div>

        <label
          style={{
            display: "flex",
            alignItems: "flex-start",
            gap: 8,
            fontSize: 12,
            color: "var(--text-secondary)",
          }}
        >
          <input
            type="checkbox"
            checked={oneOff}
            onChange={(e) => setOneOff(e.target.checked)}
            style={{ marginTop: 2 }}
          />
          <span>
            Request one-off access without pairing. The host person decides whether you can control;
            control starts after 10 seconds. The session ends after an hour. The host may remember
            this device.
          </span>
        </label>

        {error && (
          <div
            role="alert"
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
            {t.common.cancel}
          </button>
          {onPair && (
            <button type="button" onClick={() => void handlePair()} disabled={loading || pairing}>
              {pairing ? t.modal.connectingProgress : t.modal.pairDevice}
            </button>
          )}
          <button type="submit" className="primary" disabled={loading || pairing}>
            {loading ? t.modal.connectingProgress : t.modal.connectButton}
          </button>
        </div>
      </form>
    </Modal>
  );
};
