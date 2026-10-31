// Development-only entry. Not imported by the production application.
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import type { HostStatus, StartHostRequest } from "./types/ipc";
const empty = new URLSearchParams(location.search).get("state") === "empty";
const fail = new URLSearchParams(location.search).get("state") === "error";
let status: HostStatus = {
  is_hosting: false,
  bound_port: 0,
  display_name: "",
  display_width: 0,
  display_height: 0,
  auth_mode: "None",
  pairing_code: null,
  device_pairing_open: false,
  trusted_devices: 0,
  guests: [],
};
mockWindows("main");
mockIPC(
  (command, args) => {
    if (command === "list_saved_peers")
      return empty
        ? []
        : [
            {
              id: "mock-mac",
              name: "MacBook Pro",
              host: "192.168.1.20",
              port: 5901,
              osKind: "macos",
              protocol: "orchard-stream",
              width: 1920,
              height: 1080,
              rttMs: null,
              savedUsername: null,
              hasSavedPassword: false,
              isFavorite: false,
              lastConnectedAt: null,
            },
          ];
    if (command === "discover_orchard_hosts") {
      if (fail) throw new Error("Discovery test failure");
      return empty
        ? []
        : [
            { name: "Study PC", ip: "192.168.1.12", port: 5901, security: "pin", paired: true },
            {
              name: "Living room PC",
              ip: "192.168.1.35",
              port: 5901,
              security: "pin",
              paired: true,
            },
          ];
    }
    if (command === "connect_orchard_stream")
      return {
        width: 1920,
        height: 1080,
        fps: 60,
        displayId: 1,
        pointWidth: 1920,
        pointHeight: 1080,
        pointerInPoints: false,
        codec: "h264",
        transport: "tcp",
      };
    if (command === "get_host_status") return status;
    if (command === "list_local_displays")
      return [
        {
          id: 1,
          name: "Main display",
          x: 0,
          y: 0,
          width: 2560,
          height: 1440,
          is_primary: true,
          scale_factor: 1,
        },
      ];
    if (command === "get_host_addresses")
      return [{ name: "Wi-Fi", ip: "192.168.1.5", is_vpn_or_tailscale: false }];
    if (command === "start_hosting") {
      const req = (
        args && typeof args === "object" && "req" in args ? args.req : undefined
      ) as StartHostRequest;
      status = {
        ...status,
        is_hosting: true,
        bound_port: 5901,
        display_name: "Main display",
        display_width: 2560,
        display_height: 1440,
        auth_mode: req.auth_mode,
      };
      return status;
    }
    if (command === "stop_hosting") {
      status = { ...status, is_hosting: false };
      return;
    }
    if (command === "stream_test_config") return { autoOpen: false };
    return undefined;
  },
  { shouldMockEvents: true },
);
document.title = "OrchardPane · Development preview · sample devices";
await import("./main");
