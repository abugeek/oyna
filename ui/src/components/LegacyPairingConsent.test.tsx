import { describe, expect, it, vi, beforeEach, afterEach } from "vitest";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { LegacyPairingModal } from "./LegacyPairingModal";
import { StreamTile } from "./StreamTile";
import { StreamView } from "./StreamView";

// @ts-expect-error configure react act environment
globalThis.IS_REACT_ACT_ENVIRONMENT = true;

const { mockIpc } = vi.hoisted(() => ({
  mockIpc: vi.fn<(command: string, args?: unknown) => Promise<unknown>>(),
}));

vi.mock("@tauri-apps/api/core", () => {
  class MockChannel {
    onmessage: ((buffer: ArrayBuffer) => void) | null = null;
  }
  return {
    Channel: MockChannel,
    invoke: vi.fn(),
  };
});

vi.mock("../lib/ipc", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/ipc")>();
  return {
    ...actual,
    ipc: (cmd: string, args?: unknown) => mockIpc(cmd, args),
    useIpcEvent: vi.fn(),
    warnOnReject: vi.fn(() => vi.fn()),
  };
});

class MockVideoDecoder {
  state = "configured";
  configure = vi.fn();
  decode = vi.fn();
  close = vi.fn();
  reset = vi.fn();
  constructor(public init: unknown) {}
}

class MockAudioContext {
  createGain() {
    return {
      connect: vi.fn(),
      gain: { value: 1 },
    };
  }
  createBufferSource() {
    return {
      connect: vi.fn(),
      start: vi.fn(),
      stop: vi.fn(),
    };
  }
  close() {
    return Promise.resolve();
  }
  destination = {};
}

beforeEach(() => {
  globalThis.VideoDecoder = MockVideoDecoder as unknown as typeof VideoDecoder;
  globalThis.AudioContext = MockAudioContext as unknown as typeof AudioContext;
  HTMLCanvasElement.prototype.getContext = vi.fn(() => ({
    drawImage: vi.fn(),
    fillRect: vi.fn(),
    clearRect: vi.fn(),
  })) as unknown as typeof HTMLCanvasElement.prototype.getContext;
});

describe("LegacyPairingModal component", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
  });

  it("renders host, warning text, and action buttons", () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();

    act(() => {
      root.render(
        <LegacyPairingModal
          host="192.168.1.42"
          onConfirm={onConfirm}
          onCancel={onCancel}
        />,
      );
    });

    expect(container.textContent).toContain("Legacy Pairing Required");
    expect(container.textContent).toContain("192.168.1.42");
    expect(container.textContent).toContain("A PIN sent this way can be intercepted by someone on the same network");

    const buttons = Array.from(container.querySelectorAll("button"));
    const cancelBtn = buttons.find((b) => b.textContent.trim() === "Cancel");
    const confirmBtn = buttons.find((b) => b.textContent.trim() === "Pair anyway (less secure)");

    expect(cancelBtn).toBeDefined();
    expect(confirmBtn).toBeDefined();
  });

  it("invokes onCancel when Cancel is clicked or Escape is pressed", () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();

    act(() => {
      root.render(
        <LegacyPairingModal
          host="192.168.1.42"
          onConfirm={onConfirm}
          onCancel={onCancel}
        />,
      );
    });

    const cancelBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Cancel",
    );
    expect(cancelBtn).toBeDefined();
    if (!cancelBtn) throw new Error("Cancel button not found");

    act(() => {
      cancelBtn.click();
    });
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onConfirm).not.toHaveBeenCalled();

    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });
    expect(onCancel).toHaveBeenCalledTimes(2);
  });

  it("invokes onConfirm when 'Pair anyway (less secure)' is clicked", () => {
    const onConfirm = vi.fn();
    const onCancel = vi.fn();

    act(() => {
      root.render(
        <LegacyPairingModal
          host="192.168.1.42"
          onConfirm={onConfirm}
          onCancel={onCancel}
        />,
      );
    });

    const confirmBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Pair anyway (less secure)",
    );
    expect(confirmBtn).toBeDefined();
    if (!confirmBtn) throw new Error("Confirm button not found");

    act(() => {
      confirmBtn.click();
    });
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onCancel).not.toHaveBeenCalled();
  });
});

