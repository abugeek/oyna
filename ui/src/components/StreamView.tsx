import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type StreamInfo = {
  width: number;
  height: number;
  fps: number;
  displayId: number;
  pointWidth: number;
  pointHeight: number;
  codec: string;
  transport?: string;
};

type PendingFrame = {
  frame: VideoFrame;
  ptsUs: number;
  arrivalAt: number;
};

type Status = "idle" | "connecting" | "live" | "error";

type CodecMode = "auto" | "hevc" | "h264";
type TransportMode = "tcp" | "udp";
type LatencyMode = "smooth" | "low";

type StreamMetrics = {
  rttMs: number;
  encodeMs: number;
  transitMs: number;
  captureAgeMs: number;
};

type OrchardHost = {
  name: string;
  ip: string;
  port: number;
  codecs?: string[];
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
};

const VIDEO_MESSAGE_KIND = 1;
const SETTINGS_KEY = "orchardstream.settings.v1";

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

const MODIFIER_CODES = new Set(["ControlLeft", "ControlRight", "ShiftLeft", "ShiftRight", "AltLeft", "AltRight", "MetaLeft", "MetaRight"]);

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
  const host = value.trim().toLowerCase().replace(/^\[|\]$/g, "");
  return host === "localhost" || host === "127.0.0.1" || host === "::1" || host === "0.0.0.0";
}

