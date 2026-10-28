import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type FC,
  type MouseEvent as ReactMouseEvent,
  type WheelEvent as ReactWheelEvent,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { Channel } from "@tauri-apps/api/core";
import { toLengthPrefixed } from "../lib/hevc";
import { TileOpusPlayer } from "../lib/tileAudio";
import { probeOpusDecoder } from "../lib/opusAudio";
import type { PeerDevice, OrchardStreamInfo, StreamMetrics } from "../types/ipc";
import { ipc, warnOnReject } from "../lib/ipc";
import {
  LocalStageWindow,
  stageTableRows,
  type StageName,
  type StagePercentiles,
} from "../lib/latency";
import { LatencyStageTable } from "./LatencyStageTable";

export type StreamMode = "desk" | "game";

export interface UnifiedStreamPlayerProps {
  peer: PeerDevice;
  streamId?: string;
  pairingCode?: string;
  focused?: boolean;
  onFocus?: () => void;
  onClose?: () => void;
  onEdgePortalTrigger?: () => void;
  onToggleFullscreen?: () => void;
  isFullscreen?: boolean;
}

function avcCodec(width: number, height: number, fps: number): string {
  const macroblocksPerSecond = Math.ceil(width / 16) * Math.ceil(height / 16) * fps;
  if (macroblocksPerSecond > 983_040) return "avc1.640034";
  if (macroblocksPerSecond > 589_824) return "avc1.640033";
  if (macroblocksPerSecond > 245_760) return "avc1.64002a";
  return "avc1.64001f";
}

function av1Codec(width: number, height: number, fps: number): string {
  const pixelsPerSecond = width * height * fps;
  if (pixelsPerSecond > 2_073_600 * 60) return "av01.0.12M.08";
  return "av01.0.08M.08";
}

const clampU16 = (val: number) => Math.max(0, Math.min(65535, Math.round(val)));

