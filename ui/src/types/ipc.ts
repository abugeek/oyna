import type { Channel } from "@tauri-apps/api/core";

/**
 * Typed IPC contracts matching Tauri backend Rust payloads and commands.
 */

export type PeerOsKind = "macos" | "windows" | "linux" | "unknown";
export type ConnectionStatus =
  | "disconnected"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "error";

export interface SavedPeerProfile {
  id: string;
  name: string;
  host: string;
  port: number;
  osKind: string;
  protocol: string;
  width: number;
  height: number;
  rttMs: number | null;
  savedUsername: string | null;
  hasSavedPassword: boolean;
  isFavorite: boolean;
  lastConnectedAt: number | null;
}

export interface PeerDevice {
  /** Stream protocol of the device; absent for devices found without a protocol hint. */
  protocol?: "oyna-stream" | "rfb";
  /** Found during the most recent successful discovery scan. */
  discovered?: boolean;
  id: string;
  name: string;
  host: string;
  port: number;
  width: number;
  height: number;
  rttMs: number | null;
  connected: boolean;
  osKind?: PeerOsKind;
  /** OynaStream hosts: true when the host requires a pairing code. */
  paired?: boolean;
  /** TCP fallback discovery cannot determine whether pairing is required. */
  pairingUnknown?: boolean;
  /** Remembered on this computer, so it stays in the list while the host is offline. */
  saved?: boolean;
  /** A pairing code for this host is stored in the OS keychain. */
  hasSavedCode?: boolean;
}

/** Handshake result of `connect_oyna_stream` (camelCase on the wire). */
export interface OynaStreamInfo {
  width: number;
  height: number;
  fps: number;
  displayId: number;
  pointWidth: number;
  pointHeight: number;
  /** Pointer events use desktop points (Windows host) instead of video pixels (macOS host). */
  pointerInPoints: boolean;
  codec: string;
  transport: string;
  /** Whether the TLS session resumed via a TLS 1.3 session ticket (Phase 2 D8). */
  tlsResumed?: boolean;
  /** Whether the stream handshake resumed via a fast resume token (Phase 2 D8 / SC2). */
  tokenResumed?: boolean;
  /** Connection setup time in milliseconds from TCP start to handshake completion (Phase 2 D8). */
  connectDurationMs?: number;
}

export interface OynaHostInfo {
  /** Neutral label, e.g. "Computer · 7F2K"; never the owner's machine name. */
  name: string;
  ip: string;
  port: number;
  /** Always empty from a plan 14 host; learned after the handshake. */
  codecs?: string[];
  /** `unknown` means mDNS no longer says; the handshake decides. */
  security?: string;
  paired?: boolean;
  /** Always empty from a plan 14 host; learned after the handshake. */
  features?: string[];
  /** Today's anonymous resolver id, 16 hex characters (plan 14 A). */
  rid?: string | null;
  /** `ready` or `busy`; absent from an old host. */
  state?: string | null;
  /** Filled once a trusted rid resolves the host; drives the emblem. */
  deviceId?: string | null;
}

export interface DisplayInfo {
  id: number;
  name: string;
  x: number;
  y: number;
  width: number;
  height: number;
  is_primary: boolean;
  scale_factor: number;
}

export type HostAuthMode = "None" | "PairingCode" | "Device" | { Password: string };

export interface StartHostRequest {
  display_id: number;
  auth_mode: HostAuthMode;
  port: number;
  default_view_only: boolean;
  mode?: "desk" | "game";
  fps?: number;
  bitrate_kbps?: number;
}

export interface HostAddressInfo {
  name: string;
  ip: string;
  is_vpn_or_tailscale: boolean;
}

export interface GuestInfo {
  id: string;
  addr: string;
  connected_at_secs: number;
  view_only: boolean;
}

export interface HostStatus {
  is_hosting: boolean;
  bound_port: number;
  display_name: string;
  display_width: number;
  display_height: number;
  auth_mode: HostAuthMode;
  /** The code a viewer enters when `auth_mode` is `PairingCode`. */
  pairing_code: string | null;
  /** New devices may compare codes for the next two minutes. */
  device_pairing_open: boolean;
  /** Devices that paired with this installation. */
  trusted_devices: number;
  guests: GuestInfo[];
}

