import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { Channel } from "@tauri-apps/api/core";
import {
  buildHevcDescription,
  hasHevcParameterSets,
  hevcCodecFromSps,
  splitAnnexB,
  toLengthPrefixed,
} from "../lib/hevc";
import {
  AUDIO_ENCODING_OPUS,
  OPUS_LOOKAHEAD_US,
  audioEncoding,
  parseTcpOpus,
  parseUdpOpus,
  probeOpusDecoder,
  type OpusFrame,
} from "../lib/opusAudio";
import type { SetOynaAudioArgs } from "../types/ipc";
import { ipc, onIpcEvent, warnOnReject } from "../lib/ipc";

type StreamInfo = {
  width: number;
  height: number;
  fps: number;
  displayId: number;
  pointWidth: number;
  pointHeight: number;
  pointerInPoints?: boolean;
  codec: string;
  transport?: string;
};

type PendingFrame = {
  frame: VideoFrame;
  ptsUs: number;
  arrivalAt: number;
};

type PendingEncodedChunk = {
  timestamp: number;
  keyframe: boolean;
  data: Uint8Array;
  arrivalAt: number;
};

type Status = "idle" | "connecting" | "live" | "error";

type CodecMode = "auto" | "av1" | "hevc" | "h264";
type TransportMode = "tcp" | "udp";
type LatencyMode = "smooth" | "low";

type StreamMetrics = {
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
};

type OynaHost = {
  name: string;
  ip: string;
  port: number;
  codecs?: string[];
  security?: string;
  paired?: boolean;
  features?: string[];
};

type HostCapabilities = {
  version?: number;
  audio?: boolean;
  clipboard?: boolean;
  frameRateControl?: boolean;
  displays?: Array<{ id: number; name: string; width: number; height: number }>;
};

type PendingAudio = {
  ptsUs: number;
  buffer: AudioBuffer;
  arrivalAt: number;
};