describe("StreamTile legacy pairing consent", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    vi.clearAllMocks();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
  });

  it("shows legacy pairing dialog when connect_orchard_stream fails with legacy error", async () => {
    mockIpc.mockImplementation((cmd: string) => {
      if (cmd === "connect_orchard_stream") {
        return Promise.reject(new Error("legacy_pairing_required: host only speaks OPA1"));
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(
        <StreamTile
          streamId="stream-1"
          name="MacBook Pro"
          host="192.168.1.55"
          port={5901}
          pairingCode="1234"
          focused={false}
          onFocus={vi.fn()}
          onClose={vi.fn()}
        />,
      );
    });

    await act(async () => {
      await Promise.resolve();
    });

    expect(container.textContent).toContain("Legacy Pairing Required");
    expect(container.textContent).toContain("Pair anyway (less secure)");
  });

  it("does not call connect again when Cancel is clicked", async () => {
    mockIpc.mockImplementation((cmd: string) => {
      if (cmd === "connect_orchard_stream") {
        return Promise.reject(new Error("legacy_pairing_required: host only speaks OPA1"));
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(
        <StreamTile
          streamId="stream-1"
          name="MacBook Pro"
          host="192.168.1.55"
          port={5901}
          pairingCode="1234"
          focused={false}
          onFocus={vi.fn()}
          onClose={vi.fn()}
        />,
      );
    });

    await act(async () => {
      await Promise.resolve();
    });

    const connectCallsBefore = mockIpc.mock.calls.filter((c) => c[0] === "connect_orchard_stream").length;
    expect(connectCallsBefore).toBe(1);

    const cancelBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Cancel",
    );
    expect(cancelBtn).toBeDefined();
    if (!cancelBtn) throw new Error("Cancel button not found");

    await act(async () => {
      cancelBtn.click();
      await Promise.resolve();
    });

    // Dialog should be dismissed
    expect(container.textContent).not.toContain("Legacy Pairing Required");
    const connectCallsAfter = mockIpc.mock.calls.filter((c) => c[0] === "connect_orchard_stream").length;
    expect(connectCallsAfter).toBe(1);
  });

  it("retries with allowLegacyPairing: true exactly once when 'Pair anyway' is clicked", async () => {
    let attempts = 0;
    mockIpc.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === "connect_orchard_stream") {
        attempts += 1;
        if (attempts === 1) {
          return Promise.reject(new Error("legacy_pairing_required: host only speaks OPA1"));
        }
        // Second call should have allowLegacyPairing: true
        const connectArgs = args as Record<string, unknown>;
        expect(connectArgs.allowLegacyPairing).toBe(true);
        return Promise.resolve({
          width: 1280,
          height: 720,
          fps: 60,
          transport: "udp",
          pointerInPoints: false,
          pointWidth: 1280,
          pointHeight: 720,
        });
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(
        <StreamTile
          streamId="stream-1"
          name="MacBook Pro"
          host="192.168.1.55"
          port={5901}
          pairingCode="1234"
          focused={false}
          onFocus={vi.fn()}
          onClose={vi.fn()}
        />,
      );
    });

    await act(async () => {
      await Promise.resolve();
    });

    const confirmBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Pair anyway (less secure)",
    );
    expect(confirmBtn).toBeDefined();
    if (!confirmBtn) throw new Error("Confirm button not found");

    await act(async () => {
      confirmBtn.click();
      await Promise.resolve();
    });

    expect(attempts).toBe(2);
    expect(container.textContent).not.toContain("Legacy Pairing Required");
  });

  it("does not show dialog on unrelated error", async () => {
    mockIpc.mockImplementation((cmd: string) => {
      if (cmd === "connect_orchard_stream") {
        return Promise.reject(new Error("connection refused"));
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(
        <StreamTile
          streamId="stream-1"
          name="MacBook Pro"
          host="192.168.1.55"
          port={5901}
          pairingCode="1234"
          focused={false}
          onFocus={vi.fn()}
          onClose={vi.fn()}
        />,
      );
    });

    await act(async () => {
      await Promise.resolve();
    });

    expect(container.textContent).not.toContain("Legacy Pairing Required");
  });

  it("does not show legacy dialog for the old phrase without prefix", async () => {
    mockIpc.mockImplementation((cmd: string) => {
      if (cmd === "connect_orchard_stream") {
        return Promise.reject(new Error("192.168.1.55:5901 may only support legacy pairing; ask user"));
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(
        <StreamTile
          streamId="stream-1"
          name="MacBook Pro"
          host="192.168.1.55"
          port={5901}
          pairingCode="1234"
          focused={false}
          onFocus={vi.fn()}
          onClose={vi.fn()}
        />,
      );
    });

    await act(async () => {
      await Promise.resolve();
    });

    expect(container.textContent).not.toContain("Legacy Pairing Required");
  });
});

