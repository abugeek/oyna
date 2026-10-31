import { type FC } from "react";
import { useI18n } from "../design/i18n";

interface Props {
  isDragging: boolean;
  onDropFiles: (files: FileList) => void;
  onDragLeave: () => void;
  transferProgress: number | null; // null if not uploading, 0..100 when active
  transferFileName: string | null;
}

export const FileDropOverlay: FC<Props> = ({
  isDragging,
  onDropFiles,
  onDragLeave,
  transferProgress,
  transferFileName,
}) => {
  const { t } = useI18n();

  if (!isDragging && transferProgress === null) return null;

  return (
    <div
      onDragOver={(e) => {
        e.preventDefault();
        e.stopPropagation();
      }}
      onDragLeave={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onDragLeave();
      }}
      onDrop={(e) => {
        e.preventDefault();
        e.stopPropagation();
        if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
          onDropFiles(e.dataTransfer.files);
        }
      }}
      style={{
        position: "absolute",
        inset: 0,
        background: "rgba(10, 16, 28, 0.85)",
        backdropFilter: "blur(8px)",
        border: "2px dashed #3b82f6",
        borderRadius: 8,
        display: "flex",
        flexDirection: "column",
        alignItems: "center",
        justifyContent: "center",
        zIndex: 200,
        color: "#ffffff",
        pointerEvents: "auto",
        transition: "all 0.2s ease",
      }}
    >
      {transferProgress !== null ? (
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            gap: 12,
            width: 320,
          }}
        >
          <div style={{ fontSize: 36 }}>🚀</div>
          <div style={{ fontSize: 16, fontWeight: 600 }}>{t.fileDrop.transferring}</div>
          <div style={{ fontSize: 13, color: "#94a3b8", textAlign: "center" }}>
            {transferFileName ?? t.fileDrop.filePayload}
          </div>
          <div
            style={{
              width: "100%",
              height: 8,
              background: "#1e293b",
              borderRadius: 4,
              overflow: "hidden",
            }}
          >
            <div
              style={{
                width: `${transferProgress}%`,
                height: "100%",
                background: "linear-gradient(90deg, #3b82f6, #60a5fa)",
                borderRadius: 4,
                transition: "width 0.15s ease",
              }}
            />
          </div>
          <div style={{ fontSize: 12, color: "#60a5fa", fontWeight: 600 }}>
            {transferProgress}% {t.fileDrop.complete}
          </div>
        </div>
      ) : (
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            gap: 10,
            pointerEvents: "none",
          }}
        >
          <div style={{ fontSize: 44 }}>📂</div>
          <div style={{ fontSize: 18, fontWeight: 700, color: "#60a5fa" }}>
            {t.fileDrop.dropToTransfer}
          </div>
          <div style={{ fontSize: 13, color: "#94a3b8" }}>{t.fileDrop.highSpeedHint}</div>
        </div>
      )}
    </div>
  );
};
