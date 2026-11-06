import { AudioIcon, FullscreenIcon } from "../design/icons";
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
import type { PeerDevice, OynaStreamInfo, StreamMetrics } from "../types/ipc";
import { ipc, onIpcEvent, warnOnReject } from "../lib/ipc";
import { explainConnectError } from "../lib/connectError";
import { useI18n } from "../design/i18n";

export type StreamMode = "desk" | "game";

export interface UnifiedStreamPlayerProps {
  peer: PeerDevice;
  streamId?: string;
  pairingCode?: string;
  /** Request one-off access to an untrusted host; nothing is stored. */
  oneOff?: boolean;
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
  oneOff = false,
  focused = true,
  onFocus,
  onClose,
  onToggleFullscreen,
  isFullscreen = false,
}) => {
  const { t } = useI18n();
  const streamId = propStreamId || peer.id;

  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  // Stream Player State
  const [mode, setMode] = useState<StreamMode>("desk");
  const [status, setStatus] = useState<"connecting" | "live" | "reconnecting" | "error">(
    "connecting",
  );
  const [statusMessage, setStatusMessage] = useState<string>("");
  const [attempt, setAttempt] = useState(0);
  const [streamInfo, setStreamInfo] = useState<OynaStreamInfo | null>(null);
  const [showHud, setShowHud] = useState(false);
  const [isPointerLocked, setIsPointerLocked] = useState(false);
  const [paused, setPaused] = useState(false);
  const [hostNotice, setHostNotice] = useState<string>("");
  const takeoverPendingRef = useRef(false);
  const hostNoticeRef = useRef("");

  // Telemetry
  const [fpsVal, setFpsVal] = useState(0);
  const [rttMsVal, setRttMsVal] = useState(0);
  const [decodeLatencyMs, setDecodeLatencyMs] = useState<number | null>(null);
  const [streamMetrics, setStreamMetrics] = useState<StreamMetrics | null>(null);
  const decodeStartTimeRef = useRef<number>(0);
  const frameCountRef = useRef(0);
  const lastFpsTimeRef = useRef(0);

  // Audio State
  const [audioEnabled, setAudioEnabled] = useState(false);
  const [audioSupported, setAudioSupported] = useState(false);
  const audioEnabledRef = useRef(false);
  const audioPlayerRef = useRef<TileOpusPlayer | null>(null);

  // OynaStream Decoding Refs
  const decoderRef = useRef<VideoDecoder | null>(null);
  const decoderReadyRef = useRef(false);
  const pendingEncodedRef = useRef<
    Array<{ timestamp: number; keyframe: boolean; data: Uint8Array }>
  >([]);
  const heldKeysRef = useRef(new Map<string, string | null>());
  const buttonsRef = useRef(0);
  const lastPointerRef = useRef({ x: 0, y: 0 });
  const streamInfoRef = useRef<OynaStreamInfo | null>(null);
  const pendingFrameRef = useRef<VideoFrame | null>(null);
  const rafScheduledRef = useRef(false);
  // Preserve connection/teardown order across effect restarts and StrictMode.
  const connectionChainRef = useRef<Promise<unknown>>(Promise.resolve());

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
    frame.close();
  }, []);

  // Live Mode Switching (Desk Mode: crisp text / Game Mode: 120fps low latency)
  const toggleMode = useCallback(() => {
    setMode((prev) => {
      const next = prev === "desk" ? "game" : "desk";
      const targetBitrate = next === "game" ? 80_000 : 50_000;
      void ipc("set_oyna_bitrate", { bitrateKbps: targetBitrate, streamId }).catch(
        warnOnReject("set_bitrate"),
      );
      return next;
    });
  }, [streamId]);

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
      void ipc("set_oyna_audio", { enabled: false, opus: true, streamId }).catch(
        warnOnReject("audio_off"),
      );
    } else {
      const player = new TileOpusPlayer();
      player.start();
      audioPlayerRef.current = player;
      audioEnabledRef.current = true;
      setAudioEnabled(true);
      void ipc("set_oyna_audio", { enabled: true, opus: true, streamId }).catch(
        warnOnReject("audio_on"),
      );
    }
  }, [streamId]);

  const togglePause = useCallback(async () => {
    const next = !paused;
    try {
      await ipc("set_oyna_paused", { paused: next, streamId });
      setPaused(next);
    } catch (error: unknown) {
      console.warn(`stream ${streamId} pause request failed`, error);
    }
  }, [paused, streamId]);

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

  // Gamepad API Polling (active when focused)
  useEffect(() => {
    if (!focused) {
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
          void ipc("send_oyna_gamepad", {
            id: found.index,
            buttons: buttonsMask,
            leftTrigger,
            rightTrigger,
            leftStickX,
            leftStickY,
            rightStickX,
            rightStickY,
            streamId,
          }).catch(warnOnReject("oyna_gamepad"));
        }
      } else if (activeGamepadName) {
        setActiveGamepadName(null);
      }

      animId = requestAnimationFrame(pollGamepad);
    };

    animId = requestAnimationFrame(pollGamepad);
    return () => cancelAnimationFrame(animId);
  }, [focused, streamId, activeGamepadName]);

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
      }
      ipc("get_oyna_stream_metrics", { streamId })
        .then((m) => {
          if (m) {
            setStreamMetrics(m);
            if (m.rttMs) setRttMsVal(Math.round(m.rttMs));
          }
        })
        .catch(warnOnReject("get_oyna_stream_metrics"));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [streamId]);

  // Handle OynaStream Setup
  useEffect(() => {
    let cancelled = false;

    const frameChannel = new Channel<ArrayBuffer>();
    frameChannel.onmessage = (buffer) => {
      if (cancelled) return;
      const data = new Uint8Array(buffer);
      if (audioPlayerRef.current?.handle(data)) {
        return;
      }
      if (data.length >= 4 && data[0] === 4) {
        // NOTICE_MESSAGE_KIND (Phase 2 D9 / SC3)
        const text = new TextDecoder().decode(data.subarray(4));
        hostNoticeRef.current = text;
        setHostNotice(text);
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
        void ipc("request_oyna_keyframe", { streamId }).catch(warnOnReject("keyframe"));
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
            setDecodeLatencyMs(Math.round(diff * 10) / 10);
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
          void ipc("request_oyna_keyframe", { streamId }).catch(warnOnReject("keyframe"));
        },
      });
    }

    // Initiate Connection
    const connection = connectionChainRef.current.then(() => {
      if (cancelled) return;
      return ipc("connect_oyna_stream", {
        host: peer.host,
        port: peer.port,
        streamId,
        pairingKey: pairingCode || null,
        oneOff,
        takeover: takeoverPendingRef.current,
        fps: 120,
        transport: "udp",
        onFrame: frameChannel,
      });
    });
    connectionChainRef.current = connection.catch(warnOnReject("connect_oyna_stream"));
    void connection
      .then((info) => {
        if (cancelled || !info) return;
        setStreamInfo(info);
        streamInfoRef.current = info;
        setPaused(false);
        takeoverPendingRef.current = false;
        hostNoticeRef.current = "";
        setHostNotice("");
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

    let unlistenClosed: (() => void) | undefined;
    onIpcEvent("oyna-stream-closed", (event) => {
      if (event.payload === streamId && !cancelled) {
        setStatus("error");
        setStatusMessage(hostNoticeRef.current || "The host closed the stream");
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenClosed = fn;
      })
      .catch((err: unknown) => console.warn("oyna-stream-closed listener error:", err));

    return () => {
      cancelled = true;
      unlistenClosed?.();
      decoderReadyRef.current = false;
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
      connectionChainRef.current = connectionChainRef.current
        .then(() => ipc("disconnect_oyna_stream", { streamId }))
        .catch(warnOnReject("disconnect"));
    };
  }, [peer.host, peer.port, streamId, pairingCode, oneOff, renderPendingFrame, attempt]);

  const releaseInput = useCallback(() => {
    for (const [domCode, keyChar] of heldKeysRef.current) {
      void ipc("send_oyna_key", { domCode, keyChar, down: false, streamId }).catch(
        warnOnReject("release_key"),
      );
    }
    heldKeysRef.current.clear();
    if (buttonsRef.current) {
      buttonsRef.current = 0;
      void ipc("send_oyna_pointer", {
        ...lastPointerRef.current,
        buttons: 0,
        action: 2,
        scrollX: 0,
        scrollY: 0,
        streamId,
      }).catch(warnOnReject("release_pointer"));
    }
    if (document.pointerLockElement === canvasRef.current) {
      document.exitPointerLock();
      void ipc("set_viewport_capture_active", { active: false }).catch(
        warnOnReject("release_capture"),
      );
    }
  }, [streamId]);
  useEffect(() => {
    if (!focused) releaseInput();
  }, [focused, releaseInput]);
  useEffect(() => {
    window.addEventListener("blur", releaseInput);
    return () => {
      window.removeEventListener("blur", releaseInput);
      releaseInput();
    };
  }, [releaseInput]);

  // Input Handling: Pointer
  const handlePointerDown = (e: ReactMouseEvent<HTMLCanvasElement>) => {
    onFocus?.();
    if (mode === "game" && !isPointerLocked) {
      canvasRef.current?.requestPointerLock();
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
      // Relative movement for gaming (action 4 in OynaStream protocol)
      void ipc("send_oyna_pointer", {
        x: e.movementX & 0xffff,
        y: e.movementY & 0xffff,
        buttons: buttonsRef.current,
        action: 4, // Relative Move
        scrollX: 0,
        scrollY: 0,
        streamId,
      }).catch(warnOnReject("oyna_pointer_rel"));
      return;
    }

    sendPointer(e, 0);
  };

  const pointerPosition = (clientX: number, clientY: number) => {
    const canvas = canvasRef.current;
    if (!canvas) return { x: 0, y: 0 };
    const rect = canvas.getBoundingClientRect();
    // object-fit: contain can letterbox inside the canvas element's bounds.
    const scale = Math.min(rect.width / canvas.width, rect.height / canvas.height) || 1;
    const left = rect.left + (rect.width - canvas.width * scale) / 2;
    const top = rect.top + (rect.height - canvas.height * scale) / 2;
    const info = streamInfoRef.current;
    const width = info?.pointerInPoints ? info.pointWidth : canvas.width;
    const height = info?.pointerInPoints ? info.pointHeight : canvas.height;
    return {
      x: clampU16(
        Math.min(1, Math.max(0, (clientX - left) / (canvas.width * scale))) * (width - 1),
      ),
      y: clampU16(
        Math.min(1, Math.max(0, (clientY - top) / (canvas.height * scale))) * (height - 1),
      ),
    };
  };

  const sendPointer = (e: ReactMouseEvent<HTMLCanvasElement>, action: number) => {
    const { x, y } = pointerPosition(e.clientX, e.clientY);
    lastPointerRef.current = { x, y };

    void ipc("send_oyna_pointer", {
      x,
      y,
      buttons: buttonsRef.current,
      action,
      scrollX: 0,
      scrollY: 0,
      streamId,
    }).catch(warnOnReject("oyna_pointer"));
  };

  const handleWheel = (e: ReactWheelEvent<HTMLCanvasElement>) => {
    const { x, y } = pointerPosition(e.clientX, e.clientY);
    lastPointerRef.current = { x, y };

    void ipc("send_oyna_pointer", {
      x,
      y,
      buttons: buttonsRef.current,
      action: 0,
      scrollX: e.deltaX,
      scrollY: -e.deltaY,
      streamId,
    }).catch(warnOnReject("oyna_wheel"));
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
    heldKeysRef.current.set(e.code, e.key.length === 1 ? e.key : null);
    void ipc("send_oyna_key", {
      domCode: e.code,
      keyChar: e.key.length === 1 ? e.key : null,
      down: true,
      streamId,
    }).catch(warnOnReject("oyna_key_down"));
  };

  const handleKeyUp = (e: ReactKeyboardEvent) => {
    const prevChar = heldKeysRef.current.get(e.code) ?? (e.key.length === 1 ? e.key : null);
    heldKeysRef.current.delete(e.code);
    void ipc("send_oyna_key", {
      domCode: e.code,
      keyChar: prevChar,
      down: false,
      streamId,
    }).catch(warnOnReject("oyna_key_up"));
  };

  return (
    <div
      ref={containerRef}
      tabIndex={0}
      onFocus={onFocus}
      onKeyDown={handleKeyDown}
      onKeyUp={handleKeyUp}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) releaseInput();
      }}
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        background: "#080b12",
        overflow: "hidden",
        display: "flex",
        flexDirection: "column",
        outline: focused ? "1px solid var(--accent)" : "none",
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
              border: "1px solid var(--border)",
              color: "#e2e8f0",
              fontSize: 12,
              fontWeight: 600,
            }}
          >
            {peer.osKind === "macos" ? "" : peer.osKind === "windows" ? "" : ""} {peer.name}
          </span>

          {/* Mode Switcher */}
          <button
            onClick={toggleMode}
            style={{
              padding: "4px 12px",
              borderRadius: 6,
              border: "1px solid",
              borderColor: mode === "game" ? "var(--accent)" : "var(--accent)",
              background: mode === "game" ? "rgba(236, 72, 153, 0.25)" : "rgba(59, 130, 246, 0.2)",
              color: mode === "game" ? "var(--accent)" : "var(--accent)",
              fontSize: 11,
              fontWeight: 700,
              cursor: "pointer",

              display: "flex",
              alignItems: "center",
              gap: 5,
            }}
            title={mode === "desk" ? t.hud.gameMode : t.hud.deskMode}
          >
            <span>{mode === "game" ? t.hud.gameMode : t.hud.deskMode}</span>
          </button>

          {/* Live Resolution & Latency Badge */}
          <span
            style={{
              padding: "3px 8px",
              borderRadius: 6,
              background: "rgba(15, 23, 42, 0.8)",
              border: "1px solid #1e293b",
              color: "var(--text-secondary)",
              fontSize: 11,
              fontFamily: "monospace",
            }}
          >
            {streamInfo
              ? `${streamInfo.width}×${streamInfo.height} · ${streamInfo.codec.toUpperCase()}`
              : `${peer.width}×${peer.height}`}
            {rttMsVal > 0 ? ` · ${rttMsVal}ms` : ""}
            {fpsVal > 0 ? ` · ${fpsVal} received frames/s` : ""}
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
              title={`${t.hud.activeController}: ${activeGamepadName}`}
            >
              {t.hud.activeController}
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
                border: audioEnabled ? "1px solid var(--accent)" : "1px solid var(--border)",
                color: audioEnabled ? "#34d399" : "var(--text-secondary)",
                fontSize: 12,
                cursor: "pointer",
              }}
              aria-label={t.hud.audio}
              aria-pressed={audioEnabled}
              title={t.hud.audio}
            >
              <AudioIcon muted={!audioEnabled} />
            </button>
          )}

          {/* Stats HUD toggle */}
          <button
            onClick={() => setShowHud(!showHud)}
            style={{
              padding: "4px 8px",
              borderRadius: 6,
              background: showHud ? "rgba(59, 130, 246, 0.25)" : "rgba(15, 23, 42, 0.8)",
              border: showHud ? "1px solid var(--accent)" : "1px solid var(--border)",
              color: showHud ? "#93c5fd" : "var(--text-secondary)",
              fontSize: 11,
              cursor: "pointer",
            }}
            title={t.hud.stats}
          >
            {t.hud.stats}
          </button>

          {/* Pause / Resume Button */}
          {status === "live" && (
            <button
              onClick={() => void togglePause()}
              style={{
                padding: "4px 8px",
                borderRadius: 6,
                background: paused ? "rgba(234, 179, 8, 0.25)" : "rgba(15, 23, 42, 0.8)",
                border: paused ? "1px solid rgba(234, 179, 8, 0.6)" : "1px solid var(--border)",
                color: paused ? "#fef08a" : "var(--text-secondary)",
                fontSize: 11,
                fontWeight: 600,
                cursor: "pointer",
              }}
              aria-label={paused ? t.hud.resume : t.hud.pause}
              aria-pressed={paused}
              title={paused ? t.session.resumeHost : t.session.pauseHost}
            >
              {paused ? `▶ ${t.hud.resume}` : `⏸ ${t.hud.pause}`}
            </button>
          )}

          {/* Fullscreen Button */}
          {onToggleFullscreen && (
            <button
              onClick={onToggleFullscreen}
              style={{
                padding: "4px 8px",
                borderRadius: 6,
                background: "rgba(15, 23, 42, 0.8)",
                border: "1px solid var(--border)",
                color: "#e2e8f0",
                fontSize: 12,
                cursor: "pointer",
              }}
              aria-label={isFullscreen ? t.hud.exitFullscreen : t.hud.toggleFullscreen}
              title={isFullscreen ? t.hud.exitFullscreen : t.hud.toggleFullscreen}
            >
              <FullscreenIcon />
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
              }}
              title={t.session.closeStream}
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
        {(() => {
          const isTakenOver =
            hostNotice.toLowerCase().includes("taken over") ||
            statusMessage.toLowerCase().includes("taken over");
          return (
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
                display:
                  status === "live" || (status === "error" && isTakenOver) ? "block" : "none",
                opacity: status === "error" && isTakenOver ? 0.25 : 1,
                filter: status === "error" && isTakenOver ? "grayscale(60%)" : undefined,
                transition: "opacity 0.3s ease",
              }}
            />
          );
        })()}

        {status === "live" && paused && (
          <div
            style={{
              position: "absolute",
              top: "50%",
              left: "50%",
              transform: "translate(-50%, -50%)",
              padding: "16px 28px",
              borderRadius: 12,
              background: "rgba(15, 23, 42, 0.88)",
              border: "1px solid #ca8a04",
              boxShadow: "0 12px 32px rgba(0, 0, 0, 0.6)",
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              gap: 10,
              zIndex: 10,
              pointerEvents: "auto",
            }}
          >
            <div
              style={{
                display: "flex",
                alignItems: "center",
                gap: 8,
                fontSize: 15,
                fontWeight: 600,
                color: "#fef08a",
              }}
            >
              <span>⏸</span>
              <span>{t.session.streamPaused}</span>
            </div>
            <p style={{ margin: 0, fontSize: 12, color: "#94a3b8", textAlign: "center" }}>
              Video transmission paused on host.
            </p>
            <button
              style={{
                background: "#ca8a04",
                color: "#000",
                fontWeight: 600,
                padding: "6px 16px",
                borderRadius: 6,
                border: "none",
                cursor: "pointer",
                fontSize: 12,
              }}
              onClick={() => void togglePause()}
            >
              ▶ {t.hud.resume}
            </button>
          </div>
        )}

        {status !== "live" && (
          <div
            style={{
              color: "var(--text-secondary)",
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
                <div>{t.devices.connecting}</div>
              </>
            )}
            {status === "error" &&
              (() => {
                const isTakenOver =
                  hostNotice.toLowerCase().includes("taken over") ||
                  statusMessage.toLowerCase().includes("taken over");
                if (isTakenOver) {
                  return (
                    <>
                      <div style={{ fontSize: 28 }}>🔁</div>
                      <div style={{ color: "#fef08a", fontWeight: 600 }}>
                        {hostNotice || statusMessage}
                      </div>
                      <div
                        style={{
                          maxWidth: 360,
                          textAlign: "center",
                          lineHeight: 1.5,
                          color: "var(--text-secondary)",
                        }}
                      >
                        {t.session.takenOverNotice}
                      </div>
                      <div style={{ display: "flex", gap: 8 }}>
                        <button
                          onClick={() => {
                            hostNoticeRef.current = "";
                            setHostNotice("");
                            setStatus("connecting");
                            setStatusMessage("");
                            takeoverPendingRef.current = true;
                            setAttempt((n) => n + 1);
                          }}
                          className="primary"
                          style={{ background: "#ca8a04", color: "#000", fontWeight: 600 }}
                        >
                          {t.session.takeBack}
                        </button>
                        <button
                          onClick={() => onClose?.()}
                          style={{
                            padding: "6px 14px",
                            background: "#1e293b",
                            color: "#fff",
                            border: "1px solid var(--border)",
                            borderRadius: 6,
                            cursor: "pointer",
                          }}
                        >
                          {t.common.close}
                        </button>
                      </div>
                    </>
                  );
                }

                const friendly = explainConnectError(statusMessage, peer.host);
                if (friendly.inUseHolder) {
                  return (
                    <>
                      <div style={{ fontSize: 28 }}>📱</div>
                      <div style={{ color: "#60a5fa", fontWeight: 600 }}>{friendly.title}</div>
                      <div
                        style={{
                          maxWidth: 360,
                          textAlign: "center",
                          lineHeight: 1.5,
                          color: "var(--text-secondary)",
                        }}
                      >
                        {friendly.hint}
                      </div>
                      <div style={{ display: "flex", gap: 8 }}>
                        <button
                          onClick={() => {
                            setStatus("connecting");
                            setStatusMessage("");
                            takeoverPendingRef.current = true;
                            setAttempt((n) => n + 1);
                          }}
                          className="primary"
                        >
                          {t.session.moveHere}
                        </button>
                        <button
                          onClick={() => onClose?.()}
                          style={{
                            padding: "6px 14px",
                            background: "#1e293b",
                            color: "#fff",
                            border: "1px solid var(--border)",
                            borderRadius: 6,
                            cursor: "pointer",
                          }}
                        >
                          {t.common.close}
                        </button>
                      </div>
                    </>
                  );
                }

                return (
                  <>
                    <div style={{ fontSize: 24 }}>⚠️</div>
                    <div style={{ color: "#f87171", fontWeight: 600 }}>{friendly.title}</div>
                    <div style={{ maxWidth: 360, textAlign: "center", lineHeight: 1.5 }}>
                      {friendly.hint}
                    </div>
                    <div style={{ display: "flex", gap: 8 }}>
                      <button
                        onClick={() => {
                          setStatus("connecting");
                          setStatusMessage("");
                          setAttempt((n) => n + 1);
                        }}
                        className="primary"
                      >
                        {t.session.tryAgain}
                      </button>
                      <button
                        onClick={() => onClose?.()}
                        style={{
                          padding: "6px 14px",
                          background: "#1e293b",
                          color: "#fff",
                          border: "1px solid var(--border)",
                          borderRadius: 6,
                          cursor: "pointer",
                        }}
                      >
                        {t.common.close}
                      </button>
                    </div>
                  </>
                );
              })()}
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
              border: "1px solid var(--border)",
              color: "var(--accent)",
              fontSize: 12,
              pointerEvents: "none",
            }}
          >
            Click canvas to capture mouse for gaming. Press Esc to release.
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
              boxShadow: "0 10px 30px rgba(0,0,0,0.8), 0 0 0 1px var(--border)",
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
                  color: "var(--accent)",
                }}
              >
                <span></span>
                <span>PERFORMANCE PROFILER</span>
              </div>
              <span style={{ fontSize: 10, color: "var(--text-muted)" }}>F3 to toggle</span>
            </div>

            {/* Estimated Glass-to-Glass Metric Card */}
            {(() => {
              const hostMs = streamMetrics ? Math.round(streamMetrics.encodeMs * 10) / 10 : null;
              const netMs = streamMetrics?.rttMs
                ? Math.round((streamMetrics.rttMs / 2) * 10) / 10
                : Math.round((rttMsVal / 2) * 10) / 10;
              const decodeMs = decodeLatencyMs;
              const totalMs =
                hostMs !== null && decodeMs !== null
                  ? Math.round((hostMs + netMs + decodeMs) * 10) / 10
                  : null;
              const gradeColor =
                totalMs === null
                  ? "var(--text-secondary)"
                  : totalMs < 16
                    ? "var(--accent)"
                    : totalMs < 30
                      ? "var(--accent)"
                      : "#f59e0b";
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
                    <span
                      style={{
                        color: "var(--text-secondary)",
                        fontSize: 10,
                        textTransform: "uppercase",
                      }}
                    >
                      Estimated encode + network + decode
                    </span>
                    <span style={{ color: gradeColor, fontWeight: 800, fontSize: 16 }}>
                      {totalMs === null ? "—" : `${totalMs} ms`}
                    </span>
                  </div>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "1fr 1fr",
                      gap: "4px 8px",
                      fontSize: 10,
                      color: "var(--text-secondary)",
                    }}
                  >
                    <div>
                      {" "}
                      Host Encode:{" "}
                      <strong style={{ color: "var(--text-primary)" }}>
                        {hostMs === null ? "—" : `${hostMs}ms`}
                      </strong>
                    </div>
                    <div>
                      {" "}
                      Network RTT:{" "}
                      <strong style={{ color: "var(--text-primary)" }}>
                        {rttMsVal > 0 ? `${rttMsVal}ms` : "Unmeasured"}
                      </strong>
                    </div>
                    <div>
                      {" "}
                      Client Decode:{" "}
                      <strong style={{ color: "var(--text-primary)" }}>
                        {streamMetrics?.mediaPath?.decodeMs != null && streamMetrics.mediaPath.decodeMs > 0
                          ? `${streamMetrics.mediaPath.decodeMs.toFixed(1)}ms (HW)`
                          : decodeMs === null ? "—" : `${decodeMs}ms`}
                      </strong>
                    </div>
                    <div>
                      {" "}
                      Display latency:{" "}
                      <strong style={{ color: "var(--text-primary)" }}>
                        {streamMetrics?.mediaPath?.presentLatencyMs != null && streamMetrics.mediaPath.presentLatencyMs > 0
                          ? `${streamMetrics.mediaPath.presentLatencyMs.toFixed(1)}ms`
                          : "Direct Flip"}
                      </strong>
                    </div>
                  </div>
                </div>
              );
            })()}

            {/* Technical Parameters */}
            <div
              style={{
                display: "flex",
                flexDirection: "column",
                gap: 4,
                fontSize: 10,
                color: "var(--text-secondary)",
              }}
            >
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Received frames / sec:</span>
                <strong style={{ color: "var(--text-primary)" }}>
                  {fpsVal} ·{" "}
                  {streamInfo
                    ? `${streamInfo.width}×${streamInfo.height}`
                    : `${peer.width}×${peer.height}`}
                </strong>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Codec & Protocol:</span>
                <strong
                  style={{ color: "var(--text-primary)" }}
                >{`${streamInfo?.codec?.toUpperCase() || "Unknown"} · ${streamInfo?.transport?.toUpperCase() || "Unknown"}`}</strong>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Active Mode:</span>
                <strong style={{ color: mode === "game" ? "var(--accent)" : "var(--accent)" }}>
                  {mode.toUpperCase()} PRESET
                </strong>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Gamepad Forwarding:</span>
                <strong style={{ color: activeGamepadName ? "#c084fc" : "var(--text-muted)" }}>
                  {activeGamepadName ? "Active" : "None"}
                </strong>
              </div>
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <span>Packet Loss:</span>
                <strong
                  style={{
                    color:
                      streamMetrics?.packetLossPct == null
                        ? "var(--text-secondary)"
                        : streamMetrics.packetLossPct > 1
                          ? "#ef4444"
                          : "var(--accent)",
                  }}
                >
                  {streamMetrics?.packetLossPct != null
                    ? `${streamMetrics.packetLossPct.toFixed(1)}%`
                    : "Unmeasured"}
                </strong>
              </div>

              {/* Hardware Media-Path Efficiency Counters (04-M7 / D11) */}
              {streamMetrics?.mediaPath && (
                <>
                  <div style={{ display: "flex", justifyContent: "space-between" }}>
                    <span>Pipeline Copies:</span>
                    <strong
                      style={{
                        color:
                          streamMetrics.mediaPath.cpuPixelBytes === 0 ? "var(--accent)" : "#f59e0b",
                      }}
                    >
                      {streamMetrics.mediaPath.cpuPixelBytes === 0
                        ? "Zero-Copy GPU (0 B CPU)"
                        : `${streamMetrics.mediaPath.cpuPixelBytes} B CPU`}
                    </strong>
                  </div>
                  <div style={{ display: "flex", justifyContent: "space-between" }}>
                    <span>GPU Copies / Waits:</span>
                    <strong style={{ color: "var(--text-primary)" }}>
                      {`${streamMetrics.mediaPath.gpuCopies} GPU · ${streamMetrics.mediaPath.blockingWaits} wait`}
                    </strong>
                  </div>
                  <div style={{ display: "flex", justifyContent: "space-between" }}>
                    <span>Dropped / Underruns:</span>
                    <strong
                      style={{
                        color:
                          streamMetrics.mediaPath.droppedFrames > 0 ||
                          streamMetrics.mediaPath.audioUnderruns > 0
                            ? "#ef4444"
                            : "var(--text-primary)",
                      }}
                    >
                      {`${streamMetrics.mediaPath.droppedFrames} frames · ${streamMetrics.mediaPath.audioUnderruns} audio`}
                    </strong>
                  </div>
                  {streamMetrics.mediaPath.presentJitterMs > 0 && (
                    <div style={{ display: "flex", justifyContent: "space-between" }}>
                      <span>Present Jitter:</span>
                      <strong style={{ color: "var(--text-primary)" }}>
                        {`${streamMetrics.mediaPath.presentJitterMs.toFixed(2)} ms`}
                      </strong>
                    </div>
                  )}
                </>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
