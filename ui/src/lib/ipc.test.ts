import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import { warnOnReject, useIpcEvent, uploadFileToPeer } from "./ipc";
import * as eventApi from "@tauri-apps/api/event";

// @ts-expect-error configure react act environment
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { mockInvoke } = vi.hoisted(() => ({
  mockInvoke: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: mockInvoke,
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

      vi.mocked(eventApi.listen).mockReturnValue(listenPromise);

      const handler = vi.fn();
      function TestComponent() {
        useIpcEvent("host-stopped", handler, []);
        return null;
      }

      const container = document.createElement("div");
      document.body.appendChild(container);
      const root = createRoot(container);

      act(() => {
        root.render(React.createElement(TestComponent));
      });

      expect(eventApi.listen).toHaveBeenCalledWith("host-stopped", expect.any(Function));

      // Unmount while listen promise is still pending
      act(() => {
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

  describe("uploadFileToPeer", () => {
    it("invokes transfer_file_to_peer_bytes with raw body at top level and percent-encoded headers", async () => {
      mockInvoke.mockResolvedValueOnce("File test doc [1].pdf transferred successfully");

      const rawBytes = new Uint8Array([1, 2, 3, 4, 5]);
      const macId = "mac:studio/1";
      const fileName = "test doc [1].pdf";

      const result = await uploadFileToPeer(macId, fileName, rawBytes);

      expect(mockInvoke).toHaveBeenCalledTimes(1);
      expect(mockInvoke).toHaveBeenCalledWith(
        "transfer_file_to_peer_bytes",
        rawBytes,
        {
          headers: {
            "x-orchard-mac-id": "mac%3Astudio%2F1",
            "x-orchard-file-name": "test%20doc%20%5B1%5D.pdf",
          },
        },
      );
      // Verify raw body is top level, not wrapped in an object
      const callArgs = mockInvoke.mock.calls[0];
      expect(callArgs).toBeDefined();
      if (!callArgs) throw new Error("Expected callArgs to be defined");
      expect(callArgs[0]).toBe("transfer_file_to_peer_bytes");
      expect(callArgs[1]).toBe(rawBytes);
      expect(callArgs[1]).toBeInstanceOf(Uint8Array);
      expect(result).toBe("File test doc [1].pdf transferred successfully");
    });
  });
});
