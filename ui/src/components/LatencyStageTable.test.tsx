import { afterEach, describe, expect, it } from "vitest";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { LatencyStageTable } from "./LatencyStageTable";
import { stageTableRows } from "../lib/latency";

// @ts-expect-error configure react act environment
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLDivElement | null = null;
let root: Root | null = null;

function render(rows: ReturnType<typeof stageTableRows>): HTMLDivElement {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  act(() => {
    root?.render(<LatencyStageTable rows={rows} />);
  });
  return container;
}

afterEach(() => {
  act(() => {
    root?.unmount();
  });
  container?.remove();
  container = null;
  root = null;
});

describe("LatencyStageTable", () => {
  it("renders the percentiles and the cross-machine badge", () => {
    const host = render(
      stageTableRows({
        stages: [
          {
            stage: "capture_us",
            p50Us: 900,
            p95Us: 1_200,
            p99Us: 1_400,
            samples: 60,
            estimated: true,
            source: "host",
          },
        ],
      }),
    );
    expect(host.textContent).toContain("Capture");
    expect(host.textContent).toContain("0.9");
    expect(host.textContent).toContain("1.2");
    expect(host.textContent).toContain("host est.");
    expect(host.querySelectorAll("[data-testid='latency-stage-table']")).toHaveLength(1);
    expect(host.textContent).toContain("n/a");
  });

  it("renders local stages without the estimate label", () => {
    const local = {
      decode_us: { p50Us: 2_400, p95Us: 3_100, p99Us: 3_500, samples: 59 },
    };
    const host = render(stageTableRows(null, local));
    expect(host.textContent).toContain("2.4");
    expect(host.textContent).toContain("3.1");
    expect(host.textContent).toContain("viewer");
  });
});
