import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { warnOnReject, useIpcEvent } from "./ipc";
import * as eventApi from "@tauri-apps/api/event";

// @ts-expect-error configure react act environment
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(),
}));

describe("ipc library helpers", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  describe("warnOnReject", () => {
    it("logs failure to console.warn and throttles within LOG_INTERVAL_MS", () => {
      const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
      const handler = warnOnReject("test-op");

      handler(new Error("first failure"));
      expect(warnSpy).toHaveBeenCalledTimes(1);
      expect(warnSpy).toHaveBeenCalledWith("test-op failed", expect.any(Error));

      // Immediate second call should be throttled
      handler(new Error("second failure"));
      expect(warnSpy).toHaveBeenCalledTimes(1);

      // Advance clock past 2,000 ms
      vi.advanceTimersByTime(2_001);
      handler(new Error("third failure"));
      expect(warnSpy).toHaveBeenCalledTimes(2);

      warnSpy.mockRestore();
    });
  });

  describe("useIpcEvent", () => {
    it("unsubscribes when unmounted before the listen promise resolves", async () => {
      const unlistenMock = vi.fn();
      let resolveListen!: (fn: () => void) => void;
      const listenPromise = new Promise<() => void>((resolve) => {
        resolveListen = resolve;
      });

      vi.mocked(eventApi.listen).mockReturnValue(listenPromise as Promise<eventApi.UnlistenFn>);

      const handler = vi.fn();
      function TestComponent() {
        useIpcEvent("host-stopped", handler, []);
        return null;
      }

      const container = document.createElement("div");
      document.body.appendChild(container);
      const root = createRoot(container);

      await act(async () => {
        root.render(React.createElement(TestComponent));
      });

      expect(eventApi.listen).toHaveBeenCalledWith("host-stopped", expect.any(Function));

      // Unmount while listen promise is still pending
      await act(async () => {
        root.unmount();
      });
      container.remove();
      expect(unlistenMock).not.toHaveBeenCalled();

      // Resolve listen promise after unmount
      await act(async () => {
        resolveListen(unlistenMock);
        await listenPromise;
      });

      // unlisten should have been immediately called upon resolution
      expect(unlistenMock).toHaveBeenCalledTimes(1);
    });
  });
});
