import { useState, type FC } from "react";
import { Modal } from "./Modal";
import { useI18n } from "../design/i18n";
import type { DevicePairingRequest } from "../types/ipc";

/**
 * The shape drawn in each emblem slot. Native apps must use this same order so
 * two screens that show the same seed look the same.
 */
const SHAPE_PATHS = [
  // circle
  "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18Z",
  // square
  "M4 4h16v16H4Z",
  // triangle
  "M12 3 22 20H2Z",
  // diamond
  "M12 2 22 12 12 22 2 12Z",
  // pentagon
  "M12 2 22 9.5 18 21H6L2 9.5Z",
  // hexagon
  "M7 3h10l5 9-5 9H7l-5-9Z",
  // star
  "m12 2 3 6.5 7 .8-5.3 4.8 1.5 7-6.2-3.6L5.8 21l1.5-7L2 9.3l7-.8Z",
  // plus
  "M9 2h6v7h7v6h-7v7H9v-7H2V9h7Z",
] as const;

/** The color of each emblem slot. */
const SLOT_COLORS = [
  "#f97316",
  "#eab308",
  "#22c55e",
  "#06b6d4",
  "#3b82f6",
  "#a855f7",
  "#ec4899",
  "#ef4444",
] as const;

function Emblem({ shapes, colors }: Pick<DevicePairingRequest, "shapes" | "colors">) {
  return (
    <div
      aria-hidden="true"
      style={{
        display: "grid",
        gridTemplateColumns: "repeat(4, 1fr)",
        gap: 10,
        padding: 12,
        borderRadius: 12,
        background: "var(--bg-surface)",
        border: "1px solid var(--border)",
      }}
    >
      {shapes.map((shape, index) => (
        <svg
          key={index}
          viewBox="0 0 24 24"
          width={44}
          height={44}
          fill={SLOT_COLORS[colors[index] ?? 0]}
          style={{ display: "block" }}
        >
          <path d={SHAPE_PATHS[shape] ?? SHAPE_PATHS[0]} />
        </svg>
      ))}
    </div>
  );
}

interface Props {
  request: DevicePairingRequest;
  onAnswer: (choice: "accept" | "once" | "reject" | "show" | "type", digits?: string) => void;
}

/** Shows the six digits and the four-slot emblem the person must compare. */
export const DevicePairingModal: FC<Props> = ({ request, onAnswer }) => {
  const { t } = useI18n();
  const [typing, setTyping] = useState(false);
  const [code, setCode] = useState("");
  const digits =
    request.digits.length === 6
      ? `${request.digits.slice(0, 3)} ${request.digits.slice(3)}`
      : request.digits;

  return (
    <Modal titleId="device-pairing-title" onClose={() => onAnswer("reject")}>
      <div
        style={{
          background: "var(--bg-surface)",
          border: "1px solid var(--border)",
          borderRadius: 12,
          padding: 20,
          width: 380,
          display: "flex",
          flexDirection: "column",
          gap: 14,
        }}
      >
        <strong id="device-pairing-title" style={{ fontSize: 20, color: "var(--text-primary)" }}>
          {t.modal.pairCompareTitle}
        </strong>
        <span style={{ fontSize: 13, color: "var(--text-secondary)", lineHeight: 1.45 }}>
          {t.modal.pairCompareDesc}
        </span>
        <span style={{ fontSize: 13, color: "var(--text-secondary)" }}>{request.peerName}</span>
        <output
          aria-label={t.modal.pairCompareTitle}
          style={{
            fontFamily: "monospace",
            fontSize: 44,
            letterSpacing: 6,
            fontWeight: 700,
            color: "var(--accent)",
            textAlign: "center",
          }}
        >
          {digits}
        </output>
        <Emblem shapes={request.shapes} colors={request.colors} />
        {typing ? (
          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            <label
              htmlFor="device-pairing-code"
              style={{ fontSize: 12, color: "var(--text-secondary)" }}
            >
              Type the code shown on the other device
            </label>
            <input
              id="device-pairing-code"
              autoFocus
              inputMode="numeric"
              maxLength={6}
              value={code}
              onChange={(event) => setCode(event.target.value.replace(/\D/g, "").slice(0, 6))}
              style={{
                fontFamily: "monospace",
                fontSize: 22,
                letterSpacing: 8,
                textAlign: "center",
              }}
            />
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button type="button" onClick={() => setTyping(false)}>
                {t.common.cancel}
              </button>
              <button
                type="button"
                className="primary"
                disabled={code.length !== 6}
                onClick={() => onAnswer("type", code)}
              >
                {t.modal.pairCompareMatch}
              </button>
            </div>
          </div>
        ) : (
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" onClick={() => onAnswer("reject")}>
              {t.modal.pairCompareMismatch}
            </button>
            <button type="button" onClick={() => setTyping(true)}>
              Type the code
            </button>
            <button type="button" onClick={() => onAnswer("once")}>
              Just this once
            </button>
            <button type="button" className="primary" onClick={() => onAnswer("accept")}>
              {t.modal.pairCompareMatch}
            </button>
          </div>
        )}
      </div>
    </Modal>
  );
};