describe("StreamView legacy pairing consent", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    vi.clearAllMocks();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
  });

  it("shows legacy pairing dialog when connect fails with legacy error", async () => {
    mockIpc.mockImplementation((cmd: string) => {
      if (cmd === "connect_orchard_stream") {
        return Promise.reject(new Error("legacy_pairing_required: host only speaks OPA1"));
      }
      if (cmd === "load_test_config") {
        return Promise.resolve({});
      }
      if (cmd === "discover_orchard_hosts") {
        return Promise.resolve([]);
      }
      return Promise.resolve();
    });

    act(() => {
      root.render(
        <StreamView
          onClose={vi.fn()}
          target={{ host: "192.168.1.66", port: 5901 }}
        />,
      );
    });

    await act(async () => {
      await Promise.resolve();
    });

    const connectBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Connect",
    );
    expect(connectBtn).toBeDefined();
    if (!connectBtn) throw new Error("Connect button not found");

    await act(async () => {
      connectBtn.click();
      await Promise.resolve();
    });

    expect(container.textContent).toContain("Legacy Pairing Required");
    expect(container.textContent).toContain("Pair anyway (less secure)");
  });

  it("does not call connect again when Cancel is clicked in StreamView", async () => {
    mockIpc.mockImplementation((cmd: string) => {
      if (cmd === "connect_orchard_stream") {
        return Promise.reject(new Error("legacy_pairing_required: host only speaks OPA1"));
      }
      if (cmd === "load_test_config") return Promise.resolve({});
      if (cmd === "discover_orchard_hosts") return Promise.resolve([]);
      return Promise.resolve();
    });

    act(() => {
      root.render(
        <StreamView
          onClose={vi.fn()}
          target={{ host: "192.168.1.66", port: 5901 }}
        />,
      );
    });

    await act(async () => {
      await Promise.resolve();
    });

    const connectBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Connect",
    );
    expect(connectBtn).toBeDefined();
    if (!connectBtn) throw new Error("Connect button not found");

    await act(async () => {
      connectBtn.click();
      await Promise.resolve();
    });

    const connectCallsBefore = mockIpc.mock.calls.filter((c) => c[0] === "connect_orchard_stream").length;
    expect(connectCallsBefore).toBe(1);

    const cancelBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Cancel",
    );
    expect(cancelBtn).toBeDefined();
    if (!cancelBtn) throw new Error("Cancel button not found");

    await act(async () => {
      cancelBtn.click();
      await Promise.resolve();
    });

    expect(container.textContent).not.toContain("Legacy Pairing Required");
    const connectCallsAfter = mockIpc.mock.calls.filter((c) => c[0] === "connect_orchard_stream").length;
    expect(connectCallsAfter).toBe(1);
  });

  it("retries with allowLegacyPairing: true exactly once when 'Pair anyway' is clicked in StreamView", async () => {
    let attempts = 0;
    mockIpc.mockImplementation((cmd: string, args?: unknown) => {
      if (cmd === "connect_orchard_stream") {
        attempts += 1;
        if (attempts === 1) {
          return Promise.reject(new Error("legacy_pairing_required: host only speaks OPA1"));
        }
        const connectArgs = args as Record<string, unknown>;
        expect(connectArgs.allowLegacyPairing).toBe(true);
        return Promise.resolve({
          width: 1920,
          height: 1080,
          fps: 60,
          codec: "h264",
          transport: "udp",
          pointerInPoints: false,
          pointWidth: 1920,
          pointHeight: 1080,
        });
      }
      if (cmd === "load_test_config") return Promise.resolve({});
      if (cmd === "discover_orchard_hosts") return Promise.resolve([]);
      return Promise.resolve();
    });

    act(() => {
      root.render(
        <StreamView
          onClose={vi.fn()}
          target={{ host: "192.168.1.66", port: 5901 }}
        />,
      );
    });

    await act(async () => {
      await Promise.resolve();
    });

    const connectBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Connect",
    );
    expect(connectBtn).toBeDefined();
    if (!connectBtn) throw new Error("Connect button not found");

    await act(async () => {
      connectBtn.click();
      await Promise.resolve();
    });

    const confirmBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Pair anyway (less secure)",
    );
    expect(confirmBtn).toBeDefined();
    if (!confirmBtn) throw new Error("Confirm button not found");

    await act(async () => {
      confirmBtn.click();
      await Promise.resolve();
    });

    expect(attempts).toBe(2);
    expect(container.textContent).not.toContain("Legacy Pairing Required");
  });

  it("does not show dialog on unrelated error in StreamView", async () => {
    mockIpc.mockImplementation((cmd: string) => {
      if (cmd === "connect_orchard_stream") {
        return Promise.reject(new Error("connection timed out"));
      }
      if (cmd === "load_test_config") return Promise.resolve({});
      if (cmd === "discover_orchard_hosts") return Promise.resolve([]);
      return Promise.resolve();
    });

    act(() => {
      root.render(
        <StreamView
          onClose={vi.fn()}
          target={{ host: "192.168.1.66", port: 5901 }}
        />,
      );
    });

    await act(async () => {
      await Promise.resolve();
    });

    const connectBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent.trim() === "Connect",
    );
    expect(connectBtn).toBeDefined();
    if (!connectBtn) throw new Error("Connect button not found");

    await act(async () => {
      connectBtn.click();
      await Promise.resolve();
    });

    expect(container.textContent).not.toContain("Legacy Pairing Required");
  });
});
