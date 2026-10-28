import { describe, expect, it } from "vitest";
import {
  STAGE_ORDER,
  LocalStageWindow,
  percentiles,
  sourceLabel,
  stageTableRows,
  type StageRow,
} from "./latency";

function at(rows: StageRow[], index: number): StageRow {
  const rowValue = rows[index];
  if (!rowValue) {
    throw new Error(`missing stage row ${index}`);
  }
  return rowValue;
}

describe("percentiles", () => {
  it("uses nearest rank and clamps the ends", () => {
    const values = Array.from({ length: 100 }, (_, index) => index + 1);
    expect(percentiles(values)).toEqual({ p50Us: 50, p95Us: 95, p99Us: 99, samples: 100 });
    expect(percentiles([42])).toEqual({ p50Us: 42, p95Us: 42, p99Us: 42, samples: 1 });
    expect(percentiles([])).toEqual({ p50Us: 0, p95Us: 0, p99Us: 0, samples: 0 });
  });

  it("sorts without mutating the caller's list", () => {
    const values = [30, 10, 20];
    expect(percentiles(values).p50Us).toBe(20);
    expect(values).toEqual([30, 10, 20]);
  });
});

describe("LocalStageWindow", () => {
  it("keeps a bounded window and rotates on take", () => {
    const window = new LocalStageWindow(3);
    for (const value of [1, 2, 3, 4, 5]) {
      window.record(value);
    }
    expect(window.size).toBe(3);
    expect(window.take()).toEqual({ p50Us: 4, p95Us: 5, p99Us: 5, samples: 3 });
    expect(window.size).toBe(0);
    expect(window.take()).toEqual({ p50Us: 0, p95Us: 0, p99Us: 0, samples: 0 });
  });

  it("ignores non-finite and negative samples", () => {
    const window = new LocalStageWindow();
    window.record(-1);
    window.record(Number.NaN);
    window.record(Number.POSITIVE_INFINITY);
    window.record(9_500);
    expect(window.take()).toEqual({ p50Us: 9_500, p95Us: 9_500, p99Us: 9_500, samples: 1 });
  });
});

describe("stageTableRows", () => {
  it("keeps the wire order and labels host stages as estimates", () => {
    const rows = stageTableRows({
      stages: [
        {
          stage: "encode_us",
          p50Us: 3_500,
          p95Us: 4_000,
          p99Us: 4_200,
          samples: 58,
          estimated: true,
          source: "host",
        },
        {
          stage: "recv_us",
          p50Us: 300,
          p95Us: 500,
          p99Us: 900,
          samples: 59,
          estimated: false,
          source: "viewer",
        },
      ],
    });
    expect(rows.map((row) => row.stage)).toEqual([...STAGE_ORDER]);
    expect(rows[1]?.p50Ms).toBe("3.5");
    expect(rows[1]?.estimated).toBe(true);
    expect(sourceLabel(at(rows, 1))).toBe("host est.");
    expect(rows[3]?.p95Ms).toBe("0.5");
    expect(rows[3]?.estimated).toBe(false);
    expect(sourceLabel(at(rows, 3))).toBe("viewer");
    expect(rows[2]?.available).toBe(false);
  });

  it("lets locally measured decode and present override the empty Rust entries", () => {
    const local = {
      decode_us: { p50Us: 2_400, p95Us: 3_100, p99Us: 3_500, samples: 59 },
      present_us: { p50Us: 1_100, p95Us: 1_600, p99Us: 1_900, samples: 59 },
    };
    const rows = stageTableRows(
      {
        stages: [
          {
            stage: "decode_us",
            p50Us: 0,
            p95Us: 0,
            p99Us: 0,
            samples: 0,
            estimated: false,
            source: "viewer",
          },
        ],
      },
      local,
    );
    expect(rows[5]?.p50Ms).toBe("2.4");
    expect(rows[5]?.source).toBe("viewer");
    expect(rows[6]?.p95Ms).toBe("1.6");
  });

  it("marks missing metrics as unavailable instead of showing zero latency", () => {
    const rows = stageTableRows(null);
    expect(rows).toHaveLength(STAGE_ORDER.length);
    expect(rows.every((row) => !row.available)).toBe(true);
    expect(sourceLabel(at(rows, 0))).toBe("n/a");
  });
});