/** What the app shows while a device pairing is being compared. */
export interface DevicePairingRequest {
  peerName: string;
  digits: string;
  /** Shape index 0–7 for each of the four emblem slots. */
  shapes: [number, number, number, number];
  /** Color index 0–7 for each of the four emblem slots. */
  colors: [number, number, number, number];
}

/** The device a viewer-side pairing just stored. */
export interface PairedDeviceInfo {
  name: string;
  deviceId: string;
}

/** One device in this installation's group. */
export interface TrustedDeviceInfo {
  publicKey: number[];
  name: string;
  platform: string;
  view: boolean;
  control: boolean;
  clipboard: boolean;
  files: boolean;
  introduced: boolean;
}

/** Arguments of the `set_oyna_audio` command. */
export type SetOynaAudioArgs = {
  enabled: boolean;
  /** WebCodecs can decode Opus here; the host is asked for Opus only if it lists it too. */
  opus: boolean;
};

/** Arguments of the `set_oyna_paused` command. */
export type SetOynaPausedArgs = {
  paused: boolean;
  streamId?: string | null;
};

/** Hardware media pipeline and efficiency counters (04-M7 / D11). */
export interface MediaPathStats {
  cpuPixelBytes: number;
  gpuCopies: number;
  blockingWaits: number;
  bitstreamBytes: number;
  allocations: number;
  framesWaitingForPresent: number;
  droppedFrames: number;
  audioUnderruns: number;
  decodeMs: number;
  presentLatencyMs: number;
  presentJitterMs: number;
  presentationGaps: number;
}

/** Per-stream latency and loss figures from `get_oyna_stream_metrics` (camelCase on the wire). */
export interface StreamMetrics {
  rttMs: number;
  encodeMs: number;
  transitMs: number;
  captureAgeMs: number;
  rttP95Ms: number;
  encodeP95Ms: number;
  transitP95Ms: number;
  captureAgeP95Ms: number;
  packetLossPct: number;
  packetLossP95Pct: number;
  mediaPath?: MediaPathStats;
}

/** State of the native (non-WebCodecs) video layer; camelCase on the wire. */
export interface NativeVideoStats {
  available: boolean;
  active: boolean;
  frames: number;
  keyframes: number;
  decoded: number;
  presented: number;
  codec: number;
  failures: number;
  layerStatus: number;
  ready: boolean;
  needsKeyframe: boolean;
  presentLatencyMs: number;
  cpuPixelBytes?: number;
  gpuCopies?: number;
  blockingWaits?: number;
  bitstreamBytes?: number;
  droppedFrames?: number;
  audioUnderruns?: number;
  decodeMs?: number;
  presentJitterMs?: number;
  presentationGaps?: number;
}

/** Developer overrides for the auto-opened stream (`stream_test_config`); camelCase on the wire. */
export interface StreamTestConfig {
  host: string | null;
  transport: string | null;
  codec: string | null;
  fps: number | null;
  bitrateKbps: number | null;
  native: boolean | null;
  pairingKey: string | null;
  autoOpen: boolean;
}

export type MacSystemGesture =
  | "MissionControl"
  | "AppExpose"
  | "ShowDesktop"
  | "SpaceLeft"
  | "SpaceRight"
  | "Spotlight"
  | "ScreenshotArea"
  | "LockScreen"
  | "AppSwitcherNext"
  | "ForceQuit"
  | "CtrlAltDel"
  | "WinTaskView"
  | "WinSearch"
  | "WinShowDesktop"
  | "WinLock";

/**
 * Every Tauri command the UI calls: its arguments (camelCase, without the Rust-side
 * State/AppHandle/Window parameters) and what it resolves to. `args: null` means the
 * command takes none. Call them through `ipc()` in lib/ipc.ts so a wrong name or
 * argument fails to compile. Keep in step with the `#[tauri::command]` signatures in
 * src-tauri/src.
 */
