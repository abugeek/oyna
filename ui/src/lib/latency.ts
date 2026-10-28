import type { StageMetrics } from "../types/ipc";

/** Wire order of the capture-to-present stages, shared with the Rust side. */
export const STAGE_ORDER = [
  "capture_us",
  "encode_us",
  "send_us",
  "recv_us",
  "reassemble_us",
  "decode_us",
  "present_us",
] as const;

export type StageName = (typeof STAGE_ORDER)[number];

/** Short labels for the telemetry table. */
export const STAGE_LABELS: Record<StageName, string> = {
  capture_us: "Capture",
  encode_us: "Encode",
  send_us: "Send",
  recv_us: "Receive",
  reassemble_us: "Reassemble",
  decode_us: "Decode",
  present_us: "Present",
};

export interface StagePercentiles {
  p50Us: number;
  p95Us: number;
  p99Us: number;
  samples: number;
}

export interface StageRow {
  stage: StageName;
  label: string;
  p50Ms: string;
  p95Ms: string;
  p99Ms: string;
  samples: number;
  /** True when the stage was measured across a machine boundary. */
  estimated: boolean;
  source: "host" | "viewer";
  available: boolean;
}

/** Nearest-rank percentiles over a bounded list of microsecond samples. */
export function percentiles(samples: readonly number[]): StagePercentiles {
  if (samples.length === 0) {
    return { p50Us: 0, p95Us: 0, p99Us: 0, samples: 0 };
  }
  const sorted = [...samples].sort((left, right) => left - right);
  const pick = (percentile: number): number => {
    const index = Math.min(
      sorted.length - 1,
      Math.max(0, Math.ceil((percentile / 100) * sorted.length) - 1),
    );
    return sorted[index] ?? 0;
  };
  return {
    p50Us: pick(50),
    p95Us: pick(95),
    p99Us: pick(99),
    samples: sorted.length,
  };
}

/** Bounded, rotating sample window for stages the webview measures itself. */
export class LocalStageWindow {
  private values: number[] = [];

  constructor(private readonly limit = 240) {}

  record(micros: number): void {
    if (!Number.isFinite(micros) || micros < 0) {
      return;
    }
    this.values.push(micros);
    if (this.values.length > this.limit) {
      this.values.splice(0, this.values.length - this.limit);
    }
  }

  /** Returns the percentiles and starts a new window. */
  take(): StagePercentiles {
    const result = percentiles(this.values);
    this.values = [];
    return result;
  }

  get size(): number {
    return this.values.length;
  }
}

function toMilliseconds(micros: number): string {
  return (micros / 1000).toFixed(1);
}

function row(
  stage: StageName,
  values: StagePercentiles | undefined,
  estimated: boolean,
  source: "host" | "viewer",
): StageRow {
  const samples = values?.samples ?? 0;
  return {
    stage,
    label: STAGE_LABELS[stage],
    p50Ms: toMilliseconds(values?.p50Us ?? 0),
    p95Ms: toMilliseconds(values?.p95Us ?? 0),
    p99Ms: toMilliseconds(values?.p99Us ?? 0),
    samples,
    estimated,
    source,
    available: samples > 0,
  };
}

/**
 * Builds the overlay table.
 *
 * Host stages come from the timing packet's one-second window and are labelled
 * as estimates; decode and present are measured locally and replace the empty
 * Rust-side entries.
 */
export function stageTableRows(
  metrics: { stages?: StageMetrics[] } | null | undefined,
  local: Partial<Record<StageName, StagePercentiles>> = {},
): StageRow[] {
  const byStage = new Map<StageName, StageMetrics>();
  for (const stage of metrics?.stages ?? []) {
    if (STAGE_ORDER.includes(stage.stage)) {
      byStage.set(stage.stage, stage);
    }
  }
  return STAGE_ORDER.map((stage) => {
    const localValues = local[stage];
    if (localValues) {
      return row(stage, localValues, false, "viewer");
    }
    const wire = byStage.get(stage);
    if (!wire) {
      return row(stage, undefined, false, "viewer");
    }
    return row(
      stage,
      { p50Us: wire.p50Us, p95Us: wire.p95Us, p99Us: wire.p99Us, samples: wire.samples },
      wire.estimated,
      wire.source,
    );
  });
}

/** Source badge text; cross-machine stages say so explicitly. */
export function sourceLabel(rowValue: StageRow): string {
  if (!rowValue.available) {
    return "n/a";
  }
  return rowValue.source === "host" ? "host est." : "viewer";
}