type SavedSettings = {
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

type NativeVideoStats = {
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
};

const IS_MACOS = /Macintosh|Mac OS X/.test(navigator.userAgent);
const IS_WINDOWS = /Windows/.test(navigator.userAgent);
const NATIVE_SUPPORTED = IS_MACOS || IS_WINDOWS;

const VIDEO_MESSAGE_KIND = 1;
const AUDIO_MESSAGE_KIND = 2;
const CLIPBOARD_MESSAGE_KIND = 3;
const NOTICE_MESSAGE_KIND = 4;
const CAPABILITIES_MESSAGE_KIND = 5;
const OPUS_FRAME_MESSAGE_KIND = 6;
const AUDIO_QUEUE_LIMIT = 48;
const AUDIO_LOOKAHEAD_MS = 120;
const AUDIO_LATE_MS = 80;
const SETTINGS_KEY = "oynastream.settings.v1";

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
const PLAYOUT_PROFILES = {
  smooth: { bufferMs: 25, maxPending: 16, targetPending: 4, presentLeadMs: 1.5 },
  low: { bufferMs: 8, maxPending: 8, targetPending: 2, presentLeadMs: 1.0 },
} as const;

const RESOLUTIONS = [
  { label: "1080p", width: 1920, height: 1080 },
  { label: "1440p", width: 2560, height: 1440 },
  { label: "4K", width: 3840, height: 2160 },
] as const;

// 90/120/144 are real end-to-end rates: the host also switches the Mac's
// display refresh when "Match Mac refresh" is enabled. Merely duplicating
// 60 Hz frames would add latency without improving motion.
const FPS_OPTIONS = [30, 60, 90, 120, 144] as const;

const BITRATE_OPTIONS = [8_000, 12_000, 20_000, 30_000, 40_000, 60_000, 80_000] as const;

// Constant-quality targets understood by the host (0-100). Higher values
// spend more bits on detail; the bitrate selector remains the hard ceiling.
const QUALITY_PRESETS = [
  { label: "Efficient", value: 60 },
  { label: "Balanced", value: 72 },
  { label: "Sharp", value: 84 },
] as const;

function loadSettings(): SavedSettings {
  try {
    const raw = localStorage.getItem(SETTINGS_KEY);
    return raw ? (JSON.parse(raw) as SavedSettings) : {};
  } catch {
    return {};
  }
}

const SAVED = loadSettings();

function savedResolutionIndex(): number {
  const index = RESOLUTIONS.findIndex(
    (preset) => preset.width === SAVED.width && preset.height === SAVED.height,
  );
  // Default to 1440p when the Mac's desktop is 1440p; the host clamps down if
  // the display is smaller, and the decoder gets the real size from the ack.
  return index >= 0 ? index : 1;
}

function savedFps(): number {
  return FPS_OPTIONS.find((option) => option === SAVED.fps) ?? 60;
}

const MODIFIER_CODES = new Set([
  "ControlLeft",
  "ControlRight",
  "ShiftLeft",
  "ShiftRight",
  "AltLeft",
  "AltRight",
  "MetaLeft",
  "MetaRight",
]);

function modifierDomCode(flag: "ctrlKey" | "shiftKey" | "altKey" | "metaKey"): string {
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

function clampU16(value: number): number {
  return Math.max(0, Math.min(65_535, Math.round(value)));
}

function clampI16(value: number): number {
  return Math.max(-32_768, Math.min(32_767, Math.round(value)));
}

function isLoopbackHost(value: string): boolean {
  const host = value
    .trim()
    .toLowerCase()
    .replace(/^\[|\]$/g, "");
  return host === "localhost" || host === "127.0.0.1" || host === "::1" || host === "0.0.0.0";
}

function avcCodec(width: number, height: number, fps: number): string {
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
const AV1_LEVELS: ReadonlyArray<readonly [number, number, number]> = [
  [8, 2_228_224, 66_846_720],
  [9, 2_228_224, 133_693_440],
  [12, 8_912_896, 267_386_880],
  [13, 8_912_896, 534_773_760],
  [14, 8_912_896, 1_069_547_520],
];

function av1Codec(width: number, height: number, fps: number): string {
  const picture = width * height;
  const rate = picture * fps;
  const level =
    AV1_LEVELS.find(([, maxPicture, maxRate]) => picture <= maxPicture && rate <= maxRate)?.[0] ??
    16;
  return `av01.0.${String(level).padStart(2, "0")}M.08`;
}

/** Wire codec ids and capability-mask bits shared with the hosts. */
const CODEC_WIRE = { h264: 1, hevc: 2, av1: 3 } as const;
const CODEC_MASK = { h264: 1, hevc: 2, av1: 4 } as const;

function codecLabel(codec: string | undefined): string {
  if (codec === "av1") return "AV1";
  return codec === "hevc" ? "HEVC" : "H.264";
}

/** Whether WebCodecs reports a hardware decoder for this configuration. */
async function canHardwareDecode(codec: string, width: number, height: number): Promise<boolean> {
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

function hevcCodec(width: number, height: number, fps: number): string {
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

export function StreamView({
  onClose,
  target,
}: {
  onClose: () => void;
  /** Host picked from the main device list; connects straight away. */
  target?: { host: string; port: number } | null;
}) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const decoderRef = useRef<VideoDecoder | null>(null);
  const pendingFramesRef = useRef<PendingFrame[]>([]);
  const pendingEncodedRef = useRef<PendingEncodedChunk[]>([]);
  const decoderKindRef = useRef<"av1" | "hevc" | "h264" | null>(null);
  const decoderReadyRef = useRef(false);
  const configureHevcRef = useRef<() => boolean>(() => false);
  const playoutBasePtsRef = useRef(0);
  const playoutBaseAtRef = useRef(0);
  const frameIntervalMsRef = useRef(1000 / 120);
  const arrivalByPtsRef = useRef(new Map<number, number>());
  const lastChunkAtRef = useRef(0);
  const buttonsRef = useRef(0);
  const sizeRef = useRef({ width: 1920, height: 1080 });
  const pressedKeysRef = useRef(new Map<string, string | null>());
  const hostModifiersRef = useRef(new Set<string>());
  const syntheticModifiersRef = useRef(new Set<string>());
  const releaseInputRef = useRef<() => void>(() => {});

  const [host, setHost] = useState(target?.host ?? SAVED.host ?? "");
  const [port, setPort] = useState(String(target?.port ?? SAVED.port ?? 5901));
  const [bitrateKbps, setBitrateKbps] = useState(SAVED.bitrateKbps ?? 20_000);
  const [quality, setQuality] = useState(SAVED.quality ?? 72);
  const [autoConnect, setAutoConnect] = useState(target ? true : (SAVED.autoConnect ?? true));
  const [matchRefresh, setMatchRefresh] = useState(SAVED.matchRefresh ?? true);
  const [relativeMouse, setRelativeMouse] = useState(SAVED.relativeMouse ?? false);
  const [nativeWanted, setNativeWanted] = useState(SAVED.nativeVideo ?? NATIVE_SUPPORTED);
  const [nativeActive, setNativeActive] = useState(false);
  const nativeActiveRef = useRef(false);
  const nativeFailedRef = useRef(false);
  const lastNativeFramesRef = useRef(0);
  const nativeStallRef = useRef(0);
  const nativeKeyframeAtRef = useRef(0);
  const lastNativeEventIdRef = useRef(0);
  const [nativeStalled, setNativeStalled] = useState(false);
  const [nativeStats, setNativeStats] = useState<NativeVideoStats | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const [testConfigLoaded, setTestConfigLoaded] = useState(false);
  const [relativeLocked, setRelativeLocked] = useState(false);
  const [statsVisible, setStatsVisible] = useState(true);
  const [p95OverlayVisible, setP95OverlayVisible] = useState(true);
  const hostRef = useRef(host);
  const [resolutionIndex, setResolutionIndex] = useState(savedResolutionIndex);
  const [fps, setFps] = useState(savedFps);
  const [codecMode, setCodecMode] = useState<CodecMode>(SAVED.codecMode ?? "h264");
  const [transportMode, setTransportMode] = useState<TransportMode>(SAVED.transportMode ?? "tcp");
  const [latencyMode, setLatencyMode] = useState<LatencyMode>(SAVED.latencyMode ?? "smooth");
  const playoutProfileRef = useRef(PLAYOUT_PROFILES[latencyMode]);
  const [hosts, setHosts] = useState<OynaHost[]>([]);
  const [scanning, setScanning] = useState(false);
  const autoConnectTriedRef = useRef(false);
  const [status, setStatus] = useState<Status>("idle");
  const [message, setMessage] = useState("");
  const [fallbackPending, setFallbackPending] = useState(false);
  const [fallbackNotice, setFallbackNotice] = useState("");
  const [info, setInfo] = useState<StreamInfo | null>(null);
  const [frameRate, setFrameRate] = useState(0);
  const [presentRate, setPresentRate] = useState(0);
  const [displayRate, setDisplayRate] = useState(0);
  const [frameJitter, setFrameJitter] = useState(0);
  const [arrivalJitter, setArrivalJitter] = useState(0);
  const [clientLag, setClientLag] = useState(0);
  const [clientLag50, setClientLag50] = useState(0);
  const [streamMetrics, setStreamMetrics] = useState<StreamMetrics | null>(null);
  const [queueDepth, setQueueDepth] = useState(0);
  const [skippedFrames, setSkippedFrames] = useState(0);
  const [outputDrops, setOutputDrops] = useState(0);
  const [drawDrops, setDrawDrops] = useState(0);
  const [drawError, setDrawError] = useState("");
  const drawErrorRef = useRef("");
  const frameCountRef = useRef(0);
  const presentedCountRef = useRef(0);
  const rafCountRef = useRef(0);
  const skippedFramesRef = useRef(0);
  const outputDropsRef = useRef(0);
  const drawDropsRef = useRef(0);
  const queueDepthRef = useRef(0);
  const lastPresentedAtRef = useRef(0);
  const presentationIntervalsRef = useRef<number[]>([]);
  const arrivalIntervalsRef = useRef<number[]>([]);
  const clientLagRef = useRef<number[]>([]);

  const audioContextRef = useRef<AudioContext | null>(null);
  const audioGainRef = useRef<GainNode | null>(null);
  const audioQueueRef = useRef<PendingAudio[]>([]);
  const audioSourcesRef = useRef<AudioBufferSourceNode[]>([]);
  const audioEnabledRef = useRef(true);
  const audioPlayedRef = useRef(0);
  const audioDroppedRef = useRef(0);
  // Opus is requested from the host only when WebCodecs can decode it here.
  const opusSupportedRef = useRef(false);
  const opusDecoderRef = useRef<AudioDecoder | null>(null);
  const opusDecoderKeyRef = useRef("");
  const opusOutputsRef = useRef(0);
  // Input PTS per decode call, in order. Chromium stamps AudioDecoder output
  // by counting samples from the first input, so a host PTS jump (capture gap,
  // mute) would leave every later frame late; one Opus packet yields one
  // output, so outputs take their PTS from this queue instead.
  const opusPtsRef = useRef<number[]>([]);
  // Drop causes, for the periodic audio trace.
  const audioLateRef = useRef(0);
  const audioOverflowRef = useRef(0);
  const noticeTimerRef = useRef(0);
  const [pairingCode, setPairingCode] = useState("");
  const [audioEnabled, setAudioEnabled] = useState(true);
  const [audioAvailable, setAudioAvailable] = useState(true);
  const [audioPlayed, setAudioPlayed] = useState(0);
  const [audioDropped, setAudioDropped] = useState(0);
  const [clipboardAvailable, setClipboardAvailable] = useState(true);
  const [clipboardText, setClipboardText] = useState("");
  const [clipboardStatus, setClipboardStatus] = useState("");
  const [hostNotice, setHostNotice] = useState("");
  const [hostCapabilities, setHostCapabilities] = useState<HostCapabilities | null>(null);
  const [paused, setPaused] = useState(false);

  useEffect(() => {
    hostRef.current = host;
  }, [host]);

  useEffect(() => {
    void ipc("ui_trace", {
      event: "stream-view-mounted",
      detail: `savedHost=${SAVED.host ?? ""} autoConnect=${SAVED.autoConnect ?? true} native=${SAVED.nativeVideo ?? IS_MACOS}`,
    }).catch(warnOnReject("ui_trace"));
    // Test-only overrides: host, transport, codec, fps, and bitrate can be
    // seeded from /tmp files or OYNA_STREAM_* variables without GUI clicks.
    void ipc("stream_test_config")
      .then((config) => {
        if (config.host) setHost(config.host);
        if (config.transport === "tcp" || config.transport === "udp") {
          setTransportMode(config.transport);
        }
        if (config.codec === "av1" || config.codec === "hevc" || config.codec === "h264") {
          setCodecMode(config.codec);
        }
        if (typeof config.native === "boolean") {
          setNativeWanted(config.native);
        }
        if (config.fps) setFps(config.fps);
        if (config.bitrateKbps) setBitrateKbps(config.bitrateKbps);
        if (config.pairingKey) setPairingCode(config.pairingKey);
      })
      .catch(warnOnReject("StreamView.tsx:476"))
      .finally(() => setTestConfigLoaded(true));
  }, []);

  const supported = typeof VideoDecoder !== "undefined";
  const resolution = RESOLUTIONS[resolutionIndex] ?? RESOLUTIONS[1];
  const relativeMouseAvailable = !isLoopbackHost(host);
  const nativeRelativeActive =
    IS_WINDOWS && nativeActive && relativeMouse && relativeMouseAvailable;

  const clearPendingFrames = useCallback(() => {
    for (const pending of pendingFramesRef.current) {
      pending.frame.close();
    }
    pendingFramesRef.current = [];
    pendingEncodedRef.current = [];
    decoderKindRef.current = null;
    decoderReadyRef.current = false;
    configureHevcRef.current = () => false;
    playoutBasePtsRef.current = 0;
    playoutBaseAtRef.current = 0;
    frameIntervalMsRef.current = 1000 / 120;
    arrivalByPtsRef.current.clear();
    lastChunkAtRef.current = 0;
    queueDepthRef.current = 0;
    arrivalIntervalsRef.current = [];
    clientLagRef.current = [];
  }, []);

  const ensureAudioContext = useCallback((): AudioContext | null => {
    if (!audioContextRef.current) {
      try {
        const context = new AudioContext({ latencyHint: "interactive" });
        const gain = context.createGain();
        gain.gain.value = 1;
        gain.connect(context.destination);
        audioContextRef.current = context;
        audioGainRef.current = gain;
      } catch {
        return null;
      }
    }
    const context = audioContextRef.current;
    if (context.state === "suspended") {
      void context.resume().catch(warnOnReject("StreamView.tsx:520"));
    }
    return context;
  }, []);

  useEffect(() => {
    let active = true;
    void probeOpusDecoder().then((supported) => {
      if (active) {
        opusSupportedRef.current = supported;
        void ipc("ui_trace", {
          event: "opus-decoder-probe",
          detail: `supported=${supported}`,
        }).catch((error: unknown) => console.warn("ui_trace failed", error));
      }
    });
    return () => {
      active = false;
    };
  }, []);

  const audioArgs = useCallback(
    (enabled: boolean): SetOynaAudioArgs => ({ enabled, opus: opusSupportedRef.current }),
    [],
  );

  const closeOpusDecoder = useCallback(() => {
    const decoder = opusDecoderRef.current;
    opusDecoderRef.current = null;
    opusDecoderKeyRef.current = "";
    opusPtsRef.current = [];
    if (decoder && decoder.state !== "closed") {
      decoder.close();
    }
  }, []);

  // Decoded Opus joins the PCM queue, so scheduling and A/V sync are shared.
  const queueDecodedAudio = useCallback((data: AudioData) => {
    try {
      const context = audioContextRef.current;
      if (!context || !audioEnabledRef.current || data.numberOfFrames === 0) {
        return;
      }
      const buffer = context.createBuffer(
        data.numberOfChannels,
        data.numberOfFrames,
        data.sampleRate,
      );
      for (let channel = 0; channel < data.numberOfChannels; channel += 1) {
        data.copyTo(buffer.getChannelData(channel), { planeIndex: channel, format: "f32-planar" });
      }
      opusOutputsRef.current += 1;
      if (opusOutputsRef.current === 1 || opusOutputsRef.current % 3_000 === 0) {
        void ipc("ui_trace", {
          event: "opus-decoded",
          detail: `outputs=${opusOutputsRef.current} frames=${data.numberOfFrames} rate=${data.sampleRate} channels=${data.numberOfChannels} format=${data.format ?? "none"} dropped=${audioDroppedRef.current} played=${audioPlayedRef.current}`,
        }).catch((error: unknown) => console.warn("ui_trace failed", error));
      }
      const queue = audioQueueRef.current;
      const inputPts = opusPtsRef.current.shift() ?? data.timestamp;
      queue.push({
        ptsUs: Math.max(0, inputPts - OPUS_LOOKAHEAD_US),
        buffer,
        arrivalAt: performance.now(),
      });
      while (queue.length > AUDIO_QUEUE_LIMIT) {
        queue.shift();
        audioDroppedRef.current += 1;
        audioOverflowRef.current += 1;
      }
    } catch (error) {
      audioDroppedRef.current += 1;
      console.warn("Opus output conversion failed", error);
    } finally {
      data.close();
    }
  }, []);

  const decodeOpusFrame = useCallback(
    (frame: OpusFrame) => {
      if (!audioEnabledRef.current) {
        return;
      }
      audioDroppedRef.current += frame.lostBefore;
      if (!ensureAudioContext()) {
        return;
      }
      const key = `${frame.sampleRate}/${frame.channels}`;
      let decoder = opusDecoderRef.current;
      if (!decoder || decoder.state === "closed" || opusDecoderKeyRef.current !== key) {
        closeOpusDecoder();
        decoder = new AudioDecoder({
          output: queueDecodedAudio,
          error: (error: DOMException) => {
            // The next frame recreates the decoder; this one is a gap.
            console.warn("Opus decoder error", error);
            audioDroppedRef.current += 1;
            opusDecoderRef.current = null;
            opusPtsRef.current = [];
          },
        });
        decoder.configure({
          codec: "opus",
          sampleRate: frame.sampleRate,
          numberOfChannels: frame.channels,
        });
        opusDecoderRef.current = decoder;
        opusDecoderKeyRef.current = key;
      }
      try {
        opusPtsRef.current.push(frame.ptsUs);
        if (opusPtsRef.current.length > AUDIO_QUEUE_LIMIT) {
          opusPtsRef.current.shift();
        }
        decoder.decode(
          new EncodedAudioChunk({
            type: "key",
            timestamp: frame.ptsUs,
            duration: frame.durationUs,
            data: frame.data,
          }),
        );
      } catch (error) {
        opusPtsRef.current.pop();
        audioDroppedRef.current += 1;
        console.warn("Opus decode rejected", error);
        closeOpusDecoder();
      }
    },
    [closeOpusDecoder, ensureAudioContext, queueDecodedAudio],
  );

  // Stop queued/scheduled audio without touching React state. Used by both the
  // explicit disconnect path and component teardown.
  const stopAudioSources = useCallback(() => {
    for (const source of audioSourcesRef.current) {
      try {
        source.stop();
      } catch {
        // Already stopped by the audio clock.
      }
      try {
        source.disconnect();
      } catch {
        // The destination may already be gone.
      }
    }
    audioSourcesRef.current = [];
    audioQueueRef.current = [];
    closeOpusDecoder();
  }, [closeOpusDecoder]);

  const stopAudioPlayback = useCallback(() => {
    stopAudioSources();
    audioPlayedRef.current = 0;
    audioDroppedRef.current = 0;
    audioLateRef.current = 0;
    audioOverflowRef.current = 0;
    opusOutputsRef.current = 0;
    setAudioPlayed(0);
    setAudioDropped(0);
  }, [stopAudioSources]);

  const enqueueAudioMessage = useCallback(
    (bytes: Uint8Array) => {
      if (!audioEnabledRef.current || bytes.length < 20) {
        return;
      }
      if (audioEncoding(bytes) === AUDIO_ENCODING_OPUS) {
        const frames = parseTcpOpus(bytes);
        if (!frames) {
          audioDroppedRef.current += 1;
          return;
        }
        for (const frame of frames) {
          decodeOpusFrame(frame);
        }
        return;
      }
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const ptsUs = Number(view.getBigUint64(4, false));
      const sampleRate = view.getUint32(12, false);
      const channels = bytes[16] ?? 0;
      const format = bytes[17] ?? 0;
      if (
        format !== 1 ||
        (channels !== 1 && channels !== 2) ||
        sampleRate < 8_000 ||
        sampleRate > 192_000
      ) {
        return;
      }
      const frameBytes = channels * 2;
      const frames = Math.floor((bytes.length - 20) / frameBytes);
      if (frames === 0) {
        return;
      }
      const context = ensureAudioContext();
      if (!context) {
        return;
      }
      let buffer: AudioBuffer;
      try {
        buffer = context.createBuffer(channels, frames, sampleRate);
      } catch {
        return;
      }
      const pcm = new DataView(bytes.buffer, bytes.byteOffset + 20, frames * frameBytes);
      for (let channel = 0; channel < channels; channel += 1) {
        const output = buffer.getChannelData(channel);
        let source = channel * 2;
        for (let frame = 0; frame < frames; frame += 1) {
          output[frame] = pcm.getInt16(source, true) / 32_768;
          source += frameBytes;
        }
      }
      const queue = audioQueueRef.current;
      queue.push({ ptsUs, buffer, arrivalAt: performance.now() });
      while (queue.length > AUDIO_QUEUE_LIMIT) {
        queue.shift();
        audioDroppedRef.current += 1;
        audioOverflowRef.current += 1;
      }
    },
    [decodeOpusFrame, ensureAudioContext],
  );

  // Audio uses the same host-PTS playout anchor as video. The first packet
  // waits briefly for the video timeline; if audio starts first, it anchors the
  // shared clock itself. Scheduling against AudioContext.currentTime (instead
  // of writing PCM immediately) keeps speech aligned with the presented frame.
  const scheduleAudio = useCallback(() => {
    const context = audioContextRef.current;
    const gain = audioGainRef.current;
    const queue = audioQueueRef.current;
    if (!context || !gain || context.state === "closed" || queue.length === 0) {
      return;
    }
    const now = performance.now();
    let basePts = playoutBasePtsRef.current;
    let baseAt = playoutBaseAtRef.current;
    if (baseAt === 0) {
      const first = queue[0];
      if (!first) return;
      // Give the first video frame a chance to anchor the same timeline.
      if (now - first.arrivalAt < 60) return;
      basePts = first.ptsUs;
      baseAt = now + 45;
      playoutBasePtsRef.current = basePts;
      playoutBaseAtRef.current = baseAt;
    }
    const outputLeadMs = (context.baseLatency + context.outputLatency + 0.004) * 1_000;
    while (queue.length > 0) {
      const packet = queue[0];
      if (!packet) break;
      const deadline = baseAt + (packet.ptsUs - basePts) / 1_000;
      if (deadline - now > AUDIO_LOOKAHEAD_MS) {
        break;
      }
      queue.shift();
      const remaining = deadline - now - outputLeadMs;
      if (remaining < -AUDIO_LATE_MS) {
        audioDroppedRef.current += 1;
        audioLateRef.current += 1;
        continue;
      }
      const source = context.createBufferSource();
      source.buffer = packet.buffer;
      source.connect(gain);
      source.onended = () => {
        const index = audioSourcesRef.current.indexOf(source);
        if (index >= 0) {
          audioSourcesRef.current.splice(index, 1);
        }
        try {
          source.disconnect();
        } catch {
          // Already disconnected during teardown.
        }
      };
      try {
        source.start(context.currentTime + Math.max(0, remaining) / 1_000);
      } catch {
        audioDroppedRef.current += 1;
        continue;
      }
      audioSourcesRef.current.push(source);
      if (audioSourcesRef.current.length > 64) {
        const oldest = audioSourcesRef.current.shift();
        try {
          oldest?.stop();
        } catch {
          // The oldest source may have already ended.
        }
      }
      audioPlayedRef.current += 1;
    }
  }, []);

  useEffect(() => {
    audioEnabledRef.current = audioEnabled;
  }, [audioEnabled]);

  useEffect(() => {
    const timer = window.setInterval(scheduleAudio, 10);
    return () => window.clearInterval(timer);
  }, [scheduleAudio]);

  useEffect(() => {
    let ticks = 0;
    let traced = -1;
    const timer = window.setInterval(() => {
      setAudioPlayed(audioPlayedRef.current);
      setAudioDropped(audioDroppedRef.current);
      ticks += 1;
      const total = audioPlayedRef.current + audioDroppedRef.current;
      if (ticks % 20 === 0 && total !== traced) {
        traced = total;
        const head = audioQueueRef.current[0];
        const baseAt = playoutBaseAtRef.current;
        const leadMs =
          head && baseAt !== 0
            ? baseAt + (head.ptsUs - playoutBasePtsRef.current) / 1_000 - performance.now()
            : 0;
        void ipc("ui_trace", {
          event: "audio-stats",
          detail: `played=${audioPlayedRef.current} dropped=${audioDroppedRef.current} late=${audioLateRef.current} overflow=${audioOverflowRef.current} queued=${audioQueueRef.current.length} headLeadMs=${leadMs.toFixed(0)}`,
        }).catch((error: unknown) => console.warn("ui_trace failed", error));
      }
    }, 500);
    return () => window.clearInterval(timer);
  }, []);

  const setAudio = useCallback(
    async (enabled: boolean) => {
      setAudioEnabled(enabled);
      audioEnabledRef.current = enabled;
      if (!enabled) {
        stopAudioPlayback();
      } else {
        ensureAudioContext();
      }
      if (status === "live") {
        await ipc("set_oyna_audio", audioArgs(enabled)).catch((error: unknown) =>
          console.warn("set_oyna_audio failed", error),
        );
      }
    },
    [audioArgs, ensureAudioContext, status, stopAudioPlayback],
  );

  const togglePause = useCallback(async () => {
    const next = !paused;
    try {
      await ipc("set_oyna_paused", { paused: next });
      setPaused(next);
    } catch (error) {
      console.warn("set_oyna_paused failed", error);
    }
  }, [paused]);

  const fetchHostClipboard = useCallback(async () => {
    if (status !== "live") return;
    setClipboardStatus("Requesting the host clipboard…");
    try {
      await ipc("request_oyna_clipboard");
    } catch (error) {
      setClipboardStatus(`Clipboard request failed: ${String(error)}`);
    }
  }, [status]);

  const copyHostClipboard = useCallback(async () => {
    if (!clipboardText) return;
    try {
      await ipc("write_local_clipboard", { text: clipboardText });
      setClipboardStatus("Host clipboard copied to this PC.");
    } catch (error) {
      setClipboardStatus(`Could not write the local clipboard: ${String(error)}`);
    }
  }, [clipboardText]);

  const sendLocalClipboard = useCallback(async () => {
    if (status !== "live") return;
    setClipboardStatus("Sending this PC's clipboard…");
    try {
      const bytes = await ipc("send_oyna_clipboard", { text: null });
      setClipboardStatus(`Sent ${bytes.toLocaleString()} bytes to the host.`);
    } catch (error) {
      setClipboardStatus(`Clipboard send failed: ${String(error)}`);
    }
  }, [status]);

  useEffect(() => {
    playoutProfileRef.current = PLAYOUT_PROFILES[latencyMode];
    // Re-anchor on the next draw so a live switch does not keep the old delay.
    playoutBaseAtRef.current = 0;
  }, [latencyMode]);

  // Remember the last successful setup so reopening the overlay (or
  // restarting the app) is a single click.
  useEffect(() => {
    try {
      localStorage.setItem(
        SETTINGS_KEY,
        JSON.stringify({
          host: host.trim(),
          port: Number(port) || 5901,
          bitrateKbps,
          width: resolution.width,
          height: resolution.height,
          fps,
          codecMode,
          transportMode,
          latencyMode,
          quality,
          autoConnect,
          matchRefresh,
          relativeMouse,
          nativeVideo: nativeWanted,
        }),
      );
    } catch {
      // Storage can be unavailable in hardened webviews; settings are a nicety.
    }
  }, [
    host,
    port,
    bitrateKbps,
    resolution.width,
    resolution.height,
    fps,
    codecMode,
    transportMode,
    latencyMode,
    quality,
    autoConnect,
    matchRefresh,
    relativeMouse,
    nativeWanted,
  ]);

  const saveDebugFrame = useCallback(async () => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const width = Math.min(256, canvas.width);
    const height = Math.min(256, canvas.height);
    if (width === 0 || height === 0) {
      setMessage("No decoded frame is available yet.");
      return;
    }
    const context = canvas.getContext("2d");
    if (!context) {
      setMessage("Canvas 2D context is unavailable.");
      return;
    }
    try {
      const sourceX = Math.max(0, Math.floor((canvas.width - width) / 2));
      const sourceY = Math.max(0, Math.floor((canvas.height - height) / 2));
      const pixels = context.getImageData(sourceX, sourceY, width, height).data;
      const path = await ipc("save_debug_frame", {
        width,
        height,
        rgba: Array.from(pixels),
      });
      setMessage(`Saved debug frame: ${path}`);
    } catch (error) {
      setMessage(`Debug frame failed: ${String(error)}`);
    }
  }, []);

  const startWindowsHost = useCallback(async () => {
    try {
      await ipc("start_oyna_windows_host", {
        port: 5901,
        fps: 120,
        bitrateKbps: 80_000,
      });
      hostRef.current = "127.0.0.1";
      setHost("127.0.0.1");
      setPort("5901");
      setTransportMode("udp");
      setMessage("Windows NVENC host starting on 127.0.0.1:5901 — click Connect.");
    } catch (error) {
      setStatus("error");
      setMessage(String(error));
    }
  }, []);

  const scan = useCallback(async () => {
    setScanning(true);
    try {
      const found = await ipc("discover_oyna_hosts", { timeoutMs: 1800 });
      setHosts(found);
      // One Mac on the LAN? Use it immediately. Several? Let the user choose.
      const [only] = found;
      if (found.length === 1 && only && !hostRef.current.trim()) {
        setHost(only.ip);
        setPort(String(only.port));
      }
    } catch {
      // Discovery is only a shortcut; typing the address still works.
    } finally {
      setScanning(false);
    }
  }, []);

  useEffect(() => {
    // Defer so discovery does not start a state update during the effect body.
    const timer = window.setTimeout(() => {
      void scan();
    }, 100);
    return () => window.clearTimeout(timer);
  }, [scan]);

  // Present decoded frames at their host capture timestamps. The first frame
  // anchors the PTS timeline to `now + profile.bufferMs`; after that, frames
  // become eligible one source-frame interval apart. This preserves the real
  // 119.8/120.3 fps cadence instead of drifting against an assumed 120.0, and
  // it lets the buffer stay small enough to matter for input latency.
  useEffect(() => {
    let raf = 0;
    const draw = () => {
      try {
        rafCountRef.current += 1;
        if (nativeActiveRef.current) {
          raf = requestAnimationFrame(draw);
          return;
        }
        const canvas = canvasRef.current;
        const queue = pendingFramesRef.current;
        const now = performance.now();

        if (canvas && queue.length > 0) {
          const anchorLatest = () => {
            const latest = queue[queue.length - 1];
            if (!latest) return;
            while (queue.length > 1) {
              queue.shift()?.frame.close();
            }
            playoutBasePtsRef.current = latest.ptsUs;
            playoutBaseAtRef.current = now + playoutProfileRef.current.bufferMs;
          };

          // The host resets PTS when a session starts. Re-anchor if this is a
          // new timeline, or if we have fallen so far behind that replaying
          // the old frames would only add latency.
          const head = queue[0];
          const timelineReset =
            playoutBaseAtRef.current === 0 ||
            (head !== undefined && head.ptsUs + 500_000 < playoutBasePtsRef.current);

          if (timelineReset) {
            anchorLatest();
          }

          if (playoutBaseAtRef.current !== 0) {
            // Snap source timestamps to the negotiated frame grid. The Mac can
            // report 119.8-120.3 fps, and raw PTS deadlines then alternate
            // between two and three 240 Hz vblanks. Quantizing to the stream's
            // nominal interval keeps 120 fps exactly 2:1 on a 240 Hz display
            // while still letting PTS anchor the timeline and expose drift.
            const frameInterval = Math.max(1, frameIntervalMsRef.current);
            const deadlineOf = (pending: PendingFrame) => {
              const steps = Math.round(
                (pending.ptsUs - playoutBasePtsRef.current) / (frameInterval * 1000),
              );
              return playoutBaseAtRef.current + steps * frameInterval;
            };

            // A malformed or very late burst must not grow the buffer forever.
            while (queue.length > playoutProfileRef.current.maxPending) {
              queue.shift()?.frame.close();
              skippedFramesRef.current += 1;
              outputDropsRef.current += 1;
            }

            // If the head is more than 200 ms late, the timeline is no longer
            // useful (long Wi-Fi stall or a dropped GOP). Re-anchor to the
            // newest frame and resume at the target delay.
            const lateHead = queue[0];
            if (lateHead && now - deadlineOf(lateHead) > 200) {
              anchorLatest();
            } else {
              const head = queue[0];
              if (head) {
                // Present at the PTS deadline when the queue is at its target
                // depth. If the network/decoder delivered a group of frames,
                // drain the excess one frame per display refresh instead of
                // holding it (latency) or throwing it away (visible skips).
                const due = now + playoutProfileRef.current.presentLeadMs >= deadlineOf(head);
                const backlog = queue.length > playoutProfileRef.current.targetPending;
                if (due || backlog) {
                  queue.shift();
                  if (lastPresentedAtRef.current > 0) {
                    const intervals = presentationIntervalsRef.current;
                    intervals.push(now - lastPresentedAtRef.current);
                    if (intervals.length > 300) intervals.shift();
                  }
                  lastPresentedAtRef.current = now;
                  presentedCountRef.current += 1;

                  const lag = now - head.arrivalAt;
                  clientLagRef.current.push(lag);
                  if (clientLagRef.current.length > 300) clientLagRef.current.shift();

                  if (
                    canvas.width !== head.frame.displayWidth ||
                    canvas.height !== head.frame.displayHeight
                  ) {
                    canvas.width = head.frame.displayWidth;
                    canvas.height = head.frame.displayHeight;
                  }
                  const ctx = canvas.getContext("2d");
                  if (ctx) {
                    ctx.drawImage(head.frame, 0, 0);
                  }
                  head.frame.close();
                }
              }
            }
          }
        }
      } catch (error) {
        // Keep the render loop alive and surface the first failure in the
        // status line; a thrown callback would otherwise stop rAF forever and
        // make the stream look frozen while frames keep arriving.
        if (!drawErrorRef.current) {
          drawErrorRef.current = error instanceof Error ? error.message : String(error);
        }
      }
      queueDepthRef.current = pendingFramesRef.current.length;
      raf = requestAnimationFrame(draw);
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, []);

  useEffect(() => {
    const interval = window.setInterval(() => {
      setFrameRate(frameCountRef.current);
      setPresentRate(presentedCountRef.current);
      setDisplayRate(rafCountRef.current);
      setSkippedFrames(skippedFramesRef.current);
      setQueueDepth(queueDepthRef.current);
      setOutputDrops(outputDropsRef.current);
      setDrawDrops(drawDropsRef.current);
      setDrawError(drawErrorRef.current);
      frameCountRef.current = 0;
      presentedCountRef.current = 0;
      rafCountRef.current = 0;
      skippedFramesRef.current = 0;
      outputDropsRef.current = 0;
      drawDropsRef.current = 0;

      const jitterOf = (intervals: number[]) => {
        if (intervals.length <= 8) return 0;
        const sorted = [...intervals].sort((a, b) => a - b);
        const median = sorted[Math.floor(sorted.length / 2)] ?? 0;
        const deviations = intervals.map((value) => Math.abs(value - median)).sort((a, b) => a - b);
        return deviations[Math.floor(deviations.length * 0.95)] ?? 0;
      };
      const percentileOf = (values: number[], fraction: number) => {
        if (values.length === 0) return 0;
        const sorted = [...values].sort((a, b) => a - b);
        return sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * fraction))] ?? 0;
      };
      setFrameJitter(jitterOf(presentationIntervalsRef.current));
      setArrivalJitter(jitterOf(arrivalIntervalsRef.current));
      setClientLag(percentileOf(clientLagRef.current, 0.95));
      setClientLag50(percentileOf(clientLagRef.current, 0.5));
    }, 1000);
    return () => window.clearInterval(interval);
  }, []);

  const disconnect = useCallback(async () => {
    releaseInputRef.current();
    await ipc("disable_native_video").catch(warnOnReject("disable_native_video"));
    nativeActiveRef.current = false;
    setNativeActive(false);
    setNativeStats(null);
    await ipc("disconnect_oyna_stream").catch(warnOnReject("disconnect_oyna_stream"));
    decoderRef.current?.close();
    decoderRef.current = null;
    clearPendingFrames();
    stopAudioPlayback();
    buttonsRef.current = 0;
    lastPresentedAtRef.current = 0;
    presentationIntervalsRef.current = [];
    setHostCapabilities(null);
    setClipboardStatus("");
    setHostNotice("");
    setFallbackNotice("");
    setPaused(false);
    setStatus("idle");
  }, [clearPendingFrames, stopAudioPlayback]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    onIpcEvent("oyna-stream-closed", (event) => {
      // Tiles in the main grid use other stream ids; this overlay owns "default".
      if (event.payload !== "default") {
        return;
      }
      nativeActiveRef.current = false;
      setNativeActive(false);
      setNativeStats(null);
      void ipc("disable_native_video").catch(warnOnReject("disable_native_video"));
      decoderRef.current?.close();
      decoderRef.current = null;
      clearPendingFrames();
      stopAudioPlayback();
      setHostCapabilities(null);
      setPaused(false);
      setStatus("idle");
      setMessage("the host closed the stream");
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(warnOnReject("disable_native_video"));
    return () => {
      unlisten?.();
    };
  }, [clearPendingFrames, stopAudioPlayback]);

  useEffect(() => {
    if (status !== "live") {
      // eslint-disable-next-line react-hooks/set-state-in-effect -- clearing metrics is the external-system teardown for this poller
      setStreamMetrics(null);
      return;
    }
    let cancelled = false;
    const poll = async () => {
      try {
        const metrics = await ipc("get_oyna_stream_metrics");
        if (!cancelled) setStreamMetrics(metrics);
        if (nativeActiveRef.current) {
          const native = await ipc("native_video_stats");
          if (!cancelled) {
            setNativeStats(native);
            const advanced = native.frames > lastNativeFramesRef.current;
            lastNativeFramesRef.current = native.frames;
            if (advanced) {
              nativeStallRef.current = 0;
            } else {
              nativeStallRef.current += 1;
            }
            if (
              native.layerStatus === 2 ||
              (nativeStallRef.current >= 5 && native.failures > 0) ||
              nativeStallRef.current >= 10
            ) {
              setNativeStalled(true);
            }
            if (native.needsKeyframe && performance.now() - nativeKeyframeAtRef.current > 250) {
              nativeKeyframeAtRef.current = performance.now();
              void ipc("request_oyna_keyframe").catch(warnOnReject("request_oyna_keyframe"));
            }
          }
        }
      } catch {
        // The command is best-effort; the video path must keep running.
      }
    };
    void poll();
    const timer = window.setInterval(poll, 1_000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [status]);

  useEffect(() => {
    return () => {
      releaseInputRef.current();
      void ipc("disable_native_video").catch(warnOnReject("disable_native_video"));
      void ipc("disconnect_oyna_stream").catch(warnOnReject("disconnect_oyna_stream"));
      decoderRef.current?.close();
      decoderRef.current = null;
      clearPendingFrames();
      stopAudioSources();
      void audioContextRef.current?.close().catch(warnOnReject("disconnect_oyna_stream"));
      audioContextRef.current = null;
      audioGainRef.current = null;
    };
  }, [clearPendingFrames, stopAudioSources]);

  const connect = useCallback(
    async (transportOverride?: TransportMode, takeover?: boolean) => {
      void ipc("ui_trace", {
        event: "connect",
        detail: `host=${host} port=${port} codecMode=${codecMode} native=${nativeWanted} takeover=${Boolean(takeover)}`,
      }).catch(warnOnReject("ui_trace"));
      if (!supported && !(NATIVE_SUPPORTED && nativeWanted)) {
        setStatus("error");
        setMessage("This WebView2 build does not expose WebCodecs.");
        return;
      }
      if (status === "connecting" || status === "live") {
        return;
      }
      if (!host.trim()) {
        setStatus("error");
        setMessage("Enter the host address or press Scan.");
        return;
      }
      const paired = pairingCode.trim().length > 0;
      const activeTransport: TransportMode = transportOverride ?? transportMode;
      if (transportOverride === undefined) {
        setFallbackNotice("");
      }

      // Clear any stale Rust/TCP session left by a decoder failure before
      // opening a new one. Without this the single-client host is still serving
      // the old connection and the new connect appears to hang.
      await ipc("disable_native_video").catch(warnOnReject("disable_native_video"));
      nativeActiveRef.current = false;
      setNativeActive(false);
      setNativeStats(null);
      await ipc("disconnect_oyna_stream").catch(warnOnReject("disconnect_oyna_stream"));
      setStatus("connecting");
      setMessage("");
      setInfo(null);
      clearPendingFrames();
      frameCountRef.current = 0;
      presentedCountRef.current = 0;
      rafCountRef.current = 0;
      skippedFramesRef.current = 0;
      outputDropsRef.current = 0;
      drawDropsRef.current = 0;
      lastPresentedAtRef.current = 0;
      presentationIntervalsRef.current = [];
      arrivalIntervalsRef.current = [];
      clientLagRef.current = [];
      setFrameRate(0);
      setPresentRate(0);
      setDisplayRate(0);
      setFrameJitter(0);
      setArrivalJitter(0);
      setClientLag(0);
      setClientLag50(0);
      setQueueDepth(0);
      setSkippedFrames(0);
      setOutputDrops(0);
      setDrawDrops(0);
      setDrawError("");
      drawErrorRef.current = "";
      setPaused(false);

      // Probe before opening the socket: HEVC is the better codec, but it needs
      // the Windows HEVC extension and hardware decode. Falling back here keeps
      // the host from producing a stream this machine cannot display.
      const nativeRequested = NATIVE_SUPPORTED && nativeWanted && !nativeFailedRef.current;
      // The hello lists every codec this machine can hardware-decode; the host
      // picks the best one it can also hardware-encode. Auto prefers HEVC then
      // H.264; AV1 stays a manual choice until its rate control is tuned. The
      // Windows presenter decodes AV1 through Media Foundation; on macOS
      // VideoToolbox AV1 needs M3/A17 Pro or newer, so the native layer is
      // probed before AV1 is offered.
      let canDecodeHevc = nativeRequested;
      let canDecodeAv1: boolean;
      if (nativeRequested) {
        canDecodeAv1 =
          codecMode === "av1" &&
          (IS_WINDOWS ||
            (await ipc("native_video_supports_codec", { codec: 3 }).catch(() => false)));
      } else {
        canDecodeHevc =
          codecMode !== "h264" &&
          (await canHardwareDecode(
            hevcCodec(resolution.width, resolution.height, fps),
            resolution.width,
            resolution.height,
          ));
        canDecodeAv1 =
          codecMode === "av1" &&
          (await canHardwareDecode(
            av1Codec(resolution.width, resolution.height, fps),
            resolution.width,
            resolution.height,
          ));
      }
      if (codecMode === "av1" && !canDecodeAv1) {
        setStatus("error");
        setMessage(
          nativeRequested
            ? "The native presenter on this Mac cannot decode AV1 (VideoToolbox needs an M3/A17 Pro or newer). Turn it off or choose another codec."
            : "This WebView2 build has no hardware AV1 decoder. Install the AV1 Video Extension or choose another codec.",
        );
        return;
      }
      if (codecMode === "hevc" && !canDecodeHevc) {
        setStatus("error");
        setMessage(
          "This WebView2 build cannot decode HEVC. Install the HEVC Video Extensions or choose H.264.",
        );
        return;
      }
      let decodableMask: number = CODEC_MASK.h264;
      if (canDecodeHevc) decodableMask |= CODEC_MASK.hevc;
      if (canDecodeAv1) decodableMask |= CODEC_MASK.av1;
      if (codecMode !== "auto") {
        decodableMask = CODEC_MASK[codecMode];
      }
      const requestedCodec =
        (decodableMask & CODEC_MASK.av1) !== 0
          ? CODEC_WIRE.av1
          : (decodableMask & CODEC_MASK.hevc) !== 0
            ? CODEC_WIRE.hevc
            : CODEC_WIRE.h264;

      decoderKindRef.current =
        requestedCodec === CODEC_WIRE.av1
          ? "av1"
          : requestedCodec === CODEC_WIRE.hevc
            ? "hevc"
            : "h264";
      decoderReadyRef.current = false;

      let firstFrameLogged = false;
      const decoder: VideoDecoder | null =
        typeof VideoDecoder === "undefined"
          ? null
          : new VideoDecoder({
              output: (frame) => {
                if (!firstFrameLogged) {
                  firstFrameLogged = true;
                  void ipc("ui_trace", { event: "webcodecs-first-frame" }).catch(
                    warnOnReject("ui_trace"),
                  );
                }
                frameCountRef.current += 1;
                const now = performance.now();
                const ptsUs = Number(frame.timestamp);
                const arrivalAt = arrivalByPtsRef.current.get(ptsUs) ?? now;
                arrivalByPtsRef.current.delete(ptsUs);

                const queue = pendingFramesRef.current;
                // The decoder is allowed to recycle an output VideoFrame once its
                // callback returns. Keep an owned clone in the playout queue and hand
                // the decoder's frame back immediately; otherwise a hardware decoder
                // can invalidate a queued frame while the compositor is still holding
                // it (`drawImage: The VideoFrame has been closed`).
                let owned = frame;
                try {
                  owned = frame.clone();
                  frame.close();
                } catch {
                  // If cloning is unavailable, keep the original and close it after
                  // presentation. This path is only a fallback.
                }

                while (queue.length >= playoutProfileRef.current.maxPending) {
                  queue.shift()?.frame.close();
                  skippedFramesRef.current += 1;
                  outputDropsRef.current += 1;
                }
                queue.push({ frame: owned, ptsUs, arrivalAt });
              },
              error: (error) => {
                try {
                  decoderRef.current?.close();
                } catch {
                  // The decoder is already failed; close is best-effort.
                }
                decoderRef.current = null;
                clearPendingFrames();
                void ipc("disconnect_oyna_stream").catch(warnOnReject("disconnect_oyna_stream"));
                if (activeTransport === "udp") {
                  // HEVC's WebCodecs decoder treats one unrecoverable UDP frame as
                  // fatal. Keep the selected codec/quality and move the session to
                  // TCP rather than leaving the user on the error screen.
                  setTransportMode("tcp");
                  setStatus("idle");
                  setMessage("UDP video failed to decode; reconnecting over TCP…");
                  setFallbackNotice("UDP decode failed — switched to TCP; quality preserved.");
                  autoConnectTriedRef.current = true;
                  window.setTimeout(() => setFallbackPending(true), 250);
                } else {
                  setStatus("error");
                  setMessage(`decoder: ${error.message}`);
                }
              },
            });
      decoderRef.current = decoder;

      const decodeChunk = (chunk: PendingEncodedChunk) => {
        const current = decoderRef.current;
        if (!current || current.state !== "configured") {
          return;
        }
        const data =
          decoderKindRef.current === "hevc" ? toLengthPrefixed(chunk.data, true) : chunk.data;
        try {
          current.decode(
            new EncodedVideoChunk({
              type: chunk.keyframe ? "key" : "delta",
              timestamp: chunk.timestamp,
              data,
            }),
          );
        } catch {
          // A frame that arrives just as the decoder resets is safe to drop.
        }
      };

      // WebKit's in-band Annex-B HEVC path is unreliable at high frame rates.
      // Build an hvcC description from the first keyframe and feed WebCodecs
      // length-prefixed NAL units instead. H.264 keeps using Annex B.
      const configureHevc = (): boolean => {
        if (!decoder || decoderKindRef.current !== "hevc" || decoderReadyRef.current) {
          return decoderReadyRef.current;
        }
        const pending = pendingEncodedRef.current;
        const keyIndex = pending.findIndex(
          (chunk) => chunk.keyframe && hasHevcParameterSets(splitAnnexB(chunk.data)),
        );
        if (keyIndex < 0) {
          return false;
        }
        const key = pending[keyIndex];
        if (!key) {
          return false;
        }
        const nals = splitAnnexB(key.data);
        const description = buildHevcDescription(nals);
        const sps = nals.find((nal) => nal.type === 33)?.data;
        const codec = sps ? hevcCodecFromSps(sps) : null;
        if (!description || !codec) {
          setStatus("error");
          setMessage("HEVC keyframe did not contain usable VPS/SPS/PPS");
          void ipc("disconnect_oyna_stream").catch(warnOnReject("disconnect_oyna_stream"));
          return false;
        }
        try {
          decoder.configure({
            codec,
            description,
            optimizeForLatency: true,
            hardwareAcceleration: "prefer-hardware",
          });
        } catch (error) {
          setStatus("error");
          setMessage(`HEVC decoder setup failed: ${String(error)}`);
          void ipc("disconnect_oyna_stream").catch(warnOnReject("disconnect_oyna_stream"));
          return false;
        }
        decoderReadyRef.current = true;
        const ready = pending.splice(keyIndex);
        for (const chunk of ready) {
          decodeChunk(chunk);
        }
        return true;
      };
      configureHevcRef.current = configureHevc;

      const channel = new Channel<ArrayBuffer>();
      channel.onmessage = (buffer: ArrayBuffer) => {
        const bytes = new Uint8Array(buffer);
        const messageKind = bytes[0];
        if (messageKind === AUDIO_MESSAGE_KIND) {
          enqueueAudioMessage(bytes);
          return;
        }
        if (messageKind === OPUS_FRAME_MESSAGE_KIND) {
          const frame = parseUdpOpus(bytes);
          if (frame) {
            decodeOpusFrame(frame);
          } else {
            audioDroppedRef.current += 1;
          }
          return;
        }
        if (messageKind === CLIPBOARD_MESSAGE_KIND) {
          const text = new TextDecoder().decode(bytes.subarray(4));
          setClipboardText(text);
          setClipboardStatus(
            `Host clipboard received (${text.length.toLocaleString()} characters).`,
          );
          return;
        }
        if (messageKind === NOTICE_MESSAGE_KIND) {
          const text = new TextDecoder().decode(bytes.subarray(4));
          setHostNotice(text);
          window.clearTimeout(noticeTimerRef.current);
          noticeTimerRef.current = window.setTimeout(() => setHostNotice(""), 12_000);
          return;
        }
        if (messageKind === CAPABILITIES_MESSAGE_KIND) {
          try {
            const capabilities = JSON.parse(
              new TextDecoder().decode(bytes.subarray(4)),
            ) as HostCapabilities;
            setHostCapabilities(capabilities);
            setAudioAvailable(capabilities.audio !== false);
            setClipboardAvailable(capabilities.clipboard !== false);
          } catch {
            // Older hosts may send a capability shape this client does not know.
          }
          return;
        }
        if (nativeActiveRef.current) {
          // Rust routes frames directly to the native layer while native video is
          // active; anything still arriving here is a stale in-flight frame.
          return;
        }
        const current = decoderRef.current;
        if (!current) {
          return;
        }
        if (bytes.length < 13 || messageKind !== VIDEO_MESSAGE_KIND) {
          return;
        }
        const view = new DataView(buffer);
        const timestamp = Number(view.getBigUint64(4, false));
        const now = performance.now();
        if (lastChunkAtRef.current > 0) {
          const gap = now - lastChunkAtRef.current;
          const intervals = arrivalIntervalsRef.current;
          intervals.push(gap);
          if (intervals.length > 300) intervals.shift();
        }
        lastChunkAtRef.current = now;
        arrivalByPtsRef.current.set(timestamp, now);
        while (arrivalByPtsRef.current.size > 240) {
          const oldest = arrivalByPtsRef.current.keys().next().value;
          if (oldest === undefined) break;
          arrivalByPtsRef.current.delete(oldest);
        }
        const keyframe = ((bytes[1] ?? 0) & 1) !== 0;
        const data = bytes.subarray(12);

        if (decoderKindRef.current === "hevc" && !decoderReadyRef.current) {
          const pending = pendingEncodedRef.current;
          pending.push({
            timestamp,
            keyframe,
            data: data.slice(),
            arrivalAt: now,
          });
          if (pending.length > 240) {
            pending.shift();
          }
          if (keyframe && hasHevcParameterSets(splitAnnexB(data))) {
            configureHevcRef.current();
          }
          return;
        }

        decodeChunk({ timestamp, keyframe, data, arrivalAt: now });
      };

      try {
        const result = await ipc("connect_oyna_stream", {
          host: host.trim(),
          port: Number(port),
          width: resolution.width,
          height: resolution.height,
          fps,
          bitrateKbps,
          codec: requestedCodec,
          codecMask: decodableMask,
          quality,
          matchRefresh,
          transport: activeTransport,
          pairingKey: paired ? pairingCode.trim() : null,
          takeover: Boolean(takeover),
          onFrame: channel,
        });
        // Configure after the handshake so the level matches the real frame size
        // (a 4K stream needs a higher level than 1080p, and the host may have
        // clamped the request to the Mac's actual display).
        decoderKindRef.current =
          result.codec === "av1" ? "av1" : result.codec === "hevc" ? "hevc" : "h264";
        const nativePath = NATIVE_SUPPORTED && nativeWanted;
        let configured = false;
        if (nativePath) {
          // Frames are routed to AVSampleBufferDisplayLayer in Rust; there is
          // nothing to configure in WebCodecs.
          configured = true;
        } else if (result.codec === "hevc") {
          configured = configureHevcRef.current();
          if (!configured) {
            // The first keyframe may still be in flight; buffer it and ask the
            // host for a fresh one instead of dropping the session.
            void ipc("request_oyna_keyframe").catch(warnOnReject("request_oyna_keyframe"));
          }
        } else {
          try {
            if (!decoder) {
              throw new Error("WebCodecs VideoDecoder is unavailable");
            }
            decoder.configure({
              codec:
                result.codec === "av1"
                  ? av1Codec(result.width, result.height, result.fps)
                  : avcCodec(result.width, result.height, result.fps),
              optimizeForLatency: true,
              hardwareAcceleration: "prefer-hardware",
            });
            decoderReadyRef.current = true;
            configured = true;
            const pending = pendingEncodedRef.current.splice(0);
            for (const chunk of pending) {
              decodeChunk(chunk);
            }
          } catch (error) {
            await ipc("disconnect_oyna_stream").catch(warnOnReject("disconnect_oyna_stream"));
            decoder?.close();
            decoderRef.current = null;
            setStatus("error");
            setMessage(`This WebView2 cannot decode ${codecLabel(result.codec)}: ${String(error)}`);
            return;
          }
        }
        sizeRef.current = result.pointerInPoints
          ? { width: result.pointWidth, height: result.pointHeight }
          : { width: result.width, height: result.height };
        frameIntervalMsRef.current = 1000 / Math.max(1, result.fps);
        setInfo(result);
        setStatus("live");
        setMessage(configured ? "" : "Waiting for an HEVC keyframe…");
        if (audioEnabledRef.current) {
          ensureAudioContext();
        }
        void ipc("set_oyna_audio", audioArgs(audioEnabledRef.current)).catch((error: unknown) =>
          console.warn("set_oyna_audio failed", error),
        );
        window.setTimeout(() => canvasRef.current?.focus(), 0);
      } catch (error) {
        decoder?.close();
        decoderRef.current = null;
        setStatus("error");
        setMessage(String(error));
      }
    },
    [
      host,
      port,
      bitrateKbps,
      quality,
      resolution.width,
      resolution.height,
      fps,
      codecMode,
      transportMode,
      matchRefresh,
      status,
      supported,
      nativeWanted,
      clearPendingFrames,
      pairingCode,
      ensureAudioContext,
      enqueueAudioMessage,
      decodeOpusFrame,
      audioArgs,
    ],
  );

  // Keep a reference to the newest connect callback. The fallback effect is
  // triggered while status is still "live"; calling the captured callback
  // would hit its live-session guard and silently do nothing.
  const connectRef = useRef<((transportOverride?: TransportMode) => Promise<void>) | null>(null);
  useEffect(() => {
    connectRef.current = connect;
  }, [connect]);

  // If the native layer stalls or reports repeated failures, stop using it and
  // reconnect through WebCodecs. The native view is hidden and its Rust routing
  // is disabled before the new session opens.
  useEffect(() => {
    if (!nativeStalled) {
      return;
    }
    /* eslint-disable react-hooks/set-state-in-effect -- one-shot transition to the WebCodecs fallback */
    setNativeStalled(false);
    nativeFailedRef.current = true;
    nativeActiveRef.current = false;
    setNativeActive(false);
    setNativeStats(null);
    setFallbackNotice("Native video stalled; reconnected with WebCodecs.");
    /* eslint-enable react-hooks/set-state-in-effect */
    void ipc("ui_trace", { event: "native-fallback" }).catch(warnOnReject("ui_trace"));
    void (async () => {
      await ipc("disable_native_video").catch(warnOnReject("disable_native_video"));
      await ipc("disconnect_oyna_stream").catch(warnOnReject("disconnect_oyna_stream"));
      decoderRef.current?.close();
      decoderRef.current = null;
      clearPendingFrames();
      setStatus("idle");
      setMessage("Native video stalled; reconnecting with WebCodecs…");
      window.setTimeout(() => void connectRef.current?.(transportMode), 300);
    })();
  }, [nativeStalled, transportMode, clearPendingFrames]);

  const nativeRect = useCallback(() => {
    const rect = stageRef.current?.getBoundingClientRect();
    if (!rect || rect.width < 2 || rect.height < 2) {
      return null;
    }
    return {
      x: rect.left,
      // AppKit uses a bottom-left origin; Win32 child windows use top-left.
      y: IS_MACOS ? window.innerHeight - rect.bottom : rect.top,
      width: rect.width,
      height: rect.height,
    };
  }, []);

  const disableNative = useCallback(async () => {
    if (!nativeActiveRef.current) {
      return;
    }
    nativeActiveRef.current = false;
    setNativeActive(false);
    setNativeStats(null);
    setRelativeLocked(false);
    await ipc("set_native_relative", { enabled: false }).catch(warnOnReject("set_native_relative"));
    await ipc("disable_native_video").catch(warnOnReject("disable_native_video"));
  }, []);

  // Enable the AppKit video surface once the handshake has fixed the stream
  // size/codec. The native view sits above the WKWebView but returns nil from
  // hitTest, so the canvas below keeps receiving input and pointer lock.
  useEffect(() => {
    if (!NATIVE_SUPPORTED) {
      return;
    }
    if (status !== "live" || !info || !nativeWanted || nativeFailedRef.current) {
      void disableNative();
      return;
    }
    const rect = nativeRect();
    if (!rect) {
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const nativeStatsResult = await ipc("enable_native_video", {
          ...rect,
          streamWidth: info.width,
          streamHeight: info.height,
          fps: info.fps,
          codec: info.codec === "av1" ? 3 : info.codec === "hevc" ? 2 : 1,
        });
        if (cancelled) {
          await ipc("disable_native_video").catch(warnOnReject("disable_native_video"));
          return;
        }
        nativeActiveRef.current = true;
        setNativeActive(true);
        setNativeStats(nativeStatsResult);
        lastNativeFramesRef.current = 0;
        nativeStallRef.current = 0;
        clearPendingFrames();
        // The renderer reset its format description; ask for a fresh IDR so
        // AVSampleBufferDisplayLayer starts on a decodable frame.
        await ipc("request_oyna_keyframe").catch(warnOnReject("request_oyna_keyframe"));
        window.setTimeout(() => canvasRef.current?.focus(), 0);
      } catch (error) {
        nativeActiveRef.current = false;
        setNativeActive(false);
        setFallbackNotice(`Native video unavailable (${String(error)}); using WebCodecs.`);
        const decoder = decoderRef.current;
        if ((info.codec === "h264" || info.codec === "av1") && decoder) {
          try {
            decoder.configure({
              codec:
                info.codec === "av1"
                  ? av1Codec(info.width, info.height, info.fps)
                  : avcCodec(info.width, info.height, info.fps),
              optimizeForLatency: true,
              hardwareAcceleration: "prefer-hardware",
            });
            decoderReadyRef.current = true;
            decoderKindRef.current = info.codec;
          } catch {
            // Leave the error visible; the next manual connect can retry.
          }
        }
        // WebCodecs was not configured for a native session. Ask for a fresh
        // IDR so the buffered HEVC path configures immediately instead of
        // waiting for the next two-second GOP.
        void ipc("request_oyna_keyframe").catch(warnOnReject("request_oyna_keyframe"));
      }
    })();

    const sync = () => {
      const next = nativeRect();
      if (next) {
        void ipc("set_native_video_frame", next).catch(warnOnReject("set_native_video_frame"));
      }
    };
    const observer = new ResizeObserver(sync);
    if (stageRef.current) {
      observer.observe(stageRef.current);
    }
    window.addEventListener("resize", sync);
    return () => {
      cancelled = true;
      observer.disconnect();
      window.removeEventListener("resize", sync);
    };
  }, [status, info, nativeWanted, nativeRect, clearPendingFrames, disableNative]);

  useEffect(() => {
    if (!fallbackPending) {
      return;
    }
    // eslint-disable-next-line react-hooks/set-state-in-effect -- one-shot flag consumed by the reconnect effect
    setFallbackPending(false);
    if (status !== "idle" || !host.trim()) {
      return;
    }
    autoConnectTriedRef.current = true;
    void connect("tcp");
  }, [fallbackPending, status, host, connect]);

  // Auto-connect once per overlay open when a host is known (from saved
  // settings or the LAN scan). A failed attempt leaves the normal Connect
  // button in charge, so this can never trap the user in a reconnect loop.
  useEffect(() => {
    if (!autoConnect || autoConnectTriedRef.current) {
      return;
    }
    if (!testConfigLoaded || status !== "idle" || !host.trim()) {
      return;
    }
    const timer = window.setTimeout(() => {
      autoConnectTriedRef.current = true;
      void connect();
    }, 400);
    return () => window.clearTimeout(timer);
  }, [autoConnect, connect, host, status, testConfigLoaded]);

  // The Windows native overlay captures mouse input because WebView2 has no
  // window-scoped render host for synthetic messages. Rust emits these events;
  // dispatching them on the canvas feeds the same React input path as a real
  // pointer event.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    let logged = false;
    onIpcEvent("native-pointer", (event) => {
      if (disposed) {
        return;
      }
      const payload = event.payload;
      if (payload.id === lastNativeEventIdRef.current) {
        return;
      }
      lastNativeEventIdRef.current = payload.id;
      if (!logged) {
        logged = true;
        void ipc("ui_trace", {
          event: "native-pointer-received",
          detail: `${payload.x},${payload.y} action=${payload.action}`,
        }).catch(warnOnReject("ui_trace"));
      }
      if (payload.action === 1) {
        canvasRef.current?.focus();
      }
      const scrollY =
        payload.action === 4 && payload.wheel !== 0
          ? payload.wheel > 0
            ? 120
            : -120
          : payload.action === 3
            ? payload.wheel >= 0
              ? 120
              : -120
            : 0;
      const toU16 = (value: number) => (value < 0 ? value + 0x10000 : value) & 0xffff;
      void ipc("send_oyna_pointer", {
        x: toU16(payload.x),
        y: toU16(payload.y),
        buttons: payload.buttons,
        action: payload.action,
        scrollX: 0,
        scrollY,
      }).catch(warnOnReject("send_oyna_pointer"));
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(warnOnReject("send_oyna_pointer"));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    onIpcEvent("native-key", (event) => {
      if (disposed) {
        return;
      }
      void ipc("send_oyna_keysym", {
        down: event.payload.down,
        keysym: event.payload.keysym,
      }).catch(warnOnReject("send_oyna_keysym"));
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(warnOnReject("send_oyna_keysym"));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // Native relative mouse: the overlay captures and recenters the cursor, then
  // sends action-4 deltas. Esc (or focus loss) releases it and unchecks the UI.
  useEffect(() => {
    if (!IS_WINDOWS || !nativeActive) {
      return;
    }
    const enabled = relativeMouse && relativeMouseAvailable;
    void ipc("set_native_relative", { enabled }).catch(warnOnReject("set_native_relative"));
    return () => {
      void ipc("set_native_relative", { enabled: false }).catch(
        warnOnReject("set_native_relative"),
      );
    };
  }, [nativeActive, relativeMouse, relativeMouseAvailable]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    onIpcEvent("native-relative-released", () => {
      if (disposed) {
        return;
      }
      setRelativeMouse(false);
      setRelativeLocked(false);
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(warnOnReject("set_native_relative"));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // Pointer and wheel input. Coordinates are mapped from the rendered canvas
  // to framebuffer pixels; the host scales those to CGEvent points.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || status !== "live") {
      return;
    }

    const toFramebuffer = (event: { clientX: number; clientY: number }) => {
      const rect = canvas.getBoundingClientRect();
      const x = ((event.clientX - rect.left) / Math.max(1, rect.width)) * sizeRef.current.width;
      const y = ((event.clientY - rect.top) / Math.max(1, rect.height)) * sizeRef.current.height;
      return { x: clampU16(x), y: clampU16(y) };
    };

    const send = (x: number, y: number, buttons: number, action: number, sx = 0, sy = 0) => {
      void ipc("send_oyna_pointer", {
        x,
        y,
        buttons,
        action,
        scrollX: sx,
        scrollY: sy,
      }).catch(warnOnReject("send_oyna_pointer"));
    };

    const pointerLocked = () => document.pointerLockElement === canvas;
    const relativeActive = () => relativeMouse && relativeMouseAvailable && pointerLocked();
    const signedToU16 = (value: number) => {
      const clamped = clampI16(value);
      return clamped < 0 ? clamped + 65_536 : clamped;
    };

    const onPointerLockChange = () => {
      const locked = pointerLocked();
      setRelativeLocked(locked);
      if (!locked && buttonsRef.current !== 0) {
        buttonsRef.current = 0;
        send(0, 0, 0, 4);
      }
    };
    document.addEventListener("pointerlockchange", onPointerLockChange);
    setRelativeLocked(pointerLocked());

    const onMove = (event: PointerEvent) => {
      if (relativeActive()) {
        const rect = canvas.getBoundingClientRect();
        const dx = event.movementX * (sizeRef.current.width / Math.max(1, rect.width));
        const dy = event.movementY * (sizeRef.current.height / Math.max(1, rect.height));
        if (dx !== 0 || dy !== 0) {
          send(signedToU16(dx), signedToU16(dy), buttonsRef.current, 4);
        }
        return;
      }
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 0);
    };

    const onDown = (event: PointerEvent) => {
      void ipc("ui_trace", {
        event: "pointer-down",
        detail: `x=${event.clientX} y=${event.clientY} relative=${relativeMouse}`,
      }).catch(warnOnReject("ui_trace"));
      event.preventDefault();
      canvas.focus();
      if (relativeMouse && relativeMouseAvailable && !pointerLocked() && event.isTrusted) {
        void Promise.resolve(canvas.requestPointerLock({ unadjustedMovement: true })).catch(() => {
          try {
            canvas.requestPointerLock();
          } catch {
            // Pointer lock is unavailable; leave absolute input in control.
          }
        });
        return;
      }
      const bit = event.button === 0 ? 1 : event.button === 2 ? 2 : event.button === 1 ? 4 : 0;
      if (!bit) {
        return;
      }
      buttonsRef.current |= bit;
      if (relativeActive()) {
        send(0, 0, buttonsRef.current, 4);
        return;
      }
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 1);
      canvas.setPointerCapture(event.pointerId);
    };

    const onUp = (event: PointerEvent) => {
      const bit = event.button === 0 ? 1 : event.button === 2 ? 2 : event.button === 1 ? 4 : 0;
      if (!bit) {
        return;
      }
      buttonsRef.current &= ~bit;
      if (relativeActive()) {
        send(0, 0, buttonsRef.current, 4);
        return;
      }
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 2);
      if (canvas.hasPointerCapture(event.pointerId)) {
        canvas.releasePointerCapture(event.pointerId);
      }
    };

    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const scale = event.deltaMode === 1 ? 40 : event.deltaMode === 2 ? 800 : 1;
      if (relativeActive()) {
        send(
          0,
          0,
          buttonsRef.current,
          4,
          clampI16(-event.deltaX * scale),
          clampI16(-event.deltaY * scale),
        );
        return;
      }
      const { x, y } = toFramebuffer(event);
      send(
        x,
        y,
        buttonsRef.current,
        3,
        clampI16(-event.deltaX * scale),
        clampI16(-event.deltaY * scale),
      );
    };

    const onContextMenu = (event: MouseEvent) => event.preventDefault();

    const sendKey = (domCode: string, keyChar: string | null, down: boolean) => {
      void ipc("send_oyna_key", { domCode, keyChar, down }).catch(warnOnReject("send_oyna_key"));
    };

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "F5" || event.key === "F12") {
        return;
      }
      event.preventDefault();
      const keyChar = event.key.length === 1 ? event.key : null;

      // Windows does not always deliver keydown for a modifier that was already
      // held when the viewer gained focus (and synthetic chords may omit it),
      // so derive any missing modifier from the event flags. Without this a
      // Cmd+C can arrive as a bare "c" on the Mac.
      if (!MODIFIER_CODES.has(event.code)) {
        for (const flag of ["ctrlKey", "shiftKey", "altKey", "metaKey"] as const) {
          if (!event[flag]) {
            continue;
          }
          const code = modifierDomCode(flag);
          if (hostModifiersRef.current.has(code)) {
            continue;
          }
          hostModifiersRef.current.add(code);
          syntheticModifiersRef.current.add(code);
          sendKey(code, null, true);
        }
      } else {
        hostModifiersRef.current.add(event.code);
      }

      if (!MODIFIER_CODES.has(event.code)) {
        pressedKeysRef.current.set(event.code, keyChar);
      }
      sendKey(event.code, keyChar, true);
    };

    const onKeyUp = (event: KeyboardEvent) => {
      if (event.key === "F5" || event.key === "F12") {
        return;
      }
      event.preventDefault();
      const keyChar = event.key.length === 1 ? event.key : null;
      pressedKeysRef.current.delete(event.code);
      sendKey(event.code, keyChar, false);

      if (MODIFIER_CODES.has(event.code)) {
        hostModifiersRef.current.delete(event.code);
      }
      if (!MODIFIER_CODES.has(event.code)) {
        for (const code of syntheticModifiersRef.current) {
          sendKey(code, null, false);
          hostModifiersRef.current.delete(code);
        }
        syntheticModifiersRef.current.clear();
      }
    };

    // A window or canvas blur can swallow the matching keyup/pointerup, so
    // actively release what this viewer is holding before the host keeps it
    // pressed. The host does the same when the socket closes.
    const releaseAll = () => {
      for (const [domCode, keyChar] of pressedKeysRef.current) {
        sendKey(domCode, keyChar, false);
      }
      pressedKeysRef.current.clear();
      for (const code of hostModifiersRef.current) {
        sendKey(code, null, false);
      }
      hostModifiersRef.current.clear();
      syntheticModifiersRef.current.clear();
      if (buttonsRef.current !== 0) {
        buttonsRef.current = 0;
        void ipc("send_oyna_pointer", {
          x: 0,
          y: 0,
          buttons: 0,
          action: relativeActive() ? 4 : 2,
          scrollX: 0,
          scrollY: 0,
        }).catch(warnOnReject("send_oyna_pointer"));
      }
    };
    releaseInputRef.current = releaseAll;

    canvas.addEventListener("pointermove", onMove);
    canvas.addEventListener("pointerdown", onDown);
    canvas.addEventListener("pointerup", onUp);
    canvas.addEventListener("wheel", onWheel, { passive: false });
    canvas.addEventListener("contextmenu", onContextMenu);
    canvas.addEventListener("keydown", onKeyDown);
    canvas.addEventListener("keyup", onKeyUp);
    canvas.addEventListener("blur", releaseAll);
    window.addEventListener("blur", releaseAll);

    return () => {
      releaseAll();
      canvas.removeEventListener("pointermove", onMove);
      canvas.removeEventListener("pointerdown", onDown);
      canvas.removeEventListener("pointerup", onUp);
      canvas.removeEventListener("wheel", onWheel);
      canvas.removeEventListener("contextmenu", onContextMenu);
      canvas.removeEventListener("keydown", onKeyDown);
      canvas.removeEventListener("keyup", onKeyUp);
      canvas.removeEventListener("blur", releaseAll);
      window.removeEventListener("blur", releaseAll);
      document.removeEventListener("pointerlockchange", onPointerLockChange);
      if (pointerLocked()) {
        document.exitPointerLock();
      }
      setRelativeLocked(false);
      buttonsRef.current = 0;
    };
  }, [status, relativeMouse, relativeMouseAvailable]);

  const live = status === "live";
  const p95PipeMs = streamMetrics ? streamMetrics.captureAgeP95Ms + clientLag : 0;
  const p95LossPct = streamMetrics ? streamMetrics.packetLossP95Pct : 0;
  const aggregateLossPct = streamMetrics ? streamMetrics.packetLossPct : 0;
  const selectedHostValue = hosts.some(
    (candidate) => candidate.ip === host.trim() && String(candidate.port) === port.trim(),
  )
    ? `${host.trim()}:${port.trim()}`
    : "";

  const pipelineStatus = nativeActive
    ? `native ${nativeStats?.frames ?? 0} frames · ${nativeStats?.failures ?? 0} err · layer ${nativeStats?.layerStatus ?? 0}${nativeStats?.ready ? "" : " · waiting"} · audio ${audioPlayed}/${audioDropped}`
    : `${frameRate} dec · ${presentRate} shown · ${displayRate} rAF · ±${frameJitter.toFixed(1)} ms · lag ${clientLag50.toFixed(0)}/${clientLag.toFixed(0)} ms · net ±${arrivalJitter.toFixed(1)} ms · q${queueDepth} · drop ${outputDrops}/${drawDrops} · audio ${audioPlayed}/${audioDropped}`;

  return (
    <div style={overlayStyle}>
      <div style={panelStyle}>
        <div style={toolbarStyle}>
          <div style={toolbarRowStyle}>
            <strong style={{ marginRight: 4 }}>OynaStream</strong>
            <input
              style={inputStyle}
              value={host}
              onChange={(event) => setHost(event.target.value)}
              placeholder="host / IP"
              disabled={live || status === "connecting"}
            />
            <input
              style={{ ...inputStyle, width: 72 }}
              value={port}
              onChange={(event) => setPort(event.target.value)}
              placeholder="port"
              disabled={live || status === "connecting"}
            />
            <button
              style={buttonStyle}
              onClick={() => void scan()}
              disabled={scanning}
              title="Find Macs advertising OynaStream on the LAN"
            >
              {scanning ? "Scanningâ€¦" : "Scan"}
            </button>
            <button
              style={buttonStyle}
              onClick={() => void startWindowsHost()}
              disabled={live || status === "connecting"}
              title="Start the Windows DXGI + NVENC host on this PC, then connect to 127.0.0.1:5901 with UDP OYN2"
            >
              Host this PC
            </button>
            <button
              style={buttonStyle}
              onClick={() => setStatsVisible((visible) => !visible)}
              title="Show detailed stream timing and queue statistics"
            >
              {statsVisible ? "Hide stats" : "Stats"}
            </button>
            <button
              style={buttonStyle}
              onClick={() => setP95OverlayVisible((visible) => !visible)}
              title="Show the p95 latency and packet-loss overlay on the video"
            >
              {p95OverlayVisible ? "Hide p95" : "P95 HUD"}
            </button>
            <button
              style={buttonStyle}
              onClick={() => void saveDebugFrame()}
              disabled={!live || nativeActive}
              title="Capture a 256x256 sample of the rendered canvas to /tmp/oyna-mac-frame.bmp (unavailable while native video is active)"
            >
              Save frame
            </button>
            {hosts.length > 0 && (
              <select
                style={{ ...inputStyle, width: 210 }}
                value={selectedHostValue}
                onChange={(event) => {
                  const found = hosts.find(
                    (candidate) => `${candidate.ip}:${candidate.port}` === event.target.value,
                  );
                  if (found) {
                    setHost(found.ip);
                    setPort(String(found.port));
                  }
                }}
                disabled={live || status === "connecting"}
                title="Macs found on the local network"
              >
                <option value="">
                  {hosts.length} Mac{hosts.length === 1 ? "" : "s"} found
                </option>
                {hosts.map((found) => (
                  <option key={`${found.ip}:${found.port}`} value={`${found.ip}:${found.port}`}>
                    {found.name} â€” {found.ip}:{found.port}
                  </option>
                ))}
              </select>
            )}
            <label
              style={{
                display: "flex",
                alignItems: "center",
                gap: 6,
                color: "#8b93a7",
                fontSize: 12,
                whiteSpace: "nowrap",
              }}
              title="Connect automatically when this panel opens and a Mac is known"
            >
              <input
                type="checkbox"
                checked={autoConnect}
                onChange={(event) => setAutoConnect(event.target.checked)}
                disabled={live || status === "connecting"}
              />
              Auto-connect
            </label>
            <label
              style={{
                display: "flex",
                alignItems: "center",
                gap: 6,
                color: "#8b93a7",
                fontSize: 12,
                whiteSpace: "nowrap",
              }}
              title="Ask the Mac to switch its display to the selected refresh rate; disable to keep the desktop mode unchanged"
            >
              <input
                type="checkbox"
                checked={matchRefresh}
                onChange={(event) => setMatchRefresh(event.target.checked)}
                disabled={live || status === "connecting"}
              />
              Match Mac refresh
            </label>
            <label
              style={{
                display: "flex",
                alignItems: "center",
                gap: 6,
                color: "#8b93a7",
                fontSize: 12,
                whiteSpace: "nowrap",
              }}
              title={
                relativeMouseAvailable
                  ? "Captures the pointer and sends relative deltas for FPS games. With Native video the overlay hides and recenters the cursor; press Esc to release. Disabled for loopback connections to avoid feedback."
                  : "Relative mouse is disabled for a local loopback connection; injected movement would feed back into the viewer. Connect from another device to test game input."
              }
            >
              <input
                type="checkbox"
                checked={relativeMouse && relativeMouseAvailable}
                onChange={(event) => setRelativeMouse(event.target.checked)}
                disabled={!relativeMouseAvailable}
              />
              Relative mouse (games)
            </label>
            {NATIVE_SUPPORTED && (
              <label
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 6,
                  color: "#8b93a7",
                  fontSize: 12,
                  whiteSpace: "nowrap",
                }}
                title="Present decoded video on a native GPU surface instead of WebCodecs. Applies on the next connection; input is bridged from the native overlay."
              >
                <input
                  type="checkbox"
                  checked={nativeWanted}
                  onChange={(event) => setNativeWanted(event.target.checked)}
                  disabled={live || status === "connecting"}
                />
                Native video
              </label>
            )}
            {live ? (
              <>
                <button
                  style={{
                    ...buttonStyle,
                    background: paused ? "#854d0e" : "#24304a",
                    borderColor: paused ? "#ca8a04" : "#33425f",
                    color: paused ? "#fef08a" : "#e6ebf7",
                  }}
                  onClick={() => void togglePause()}
                  title={paused ? "Resume video stream" : "Pause video stream"}
                >
                  {paused ? "▶ Resume" : "⏸ Pause"}
                </button>
                <button style={buttonStyle} onClick={() => void disconnect()}>
                  Disconnect
                </button>
              </>
            ) : (
              <button
                style={buttonStyle}
                onClick={() => void connect()}
                disabled={status === "connecting"}
              >
                {status === "connecting" ? "Connectingâ€¦" : "Connect"}
              </button>
            )}
            <button style={{ ...buttonStyle, marginLeft: "auto" }} onClick={onClose}>
              Close
            </button>
          </div>

          <div style={toolbarRowStyle}>
            <span style={labelStyle}>Pairing</span>
            <input
              style={{ ...inputStyle, width: 330 }}
              type="password"
              value={pairingCode}
              onChange={(event) => setPairingCode(event.target.value)}
              placeholder="pairing code (optional, pinned TLS 1.3)"
              autoComplete="off"
              spellCheck={false}
              disabled={live || status === "connecting"}
              title="Paste the Base64 pairing code printed by the host. It is held in memory only and never saved. Leave empty for legacy TCP/UDP."
            />
            <label
              style={{
                display: "flex",
                alignItems: "center",
                gap: 6,
                color: "#8b93a7",
                fontSize: 12,
                whiteSpace: "nowrap",
              }}
              title={
                audioAvailable
                  ? "Play host audio with the video PTS playout clock"
                  : "The host reported that audio capture is unavailable"
              }
            >
              <input
                type="checkbox"
                checked={audioEnabled && audioAvailable}
                onChange={(event) => void setAudio(event.target.checked)}
                disabled={!audioAvailable}
              />
              Audio
            </label>
            <button
              style={buttonStyle}
              onClick={() => void fetchHostClipboard()}
              disabled={!live || !clipboardAvailable}
              title="Ask the host for its current text clipboard. Nothing is overwritten locally until you click Copy."
            >
              Fetch clipboard
            </button>
            <button
              style={buttonStyle}
              onClick={() => void copyHostClipboard()}
              disabled={!clipboardText}
              title="Copy the last host clipboard text to this PC"
            >
              Copy to PC
            </button>
            <button
              style={buttonStyle}
              onClick={() => void sendLocalClipboard()}
              disabled={!live || !clipboardAvailable}
              title="Send this PC's text clipboard to the host"
            >
              Send clipboard
            </button>
            <span
              style={{
                ...labelStyle,
                minWidth: 0,
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
              }}
              title={clipboardText ? clipboardText.slice(0, 2_000) : undefined}
            >
              {clipboardStatus ||
                (hostCapabilities
                  ? `host: ${hostCapabilities.audio === false ? "no audio" : "audio"}${hostCapabilities.clipboard === false ? "" : ", clipboard"}`
                  : "")}
            </span>
          </div>

          <div style={toolbarRowStyle}>
            <span style={labelStyle}>Size</span>
            <select
              style={{ ...inputStyle, width: 148 }}
              value={resolutionIndex}
              onChange={(event) => setResolutionIndex(Number(event.target.value))}
              disabled={live || status === "connecting"}
              title="Stream resolution (the host never upscales past the Mac's display)"
            >
              {RESOLUTIONS.map((preset, index) => (
                <option key={preset.label} value={index}>
                  {preset.label} ({preset.width}Ã—{preset.height})
                </option>
              ))}
            </select>

            <span style={labelStyle}>FPS</span>
            <select
              style={{ ...inputStyle, width: 68 }}
              value={fps}
              onChange={(event) => setFps(Number(event.target.value))}
              disabled={live || status === "connecting"}
              title="90/120/144 fps need a matching high-refresh display mode on the Mac"
            >
              {FPS_OPTIONS.map((value) => (
                <option key={value} value={value}>
                  {value}
                </option>
              ))}
            </select>

            <span style={labelStyle}>Bitrate</span>
            <select
              style={{ ...inputStyle, width: 104 }}
              value={bitrateKbps}
              onChange={(event) => {
                const next = Number(event.target.value);
                setBitrateKbps(next);
                if (live) {
                  void ipc("set_oyna_bitrate", { bitrateKbps: next }).catch(
                    warnOnReject("set_oyna_bitrate"),
                  );
                }
              }}
              disabled={status === "connecting"}
              title="Hard bitrate ceiling; constant-quality mode normally spends far less"
            >
              {BITRATE_OPTIONS.map((value) => (
                <option key={value} value={value}>
                  {value / 1000} Mbps
                </option>
              ))}
            </select>

            <span style={labelStyle}>Quality</span>
            <select
              style={{ ...inputStyle, width: 96 }}
              value={quality}
              onChange={(event) => setQuality(Number(event.target.value))}
              disabled={live || status === "connecting"}
              title="Constant-quality target: higher spends more bits on fine detail"
            >
              {QUALITY_PRESETS.map((preset) => (
                <option key={preset.value} value={preset.value}>
                  {preset.label}
                </option>
              ))}
            </select>

            <span style={labelStyle}>Codec</span>
            <select
              style={{ ...inputStyle, width: 168 }}
              value={codecMode}
              onChange={(event) => setCodecMode(event.target.value as CodecMode)}
              disabled={live || status === "connecting"}
              title="Auto prefers HEVC, then H.264. AV1 stays a manual choice until its rate control is tuned. A pinned codec is never swapped for a better one."
            >
              <option value="auto">Auto (HEVC → H.264)</option>
              <option value="av1">AV1</option>
              <option value="hevc">HEVC</option>
              <option value="h264">H.264</option>
            </select>

            <span style={labelStyle}>Transport</span>
            <select
              style={{ ...inputStyle, width: 154 }}
              value={transportMode}
              onChange={(event) => setTransportMode(event.target.value as TransportMode)}
              disabled={live || status === "connecting"}
              title="OYN2 UDP adds FEC, NACK, pacing, and a bounded queue; the client falls back to TCP if the host does not accept it"
            >
              <option value="tcp">TCP (compatible)</option>
              <option value="udp">UDP OYN2 (beta)</option>
            </select>

            <span style={labelStyle}>Latency</span>
            <select
              style={{ ...inputStyle, width: 100 }}
              value={latencyMode}
              onChange={(event) => setLatencyMode(event.target.value as LatencyMode)}
              title="Smooth uses a 25 ms jitter buffer; Low uses 8 ms and a two-frame target for gaming"
            >
              <option value="smooth">Smooth</option>
              <option value="low">Low</option>
            </select>

            <span
              style={statusStyle}
              title="decoded = WebCodecs output; shown = frames actually drawn; rAF = WebView animation-callback rate (not necessarily the panel refresh rate); Â± = p95 cadence jitter; lag = p50/p95 receive-to-draw; net Â± = p95 packet-arrival jitter; q = playout queue depth; drop = encoder/decoder drops"
            >
              {live && info
                ? `${info.width}×${info.height} @ ${info.fps} · ${codecLabel(
                    info.codec,
                  )} · ${pipelineStatus}${streamMetrics ? ` | rtt ${streamMetrics.rttMs.toFixed(0)} ms | enc ${streamMetrics.encodeMs.toFixed(0)} ms | xfer ${streamMetrics.transitMs.toFixed(0)} ms${nativeActive ? "" : ` | pipe ${(streamMetrics.captureAgeMs + clientLag50).toFixed(0)} ms`}` : ""}${
                    skippedFrames > 0 ? ` · ${skippedFrames} skip` : ""
                  }${drawError ? ` · ERR ${drawError}` : ""}`
                : status === "connecting"
                  ? "connecting…"
                  : message || (supported || nativeWanted ? "idle" : "WebCodecs unavailable")}
            </span>
          </div>

          {hostNotice && (
            <div style={{ ...toolbarRowStyle, color: "#e8c98b", fontSize: 12 }}>
              <span style={labelStyle}>Host notice</span>
              <span>{hostNotice}</span>
            </div>
          )}

          {nativeActive && nativeStats && (
            <div style={toolbarRowStyle}>
              <span style={labelStyle}>Native video</span>
              <span style={{ ...labelStyle, fontFamily: "ui-monospace, Menlo, monospace" }}>
                {codecLabel(info?.codec)} · frames {nativeStats.frames} · keyframes{" "}
                {nativeStats.keyframes} · failures {nativeStats.failures} · layer{" "}
                {nativeStats.layerStatus} · {nativeStats.ready ? "ready" : "backpressure"}
                {nativeStats.decoded > 0 || nativeStats.presented > 0
                  ? ` · dec ${nativeStats.decoded} · shown ${nativeStats.presented}`
                  : ""}
                {streamMetrics
                  ? ` | rtt ${streamMetrics.rttMs.toFixed(0)} ms | enc ${streamMetrics.encodeMs.toFixed(0)} ms | xfer ${streamMetrics.transitMs.toFixed(0)} ms | cap→present ${(streamMetrics.captureAgeMs + nativeStats.presentLatencyMs).toFixed(1)} ms`
                  : ""}
                {relativeMouse && relativeMouseAvailable
                  ? nativeActive && IS_WINDOWS
                    ? nativeRelativeActive
                      ? " | relative mouse active (Esc releases)"
                      : " | enabling relative mouse…"
                    : relativeLocked
                      ? " | pointer locked (Esc releases)"
                      : " | click the video to lock the pointer"
                  : nativeActive
                    ? " | native input: absolute"
                    : ""}
              </span>
            </div>
          )}
        </div>

        <div style={stageStyle} ref={stageRef}>
          <canvas
            ref={canvasRef}
            tabIndex={0}
            style={{
              maxWidth: "100%",
              maxHeight: "100%",
              outline: "none",
              background: nativeActive ? "transparent" : "#000",
              cursor: relativeLocked || nativeRelativeActive ? "none" : "default",
              display: live ? "block" : "none",
            }}
          />
          {live && p95OverlayVisible && (
            <div
              style={{
                position: "absolute",
                right: 14,
                bottom: 14,
                minWidth: 220,
                padding: "7px 10px",
                borderRadius: 7,
                background: "rgba(8, 12, 22, 0.84)",
                border: "1px solid #2b3550",
                color: "#dbe4f5",
                fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                fontSize: 11,
                lineHeight: 1.5,
                pointerEvents: "none",
                zIndex: 6,
              }}
              title="p95 figures use the last 256 timing samples and the last 64 receiver reports. pipe = host capture to client draw; it excludes display scanout."
            >
              <div style={{ color: "#93a0ba", marginBottom: 2 }}>p95 latency / loss</div>
              <div>
                pipe{" "}
                <strong
                  style={{
                    color: p95PipeMs < 50 ? "#4ade80" : p95PipeMs < 90 ? "#facc15" : "#f87171",
                  }}
                >
                  {p95PipeMs.toFixed(1)} ms
                </strong>
                {" · "}draw {clientLag.toFixed(1)} ms
              </div>
              <div>
                loss{" "}
                <strong style={{ color: aggregateLossPct === 0 ? "#4ade80" : "#f87171" }}>
                  {aggregateLossPct.toFixed(2)}%
                </strong>
                {" · "}p95 {p95LossPct.toFixed(2)}%
              </div>
              {streamMetrics && (
                <div style={{ color: "#8b93a7" }}>
                  rtt {streamMetrics.rttP95Ms.toFixed(1)} · xfer{" "}
                  {streamMetrics.transitP95Ms.toFixed(1)} · enc{" "}
                  {streamMetrics.encodeP95Ms.toFixed(1)} ms
                </div>
              )}
            </div>
          )}
          {live && paused && (
            <div
              style={{
                position: "absolute",
                top: "50%",
                left: "50%",
                transform: "translate(-50%, -50%)",
                padding: "16px 28px",
                borderRadius: 12,
                background: "rgba(11, 14, 22, 0.88)",
                border: "1px solid #ca8a04",
                boxShadow: "0 12px 32px rgba(0, 0, 0, 0.6)",
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                gap: 12,
                zIndex: 10,
                pointerEvents: "auto",
              }}
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 10,
                  fontSize: 16,
                  fontWeight: 600,
                  color: "#fef08a",
                }}
              >
                <span>⏸</span>
                <span>Stream Paused</span>
              </div>
              <p style={{ margin: 0, fontSize: 12, color: "#9ca3af", textAlign: "center" }}>
                Video transmission paused on host. The host is holding keyframe ready.
              </p>
              <button
                style={{
                  ...buttonStyle,
                  background: "#ca8a04",
                  color: "#000",
                  fontWeight: 600,
                  padding: "6px 16px",
                  borderRadius: 6,
                  border: "none",
                }}
                onClick={() => void togglePause()}
              >
                ▶ Resume Stream
              </button>
            </div>
          )}
          {live && !nativeActive && relativeMouse && relativeMouseAvailable && (
            <div
              style={{
                position: "absolute",
                top: 14,
                left: 14,
                padding: "6px 10px",
                borderRadius: 6,
                background: "rgba(8, 12, 22, 0.82)",
                border: "1px solid #273149",
                color: "#aeb8cc",
                fontSize: 12,
                pointerEvents: "none",
              }}
            >
              {relativeLocked
                ? "Relative mouse active ? Esc releases the pointer"
                : "Click the video to capture the mouse"}
            </div>
          )}
          {live && !nativeActive && relativeMouse && !relativeMouseAvailable && (
            <div
              style={{
                position: "absolute",
                top: 14,
                left: 14,
                maxWidth: 520,
                padding: "6px 10px",
                borderRadius: 6,
                background: "rgba(38, 24, 8, 0.9)",
                border: "1px solid #5a4220",
                color: "#e8c98b",
                fontSize: 12,
                pointerEvents: "none",
              }}
            >
              Relative mouse is off for local loopback. Connect from another device to test game
              input.
            </div>
          )}
          {live && !nativeActive && statsVisible && info && (
            <div
              style={{
                position: "absolute",
                top: 14,
                right: 14,
                minWidth: 300,
                padding: "8px 10px",
                borderRadius: 7,
                background: "rgba(8, 12, 22, 0.88)",
                border: "1px solid #2b3550",
                color: "#dbe4f5",
                fontFamily: "ui-monospace, SFMono-Regular, Menlo, monospace",
                fontSize: 11,
                lineHeight: 1.55,
                pointerEvents: "none",
                zIndex: 5,
              }}
            >
              <div style={{ color: "#93a0ba", marginBottom: 3 }}>
                {info.width}?{info.height} @ {info.fps} ? {codecLabel(info.codec)} ?{" "}
                {(info.transport ?? transportMode).toUpperCase()}
              </div>
              <div>
                dec {frameRate} ? shown {presentRate} ? rAF {displayRate} Hz
              </div>
              <div>
                cadence ?{frameJitter.toFixed(1)} ms ? lag {clientLag50.toFixed(0)}/
                {clientLag.toFixed(0)} ms
              </div>
              <div>
                net ?{arrivalJitter.toFixed(1)} ms ? queue {queueDepth} ? drop {outputDrops}/
                {drawDrops}
              </div>
              {streamMetrics ? (
                <div>
                  rtt {streamMetrics.rttMs.toFixed(0)} ms ? enc {streamMetrics.encodeMs.toFixed(0)}{" "}
                  ms ? xfer {streamMetrics.transitMs.toFixed(0)} ms ? pipe{" "}
                  {(streamMetrics.captureAgeMs + clientLag50).toFixed(0)} ms
                </div>
              ) : (
                <div style={{ color: "#8b93a7" }}>host timing: waiting</div>
              )}
              <div style={{ color: "#8b93a7", marginTop: 3 }}>
                {latencyMode} ? {relativeLocked ? "pointer locked" : "pointer free"} ? skip{" "}
                {skippedFrames}
                {drawError ? ` ? ${drawError}` : ""}
              </div>
              <div style={{ color: "#8b93a7" }}>
                audio {audioEnabled ? "on" : "off"} · played {audioPlayed} · dropped {audioDropped}
                {clipboardText ? ` · clipboard ${clipboardText.length} chars` : ""}
              </div>
              {fallbackNotice ? (
                <div style={{ color: "#e8c98b", marginTop: 3 }}>{fallbackNotice}</div>
              ) : null}
            </div>
          )}
          {!live && (
            <div
              style={{
                color: "#8b93a7",
                fontSize: 13,
                textAlign: "center",
                padding: 24,
                display: "flex",
                flexDirection: "column",
                alignItems: "center",
                gap: 10,
              }}
            >
              {status === "error" ? (
                (() => {
                  const isTakenOver =
                    hostNotice.toLowerCase().includes("taken over") ||
                    message.toLowerCase().includes("taken over");
                  if (isTakenOver) {
                    return (
                      <>
                        <div style={{ color: "#fef08a", fontWeight: 600, fontSize: 15 }}>
                          {hostNotice || message}
                        </div>
                        <div style={{ color: "#9ca3af", maxWidth: 400 }}>
                          This session was taken over by another device.
                        </div>
                        <button
                          style={{
                            ...buttonStyle,
                            background: "#ca8a04",
                            color: "#000",
                            fontWeight: 600,
                          }}
                          onClick={() => void connect(undefined, true)}
                        >
                          Take Back
                        </button>
                      </>
                    );
                  }
                  if (message.toLowerCase().includes("in use by")) {
                    return (
                      <>
                        <div style={{ color: "#60a5fa", fontWeight: 600, fontSize: 15 }}>
                          {message}
                        </div>
                        <div style={{ color: "#9ca3af", maxWidth: 400 }}>
                          Move the session here to disconnect the other device and stream to this screen.
                        </div>
                        <button
                          style={{
                            ...buttonStyle,
                            background: "#2563eb",
                            color: "#fff",
                            fontWeight: 600,
                          }}
                          onClick={() => void connect(undefined, true)}
                        >
                          Move Here
                        </button>
                      </>
                    );
                  }
                  return <div>{message}</div>;
                })()
              ) : (
                "Connect to a Mac running oyna-host."
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

const overlayStyle: CSSProperties = {
  position: "fixed",
  inset: 0,
  background: "rgba(4, 6, 12, 0.82)",
  backdropFilter: "blur(6px)",
  zIndex: 2000,
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
};

const panelStyle: CSSProperties = {
  width: "min(1400px, 94vw)",
  height: "min(880px, 92vh)",
  background: "#0b0e16",
  border: "1px solid #232a3a",
  borderRadius: 12,
  display: "flex",
  flexDirection: "column",
  overflow: "hidden",
  boxShadow: "0 24px 64px rgba(0,0,0,0.55)",
};

const toolbarStyle: CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: 8,
  padding: "10px 12px",
  borderBottom: "1px solid #1c2230",
  color: "#dbe2f0",
  fontSize: 13,
};

const toolbarRowStyle: CSSProperties = {
  display: "flex",
  alignItems: "center",
  gap: 8,
  minWidth: 0,
};

const labelStyle: CSSProperties = {
  color: "#8b93a7",
  fontSize: 12,
};

const inputStyle: CSSProperties = {
  background: "#111726",
  border: "1px solid #2a3348",
  color: "#e6ebf7",
  borderRadius: 6,
  padding: "5px 8px",
  fontSize: 13,
  width: 150,
};

const buttonStyle: CSSProperties = {
  background: "#24304a",
  border: "1px solid #33425f",
  color: "#e6ebf7",
  borderRadius: 6,
  padding: "5px 12px",
  fontSize: 13,
  cursor: "pointer",
};

const statusStyle: CSSProperties = {
  color: "#8b93a7",
  fontSize: 12,
  marginLeft: 8,
  whiteSpace: "nowrap",
  overflow: "hidden",
  textOverflow: "ellipsis",
};

const stageStyle: CSSProperties = {
  position: "relative",
  flex: 1,
  minHeight: 0,
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
  background: "#000",
  padding: 8,
};
