import { type FC } from "react";
import type { StreamingMetrics } from "../types/ipc";
import type { StageRow } from "../lib/latency";
import { LatencyStageTable } from "./LatencyStageTable";
import { useI18n } from "../design/i18n";

interface Props {
  visible: boolean;
  onClose: () => void;
  width: number;
  height: number;
  fps: number;
  isWebGpu: boolean;
  filterModeLabel: string;
  metrics: StreamingMetrics | null;
  /** Per-stage p50/p95/p99 when the source exposes OYN1 timing. */
  stageRows?: StageRow[];
}

export const TelemetryOverlay: FC<Props> = ({
  visible,
  onClose,
  width,
  height,
  fps,
  isWebGpu,
  filterModeLabel,
  metrics,
  stageRows,
}) => {
  const { t } = useI18n();

  if (!visible) return null;

  const frameTimeMs = (1000 / Math.max(fps, 1)).toFixed(1);
  const bandwidthMbps = metrics ? (metrics.bandwidth_kbps / 1000).toFixed(2) : "0.00";
  const networkMbps = metrics ? (metrics.network_kbps / 1000).toFixed(2) : "0.00";
  const rttMs = metrics ? metrics.rtt_ms.toFixed(1) : "1.2";
  const decodeMs = metrics ? metrics.decode_time_ms.toFixed(1) : "0.8";
  const lossPct = metrics ? metrics.packet_loss_pct.toFixed(1) : "0.0";
  const codec = metrics ? metrics.active_codec : "H264";
  const mode = metrics ? metrics.current_mode : "BalancedAdaptive";
  const negotiatedEncoding = metrics?.active_encoding.trim() ?? "";
  const transport = metrics?.transport.trim() || "RFB";
  const streamFps = metrics ? metrics.stream_fps : 0;
  const streamFrameTimeMs =
    metrics && metrics.frame_time_ms > 0 ? metrics.frame_time_ms.toFixed(1) : "0.0";
  const streamFpsColor = streamFps >= 55 ? "#4ade80" : streamFps >= 30 ? "#facc15" : "#f87171";

  return (
    <div
      style={{
        position: "absolute",
        top: 16,
        right: 16,
        width: 320,
        background: "rgba(10, 15, 26, 0.92)",
        backdropFilter: "blur(12px)",
        border: "1px solid #2b3854",
        borderRadius: 10,
        boxShadow: "0 15px 35px rgba(0,0,0,0.6)",
        padding: "14px 16px",
        color: "#e2e8f0",
        fontSize: 12,
        fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
        zIndex: 100,
        pointerEvents: "auto",
      }}
    >
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          marginBottom: 12,
          borderBottom: "1px solid #1e293b",
          paddingBottom: 6,
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 6,
            fontWeight: 700,
            color: "#60a5fa",
          }}
        >
          <span>📊</span>
          <span>{t.telemetry.title}</span>
        </div>
        <button
          onClick={onClose}
          style={{
            background: "transparent",
            border: "none",
            color: "#64748b",
            cursor: "pointer",
            fontSize: 14,
            padding: "0 4px",
          }}
          title={t.telemetry.closeTitle}
        >
          ✕
        </button>
      </div>

      <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: "8px 12px" }}>
        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.transport}
          </span>
          <div style={{ fontWeight: 600, color: "#93c5fd" }}>{transport}</div>
        </div>
        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.videoCodec}
          </span>
          <div style={{ fontWeight: 600, color: "#a78bfa" }}>
            {negotiatedEncoding || `${codec} (Hybrid 4:4:4)`}
          </div>
        </div>

        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.resolution}
          </span>
          <div style={{ fontWeight: 600 }}>
            {width} × {height}
          </div>
        </div>
        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.rendererShader}
          </span>
          <div style={{ fontWeight: 600, color: isWebGpu ? "#34d399" : "#fbbf24" }}>
            {isWebGpu
              ? `${t.telemetry.webGpuLabel} • ${filterModeLabel}`
              : t.telemetry.canvas2dLabel}
          </div>
        </div>

        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.streamRate}
          </span>
          <div style={{ fontWeight: 600, color: streamFpsColor }}>
            {streamFps} FPS ({streamFrameTimeMs} ms)
          </div>
        </div>
        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.presentRate}
          </span>
          <div style={{ fontWeight: 600, color: "#94a3b8" }}>
            {fps} FPS ({frameTimeMs} ms)
          </div>
        </div>
        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.networkRtt}
          </span>
          <div style={{ fontWeight: 600, color: Number(rttMs) < 10 ? "#4ade80" : "#facc15" }}>
            {rttMs} ms
          </div>
        </div>

        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.clientDecode}
          </span>
          <div style={{ fontWeight: 600 }}>{decodeMs} ms</div>
        </div>
        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.networkWire}
          </span>
          <div style={{ fontWeight: 600, color: "#38bdf8" }}>{networkMbps} Mbps</div>
        </div>
        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.pixelThroughput}
          </span>
          <div style={{ fontWeight: 600, color: "#a78bfa" }}>{bandwidthMbps} Mbps</div>
        </div>

        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.packetLoss}
          </span>
          <div style={{ fontWeight: 600, color: Number(lossPct) === 0 ? "#4ade80" : "#f87171" }}>
            {lossPct}%
          </div>
        </div>
        <div>
          <span style={{ color: "#64748b", fontSize: 10, textTransform: "uppercase" }}>
            {t.telemetry.qualityPreset}
          </span>
          <div style={{ fontWeight: 600, color: "#e2e8f0" }}>{mode}</div>
        </div>
      </div>

      {stageRows && stageRows.length > 0 && (
        <div style={{ marginTop: 10, paddingTop: 8, borderTop: "1px solid #1e293b" }}>
          <div style={{ color: "#38bdf8", fontSize: 10, fontWeight: 700, marginBottom: 6 }}>
            STAGE LATENCY (1s)
          </div>
          <LatencyStageTable rows={stageRows} />
        </div>
      )}

      {metrics && (
        <div
          style={{
            marginTop: 10,
            paddingTop: 8,
            borderTop: "1px solid #1e293b",
            fontSize: 11,
            color: "#94a3b8",
          }}
        >
          <div>
            {t.telemetry.videoFrames}:{" "}
            <strong style={{ color: "#f1f5f9" }}>{metrics.total_video_frames}</strong>
          </div>
          <div>
            {t.telemetry.refinementTiles}:{" "}
            <strong style={{ color: "#38bdf8" }}>{metrics.total_lossless_tiles}</strong>
          </div>
          {metrics.multicast_enabled && (
            <div style={{ color: "#f59e0b", marginTop: 4 }}>{t.telemetry.multicastActive}</div>
          )}
        </div>
      )}
    </div>
  );
};
