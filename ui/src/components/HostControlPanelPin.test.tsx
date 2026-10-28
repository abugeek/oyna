import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { HostControlPanel } from "./HostControlPanel";
import type { HostStatus, DisplayInfo, HostAddressInfo, IpcEvents } from "../types/ipc";

// @ts-expect-error configure react act environment
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { mockIpc, eventListeners } = vi.hoisted(() => ({
  mockIpc: vi.fn<(command: string, args?: unknown) => Promise<unknown>>(),
  eventListeners: new Map<string, (payload: unknown) => void>(),
}));

vi.mock("../lib/ipc", () => ({
  ipc: (command: string, args?: unknown): Promise<unknown> => mockIpc(command, args),
  useIpcEvent: <K extends keyof IpcEvents>(
    name: K,
    handler: (payload: IpcEvents[K]) => void,
  ): void => {
    eventListeners.set(name, handler as (payload: unknown) => void);
  },
  warnOnReject: vi.fn(() => vi.fn()),
}));

describe("HostControlPanel live PIN panel and host-pin-updated event", () => {
  let container: HTMLDivElement;
  let root: Root;
  const originalClipboard = navigator.clipboard;
  let clipboardText = "";

  const sampleDisplays: DisplayInfo[] = [
    {
      id: 1,
      name: "Primary Display",
      x: 0,
      y: 0,
      width: 1920,
      height: 1080,
      is_primary: true,
      scale_factor: 1,
    },
  ];

  const sampleAddresses: HostAddressInfo[] = [
    { ip: "192.168.1.100", name: "Wi-Fi", is_vpn_or_tailscale: false },
  ];

  const initialHostStatus: HostStatus = {
    is_hosting: false,
    bound_port: 5901,
    display_name: "Primary Display",
    display_width: 1920,
    display_height: 1080,
    auth_mode: "None",
    guests: [],
  };

  beforeEach(() => {
    vi.clearAllMocks();
    eventListeners.clear();
    clipboardText = "";

    Object.defineProperty(navigator, "clipboard", {
      value: {
        writeText: vi.fn((text: string) => {
          clipboardText = text;
          return Promise.resolve();
        }),
        readText: vi.fn(() => Promise.resolve(clipboardText)),
      },
      configurable: true,
    });

    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);

    mockIpc.mockImplementation((command: string) => {
      if (command === "get_host_status") return Promise.resolve(initialHostStatus);
      if (command === "list_local_displays") return Promise.resolve(sampleDisplays);
      if (command === "get_host_addresses") return Promise.resolve(sampleAddresses);
      return Promise.resolve();
    });
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
    Object.defineProperty(navigator, "clipboard", {
      value: originalClipboard,
      configurable: true,
    });
  });

  it("event with a new PIN updates the display and the invite link", async () => {
    act(() => {
      root.render(<HostControlPanel />);
    });
    await act(async () => {
      await Promise.resolve();
    });

    const handler = eventListeners.get("host-pin-updated");
    expect(handler).toBeDefined();
    if (!handler) throw new Error("host-pin-updated listener not registered");

    act(() => {
      handler({
        pin: "789123",
        attempts_remaining: 5,
        expires_at_ms: Date.now() + 120_000,
        active: true,
      });
    });

    expect(container.textContent).toContain("789 123");

    // Copy PIN button copies the live PIN
    const copyPinBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent.trim().includes("Copy PIN"),
    );
    expect(copyPinBtn).toBeDefined();
    if (!copyPinBtn) throw new Error("Copy PIN button not found");

    await act(async () => {
      copyPinBtn.click();
      await Promise.resolve();
    });
    expect(clipboardText).toBe("789123");

    // Copy Invite Link button copies link containing the live PIN
    const copyLinkBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent.trim().includes("Copy Invite Link"),
    );
    expect(copyLinkBtn).toBeDefined();
    if (!copyLinkBtn) throw new Error("Copy Invite Link button not found");

    await act(async () => {
      copyLinkBtn.click();
      await Promise.resolve();
    });
    expect(clipboardText).toContain("pin=789123");
  });

  it("active:false or pin:null hides the PIN and the invite link", async () => {
    act(() => {
      root.render(<HostControlPanel />);
    });
    await act(async () => {
      await Promise.resolve();
    });

    const handler = eventListeners.get("host-pin-updated");
    if (!handler) throw new Error("host-pin-updated listener not registered");

    // First activate
    act(() => {
      handler({
        pin: "888999",
        attempts_remaining: 5,
        expires_at_ms: Date.now() + 120_000,
        active: true,
      });
    });
    expect(container.textContent).toContain("888 999");

    // Now deactivate
    act(() => {
      handler({
        pin: null,
        attempts_remaining: 0,
        expires_at_ms: null,
        active: false,
      });
    });

    expect(container.textContent).not.toContain("888 999");
    const copyLinkBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent.trim().includes("Copy Invite Link"),
    );
    expect(copyLinkBtn).toBeUndefined();
    expect(container.textContent).toContain("Pairing PIN is not active");
  });

  it("shows 'expires in mm:ss' counting down from expires_at_ms and attempts remaining, cleaned up on unmount", async () => {
    vi.useFakeTimers();
    const now = 1_000_000;
    vi.setSystemTime(now);

    act(() => {
      root.render(<HostControlPanel />);
    });
    await act(async () => {
      await Promise.resolve();
    });

    const handler = eventListeners.get("host-pin-updated");
    if (!handler) throw new Error("host-pin-updated listener not registered");

    act(() => {
      handler({
        pin: "123456",
        attempts_remaining: 4,
        expires_at_ms: now + 120_000,
        active: true,
      });
    });

    expect(container.textContent).toContain("expires in 02:00");
    expect(container.textContent).toContain("4 attempts remaining");

    // Advance 61 seconds
    act(() => {
      vi.advanceTimersByTime(61_000);
    });
    expect(container.textContent).toContain("expires in 00:59");

    // Advance past expiration: clamps to 00:00, never negative
    act(() => {
      vi.advanceTimersByTime(65_000);
    });
    expect(container.textContent).toContain("expires in 00:00");
    expect(container.textContent).not.toContain("expires in -");

    vi.useRealTimers();
  });

  it("rotate button calls ipc('rotate_host_pin') and shows backend error on rejection", async () => {
    mockIpc.mockImplementation((command: string) => {
      if (command === "get_host_status") return Promise.resolve(initialHostStatus);
      if (command === "list_local_displays") return Promise.resolve(sampleDisplays);
      if (command === "get_host_addresses") return Promise.resolve(sampleAddresses);
      if (command === "rotate_host_pin") {
        return Promise.reject(new Error("cannot rotate PIN: not hosting in PIN mode"));
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(<HostControlPanel />);
    });
    await act(async () => {
      await Promise.resolve();
    });

    const handler = eventListeners.get("host-pin-updated");
    if (!handler) throw new Error("host-pin-updated listener not registered");

    act(() => {
      handler({
        pin: "333444",
        attempts_remaining: 5,
        expires_at_ms: Date.now() + 120_000,
        active: true,
      });
    });

    const rotateBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.title === "Generate new PIN" || b.getAttribute("aria-label") === "Generate new PIN",
    );
    expect(rotateBtn).toBeDefined();
    if (!rotateBtn) throw new Error("Rotate PIN button not found");

    await act(async () => {
      rotateBtn.click();
      await Promise.resolve();
    });

    const rotateCalls = mockIpc.mock.calls.filter((c) => c[0] === "rotate_host_pin").length;
    expect(rotateCalls).toBe(1);
    expect(container.textContent).toContain("cannot rotate PIN: not hosting in PIN mode");
  });

  it("clears panel state when the host stops", async () => {
    act(() => {
      root.render(<HostControlPanel />);
    });
    await act(async () => {
      await Promise.resolve();
    });

    const pinHandler = eventListeners.get("host-pin-updated");
    if (!pinHandler) throw new Error("host-pin-updated listener not registered");

    act(() => {
      pinHandler({
        pin: "555666",
        attempts_remaining: 5,
        expires_at_ms: Date.now() + 120_000,
        active: true,
      });
    });
    expect(container.textContent).toContain("555 666");

    const stopHandler = eventListeners.get("host-stopped");
    if (!stopHandler) throw new Error("host-stopped listener not registered");

    await act(async () => {
      stopHandler(null);
      await Promise.resolve();
    });

    expect(container.textContent).not.toContain("555 666");
    expect(container.textContent).toContain("Pairing PIN is not active");
  });

  it("never logs the PIN or invite link in any console call during the whole flow", async () => {
    const consoleLogSpy = vi.spyOn(console, "log").mockImplementation(() => {});
    const consoleInfoSpy = vi.spyOn(console, "info").mockImplementation(() => {});
    const consoleWarnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
    const consoleDebugSpy = vi.spyOn(console, "debug").mockImplementation(() => {});
    const consoleErrorSpy = vi.spyOn(console, "error").mockImplementation(() => {});

    const testPin = "987123";

    mockIpc.mockImplementation((command: string) => {
      if (command === "get_host_status") return Promise.resolve(initialHostStatus);
      if (command === "list_local_displays") return Promise.resolve(sampleDisplays);
      if (command === "get_host_addresses") return Promise.resolve(sampleAddresses);
      if (command === "start_hosting") {
        return Promise.resolve({
          is_hosting: true,
          bound_port: 5901,
          display_name: "Primary Display",
          display_width: 1920,
          display_height: 1080,
          auth_mode: { Pin: testPin },
          guests: [],
        });
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(<HostControlPanel />);
    });
    await act(async () => {
      await Promise.resolve();
    });

    // Start hosting
    const startBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent.trim().includes("Start Sharing Screen"),
    );
    if (!startBtn) throw new Error("Start Sharing Screen button not found");

    await act(async () => {
      startBtn.click();
      await Promise.resolve();
    });

    // Receive live PIN event
    const pinHandler = eventListeners.get("host-pin-updated");
    if (pinHandler) {
      act(() => {
        pinHandler({
          pin: testPin,
          attempts_remaining: 5,
          expires_at_ms: Date.now() + 120_000,
          active: true,
        });
      });
    }

    // Copy actions
    const copyPinBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent.trim().includes("Copy PIN"),
    );
    if (copyPinBtn) {
      await act(async () => {
        copyPinBtn.click();
        await Promise.resolve();
      });
    }

    const allCalls = [
      ...consoleLogSpy.mock.calls,
      ...consoleInfoSpy.mock.calls,
      ...consoleWarnSpy.mock.calls,
      ...consoleDebugSpy.mock.calls,
      ...consoleErrorSpy.mock.calls,
    ];

    const startHostingCall = mockIpc.mock.calls.find((c) => c[0] === "start_hosting");
    expect(startHostingCall).toBeDefined();
    if (!startHostingCall) throw new Error("start_hosting not called");
    const payload = startHostingCall[1] as { req: { auth_mode: { Pin: string } } };
    const initialSentPin = payload.req.auth_mode.Pin;
    expect(initialSentPin).toBeDefined();

    for (const call of allCalls) {
      const serialized = JSON.stringify(call);
      if (initialSentPin) {
        expect(serialized).not.toContain(initialSentPin);
      }
      expect(serialized).not.toContain(testPin);
      expect(serialized).not.toContain("orchardpane://");
    }

    consoleLogSpy.mockRestore();
    consoleInfoSpy.mockRestore();
    consoleWarnSpy.mockRestore();
    consoleDebugSpy.mockRestore();
    consoleErrorSpy.mockRestore();
  });
});
