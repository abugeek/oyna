import { type FC } from "react";
import { type StageRow, sourceLabel } from "../lib/latency";

interface Props {
  rows: StageRow[];
  /** Hides the p99 column when the HUD is narrow. */
  showP99?: boolean;
}

const headerStyle = {
  color: "#64748b",
  fontWeight: 600,
  fontSize: 9,
  textTransform: "uppercase",
  letterSpacing: "0.04em",
} as const;

export const LatencyStageTable: FC<Props> = ({ rows, showP99 = true }) => (
  <div
    data-testid="latency-stage-table"
    style={{ display: "flex", flexDirection: "column", gap: 3, fontSize: 10 }}
  >
    <div
      style={{
        display: "grid",
        gridTemplateColumns: showP99 ? "1.4fr repeat(3, 0.8fr) 1fr" : "1.4fr repeat(2, 0.8fr) 1fr",
        gap: 4,
        borderBottom: "1px solid #1e293b",
        paddingBottom: 3,
      }}
    >
      <span style={headerStyle}>Stage</span>
      <span style={{ ...headerStyle, textAlign: "right" }}>p50</span>
      <span style={{ ...headerStyle, textAlign: "right" }}>p95</span>
      {showP99 ? <span style={{ ...headerStyle, textAlign: "right" }}>p99</span> : null}
      <span style={{ ...headerStyle, textAlign: "right" }}>src</span>
    </div>
    {rows.map((rowValue) => (
      <div
        key={rowValue.stage}
        style={{
          display: "grid",
          gridTemplateColumns: showP99
            ? "1.4fr repeat(3, 0.8fr) 1fr"
            : "1.4fr repeat(2, 0.8fr) 1fr",
          gap: 4,
          color: rowValue.available ? "#e2e8f0" : "#475569",
        }}
      >
        <span>{rowValue.label}</span>
        <span style={{ textAlign: "right" }}>{rowValue.p50Ms}</span>
        <span style={{ textAlign: "right" }}>{rowValue.p95Ms}</span>
        {showP99 ? <span style={{ textAlign: "right" }}>{rowValue.p99Ms}</span> : null}
        <span
          style={{
            textAlign: "right",
            color: rowValue.estimated ? "#fbbf24" : "#38bdf8",
          }}
        >
          {sourceLabel(rowValue)}
        </span>
      </div>
    ))}
    <span style={{ color: "#475569", fontSize: 9 }}>
      Milliseconds. host est. = cross-machine estimate from ping/pong offset.
    </span>
  </div>
);
