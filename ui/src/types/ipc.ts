import type { Channel } from "@tauri-apps/api/core";

/**
 * Typed IPC contracts matching Tauri backend Rust payloads and commands.
 */

export interface DiscoveredPeer {
  instance_name: string;
  hostname: string;
  ip: string;
  port: number;
  rtt_ms: number | null;
  is_apple_screen_sharing: boolean;
  alternate_ips?: string[];
}

export interface ServerInit {
  width: number;
  height: number;
  desktop_name: string;
  is_apple_server: boolean;
}

export interface DirtyRect {
  x: number;
  y: number;
  width: number;
  height: number;
  rgba_base64: string;
}

export interface FrameBatchPayload {
  mac_id: string;
  rects: DirtyRect[];
}

export interface CursorShape {
  hotspot_x: number;
  hotspot_y: number;
  width: number;
  height: number;
  rgba_base64: string;
}

export interface CursorUpdatePayload {
  mac_id: string;
  cursor: CursorShape;
}

export interface ClipboardPayload {
  mac_id: string;
  text: string;
}

export interface PeerResizedPayload {
  mac_id: string;
  width: number;
  height: number;
}

export interface PeerDisconnectedPayload {
  mac_id: string;
  reason: string;
}

export type PeerOsKind = "macos" | "windows" | "linux" | "unknown";
export type PeerProtocol = "rfb" | "orchard-stream";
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
  osKind: PeerOsKind;
  protocol: PeerProtocol;
  width: number;
  height: number;
  rttMs: number | null;
  savedUsername: string | null;
  hasSavedPassword: boolean;
  isFavorite: boolean;
  lastConnectedAt: number | null;
}

export interface PeerDevice {
  id: string;
  name: string;
  host: string;
  port: number;
  width: number;
  height: number;
  rttMs: number | null;
  connected: boolean;
  isAppleServer?: boolean;
  osKind?: PeerOsKind;
  hasSavedPassword?: boolean;
  savedUsername?: string | null;
  /** Wire protocol the host speaks. Absent means RFB. */
  protocol?: PeerProtocol;
  /** OrchardStream hosts: true when the host requires a pairing code. */
  paired?: boolean;
}

/** Handshake result of `connect_orchard_stream` (camelCase on the wire). */
export interface OrchardStreamInfo {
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
}

export interface OrchardHostInfo {
  name: string;
  ip: string;
  port: number;
  codecs?: string[];
  security?: string;
  paired?: boolean;
  features?: string[];
}

export interface PeerConnectionStateEvent {
  mac_id: string;
  connected: boolean;
  error?: string;
}

export interface ConnectPeerArgs {
  macId: string;
  host: string;
  port: number;
  username: string | null;
  password: string;
}

export interface SendWindowsKeyArgs {
  macId: string;
  domCode: string;
  keyChar: string | null;
  down: boolean;
}

export interface SendPointerEventArgs {
  macId: string;
  buttonMask: number;
  x: number;
  y: number;
}

export interface SendWheelEventArgs {
  macId: string;
  x: number;
  y: number;
  deltaX: number;
  deltaY: number;
}

export interface TriggerGestureArgs {
  macId: string;
  gesture: string;
}