export interface IpcCommands {
  set_terminal_passthrough: { args: { enabled: boolean }; result: void };
  set_viewport_capture_active: { args: { active: boolean }; result: void };
  // Saved peers
  list_saved_peers: { args: null; result: SavedPeerProfile[] };
  upsert_saved_peer: {
    args: { profile: SavedPeerProfile; password: string | null };
    result: SavedPeerProfile;
  };
  remove_saved_peer: { args: { peerId: string }; result: void };
  get_saved_password: { args: { peerId: string }; result: string | null };
  // OynaStream client
  discover_oyna_hosts: { args: { timeoutMs?: number | null }; result: OynaHostInfo[] };
  connect_oyna_stream: {
    args: {
      host: string;
      port: number;
      width?: number | null;
      height?: number | null;
      fps?: number | null;
      bitrateKbps?: number | null;
      codec?: number | null;
      codecMask?: number | null;
      quality?: number | null;
      matchRefresh?: boolean | null;
      transport?: string | null;
      pairingKey?: string | null;
      oneOff?: boolean | null;
      takeover?: boolean | null;
      streamId?: string | null;
      onFrame: Channel<ArrayBuffer>;
    };
    result: OynaStreamInfo;
  };
  pre_connect_oyna_stream: {
    args: {
      host: string;
      port: number;
      pairingKey?: string | null;
      transport?: string | null;
      codec?: number | null;
      codecMask?: number | null;
    };
    result: boolean;
  };
  cancel_pre_connect_oyna_stream: {
    args: {
      host?: string | null;
      port?: number | null;
    };
    result: void;
  };
  disconnect_oyna_stream: { args: { streamId?: string | null }; result: void };
  set_oyna_paused: {
    args: { paused: boolean; streamId?: string | null };
    result: void;
  };
  is_oyna_paused: {
    args: { streamId?: string | null };
    result: boolean;
  };
  request_oyna_keyframe: { args: { streamId?: string | null }; result: void };
  request_oyna_clipboard: { args: { streamId?: string | null }; result: void };
  send_oyna_clipboard: {
    args: { text?: string | null; streamId?: string | null };
    result: number;
  };
  send_oyna_pointer: {
    args: {
      x: number;
      y: number;
      buttons: number;
      action: number;
      scrollX: number;
      scrollY: number;
      streamId?: string | null;
    };
    result: void;
  };
  send_oyna_key: {
    args: { domCode: string; keyChar: string | null; down: boolean; streamId?: string | null };
    result: void;
  };
  send_oyna_keysym: {
    args: { down: boolean; keysym: number; streamId?: string | null };
    result: void;
  };
  send_oyna_gesture: {
    args: { gesture: MacSystemGesture; streamId?: string | null };
    result: void;
  };
  send_oyna_gamepad: {
    args: {
      id: number;
      buttons: number;
      leftTrigger: number;
      rightTrigger: number;
      leftStickX: number;
      leftStickY: number;
      rightStickX: number;
      rightStickY: number;
      streamId?: string | null;
    };
    result: void;
  };
  set_oyna_audio: {
    args: { enabled: boolean; opus: boolean; streamId?: string | null };
    result: void;
  };
  set_oyna_bitrate: { args: { bitrateKbps: number; streamId?: string | null }; result: void };
  get_oyna_stream_metrics: { args: { streamId?: string | null }; result: StreamMetrics };
  // Hosting from this PC
  is_host_supported: { args: null; result: boolean };
  list_local_displays: { args: null; result: DisplayInfo[] };
  get_host_status: { args: null; result: HostStatus };
  open_host_device_pairing: { args: null; result: HostStatus };
  close_host_device_pairing: { args: null; result: HostStatus };
  get_host_addresses: { args: null; result: HostAddressInfo[] };
  start_hosting: { args: { req: StartHostRequest }; result: HostStatus };
  stop_hosting: { args: null; result: void };
  pair_oyna_device: { args: { host: string; port: number }; result: PairedDeviceInfo };
  answer_device_pairing: { args: { choice: string; digits?: string | null }; result: void };
  list_device_trust: { args: null; result: TrustedDeviceInfo[] };
  revoke_device: { args: { publicKey: number[] }; result: void };
  start_oyna_windows_host: {
    args: {
      port?: number | null;
      fps?: number | null;
      bitrateKbps?: number | null;
      maxViewers?: number | null;
      requireConsent?: boolean | null;
      viewOnly?: boolean | null;
    };
    result: void;
  };
  stop_oyna_windows_host: { args: null; result: void };
  oyna_windows_host_running: { args: null; result: boolean };
  // Native video layer
  enable_native_video: {
    args: {
      x: number;
      y: number;
      width: number;
      height: number;
      streamWidth: number;
      streamHeight: number;
      fps: number;
      codec: number;
    };
    result: NativeVideoStats;
  };
  disable_native_video: { args: null; result: void };
  set_native_video_frame: {
    args: { x: number; y: number; width: number; height: number };
    result: void;
  };
  set_native_relative: { args: { enabled: boolean }; result: void };
  native_video_stats: { args: null; result: NativeVideoStats };
  native_video_supports_codec: { args: { codec: number }; result: boolean };
  // Misc
  write_local_clipboard: { args: { text: string }; result: void };
  save_debug_frame: {
    args: { width: number; height: number; rgba: number[] | Uint8Array };
    result: string;
  };
  stream_test_config: { args: null; result: StreamTestConfig };
  ui_trace: { args: { event: string; detail?: string | null }; result: void };
}

