import { useEffect, useRef, type FC } from "react";

export interface LegacyPairingModalProps {
  host?: string;
  onConfirm: () => void;
  onCancel: () => void;
}

export const LegacyPairingModal: FC<LegacyPairingModalProps> = ({
  host,
  onConfirm,
  onCancel,
}) => {
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    cancelBtnRef.current?.focus();
  }, []);

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onCancel();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [onCancel]);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="legacy-pairing-title"
      style={{
        position: "fixed",
        inset: 0,
        background: "rgba(0,0,0,0.72)",
        display: "grid",
        placeItems: "center",
        zIndex: 3000,
      }}
    >
      <div
        style={{
          width: 440,
          background: "#121723",
          border: "1px solid #283147",
          borderRadius: 12,
          padding: 22,
          display: "flex",
          flexDirection: "column",
          gap: 14,
          boxShadow: "0 20px 40px rgba(0,0,0,0.5)",
        }}
      >
        <div
          id="legacy-pairing-title"
          style={{ fontSize: 16, fontWeight: 700, color: "#f8fafc" }}
        >
          Legacy Pairing Required
        </div>
        <div style={{ fontSize: 13, color: "#9ca3af", lineHeight: 1.5 }}>
          The host {host ? `(${host}) ` : ""}does not support the secure pairing method.
        </div>
        <div
          style={{
            padding: 12,
            borderRadius: 8,
            background: "rgba(239, 68, 68, 0.15)",
            border: "1px solid rgba(239, 68, 68, 0.4)",
            color: "#fca5a5",
            fontSize: 12,
            lineHeight: 1.5,
          }}
        >
          <strong>Security Warning:</strong> A PIN sent this way can be intercepted by someone on the same network.
        </div>
        <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, marginTop: 6 }}>
          <button
            type="button"
            ref={cancelBtnRef}
            onClick={onCancel}
            autoFocus
            style={{
              padding: "8px 14px",
              background: "#1f2937",
              border: "1px solid #334155",
              color: "#f3f4f6",
              borderRadius: 7,
              fontWeight: 600,
              cursor: "pointer",
            }}
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={onConfirm}
            style={{
              padding: "8px 14px",
              backgroundColor: "#dc2626",
              border: "1px solid #ef4444",
              color: "#ffffff",
              borderRadius: 7,
              fontWeight: 600,
              cursor: "pointer",
            }}
          >
            Pair anyway (less secure)
          </button>
        </div>
      </div>
    </div>
  );
};