function avcCodec(width: number, height: number, fps: number): string {
  // H.264 levels are limited by macroblocks per second, not just frame size.
  // Counting the rate matters at 90-144 fps: 1440p60 needs High 5.1, while
  // 1440p120 needs High 5.2 and 4K120 needs High 6.0.
  const macroblocksPerSecond =
    Math.ceil(width / 16) * Math.ceil(height / 16) * fps;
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

export function StreamView({ onClose }: { onClose: () => void }) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const decoderRef = useRef<VideoDecoder | null>(null);
  const pendingFramesRef = useRef<PendingFrame[]>([]);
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

  const [host, setHost] = useState(SAVED.host ?? "");
  const [port, setPort] = useState(String(SAVED.port ?? 5901));
  const [bitrateKbps, setBitrateKbps] = useState(SAVED.bitrateKbps ?? 20_000);
  const [quality, setQuality] = useState(SAVED.quality ?? 72);
  const [autoConnect, setAutoConnect] = useState(SAVED.autoConnect ?? true);
  const [matchRefresh, setMatchRefresh] = useState(SAVED.matchRefresh ?? true);
  const [relativeMouse, setRelativeMouse] = useState(SAVED.relativeMouse ?? false);
  const [relativeLocked, setRelativeLocked] = useState(false);
  const hostRef = useRef(host);
  const [resolutionIndex, setResolutionIndex] = useState(savedResolutionIndex);
  const [fps, setFps] = useState(savedFps);
  const [codecMode, setCodecMode] = useState<CodecMode>(SAVED.codecMode ?? "auto");
  const [transportMode, setTransportMode] = useState<TransportMode>(SAVED.transportMode ?? "tcp");
  const [latencyMode, setLatencyMode] = useState<LatencyMode>(SAVED.latencyMode ?? "smooth");
  const playoutProfileRef = useRef(PLAYOUT_PROFILES[latencyMode]);
  const [hosts, setHosts] = useState<OrchardHost[]>([]);
  const [scanning, setScanning] = useState(false);
  const autoConnectTriedRef = useRef(false);
  const [status, setStatus] = useState<Status>("idle");
  const [message, setMessage] = useState("");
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

  useEffect(() => {
    hostRef.current = host;
  }, [host]);

  const supported = typeof VideoDecoder !== "undefined";
  const resolution = RESOLUTIONS[resolutionIndex] ?? RESOLUTIONS[1];
  const relativeMouseAvailable = !isLoopbackHost(host);

  const clearPendingFrames = useCallback(() => {
    for (const pending of pendingFramesRef.current) {
      pending.frame.close();
    }
    pendingFramesRef.current = [];
    playoutBasePtsRef.current = 0;
    playoutBaseAtRef.current = 0;
    frameIntervalMsRef.current = 1000 / 120;
    arrivalByPtsRef.current.clear();
    lastChunkAtRef.current = 0;
    queueDepthRef.current = 0;
    arrivalIntervalsRef.current = [];
    clientLagRef.current = [];
  }, []);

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
        }),
      );
    } catch {
      // Storage can be unavailable in hardened webviews; settings are a nicety.
    }
  }, [host, port, bitrateKbps, resolution.width, resolution.height, fps, codecMode, transportMode, latencyMode, quality, autoConnect, matchRefresh, relativeMouse]);

  const startWindowsHost = useCallback(async () => {
    try {
      await invoke("start_orchard_windows_host", {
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
      const found = await invoke<OrchardHost[]>("discover_orchard_hosts", { timeoutMs: 1800 });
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
                (pending.ptsUs - playoutBasePtsRef.current) /
                  (frameInterval * 1000),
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
        const deviations = intervals
          .map((value) => Math.abs(value - median))
          .sort((a, b) => a - b);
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
    await invoke("disconnect_orchard_stream").catch(() => {});
    decoderRef.current?.close();
    decoderRef.current = null;
    clearPendingFrames();
    buttonsRef.current = 0;
    lastPresentedAtRef.current = 0;
    presentationIntervalsRef.current = [];
    setStatus("idle");
  }, [clearPendingFrames]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen("orchard-stream-closed", () => {
      decoderRef.current?.close();
      decoderRef.current = null;
      clearPendingFrames();
      setStatus("idle");
      setMessage("the host closed the stream");
    })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});
    return () => {
      unlisten?.();
    };
  }, [clearPendingFrames]);

  useEffect(() => {
    if (status !== "live") {
      setStreamMetrics(null);
      return;
    }
    let cancelled = false;
    const poll = async () => {
      try {
        const metrics = await invoke<StreamMetrics>("get_orchard_stream_metrics");
        if (!cancelled) setStreamMetrics(metrics);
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
      void invoke("disconnect_orchard_stream").catch(() => {});
      decoderRef.current?.close();
      decoderRef.current = null;
      clearPendingFrames();
    };
  }, [clearPendingFrames]);

  const connect = useCallback(async () => {
    if (!supported) {
      setStatus("error");
      setMessage("This WebView2 build does not expose WebCodecs.");
      return;
    }
    if (status === "connecting" || status === "live") {
      return;
    }
    if (!host.trim()) {
      setStatus("error");
      setMessage("Enter the Mac's address or press Scan.");
      return;
    }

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

    // Probe before opening the socket: HEVC is the better codec, but it needs
    // the Windows HEVC extension and hardware decode. Falling back here keeps
    // the host from producing a stream this machine cannot display.
    let requestedCodec = 1;
    if (codecMode !== "h264" && typeof VideoDecoder.isConfigSupported === "function") {
      const candidate = hevcCodec(resolution.width, resolution.height, fps);
      let canDecodeHevc = false;
      try {
        const probe = await VideoDecoder.isConfigSupported({
          codec: candidate,
          codedWidth: resolution.width,
          codedHeight: resolution.height,
          hardwareAcceleration: "prefer-hardware",
        });
        canDecodeHevc = Boolean(probe.supported);
      } catch {
        // A malformed codec string or a missing decoder leaves it false.
      }
      if (canDecodeHevc) {
        requestedCodec = 2;
      } else if (codecMode === "hevc") {
        setStatus("error");
        setMessage(
          "This WebView2 build cannot decode HEVC. Install the HEVC Video Extensions or choose H.264.",
        );
        return;
      }
    }

    const decoder = new VideoDecoder({
      output: (frame) => {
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
        setStatus("error");
        setMessage(`decoder: ${error.message}`);
      },
    });
    decoderRef.current = decoder;

    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (buffer: ArrayBuffer) => {
      const current = decoderRef.current;
      if (!current || current.state !== "configured") {
        return;
      }
      const bytes = new Uint8Array(buffer);
      if (bytes.length < 13 || bytes[0] !== VIDEO_MESSAGE_KIND) {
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
      try {
        current.decode(
          new EncodedVideoChunk({
            type: keyframe ? "key" : "delta",
            timestamp,
            data,
          }),
        );
      } catch {
        // A frame that arrives just as the decoder resets is safe to drop;
        // the host sends in-band SPS/PPS with every keyframe.
      }
    };

    try {
      const result = await invoke<StreamInfo>("connect_orchard_stream", {
        host: host.trim(),
        port: Number(port),
        width: resolution.width,
        height: resolution.height,
        fps,
        bitrateKbps,
        codec: requestedCodec,
        quality,
        matchRefresh,
        transport: transportMode,
        onFrame: channel,
      });
      // Configure after the handshake so the level matches the real frame size
      // (a 4K stream needs a higher level than 1080p, and the host may have
      // clamped the request to the Mac's actual display).
      const decoderCodec =
        result.codec === "hevc"
          ? hevcCodec(result.width, result.height, result.fps)
          : avcCodec(result.width, result.height, result.fps);
      try {
        decoder.configure({
          codec: decoderCodec,
          optimizeForLatency: true,
          hardwareAcceleration: "prefer-hardware",
        });
      } catch (error) {
        await invoke("disconnect_orchard_stream").catch(() => {});
        decoder.close();
        decoderRef.current = null;
        setStatus("error");
        setMessage(
          `This WebView2 cannot decode ${result.codec === "hevc" ? "HEVC" : "H.264"}: ${String(error)}`,
        );
        return;
      }
      sizeRef.current = { width: result.width, height: result.height };
      frameIntervalMsRef.current = 1000 / Math.max(1, result.fps);
      setInfo(result);
      setStatus("live");
      setMessage("");
      // Chunks that arrived before configure were dropped, so ask for a fresh
      // keyframe now that the decoder is ready.
      void invoke("request_orchard_keyframe").catch(() => {});
      window.setTimeout(() => canvasRef.current?.focus(), 0);
    } catch (error) {
      decoder.close();
      decoderRef.current = null;
      setStatus("error");
      setMessage(String(error));
    }
  }, [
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
    clearPendingFrames,
  ]);

  // Auto-connect once per overlay open when a host is known (from saved
  // settings or the LAN scan). A failed attempt leaves the normal Connect
  // button in charge, so this can never trap the user in a reconnect loop.
  useEffect(() => {
    if (!autoConnect || autoConnectTriedRef.current) {
      return;
    }
    if (status !== "idle" || !host.trim()) {
      return;
    }
    const timer = window.setTimeout(() => {
      autoConnectTriedRef.current = true;
      void connect();
    }, 400);
    return () => window.clearTimeout(timer);
  }, [autoConnect, connect, host, status]);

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
      void invoke("send_orchard_pointer", {
        x,
        y,
        buttons,
        action,
        scrollX: sx,
        scrollY: sy,
      }).catch(() => {});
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
      event.preventDefault();
      canvas.focus();
      if (relativeMouse && relativeMouseAvailable && !pointerLocked()) {
        void Promise.resolve(
          canvas.requestPointerLock({ unadjustedMovement: true }),
        ).catch(() => {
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
        send(0, 0, buttonsRef.current, 4, clampI16(-event.deltaX * scale), clampI16(-event.deltaY * scale));
        return;
      }
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 3, clampI16(-event.deltaX * scale), clampI16(-event.deltaY * scale));
    };

    const onContextMenu = (event: MouseEvent) => event.preventDefault();

    const sendKey = (domCode: string, keyChar: string | null, down: boolean) => {
      void invoke("send_orchard_key", { domCode, keyChar, down }).catch(() => {});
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
        void invoke("send_orchard_pointer", {
          x: 0,
          y: 0,
          buttons: 0,
          action: relativeActive() ? 4 : 2,
          scrollX: 0,
          scrollY: 0,
        }).catch(() => {});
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
  const selectedHostValue = hosts.some(
    (candidate) => candidate.ip === host.trim() && String(candidate.port) === port.trim(),
  )
    ? `${host.trim()}:${port.trim()}`
    : "";

  return (
    <div style={overlayStyle}>
      <div style={panelStyle}>
        <div style={toolbarStyle}>
          <div style={toolbarRowStyle}>
            <strong style={{ marginRight: 4 }}>OrchardStream</strong>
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
              title="Find Macs advertising OrchardStream on the LAN"
            >
              {scanning ? "Scanningâ€¦" : "Scan"}
            </button>
            <button
              style={buttonStyle}
              onClick={() => void startWindowsHost()}
              disabled={live || status === "connecting"}
              title="Start the Windows DXGI + NVENC host on this PC, then connect to 127.0.0.1:5901 with UDP OPV2"
            >
              Host this PC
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
              title={relativeMouseAvailable ? "Locks the viewer pointer and sends relative deltas for FPS games (Windows NVENC host)" : "Relative mouse is disabled for a local loopback connection; injected movement would feed back into the viewer. Connect from another device to test game input."}
            >
              <input
                type="checkbox"
                checked={relativeMouse && relativeMouseAvailable}
                onChange={(event) => setRelativeMouse(event.target.checked)}
                disabled={!relativeMouseAvailable}
              />
              Relative mouse (games)
            </label>
            {live ? (
              <button style={buttonStyle} onClick={() => void disconnect()}>
                Disconnect
              </button>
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
                  void invoke("set_orchard_bitrate", { bitrateKbps: next }).catch(() => {});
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
              style={{ ...inputStyle, width: 132 }}
              value={codecMode}
              onChange={(event) => setCodecMode(event.target.value as CodecMode)}
              disabled={live || status === "connecting"}
              title="HEVC gives roughly 40% better quality at the same bitrate"
            >
              <option value="auto">Auto (HEVC first)</option>
              <option value="hevc">HEVC</option>
              <option value="h264">H.264</option>
            </select>

            <span style={labelStyle}>Transport</span>
            <select
              style={{ ...inputStyle, width: 154 }}
              value={transportMode}
              onChange={(event) => setTransportMode(event.target.value as TransportMode)}
              disabled={live || status === "connecting"}
              title="OPV2 UDP adds FEC, NACK, pacing, and a bounded queue; the client falls back to TCP if the host does not accept it"
            >
              <option value="tcp">TCP (compatible)</option>
              <option value="udp">UDP OPV2 (beta)</option>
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
              title="decoded = WebCodecs output; shown = frames presented on the Windows display; Hz = display refresh rate; Â± = p95 cadence jitter; lag = p50/p95 receive-to-draw; net Â± = p95 packet-arrival jitter; q = playout queue depth; drop = encoder/decoder drops"
            >
              {live && info
                ? `${info.width}Ã—${info.height} @ ${info.fps} Â· ${
                    info.codec === "hevc" ? "HEVC" : "H.264"
                  } Â· ${frameRate} dec Â· ${presentRate} shown Â· ${displayRate} Hz Â· Â±${frameJitter.toFixed(1)} ms Â· lag ${clientLag50.toFixed(0)}/${clientLag.toFixed(0)} ms Â· net Â±${arrivalJitter.toFixed(1)} ms Â· q${queueDepth} Â· drop ${outputDrops}/${drawDrops}${streamMetrics ? ` | rtt ${streamMetrics.rttMs.toFixed(0)} ms | enc ${streamMetrics.encodeMs.toFixed(0)} ms | xfer ${streamMetrics.transitMs.toFixed(0)} ms | pipe ${(streamMetrics.captureAgeMs + clientLag50).toFixed(0)} ms` : ""}${
                    skippedFrames > 0 ? ` Â· ${skippedFrames} skip` : ""
                  }${drawError ? ` Â· ERR ${drawError}` : ""}`
                : status === "connecting"
                  ? "connectingâ€¦"
                  : message || (supported ? "idle" : "WebCodecs unavailable")}
            </span>
          </div>
        </div>

        <div style={stageStyle}>
          <canvas
            ref={canvasRef}
            tabIndex={0}
            style={{
              maxWidth: "100%",
              maxHeight: "100%",
              outline: "none",
              background: "#000",
              cursor: relativeLocked ? "none" : "default",
              display: live ? "block" : "none",
            }}
          />
          {live && relativeMouse && relativeMouseAvailable && (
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
          {live && relativeMouse && !relativeMouseAvailable && (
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
              Relative mouse is off for local loopback. Connect from another device to test game input.
            </div>
          )}
          {!live && (
            <div style={{ color: "#8b93a7", fontSize: 13, textAlign: "center", padding: 24 }}>
              {status === "error" ? message : "Connect to a Mac running orchardpane-host."}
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