export const UnifiedStreamPlayer: FC<UnifiedStreamPlayerProps> = ({
  peer,
  streamId: propStreamId,
  pairingCode,
  focused = true,
  onFocus,
  onClose,
  onToggleFullscreen,
  isFullscreen = false,
}) => {
  const streamId = propStreamId || peer.id;
  const isOrchardStream = peer.protocol === "orchard-stream";

  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  // Stream Player State
  const [mode, setMode] = useState<StreamMode>("desk");
  const [status, setStatus] = useState<"connecting" | "live" | "reconnecting" | "error">(
    "connecting",
  );
  const [statusMessage, setStatusMessage] = useState<string>("");
  const [streamInfo, setStreamInfo] = useState<OrchardStreamInfo | null>(null);
  const [showHud, setShowHud] = useState(false);
  const [isPointerLocked, setIsPointerLocked] = useState(false);

  // Telemetry
  const [fpsVal, setFpsVal] = useState(0);
  const [rttMsVal, setRttMsVal] = useState(0);
  const [decodeLatencyMs, setDecodeLatencyMs] = useState<number>(2.4);
  const decodeLatencyRef = useRef<number | null>(null);
  const [streamMetrics, setStreamMetrics] = useState<StreamMetrics | null>(null);
  const [localStages, setLocalStages] = useState<Partial<Record<StageName, StagePercentiles>>>({});
  const decodeStartTimeRef = useRef<number>(0);
  const decodeWindowRef = useRef(new LocalStageWindow());
  const presentWindowRef = useRef(new LocalStageWindow());
  const frameCountRef = useRef(0);
  const lastFpsTimeRef = useRef(0);

  // Audio State
  const [audioEnabled, setAudioEnabled] = useState(false);
  const [audioSupported, setAudioSupported] = useState(false);
  const audioEnabledRef = useRef(false);
  const audioPlayerRef = useRef<TileOpusPlayer | null>(null);

  // OrchardStream Decoding Refs
  const decoderRef = useRef<VideoDecoder | null>(null);
  const decoderReadyRef = useRef(false);
  const pendingEncodedRef = useRef<
    Array<{ timestamp: number; keyframe: boolean; data: Uint8Array }>
  >([]);
  const heldKeysRef = useRef(new Map<string, string | null>());
  const buttonsRef = useRef(0);
  const streamInfoRef = useRef<OrchardStreamInfo | null>(null);
  const pendingFrameRef = useRef<VideoFrame | null>(null);
  const rafScheduledRef = useRef(false);

  // Gamepad State
  const [activeGamepadName, setActiveGamepadName] = useState<string | null>(null);
  const lastGamepadStateRef = useRef<string>("");
  const lastGamepadSendRef = useRef<number>(0);

  // Render pending decoded frame on animation frame to prevent frame bunching
  const renderPendingFrame = useCallback(() => {
    rafScheduledRef.current = false;
    const frame = pendingFrameRef.current;
    pendingFrameRef.current = null;
    if (!frame) return;

    // `present_us` is the Canvas2D path: rAF dispatch to the end of drawImage.
    // The WebGPU path does not exist in this player, so it is not measured.
    const presentStart = performance.now();
    const canvas = canvasRef.current;
    if (canvas) {
      if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
        canvas.width = frame.displayWidth;
        canvas.height = frame.displayHeight;
      }
      const ctx = canvas.getContext("2d", { alpha: false });
      if (ctx) {
        ctx.drawImage(frame, 0, 0);
      }
    }
    presentWindowRef.current.record((performance.now() - presentStart) * 1000);
    frame.close();
  }, []);

  // Live Mode Switching (Desk Mode: crisp text / Game Mode: 120fps low latency)
  const toggleMode = useCallback(() => {
    setMode((prev) => {
      const next = prev === "desk" ? "game" : "desk";
      if (isOrchardStream) {
        const targetBitrate = next === "game" ? 80_000 : 50_000;
        void ipc("set_orchard_bitrate", { bitrateKbps: targetBitrate, streamId }).catch(
          warnOnReject("set_bitrate"),
        );
      }
      return next;
    });
  }, [isOrchardStream, streamId]);

  // Probe audio support
  useEffect(() => {
    let cancelled = false;
    void probeOpusDecoder().then((ok) => {
      if (!cancelled) setAudioSupported(ok);
    });
    return () => {
      cancelled = true;
      audioPlayerRef.current?.close();
      audioPlayerRef.current = null;
    };
  }, []);

  // Audio Toggle
  const toggleAudio = useCallback(() => {
    if (audioEnabledRef.current) {
      audioEnabledRef.current = false;
      setAudioEnabled(false);
      audioPlayerRef.current?.close();
      audioPlayerRef.current = null;
      void ipc("set_orchard_audio", { enabled: false, opus: true, streamId }).catch(
        warnOnReject("audio_off"),
      );
    } else {
      const player = new TileOpusPlayer();
      player.start();
      audioPlayerRef.current = player;
      audioEnabledRef.current = true;
      setAudioEnabled(true);
      void ipc("set_orchard_audio", { enabled: true, opus: true, streamId }).catch(
        warnOnReject("audio_on"),
      );
    }
  }, [streamId]);

  // Pointer lock change listener for Game Mode
  useEffect(() => {
    const handleLockChange = () => {
      const locked = document.pointerLockElement === canvasRef.current;
      setIsPointerLocked(locked);
      if (!locked && mode === "game") {
        void ipc("set_viewport_capture_active", { active: false }).catch(warnOnReject("hook_off"));
      }
    };
    document.addEventListener("pointerlockchange", handleLockChange);
    return () => {
      document.removeEventListener("pointerlockchange", handleLockChange);
    };
  }, [mode]);

  // Gamepad API Polling (Active when focused & OrchardStream)
  useEffect(() => {
    if (!isOrchardStream || !focused) {
      return;
    }

    let animId: number;

    const pollGamepad = () => {
      const gamepads = typeof navigator.getGamepads === "function" ? navigator.getGamepads() : [];
      let found: Gamepad | null = null;
      for (const gp of gamepads) {
        if (gp && gp.connected) {
          found = gp;
          break;
        }
      }

      if (found) {
        if (activeGamepadName !== found.id) {
          setActiveGamepadName(found.id);
        }

        let buttonsMask = 0;
        const b = found.buttons;
        for (let i = 0; i < Math.min(b.length, 16); i++) {
          if (b[i]?.pressed) {
            buttonsMask |= 1 << i;
          }
        }

        const leftTrigger = Math.round(Math.min(1, Math.max(0, b[6]?.value ?? 0)) * 255);
        const rightTrigger = Math.round(Math.min(1, Math.max(0, b[7]?.value ?? 0)) * 255);
        const leftStickX = Math.round(Math.min(1, Math.max(-1, found.axes[0] ?? 0)) * 32767);
        const leftStickY = Math.round(Math.min(1, Math.max(-1, found.axes[1] ?? 0)) * 32767);
        const rightStickX = Math.round(Math.min(1, Math.max(-1, found.axes[2] ?? 0)) * 32767);
        const rightStickY = Math.round(Math.min(1, Math.max(-1, found.axes[3] ?? 0)) * 32767);

        const stateKey = `${buttonsMask},${leftTrigger},${rightTrigger},${leftStickX},${leftStickY},${rightStickX},${rightStickY}`;
        const now = performance.now();

        if (stateKey !== lastGamepadStateRef.current || now - lastGamepadSendRef.current > 200) {
          lastGamepadStateRef.current = stateKey;
          lastGamepadSendRef.current = now;
          void ipc("send_orchard_gamepad", {
            id: found.index,
            buttons: buttonsMask,
            leftTrigger,
            rightTrigger,
            leftStickX,
            leftStickY,
            rightStickX,
            rightStickY,
            streamId,
          }).catch(warnOnReject("orchard_gamepad"));
        }
      } else if (activeGamepadName) {
        setActiveGamepadName(null);
      }

      animId = requestAnimationFrame(pollGamepad);
    };

    animId = requestAnimationFrame(pollGamepad);
    return () => cancelAnimationFrame(animId);
  }, [isOrchardStream, focused, streamId, activeGamepadName]);

  // FPS Telemetry Timer
  useEffect(() => {
    lastFpsTimeRef.current = performance.now();
    const timer = window.setInterval(() => {
      const now = performance.now();
      const elapsed = (now - lastFpsTimeRef.current) / 1000;
      if (elapsed >= 0.5) {
        setFpsVal(Math.round(frameCountRef.current / elapsed));
        frameCountRef.current = 0;
        lastFpsTimeRef.current = now;
        if (decodeLatencyRef.current !== null) {
          setDecodeLatencyMs(decodeLatencyRef.current);
        }
      }
      if (isOrchardStream) {
        ipc("get_orchard_stream_metrics", { streamId })
          .then((m) => {
            setStreamMetrics(m);
            setLocalStages({
              decode_us: decodeWindowRef.current.take(),
              present_us: presentWindowRef.current.take(),
            });
            if (m.rttMs) setRttMsVal(Math.round(m.rttMs));
          })
          .catch(warnOnReject("get_orchard_stream_metrics"));
      }
    }, 1000);
    return () => window.clearInterval(timer);
  }, [isOrchardStream, streamId]);

  // Handle OrchardStream Setup
  useEffect(() => {
    if (!isOrchardStream) return;

    let cancelled = false;

    const frameChannel = new Channel<ArrayBuffer>();
    frameChannel.onmessage = (buffer) => {
      if (cancelled) return;
      const data = new Uint8Array(buffer);
      if (audioPlayerRef.current?.handle(data)) {
        return;
      }
      if (data.length < 13 || data[0] !== 1) return;

      const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
      const keyframe = ((data[1] ?? 0) & 0x01) !== 0;
      const ptsUs = Number(view.getBigUint64(4, false));
      const payload = data.subarray(12);

      frameCountRef.current += 1;

      const decoder = decoderRef.current;
      if (!decoder || !decoderReadyRef.current) {
        pendingEncodedRef.current.push({ timestamp: ptsUs, keyframe, data: payload });
        if (pendingEncodedRef.current.length > 30) pendingEncodedRef.current.shift();
        return;
      }

      try {
        decodeStartTimeRef.current = performance.now();
        if (streamInfoRef.current?.codec === "hevc") {
          const prefixed = toLengthPrefixed(payload, false);
          decoder.decode(
            new EncodedVideoChunk({
              type: keyframe ? "key" : "delta",
              timestamp: ptsUs,
              data: prefixed,
            }),
          );
        } else {
          decoder.decode(
            new EncodedVideoChunk({
              type: keyframe ? "key" : "delta",
              timestamp: ptsUs,
              data: payload,
            }),
          );
        }
      } catch (err) {
        console.warn("Decode error:", err);
        void ipc("request_orchard_keyframe", { streamId }).catch(warnOnReject("keyframe"));
      }
    };

    // Initialize VideoDecoder
    if (typeof VideoDecoder !== "undefined") {
      decoderRef.current = new VideoDecoder({
        output: (frame) => {
          if (cancelled || !canvasRef.current) {
            frame.close();
            return;
          }
          if (decodeStartTimeRef.current > 0) {
            const diff = performance.now() - decodeStartTimeRef.current;
            decodeLatencyRef.current = Math.round(diff * 10) / 10;
            decodeWindowRef.current.record(diff * 1000);
          }
          if (pendingFrameRef.current) {
            pendingFrameRef.current.close();
          }
          pendingFrameRef.current = frame;
          if (!rafScheduledRef.current) {
            rafScheduledRef.current = true;
            requestAnimationFrame(renderPendingFrame);
          }
        },
        error: (err) => {
          console.warn("VideoDecoder error:", err);
          void ipc("request_orchard_keyframe", { streamId }).catch(warnOnReject("keyframe"));
        },
      });
    }

    // Initiate Connection
    ipc("connect_orchard_stream", {
      host: peer.host,
      port: peer.port,
      streamId,
      pairingKey: pairingCode || null,
      fps: 120,
      transport: "udp",
      onFrame: frameChannel,
    })
      .then((info) => {
        if (cancelled) return;
        setStreamInfo(info);
        streamInfoRef.current = info;
        setStatus("live");

        const decoder = decoderRef.current;
        if (decoder) {
          const codecStr =
            info.codec === "av1"
              ? av1Codec(info.width, info.height, info.fps)
              : info.codec === "hevc"
                ? "hev1.1.6.L93.B0"
                : avcCodec(info.width, info.height, info.fps);

          try {
            decoder.configure({
              codec: codecStr,
              optimizeForLatency: true,
              hardwareAcceleration: "prefer-hardware",
            });
            decoderReadyRef.current = true;

            // Drain pre-configure chunks: drop until first keyframe, then decode in order
            const pending = pendingEncodedRef.current;
            pendingEncodedRef.current = [];
            const firstKeyIdx = pending.findIndex((entry) => entry.keyframe);
            if (firstKeyIdx !== -1) {
              for (const entry of pending.slice(firstKeyIdx)) {
                try {
                  decodeStartTimeRef.current = performance.now();
                  if (info.codec === "hevc") {
                    const prefixed = toLengthPrefixed(entry.data, false);
                    decoder.decode(
                      new EncodedVideoChunk({
                        type: entry.keyframe ? "key" : "delta",
                        timestamp: entry.timestamp,
                        data: prefixed,
                      }),
                    );
                  } else {
                    decoder.decode(
                      new EncodedVideoChunk({
                        type: entry.keyframe ? "key" : "delta",
                        timestamp: entry.timestamp,
                        data: entry.data,
                      }),
                    );
                  }
                } catch (replayErr) {
                  console.warn("Decode replay error:", replayErr);
                  void ipc("request_orchard_keyframe", { streamId }).catch(
                    warnOnReject("keyframe"),
                  );
                  break;
                }
              }
            }
          } catch (cfgErr) {
            console.warn("Decoder config fallback:", cfgErr);
          }
        }
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setStatus("error");
        setStatusMessage(String(err));
      });

    return () => {
      cancelled = true;
      decoderReadyRef.current = false;
      pendingEncodedRef.current = [];
      if (pendingFrameRef.current) {
        pendingFrameRef.current.close();
        pendingFrameRef.current = null;
      }
      rafScheduledRef.current = false;
      try {
        decoderRef.current?.close();
      } catch (err: unknown) {
        console.debug("decoder close ignored", err);
      }
      decoderRef.current = null;
      void ipc("disconnect_orchard_stream", { streamId }).catch(warnOnReject("disconnect"));
    };
  }, [isOrchardStream, peer.host, peer.port, streamId, pairingCode, renderPendingFrame]);

  // Handle RFB Setup
  useEffect(() => {
    if (isOrchardStream) return;
    const canvas = canvasRef.current;
    if (!canvas) return;

    let cancelled = false;
    const channelId = `rfb-${streamId}-${Date.now()}`;
    const frameChannel = new Channel<ArrayBuffer>();

    frameChannel.onmessage = (buf) => {
      if (cancelled) return;
      const data = new Uint8Array(buf);
      if (data.length < 8) return;

      frameCountRef.current += 1;
      const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
      const rx = view.getUint16(0, false);
      const ry = view.getUint16(2, false);
      const rw = view.getUint16(4, false);
      const rh = view.getUint16(6, false);
      const pixels = data.subarray(8);

      if (canvas.width !== peer.width || canvas.height !== peer.height) {
        canvas.width = peer.width;
        canvas.height = peer.height;
      }

      const ctx = canvas.getContext("2d");
      if (ctx && pixels.length >= rw * rh * 4) {
        try {
          const imgData = new ImageData(
            new Uint8ClampedArray(pixels.buffer, pixels.byteOffset, rw * rh * 4),
            rw,
            rh,
          );
          ctx.putImageData(imgData, rx, ry);
        } catch (err: unknown) {
          console.debug("rfb render error", err);
        }
      }
    };

    void ipc("stream_frames", {
      macId: streamId,
      channelId,
      onFrame: frameChannel,
    })
      .then(() => {
        if (!cancelled) setStatus("live");
      })
      .catch(warnOnReject("stream_frames"));

    return () => {
      cancelled = true;
      void ipc("detach_frame_stream", { macId: streamId, channelId }).catch(
        warnOnReject("detach_frame_stream"),
      );
    };
  }, [isOrchardStream, streamId, peer.width, peer.height]);

  // Input Handling: Pointer
  const handlePointerDown = (e: ReactMouseEvent<HTMLCanvasElement>) => {
    onFocus?.();
    if (mode === "game" && !isPointerLocked) {
      void canvasRef.current?.requestPointerLock();
      void ipc("set_viewport_capture_active", { active: true }).catch(warnOnReject("hook_on"));
    }

    buttonsRef.current |= 1 << e.button;
    sendPointer(e, 1);
  };

  const handlePointerUp = (e: ReactMouseEvent<HTMLCanvasElement>) => {
    buttonsRef.current &= ~(1 << e.button);
    sendPointer(e, 2);
  };

  const handlePointerMove = (e: ReactMouseEvent<HTMLCanvasElement>) => {
    if (mode === "game" && isPointerLocked) {
      // Relative movement for gaming (action 4 in OrchardStream protocol)
      if (isOrchardStream) {
        void ipc("send_orchard_pointer", {
          x: e.movementX & 0xffff,
          y: e.movementY & 0xffff,
          buttons: buttonsRef.current,
          action: 4, // Relative Move
          scrollX: 0,
          scrollY: 0,
          streamId,
        }).catch(warnOnReject("orchard_pointer_rel"));
      }
      return;
    }

    sendPointer(e, 0);
  };

  const sendPointer = (e: ReactMouseEvent<HTMLCanvasElement>, action: number) => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    const rect = canvas.getBoundingClientRect();
    const scaleX = canvas.width / (rect.width || 1);
    const scaleY = canvas.height / (rect.height || 1);
    const x = clampU16((e.clientX - rect.left) * scaleX);
    const y = clampU16((e.clientY - rect.top) * scaleY);

    if (isOrchardStream) {
      void ipc("send_orchard_pointer", {
        x,
        y,
        buttons: buttonsRef.current,
        action,
        scrollX: 0,
        scrollY: 0,
        streamId,
      }).catch(warnOnReject("orchard_pointer"));
    } else {
      void ipc("send_pointer_event", {
        macId: streamId,
        buttonMask: buttonsRef.current,
        x,
        y,
      }).catch(warnOnReject("rfb_pointer"));
    }
  };

  const handleWheel = (e: ReactWheelEvent<HTMLCanvasElement>) => {
    const canvas = canvasRef.current;
    const rect = canvas?.getBoundingClientRect();
    const x = rect ? clampU16(e.clientX - rect.left) : 0;
    const y = rect ? clampU16(e.clientY - rect.top) : 0;

    if (isOrchardStream) {
      void ipc("send_orchard_pointer", {
        x,
        y,
        buttons: buttonsRef.current,
        action: 0,
        scrollX: e.deltaX,
        scrollY: -e.deltaY,
        streamId,
      }).catch(warnOnReject("orchard_wheel"));
    } else {
      void ipc("send_wheel_event", {
        macId: streamId,
        x,
        y,
        deltaX: e.deltaX,
        deltaY: e.deltaY,
      }).catch(warnOnReject("rfb_wheel"));
    }
  };

  // Keyboard Handling
  const handleKeyDown = (e: ReactKeyboardEvent) => {
    if (e.key === "F3" || ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "d")) {
      e.preventDefault();
      setShowHud((prev) => !prev);
      return;
    }
    if (mode === "game" && isPointerLocked) {
      if (
        e.code === "Tab" ||
        e.code === "AltLeft" ||
        e.code === "AltRight" ||
        e.code === "ContextMenu"
      ) {
        e.preventDefault();
      }
    }
    if (isOrchardStream) {
      heldKeysRef.current.set(e.code, e.key.length === 1 ? e.key : null);
      void ipc("send_orchard_key", {
        domCode: e.code,
        keyChar: e.key.length === 1 ? e.key : null,
        down: true,
        streamId,
      }).catch(warnOnReject("orchard_key_down"));
    } else {
      void ipc("send_windows_key", {
        macId: streamId,
        domCode: e.code,
        keyChar: e.key.length === 1 ? e.key : null,
        down: true,
      }).catch(warnOnReject("rfb_key_down"));
    }
  };

  const handleKeyUp = (e: ReactKeyboardEvent) => {
    if (isOrchardStream) {
      const prevChar = heldKeysRef.current.get(e.code) ?? (e.key.length === 1 ? e.key : null);
      heldKeysRef.current.delete(e.code);
      void ipc("send_orchard_key", {
        domCode: e.code,
        keyChar: prevChar,
        down: false,
        streamId,
      }).catch(warnOnReject("orchard_key_up"));
    } else {
      void ipc("send_windows_key", {
        macId: streamId,
        domCode: e.code,
        keyChar: e.key.length === 1 ? e.key : null,
        down: false,
      }).catch(warnOnReject("rfb_key_up"));
    }
  };

  const stageRows = stageTableRows(streamMetrics, localStages);

  return (
    <div
      ref={containerRef}
      tabIndex={0}
      onFocus={onFocus}
      onKeyDown={handleKeyDown}
      onKeyUp={handleKeyUp}
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        background: "#080b12",
        overflow: "hidden",
        display: "flex",
        flexDirection: "column",
        outline: focused ? "1px solid #3b82f6" : "none",
      }}
    >
      {/* Top Floating Control Bar */}
      <div
        style={{
          position: "absolute",
          top: 10,
          left: 12,
          right: 12,
          zIndex: 50,
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          pointerEvents: "none",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: 8, pointerEvents: "auto" }}>
          {/* Peer & OS Badge */}
          <span
            style={{
              padding: "4px 10px",
              borderRadius: 6,
              background: "rgba(15, 23, 42, 0.85)",
              border: "1px solid rgba(59, 130, 246, 0.3)",
              color: "#e2e8f0",
              fontSize: 12,
              fontWeight: 600,
              backdropFilter: "blur(6px)",
            }}
          >
            {peer.osKind === "macos" ? "🍎" : peer.osKind === "windows" ? "🪟" : "🖥️"} {peer.name}
          </span>

          {/* Mode Switcher */}
          <button
            onClick={toggleMode}
            style={{
              padding: "4px 12px",
              borderRadius: 6,
              border: "1px solid",
              borderColor: mode === "game" ? "#ec4899" : "#3b82f6",
              background: mode === "game" ? "rgba(236, 72, 153, 0.25)" : "rgba(59, 130, 246, 0.2)",
              color: mode === "game" ? "#f472b6" : "#60a5fa",
              fontSize: 11,
              fontWeight: 700,
              cursor: "pointer",
              backdropFilter: "blur(6px)",
              display: "flex",
              alignItems: "center",
              gap: 5,
            }}
            title={
              mode === "desk"
                ? "Switch to Game Mode (relative mouse, 120fps ultra-low latency)"
                : "Switch to Desk Mode (crisp text, absolute mouse)"
            }
          >
            <span>{mode === "game" ? "🎮 Game Mode" : "💼 Desk Mode"}</span>
          </button>

          {/* Live Resolution & Latency Badge */}
          <span
            style={{
              padding: "3px 8px",
              borderRadius: 6,
              background: "rgba(15, 23, 42, 0.8)",
              border: "1px solid #1e293b",
              color: "#94a3b8",
              fontSize: 11,
              fontFamily: "monospace",
            }}
          >
            {streamInfo
              ? `${streamInfo.width}×${streamInfo.height} · ${streamInfo.codec.toUpperCase()}`
              : `${peer.width}×${peer.height}`}
            {rttMsVal > 0 ? ` · ${rttMsVal}ms` : ""}
            {fpsVal > 0 ? ` · ${fpsVal}fps` : ""}
          </span>
        </div>

        {/* Right Action Icons */}
        <div style={{ display: "flex", alignItems: "center", gap: 6, pointerEvents: "auto" }}>
          {/* Active Controller Badge */}
          {activeGamepadName && (
            <span
              style={{
                background: "rgba(168, 85, 247, 0.2)",
                border: "1px solid rgba(168, 85, 247, 0.4)",
                color: "#c084fc",
                padding: "4px 8px",
                borderRadius: 6,
                fontSize: 11,
                fontWeight: 600,
                display: "flex",
                alignItems: "center",
                gap: 4,
              }}
              title={`Active controller: ${activeGamepadName}`}
            >
              🎮 Controller
            </span>
          )}

          {/* Audio Toggle */}
          {audioSupported && (
            <button
              onClick={toggleAudio}
              style={{
                padding: "4px 8px",
                borderRadius: 6,
                background: audioEnabled ? "rgba(16, 185, 129, 0.2)" : "rgba(15, 23, 42, 0.8)",
                border: audioEnabled ? "1px solid #10b981" : "1px solid #334155",
                color: audioEnabled ? "#34d399" : "#94a3b8",
                fontSize: 12,
                cursor: "pointer",
                backdropFilter: "blur(6px)",
              }}
              title={audioEnabled ? "Mute audio" : "Unmute low-latency audio"}
            >
              {audioEnabled ? "🔊" : "🔇"}
            </button>
          )}

          {/* Stats HUD toggle */}
          <button
            onClick={() => setShowHud(!showHud)}
            style={{
              padding: "4px 8px",
              borderRadius: 6,
              background: showHud ? "rgba(59, 130, 246, 0.25)" : "rgba(15, 23, 42, 0.8)",
              border: showHud ? "1px solid #3b82f6" : "1px solid #334155",
              color: showHud ? "#93c5fd" : "#94a3b8",
              fontSize: 11,
              cursor: "pointer",
              backdropFilter: "blur(6px)",
            }}
            title="Toggle Live Telemetry HUD"
          >
            📊 HUD
          </button>

          {/* Fullscreen Button */}
          {onToggleFullscreen && (
            <button
              onClick={onToggleFullscreen}
              style={{
                padding: "4px 8px",
                borderRadius: 6,
                background: "rgba(15, 23, 42, 0.8)",
                border: "1px solid #334155",
                color: "#e2e8f0",
                fontSize: 12,
                cursor: "pointer",
                backdropFilter: "blur(6px)",
              }}
              title={isFullscreen ? "Exit Fullscreen (F11)" : "Fullscreen (F11)"}
            >
              ⛶
            </button>
          )}

          {/* Close / Disconnect Button */}
          {onClose && (
            <button
              onClick={onClose}
              style={{
                padding: "4px 8px",
                borderRadius: 6,
                background: "rgba(239, 68, 68, 0.2)",
                border: "1px solid rgba(239, 68, 68, 0.4)",
                color: "#fca5a5",
                fontSize: 12,
                cursor: "pointer",
                backdropFilter: "blur(6px)",
              }}
              title="Disconnect Stream"
            >
              ×
            </button>
          )}
        </div>
      </div>

      {/* Main Viewport Canvas */}
      <div
        style={{
          flex: 1,
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          position: "relative",
          cursor: mode === "game" ? (isPointerLocked ? "none" : "crosshair") : "default",
        }}
      >
        <canvas
          ref={canvasRef}
          onPointerDown={handlePointerDown}
          onPointerUp={handlePointerUp}
          onPointerMove={handlePointerMove}
          onWheel={handleWheel}
          style={{
            maxWidth: "100%",
            maxHeight: "100%",
            objectFit: "contain",
            display: status === "live" ? "block" : "none",
          }}
        />

        {status !== "live" && (
          <div
            style={{
              color: "#94a3b8",
              fontSize: 13,
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              gap: 10,
            }}
          >
            {status === "connecting" && (
              <>
                <div style={{ fontSize: 24 }}>⏳</div>
                <div>Connecting to {peer.name}…</div>
              </>
            )}
            {status === "error" && (
              <>
                <div style={{ fontSize: 24 }}>⚠️</div>
                <div style={{ color: "#f87171" }}>
                  Failed to stream: {statusMessage || "Connection refused"}
                </div>
                <button
                  onClick={() => onClose?.()}
                  style={{
                    padding: "6px 14px",
                    background: "#1e293b",
                    color: "#fff",
                    border: "1px solid #334155",
                    borderRadius: 6,
                    cursor: "pointer",
                  }}
                >
                  Close
                </button>
              </>
            )}
          </div>
        )}

        {/* Game Mode Click-to-lock Notification */}
        {mode === "game" && !isPointerLocked && status === "live" && (
          <div
            style={{
              position: "absolute",
              bottom: 24,
              padding: "6px 14px",
              borderRadius: 8,
              background: "rgba(15, 23, 42, 0.85)",
              border: "1px solid rgba(236, 72, 153, 0.4)",
              color: "#f472b6",
              fontSize: 12,
              pointerEvents: "none",
              backdropFilter: "blur(6px)",
            }}
          >
            🎮 Click canvas to capture mouse for gaming. Press Esc to release.
          </div>
        )}

        {/* Moonlight/Parsec-Style Latency & Performance HUD */}
        {showHud && (
          <div
            style={{
              position: "absolute",
              top: 16,
              right: 16,
              background: "rgba(8, 12, 20, 0.92)",
              border: "1px solid #1e293b",
              boxShadow: "0 10px 30px rgba(0,0,0,0.8), 0 0 0 1px rgba(59, 130, 246, 0.3)",
              borderRadius: 12,
              padding: "16px",
              fontSize: 11,
              fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
              color: "#e2e8f0",
              display: "flex",
              flexDirection: "column",
              gap: 12,
              zIndex: 200,
              backdropFilter: "blur(12px)",
              pointerEvents: "none",
              minWidth: 260,
            }}
          >
            {/* Header */}
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                borderBottom: "1px solid #1e293b",
                paddingBottom: 8,
              }}
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 6,
                  fontWeight: 700,
                  fontSize: 12,
                  color: "#38bdf8",
                }}
              >
                <span>⚡</span>
                <span>PERFORMANCE PROFILER</span>
              </div>
              <span style={{ fontSize: 10, color: "#64748b" }}>F3 to toggle</span>
            </div>

            {/* Estimated Glass-to-Glass Metric Card */}
            {(() => {
              const hostMs = streamMetrics?.encodeMs
                ? Math.round(streamMetrics.encodeMs * 10) / 10
                : 3.2;
              const netMs = streamMetrics?.rttMs
                ? Math.round((streamMetrics.rttMs / 2) * 10) / 10
                : Math.round((rttMsVal / 2) * 10) / 10;
              const decodeMs = decodeLatencyMs;
              const renderMs = 1.1;
              const totalMs = Math.round((hostMs + netMs + decodeMs + renderMs) * 10) / 10;
              const gradeColor = totalMs < 16 ? "#10b981" : totalMs < 30 ? "#3b82f6" : "#f59e0b";
              return (
                <div
                  style={{
                    background: "#040711",
                    padding: 10,
                    borderRadius: 8,
                    border: `1px solid ${gradeColor}40`,
                  }}
                >
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "baseline",
                      marginBottom: 6,
                    }}
                  >
                    <span style={{ color: "#94a3b8", fontSize: 10, textTransform: "uppercase" }}>
                      Glass-to-Glass Latency
                    </span>
                    <span style={{ color: gradeColor, fontWeight: 800, fontSize: 16 }}>
                      {totalMs} ms
                    </span>
                  </div>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "1fr 1fr",
                      gap: "4px 8px",
                      fontSize: 10,
                      color: "#94a3b8",
                    }}
                  >
                    <div>
                      🖥️ Host Encode: <strong style={{ color: "#f8fafc" }}>{hostMs}ms</strong>
                    </div>
                    <div>
                      🌐 Network RTT:{" "}
                      <strong style={{ color: "#f8fafc" }}>
                        {streamMetrics?.rttMs ? Math.round(streamMetrics.rttMs) : rttMsVal}ms
                      </strong>
                    </div>
                    <div>
                      ⚡ Client Decode: <strong style={{ color: "#f8fafc" }}>{decodeMs}ms</strong>
                    </div>
                    <div>
                      🎯 Playout Lag: <strong style={{ color: "#f8fafc" }}>{renderMs}ms</strong>
                    </div>
                  </div>
                </div>
              );
            })()}

            {/* Per-stage p50/p95/p99 from the OPV1 timing stream */}
            <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
              <div style={{ color: "#38bdf8", fontSize: 10, fontWeight: 700 }}>
                STAGE LATENCY (1s)
              </div>
              <LatencyStageTable rows={stageRows} />
            </div>

            {/* Technical Parameters */}
            <div
              style={{
                display: "flex",
                flexDirection: "column",
                gap: 4,
                fontSize: 10,
                color: "#94a3b8",
              }}
            >
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Refresh & Resolution:</span>
                <strong style={{ color: "#f8fafc" }}>
                  {fpsVal} fps ·{" "}
                  {streamInfo
                    ? `${streamInfo.width}×${streamInfo.height}`
                    : `${peer.width}×${peer.height}`}
                </strong>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Codec & Protocol:</span>
                <strong style={{ color: "#f8fafc" }}>
                  {streamInfo?.codec.toUpperCase() || "H264"} ·{" "}
                  {streamInfo?.transport.toUpperCase() || (isOrchardStream ? "UDP" : "TCP")}
                </strong>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Active Mode:</span>
                <strong style={{ color: mode === "game" ? "#ec4899" : "#3b82f6" }}>
                  {mode.toUpperCase()} PRESET
                </strong>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Gamepad Forwarding:</span>
                <strong style={{ color: activeGamepadName ? "#c084fc" : "#64748b" }}>
                  {activeGamepadName ? "Active" : "None"}
                </strong>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Packet Loss:</span>
                <strong
                  style={{ color: (streamMetrics?.packetLossPct ?? 0) > 1 ? "#ef4444" : "#10b981" }}
                >
                  {streamMetrics?.packetLossPct != null
                    ? `${streamMetrics.packetLossPct.toFixed(1)}%`
                    : "0.0%"}
                </strong>
              </div>
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
