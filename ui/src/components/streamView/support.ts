export type PendingFrame = {
  frame: VideoFrame;
  ptsUs: number;
  arrivalAt: number;
};

export type PendingEncodedChunk = {
  timestamp: number;
  keyframe: boolean;
  data: Uint8Array;
  arrivalAt: number;
};

export type Status = "idle" | "connecting" | "live" | "error";

export type CodecMode = "auto" | "av1" | "hevc" | "h264";
export type TransportMode = "tcp" | "udp";
export type LatencyMode = "smooth" | "low";

export type HostCapabilities = {
  version?: number;
  audio?: boolean;
  clipboard?: boolean;
  frameRateControl?: boolean;
  displays?: Array<{ id: number; name: string; width: number; height: number }>;
};

export type PendingAudio = {
  ptsUs: number;
  buffer: AudioBuffer;
  arrivalAt: number;
};

export type SavedSettings = {
  host?: string;
  port?: number;
  bitrateKbps?: number;
  width?: number;
  height?: number;
  fps?: number;
  codecMode?: CodecMode;
  transportMode?: TransportMode;
  latencyMode?: LatencyMode;
  quality?: number;
  autoConnect?: boolean;
  matchRefresh?: boolean;
  relativeMouse?: boolean;
  nativeVideo?: boolean;
};

export const IS_MACOS = /Macintosh|Mac OS X/.test(navigator.userAgent);
export const IS_WINDOWS = /Windows/.test(navigator.userAgent);
export const NATIVE_SUPPORTED = IS_MACOS || IS_WINDOWS;

export const VIDEO_MESSAGE_KIND = 1;
export const AUDIO_MESSAGE_KIND = 2;
export const CLIPBOARD_MESSAGE_KIND = 3;
export const NOTICE_MESSAGE_KIND = 4;
export const CAPABILITIES_MESSAGE_KIND = 5;
export const OPUS_FRAME_MESSAGE_KIND = 6;
export const AUDIO_QUEUE_LIMIT = 48;
export const AUDIO_LOOKAHEAD_MS = 120;
export const AUDIO_LATE_MS = 80;
export const SETTINGS_KEY = "orchardstream.settings.v1";

// Decoded frames are held in a short PTS-based jitter buffer instead of being
// drawn the instant WebCodecs emits them. TCP and the hardware decoder both
// deliver in bursts; drawing the newest frame immediately makes a burst
// overwrite the previous frame and produces visible 1-frame hitches.
//
// The host stamps every access unit with its capture PTS. Mapping the first
// frame's PTS to "now + buffer" and presenting subsequent frames at their PTS
// keeps the cadence locked to the source even when the Mac captures at 119.8
// or 120.3 fps, instead of assuming exactly 120.0 and slowly accumulating
// latency.
export const PLAYOUT_PROFILES = {
  smooth: { bufferMs: 25, maxPending: 16, targetPending: 4, presentLeadMs: 1.5 },
  low: { bufferMs: 8, maxPending: 8, targetPending: 2, presentLeadMs: 1.0 },
} as const;

export const RESOLUTIONS = [
  { label: "1080p", width: 1920, height: 1080 },
  { label: "1440p", width: 2560, height: 1440 },
  { label: "4K", width: 3840, height: 2160 },
] as const;

// 90/120/144 are real end-to-end rates: the host also switches the Mac's
// display refresh when "Match Mac refresh" is enabled. Merely duplicating
// 60 Hz frames would add latency without improving motion.
export const FPS_OPTIONS = [30, 60, 90, 120, 144] as const;

export const BITRATE_OPTIONS = [8_000, 12_000, 20_000, 30_000, 40_000, 60_000, 80_000] as const;

// Constant-quality targets understood by the host (0-100). Higher values
// spend more bits on detail; the bitrate selector remains the hard ceiling.
export const QUALITY_PRESETS = [
  { label: "Efficient", value: 60 },
  { label: "Balanced", value: 72 },
  { label: "Sharp", value: 84 },
] as const;

export function loadSettings(): SavedSettings {
  try {
    const raw = localStorage.getItem(SETTINGS_KEY);
    return raw ? (JSON.parse(raw) as SavedSettings) : {};
  } catch (err: unknown) {
    console.debug("Failed to read saved settings, using defaults:", err);
    return {};
  }
}

export const SAVED = loadSettings();

export function savedResolutionIndex(): number {
  const index = RESOLUTIONS.findIndex(
    (preset) => preset.width === SAVED.width && preset.height === SAVED.height,
  );
  // Default to 1440p when the Mac's desktop is 1440p; the host clamps down if
  // the display is smaller, and the decoder gets the real size from the ack.
  return index >= 0 ? index : 1;
}

export function savedFps(): number {
  return FPS_OPTIONS.find((option) => option === SAVED.fps) ?? 60;
}

export const MODIFIER_CODES = new Set([
  "ControlLeft",
  "ControlRight",
  "ShiftLeft",
  "ShiftRight",
  "AltLeft",
  "AltRight",
  "MetaLeft",
  "MetaRight",
]);

