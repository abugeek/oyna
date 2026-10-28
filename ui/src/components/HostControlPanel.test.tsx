import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { HostControlPanel } from "./HostControlPanel";
import type { HostStatus, DisplayInfo, HostAddressInfo } from "../types/ipc";

// @ts-expect-error configure react act environment
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { mockIpc } = vi.hoisted(() => ({
  mockIpc: vi.fn<(command: string, args?: unknown) => Promise<unknown>>(),
}));

vi.mock("../lib/ipc", () => ({
  ipc: (command: string, args?: unknown): Promise<unknown> => mockIpc(command, args),
  useIpcEvent: vi.fn(),
  warnOnReject: vi.fn(() => vi.fn()),
}));

describe("HostControlPanel unsupported errors and optimistic UI prevention", () => {
  let container: HTMLDivElement;
  let root: Root;

  const activeHostStatus: HostStatus = {
    is_hosting: true,
    bound_port: 5901,
    display_name: "Primary Display",
    display_width: 1920,
    display_height: 1080,
    auth_mode: { Pin: "123456" },
    guests: [
      {
        id: "guest-alpha",
        addr: "192.168.1.50:50123",
        connected_at_secs: 100,
        view_only: false,
      },
    ],
  };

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
    {
      id: 2,
      name: "Secondary Display",
      x: 1920,
      y: 0,
      width: 2560,
      height: 1440,
      is_primary: false,
      scale_factor: 1,
    },
  ];

  const sampleAddresses: HostAddressInfo[] = [
    { ip: "192.168.1.100", name: "Wi-Fi", is_vpn_or_tailscale: false },
  ];

  beforeEach(() => {
    vi.clearAllMocks();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);

    mockIpc.mockImplementation((command: string) => {
      if (command === "get_host_status") return Promise.resolve(activeHostStatus);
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
  });

  it("surfaces kick_guest error and does not optimistically remove the guest", async () => {
    mockIpc.mockImplementation((command: string) => {
      if (command === "get_host_status") return Promise.resolve(activeHostStatus);
      if (command === "list_local_displays") return Promise.resolve(sampleDisplays);
      if (command === "get_host_addresses") return Promise.resolve(sampleAddresses);
      if (command === "kick_guest") {
        return Promise.reject(
          new Error("not supported by the in-process host runtime: guest kick"),
        );
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(React.createElement(HostControlPanel));
    });
    await act(async () => {
      await Promise.resolve();
    });

    // Find the Kick button for guest-alpha
    const kickBtn = Array.from(container.querySelectorAll("button")).find(
      (btn) => btn.textContent.trim() === "Kick",
    );
    expect(kickBtn).toBeDefined();
    if (!kickBtn) throw new Error("Kick button not found");

    await act(async () => {
      kickBtn.click();
      await Promise.resolve();
    });

    // Error must be displayed to the user in the error UI
    expect(container.textContent).toContain(
      "not supported by the in-process host runtime: guest kick",
    );
    // Guest must NOT be optimistically removed
    expect(container.textContent).toContain("guest-alpha");
  });

  it("surfaces set_guest_permission error and does not optimistically flip permission", async () => {
    mockIpc.mockImplementation((command: string) => {
      if (command === "get_host_status") return Promise.resolve(activeHostStatus);
      if (command === "list_local_displays") return Promise.resolve(sampleDisplays);
      if (command === "get_host_addresses") return Promise.resolve(sampleAddresses);
      if (command === "set_guest_permission") {
        return Promise.reject(
          new Error("not supported by the in-process host runtime: per-guest view-only permission"),
        );
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(React.createElement(HostControlPanel));
    });
    await act(async () => {
      await Promise.resolve();
    });

    // Initially guest is Control Allowed (view_only: false)
    const permBtn = Array.from(container.querySelectorAll("button")).find(
      (btn) => btn.textContent.trim() === "Control Allowed",
    );
    expect(permBtn).toBeDefined();
    if (!permBtn) throw new Error("Permission button not found");

    await act(async () => {
      permBtn.click();
      await Promise.resolve();
    });

    // Error must be displayed to the user
    expect(container.textContent).toContain(
      "not supported by the in-process host runtime: per-guest view-only permission",
    );
    // Button must NOT optimistically flip to "View Only"
    expect(permBtn.textContent.trim()).toBe("Control Allowed");
  });

  it("surfaces switch_host_display error and does not optimistically change monitor", async () => {
    mockIpc.mockImplementation((command: string) => {
      if (command === "get_host_status") return Promise.resolve(activeHostStatus);
      if (command === "list_local_displays") return Promise.resolve(sampleDisplays);
      if (command === "get_host_addresses") return Promise.resolve(sampleAddresses);
      if (command === "switch_host_display") {
        return Promise.reject(
          new Error("not supported by the in-process host runtime: runtime display switching"),
        );
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(React.createElement(HostControlPanel));
    });
    await act(async () => {
      await Promise.resolve();
    });

    const select = container.querySelector("select");
    expect(select).toBeDefined();
    if (!select) throw new Error("Display select not found");

    await act(async () => {
      select.value = "2";
      select.dispatchEvent(new Event("change", { bubbles: true }));
      await Promise.resolve();
    });

    expect(container.textContent).toContain(
      "not supported by the in-process host runtime: runtime display switching",
    );
    // Display must not stay optimistically switched to 2
    expect(select.value).toBe("1");
  });

  it("surfaces send_host_clipboard error to the user", async () => {
    Object.defineProperty(navigator, "clipboard", {
      value: {
        readText: vi.fn().mockResolvedValue("test clipboard content"),
        writeText: vi.fn().mockResolvedValue(undefined),
      },
      configurable: true,
    });

    mockIpc.mockImplementation((command: string) => {
      if (command === "get_host_status") return Promise.resolve(activeHostStatus);
      if (command === "list_local_displays") return Promise.resolve(sampleDisplays);
      if (command === "get_host_addresses") return Promise.resolve(sampleAddresses);
      if (command === "send_host_clipboard") {
        return Promise.reject(
          new Error("not supported by the in-process host runtime: host clipboard injection"),
        );
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(React.createElement(HostControlPanel));
    });
    await act(async () => {
      await Promise.resolve();
    });

    const clipBtn = Array.from(container.querySelectorAll("button")).find(
      (btn) =>
        btn.textContent.includes("Send Clipboard") || btn.textContent.includes("Sync Clipboard"),
    );
    expect(clipBtn).toBeDefined();
    if (!clipBtn) throw new Error("Clipboard sync button not found");

    await act(async () => {
      clipBtn.click();
      await Promise.resolve();
    });

    expect(container.textContent).toContain(
      "not supported by the in-process host runtime: host clipboard injection",
    );
  });
});