export interface SendClipboardArgs {
  macId: string;
  text: string;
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

export type HostAuthMode = "None" | { Pin: string } | { Password: string };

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
  guests: GuestInfo[];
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

/** Arguments of the `set_orchard_audio` command. */
export type SetOrchardAudioArgs = {
  enabled: boolean;
  /** WebCodecs can decode Opus here; the host is asked for Opus only if it lists it too. */
  opus: boolean;
};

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

/** Per-stream latency and loss figures from `get_orchard_stream_metrics` (camelCase on the wire). */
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
  /** Per-stage percentiles over the last aggregation window. */
  stages: StageMetrics[];
  /** Length of that window, in milliseconds. */
  windowMs: number;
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

export type ControlMessage =
  | { Hello: { client_name: string; quality_mode: StreamingQualityMode } }
  | {
      Welcome: {
        server_name: string;
        width: number;
        height: number;
        fps: number;
        chosen_codec: number;
      };
    }
  | { PointerInput: { button_mask: number; x: number; y: number } }
  | { KeyInput: { down: boolean; keysym: number } }
  | {
      QoSFeedback: { rtt_ms: number; decode_time_ms: number; packet_loss_pct: number; fps: number };
    }
  | { Ping: { timestamp_us: number } }
  | { Pong: { timestamp_us: number } }
  | {
      FileChunk: {
        transfer_id: number;
        file_name: string;
        offset: number;
        total_bytes: number;
        data: number[];
        is_last: boolean;
      };
    };

/**
 * Every Tauri command the UI calls: its arguments (camelCase, without the Rust-side
 * State/AppHandle/Window parameters) and what it resolves to. `args: null` means the
 * command takes none. Call them through `ipc()` in lib/ipc.ts so a wrong name or
 * argument fails to compile. Keep in step with the `#[tauri::command]` signatures in
 * src-tauri/src.
 */
export interface IpcCommands {
  // RFB peers
  connect_mac: {
    args: { macId: string; host: string; port: number; username?: string | null; password: string };
    result: ServerInit;
  };
  disconnect_mac: { args: { macId: string }; result: void };
  discover_macs: { args: null; result: DiscoveredPeer[] };
  stream_frames: {
    args: { macId: string; channelId: string; onFrame: Channel<ArrayBuffer> };
    result: void;
  };
  detach_frame_stream: { args: { macId: string; channelId: string }; result: void };
  send_pointer_event: {
    args: { macId: string; buttonMask: number; x: number; y: number };
    result: void;
  };
  send_wheel_event: {
    args: { macId: string; x: number; y: number; deltaX: number; deltaY: number };
    result: void;
  };
  send_windows_key: {
    args: { macId: string; domCode: string; keyChar: string | null; down: boolean };
    result: void;
  };
  release_all_keys: { args: { macId: string }; result: void };
  trigger_mac_gesture: { args: { macId: string; gesture: MacSystemGesture }; result: void };
  send_clipboard_to_mac: { args: { macId: string; text: string }; result: void };
  switch_remote_display: { args: { macId: string; displayId: number }; result: void };
  transfer_file_to_peer: {
    args: { macId: string; fileName: string; data: number[] };
    result: string;
  };
  /**
   * Raw-body upload: the bytes travel as the IPC request body
   * (`Uint8Array`/`ArrayBuffer`) and the metadata rides in the percent-encoded
   * `x-orchard-mac-id` / `x-orchard-file-name` headers, so there are no JSON
   * arguments. Call it with `invoke(name, bytes, { headers })` from
   * `lib/ipc.ts`, not through the JSON-argument helper.
   */
  transfer_file_to_peer_bytes: { args: null; result: string };
  set_streaming_quality_mode: {
    args: { macId: string | null; mode: StreamingQualityMode };
    result: void;
  };
  get_streaming_metrics: { args: { macId: string | null }; result: StreamingMetrics };
  report_qos_feedback: { args: { macId?: string | null; feedback: ControlMessage }; result: void };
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
  // OrchardStream client
  discover_orchard_hosts: { args: { timeoutMs?: number | null }; result: OrchardHostInfo[] };
  connect_orchard_stream: {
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
      allowLegacyPairing?: boolean | null;
      streamId?: string | null;
      onFrame: Channel<ArrayBuffer>;
    };
    result: OrchardStreamInfo;
  };
  disconnect_orchard_stream: { args: { streamId?: string | null }; result: void };
  request_orchard_keyframe: { args: { streamId?: string | null }; result: void };
  request_orchard_clipboard: { args: { streamId?: string | null }; result: void };
  send_orchard_clipboard: {
    args: { text?: string | null; streamId?: string | null };
    result: number;
  };
  send_orchard_pointer: {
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
  send_orchard_key: {
    args: { domCode: string; keyChar: string | null; down: boolean; streamId?: string | null };
    result: void;
  };
  send_orchard_keysym: {
    args: { down: boolean; keysym: number; streamId?: string | null };
    result: void;
  };
  send_orchard_gamepad: {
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
  set_orchard_audio: {
    args: { enabled: boolean; opus: boolean; streamId?: string | null };
    result: void;
  };
  set_orchard_bitrate: { args: { bitrateKbps: number; streamId?: string | null }; result: void };
  get_orchard_stream_metrics: { args: { streamId?: string | null }; result: StreamMetrics };
  // Hosting from this PC
  is_host_supported: { args: null; result: boolean };
  list_local_displays: { args: null; result: DisplayInfo[] };
  get_host_status: { args: null; result: HostStatus };
  get_host_addresses: { args: null; result: HostAddressInfo[] };
  start_hosting: { args: { req: StartHostRequest }; result: HostStatus };
  stop_hosting: { args: null; result: void };
  rotate_host_pin: { args: null; result: void };
  kick_guest: { args: { guestId: string }; result: void };
  set_guest_permission: { args: { guestId: string; viewOnly: boolean }; result: void };
  switch_host_display: { args: { displayId: number }; result: void };
  send_host_clipboard: { args: { text: string }; result: void };
  start_orchard_windows_host: {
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
  stop_orchard_windows_host: { args: null; result: void };
  orchard_windows_host_running: { args: null; result: boolean };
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
  save_debug_frame: { args: { width: number; height: number; rgba: number[] }; result: string };
  stream_test_config: { args: null; result: StreamTestConfig };
  stream_default_host: { args: null; result: string | null };
  ui_trace: { args: { event: string; detail?: string | null }; result: void };
}

/** `host-clipboard-update`: a guest of this PC's RFB host copied text. */
export interface HostClipboardPayload {
  guest_id: string;
  text: string;
}

/** `hook-key-event`: a key or gesture caught by the Windows keyboard hook. */
export interface HookKeyPayload {
  type: "gesture" | "key";
  gesture?: MacSystemGesture;
  dom_code?: string;
  down?: boolean;
}

/** `peer-audio-frame`: PCM S16LE samples, base64-encoded (raw byte arrays cost ~5x the IPC bytes). */
export interface AudioPayload {
  mac_id: string;
  sample_rate: number;
  channels: number;
  pcm_i16_le_base64: string;
}

/** `peer-displays-updated`: the remote machine's display list changed. */
export interface DisplayUpdatePayload {
  mac_id: string;
  active_display_id?: number;
  displays: Array<{ id: number; name: string; width: number; height: number; is_primary: boolean }>;
}

/** `peer-cursor-moved`: the remote cursor position (camelCase on the wire). */
export interface CursorMovedPayload {
  peerId: string;
  x: number;
  y: number;
}

/** `file-transfer-progress` */
export interface TransferProgressPayload {
  mac_id: string;
  file_name: string;
  pct: number;
  completed: boolean;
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
  "peer-resized": PeerResizedPayload;
  "peer-disconnected": PeerDisconnectedPayload;
  "peer-displays-updated": DisplayUpdatePayload;
  "peer-cursor-moved": CursorMovedPayload;
  "peer-audio-frame": AudioPayload;
  "mac-clipboard-update": ClipboardPayload;
  "mac-cursor-update": CursorUpdatePayload;
  "mac-frame-update": FrameBatchPayload;
  "file-transfer-progress": TransferProgressPayload;
  "host-guest-connected": { guest_id: string; addr: string };
  "host-guest-disconnected": { guest_id: string };
  "host-display-switched": { guest_id: string; display_id: number };
  "host-clipboard-update": HostClipboardPayload;
  "host-started": { port: number; display: string };
  "host-stopped": null;
  "host-pin-updated": {
    pin: string | null;
    attempts_remaining: number;
    expires_at_ms: number | null;
    active: boolean;
  };
  "hook-key-event": HookKeyPayload;
  "orchard-stream-closed": string;
  "orchard-open-stream": null;
  "native-pointer": NativePointerPayload;
  "native-key": NativeKeyPayload;
  "native-relative-released": null;
}