/** `hook-key-event`: a key or gesture caught by the Windows keyboard hook. */
export interface HookKeyPayload {
  type: "gesture" | "key";
  gesture?: MacSystemGesture;
  dom_code?: string;
  down?: boolean;
}

/** `native-pointer`: pointer input captured by the native video layer. */
export interface NativePointerPayload {
  x: number;
  y: number;
  buttons: number;
  action: number;
  wheel: number;
  id: number;
}

/** `native-key`: key input captured by the native video layer. */
export interface NativeKeyPayload {
  down: boolean;
  keysym: number;
}

/**
 * Every event the Rust side emits to the UI and its payload. Listen through
 * `onIpcEvent()` in lib/ipc.ts. `null` means the event carries no payload.
 */
export interface IpcEvents {
  "host-started": { port: number; display: string };
  "host-stopped": null;
  "hook-key-event": HookKeyPayload;
  "oyna-stream-closed": string;
  "oyna-open-stream": null;
  "native-pointer": NativePointerPayload;
  "native-key": NativeKeyPayload;
  "native-relative-released": null;
  "device-pairing-request": DevicePairingRequest;
}

/** One stage of the capture-to-present path. Names are stable across platforms. */
export interface StageMetrics {
  stage:
    | "capture_us"
    | "encode_us"
    | "send_us"
    | "recv_us"
    | "reassemble_us"
    | "decode_us"
    | "present_us";
  p50Us: number;
  p95Us: number;
  p99Us: number;
  samples: number;
  /** True when the stage was measured in another clock domain. */
  estimated: boolean;
  source: "host" | "viewer";
}

export type StreamingQualityMode =
  | "UltraText"
  | "BalancedAdaptive"
  | "HighFramerate"
  | "LanBroadcast";

export type VideoCodec = "H264" | "Hevc" | "Av1" | "ZstdLossless";

export interface StreamingMetrics {
  current_mode: StreamingQualityMode;
  active_codec: VideoCodec;
  /** Presentation rate: UI re-presents of the cached texture. Not stream rate. */
  fps: number;
  /** True decoded frames per second received from the peer. */
  stream_fps: number;
  /** Smoothed time between decoded frames, in milliseconds (0 when idle). */
  frame_time_ms: number;
  bandwidth_kbps: number;
  /** True socket bytes/sec (wire bandwidth); bandwidth_kbps is decoded pixel throughput. */
  network_kbps: number;
  rtt_ms: number;
  decode_time_ms: number;
  packet_loss_pct: number;
  /** Wire encoding the server is actually using (empty until the first frame). */
  active_encoding: string;
  /** Transport actually in use, e.g. "Apple Screen Sharing (RFB 3.889)". */
  transport: string;
  total_video_frames: number;
  total_lossless_tiles: number;
  multicast_enabled: boolean;
}