export function modifierDomCode(flag: "ctrlKey" | "shiftKey" | "altKey" | "metaKey"): string {
  switch (flag) {
    case "ctrlKey":
      return "ControlLeft";
    case "shiftKey":
      return "ShiftLeft";
    case "altKey":
      return "AltLeft";
    default:
      return "MetaLeft";
  }
}

export function clampU16(value: number): number {
  return Math.max(0, Math.min(65_535, Math.round(value)));
}

export function clampI16(value: number): number {
  return Math.max(-32_768, Math.min(32_767, Math.round(value)));
}

export function isLoopbackHost(value: string): boolean {
  const host = value
    .trim()
    .toLowerCase()
    .replace(/^\[|\]$/g, "");
  return host === "localhost" || host === "127.0.0.1" || host === "::1" || host === "0.0.0.0";
}

export function avcCodec(width: number, height: number, fps: number): string {
  // H.264 levels are limited by macroblocks per second, not just frame size.
  // Counting the rate matters at 90-144 fps: 1440p60 needs High 5.1, while
  // 1440p120 needs High 5.2 and 4K120 needs High 6.0.
  const macroblocksPerSecond = Math.ceil(width / 16) * Math.ceil(height / 16) * fps;
  if (macroblocksPerSecond > 4_177_920) {
    return "avc1.64003d"; // High 6.1
  }
  if (macroblocksPerSecond > 2_073_600) {
    return "avc1.64003c"; // High 6.0
  }
  if (macroblocksPerSecond > 983_040) {
    return "avc1.640034"; // High 5.2
  }
  if (macroblocksPerSecond > 589_824) {
    return "avc1.640033"; // High 5.1
  }
  if (macroblocksPerSecond > 522_240) {
    return "avc1.640032"; // High 5.0
  }
  if (macroblocksPerSecond > 245_760) {
    return "avc1.64002a"; // High 4.2
  }
  return "avc1.640028"; // High 4.0
}

// AV1 codec string (profile 0, Main tier, 8-bit). The level index is the
// smallest one whose picture size and display rate hold the stream, using the
// AV1 spec's level table: 4.0, 4.1, 5.0, 5.1, 5.2, then 6.0.
export const AV1_LEVELS: ReadonlyArray<readonly [number, number, number]> = [
  [8, 2_228_224, 66_846_720],
  [9, 2_228_224, 133_693_440],
  [12, 8_912_896, 267_386_880],
  [13, 8_912_896, 534_773_760],
  [14, 8_912_896, 1_069_547_520],
];

export function av1Codec(width: number, height: number, fps: number): string {
  const picture = width * height;
  const rate = picture * fps;
  const level =
    AV1_LEVELS.find(([, maxPicture, maxRate]) => picture <= maxPicture && rate <= maxRate)?.[0] ??
    16;
  return `av01.0.${String(level).padStart(2, "0")}M.08`;
}

/** Wire codec ids and capability-mask bits shared with the hosts. */
export const CODEC_WIRE = { h264: 1, hevc: 2, av1: 3 } as const;
export const CODEC_MASK = { h264: 1, hevc: 2, av1: 4 } as const;

export function codecLabel(codec: string | undefined): string {
  if (codec === "av1") return "AV1";
  return codec === "hevc" ? "HEVC" : "H.264";
}

/** Whether WebCodecs reports a hardware decoder for this configuration. */
export async function canHardwareDecode(
  codec: string,
  width: number,
  height: number,
): Promise<boolean> {
  if (typeof VideoDecoder === "undefined" || typeof VideoDecoder.isConfigSupported !== "function") {
    return false;
  }
  try {
    const probe = await VideoDecoder.isConfigSupported({
      codec,
      codedWidth: width,
      codedHeight: height,
      hardwareAcceleration: "prefer-hardware",
    });
    return Boolean(probe.supported);
  } catch (error) {
    console.warn(`isConfigSupported(${codec}) failed`, error);
    return false;
  }
}

export function hevcCodec(width: number, height: number, fps: number): string {
  // HEVC levels are limited by luma samples per second, not just frame size:
  // 1080p60 needs level 5.0, 1440p60 level 5.1, 1440p120 level 5.2, and
  // 4K120 level 6.1.
  const lumaRate = width * height * fps;
  let level = 123; // 4.1
  if (lumaRate > 535_680_000) {
    level = 183; // 6.1
  } else if (lumaRate > 267_840_000) {
    level = 156; // 5.2
  } else if (lumaRate > 133_920_000) {
    level = 153; // 5.1
  } else if (lumaRate > 66_960_000) {
    level = 150; // 5.0
  }
  // hev1 (rather than hvc1) tells WebCodecs that VPS/SPS/PPS arrive in-band
  // with each keyframe, which is exactly what the host sends.
  return `hev1.1.6.L${level}.B0`;
}
