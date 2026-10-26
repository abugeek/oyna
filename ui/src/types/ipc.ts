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
export type ConnectionStatus = "disconnected" | "connecting" | "connected" | "reconnecting" | "error";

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

export type HostAuthMode =
  | "None"
  | { Pin: string }
  | { Password: string };

export interface StartHostRequest {
  display_id: number;
  auth_mode: HostAuthMode;
  port: number;
  default_view_only: boolean;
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
