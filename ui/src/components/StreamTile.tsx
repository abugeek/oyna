import { useCallback, useEffect, useRef, useState, type FC } from "react";
import { Channel } from "@tauri-apps/api/core";
import { probeOpusDecoder } from "../lib/opusAudio";
import { TileOpusPlayer } from "../lib/tileAudio";
import type { OynaStreamInfo, SetOynaAudioArgs } from "../types/ipc";
import { ipc, onIpcEvent, warnOnReject } from "../lib/ipc";
import { useI18n } from "../design/i18n";

const VIDEO_MESSAGE_KIND = 1;
const CODEC_H264 = 1;
const CODEC_MASK_H264 = 1;
const MAX_RECONNECTS = 8;
const MAX_QUEUED_FRAMES = 4;

type TileStatus = "connecting" | "live" | "reconnecting" | "error";

export interface StreamTileProps {
  /** Unique stream id; also the key the backend keeps the connection under. */
  streamId: string;
  name: string;
  host: string;
  port: number;
  /** Pairing code for paired hosts. Kept in memory only. */
  pairingCode?: string;
  focused: boolean;
  onFocus: () => void;
  onClose: () => void;
}

function avcCodec(width: number, height: number, fps: number): string {
  const macroblocksPerSecond = Math.ceil(width / 16) * Math.ceil(height / 16) * fps;
  if (macroblocksPerSecond > 983_040) return "avc1.640034";
  if (macroblocksPerSecond > 589_824) return "avc1.640033";
  if (macroblocksPerSecond > 245_760) return "avc1.64002a";
  return "avc1.64001f";
}

const clampU16 = (value: number) => Math.max(0, Math.min(65_535, Math.round(value)));

/**
 * One OynaStream host shown as a tile. Decodes H.264 with WebCodecs,
 * forwards pointer and keyboard input while focused, and reconnects on its
 * own after the host drops the stream.
 */
export const StreamTile: FC<StreamTileProps> = ({
  streamId,
  name,
  host,
  port,
  pairingCode,
  focused,
  onFocus,
  onClose,
}) => {
  const { t } = useI18n();
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const sizeRef = useRef({ width: 1920, height: 1080 });
  const buttonsRef = useRef(0);
  // Keys currently held on the host, by DOM code, with the character sent on
  // key-down. Key-up must repeat that character: with Shift released first the
  // browser reports "1" for a key that went down as "!", and the host would
  // never see the original key come up.
  const heldKeysRef = useRef(new Map<string, string | null>());
  const [status, setStatus] = useState<TileStatus>("connecting");
  const [message, setMessage] = useState<string>("");
  const [info, setInfo] = useState<OynaStreamInfo | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [audioOn, setAudioOn] = useState(false);
  const [audioAvailable, setAudioAvailable] = useState(false);
  const [paused, setPaused] = useState(false);
  const takeoverPendingRef = useRef(false);
  const hostNoticeRef = useRef("");
  const audioOnRef = useRef(false);
  const playerRef = useRef<TileOpusPlayer | null>(null);

  // Everything the connect closure needs, so reconnecting never re-subscribes.
  const aliveRef = useRef(true);
  const decoderRef = useRef<VideoDecoder | null>(null);
  const queueRef = useRef<VideoFrame[]>([]);
  const drawRequestedRef = useRef(false);
  const reconnectsRef = useRef(0);
  const reconnectTimerRef = useRef<number | undefined>(undefined);
  const connectRef = useRef<() => Promise<void>>(async () => {});
  // Connects and disconnects for one stream id must never overlap: a late
  // disconnect would otherwise tear down the connection that replaced it.
  const chainRef = useRef<Promise<void>>(Promise.resolve());
  const runSerial = useCallback((task: () => Promise<void>) => {
    chainRef.current = chainRef.current.then(task).catch((error: unknown) => {
      console.warn("stream task failed", error);
    });
  }, []);

  const requestAudio = useCallback(
    (enabled: boolean) => {
      const args: SetOynaAudioArgs = { enabled, opus: true };
      void ipc("set_oyna_audio", { ...args, streamId }).catch((error: unknown) => {
        console.warn(`stream ${streamId} audio request failed`, error);
      });
    },
    [streamId],
  );

  const toggleAudio = useCallback(() => {
    if (audioOnRef.current) {
      audioOnRef.current = false;
      setAudioOn(false);
      requestAudio(false);
      playerRef.current?.close();
      playerRef.current = null;
      return;
    }
    const player = new TileOpusPlayer();
    player.start();
    playerRef.current = player;
    audioOnRef.current = true;
    setAudioOn(true);
    requestAudio(true);
  }, [requestAudio]);

  const togglePause = useCallback(async () => {
    const next = !paused;
    try {
      await ipc("set_oyna_paused", { paused: next, streamId });
      setPaused(next);
    } catch (error: unknown) {
      console.warn(`stream ${streamId} pause request failed`, error);
    }
  }, [paused, streamId]);

  useEffect(() => {
    let cancelled = false;
    void probeOpusDecoder().then((supported) => {
      if (!cancelled) {
        setAudioAvailable(supported);
      }
    });
    return () => {
      cancelled = true;
      playerRef.current?.close();
      playerRef.current = null;
    };
  }, []);

  const drawLatest = useCallback(() => {
    drawRequestedRef.current = false;
    const canvas = canvasRef.current;
    const queue = queueRef.current;
    const frame = queue.pop();
    for (const stale of queue.splice(0)) {
      stale.close();
    }
    if (!frame) {
      return;
    }
    if (canvas) {
      if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
        canvas.width = frame.displayWidth;
        canvas.height = frame.displayHeight;
      }
      canvas.getContext("2d")?.drawImage(frame, 0, 0);
    }
    frame.close();
  }, []);

  const closeDecoder = useCallback(() => {
    const decoder = decoderRef.current;
    decoderRef.current = null;
    if (decoder && decoder.state !== "closed") {
      try {
        decoder.close();
      } catch (error: unknown) {
        console.warn("decoder close failed", error);
      }
    }
    for (const frame of queueRef.current.splice(0)) {
      frame.close();
    }
  }, []);

  const scheduleReconnect = useCallback(
    (reason: string) => {
      if (!aliveRef.current) {
        return;
      }
      if (reconnectsRef.current >= MAX_RECONNECTS) {
        setStatus("error");
        setMessage(`${reason}. Gave up after ${MAX_RECONNECTS} attempts.`);
        return;
      }
      reconnectsRef.current += 1;
      const delayMs = Math.min(10_000, 500 * 2 ** (reconnectsRef.current - 1));
      setAttempt(reconnectsRef.current);
      setPaused(false);
      setStatus("reconnecting");
      setMessage(`${reason}. Reconnecting (${reconnectsRef.current}/${MAX_RECONNECTS})…`);
      window.clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = window.setTimeout(() => {
        runSerial(() => connectRef.current());
      }, delayMs);
    },
    [runSerial],
  );

  const connect = useCallback(async () => {
    if (!aliveRef.current) {
      return;
    }
    closeDecoder();
    if (typeof VideoDecoder === "undefined") {
      setStatus("error");
      setMessage("This WebView cannot decode video (WebCodecs missing).");
      return;
    }
    const decoder = new VideoDecoder({
      output: (frame) => {
        const queue = queueRef.current;
        queue.push(frame);
        while (queue.length > MAX_QUEUED_FRAMES) {
          queue.shift()?.close();
        }
        if (!drawRequestedRef.current) {
          drawRequestedRef.current = true;
          requestAnimationFrame(drawLatest);
        }
      },
      error: (error) => {
        console.warn(`stream ${streamId} decoder error`, error);
        void ipc("request_oyna_keyframe", { streamId }).catch(
          warnOnReject("request_oyna_keyframe"),
        );
      },
    });
    decoderRef.current = decoder;
    let needKeyframe = true;

    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (buffer: ArrayBuffer) => {
      const bytes = new Uint8Array(buffer);
      if (playerRef.current?.handle(bytes)) {
        return;
      }
      if (bytes.length >= 4 && bytes[0] === 4) {
        // NOTICE_MESSAGE_KIND (Phase 2 D9 / SC3)
        const text = new TextDecoder().decode(bytes.subarray(4));
        hostNoticeRef.current = text;
        return;
      }
      if (bytes[0] !== VIDEO_MESSAGE_KIND || bytes.length < 13) {
        return;
      }
      const active = decoderRef.current;
      if (!active || active !== decoder || active.state !== "configured") {
        return;
      }
      const keyframe = ((bytes[1] ?? 0) & 1) !== 0;
      if (needKeyframe && !keyframe) {
        return;
      }
      needKeyframe = false;
      const view = new DataView(buffer);
      try {
        active.decode(
          new EncodedVideoChunk({
            type: keyframe ? "key" : "delta",
            timestamp: Number(view.getBigUint64(4, false)),
            data: bytes.subarray(12),
          }),
        );
      } catch (error: unknown) {
        console.warn(`stream ${streamId} decode failed`, error);
        needKeyframe = true;
        void ipc("request_oyna_keyframe", { streamId }).catch(
          warnOnReject("request_oyna_keyframe"),
        );
      }
    };

    try {
      const result = await ipc("connect_oyna_stream", {
        host,
        port,
        width: 1280,
        height: 720,
        fps: 60,
        bitrateKbps: 8_000,
        codec: CODEC_H264,
        codecMask: CODEC_MASK_H264,
        quality: 72,
        matchRefresh: false,
        transport: "udp",
        pairingKey: pairingCode?.trim() ? pairingCode.trim() : null,
        takeover: takeoverPendingRef.current,
        streamId,
        onFrame: channel,
      });
      if (!aliveRef.current) {
        // Unmounted while connecting; the queued cleanup disconnects the stream.
        return;
      }
      decoder.configure({
        codec: avcCodec(result.width, result.height, result.fps),
        optimizeForLatency: true,
        hardwareAcceleration: "prefer-hardware",
      });
      // Windows hosts take pointer positions in desktop points, macOS hosts in
      // video pixels; the handshake says which.
      sizeRef.current = result.pointerInPoints
        ? { width: result.pointWidth, height: result.pointHeight }
        : { width: result.width, height: result.height };
      reconnectsRef.current = 0;
      setAttempt(0);
      setPaused(false);
      takeoverPendingRef.current = false;
      hostNoticeRef.current = "";
      setInfo(result);
      setStatus("live");
      setMessage("");
      void ipc("request_oyna_keyframe", { streamId }).catch(warnOnReject("request_oyna_keyframe"));
      if (audioOnRef.current) {
        requestAudio(true);
      }
    } catch (error: unknown) {
      closeDecoder();
      if (!aliveRef.current) {
        return;
      }
      const reason = String(error);
      // A busy host (which is also how a refused viewer is reported) or a bad
      // pairing code will not change in a few seconds. Network errors such as
      // "connection refused" while a host restarts are retried.
      if (
        reconnectsRef.current > 0 &&
        !/already streaming|rejected the request|pairing/i.test(reason)
      ) {
        scheduleReconnect(reason);
        return;
      }
      setStatus("error");
      setMessage(reason);
    }
  }, [
    closeDecoder,
    drawLatest,
    host,
    pairingCode,
    port,
    requestAudio,
    scheduleReconnect,
    streamId,
  ]);

  useEffect(() => {
    connectRef.current = connect;
  }, [connect]);

  // Connect on mount, tear down on unmount.
  useEffect(() => {
    aliveRef.current = true;
    reconnectsRef.current = 0;
    runSerial(() => connectRef.current());
    return () => {
      aliveRef.current = false;
      window.clearTimeout(reconnectTimerRef.current);
      closeDecoder();
      runSerial(() => ipc("disconnect_oyna_stream", { streamId }));
    };
  }, [closeDecoder, runSerial, streamId]);

  // The host or network dropped this stream: retry with backoff.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    onIpcEvent("oyna-stream-closed", (event) => {
      if (event.payload !== streamId || !aliveRef.current) {
        return;
      }
      closeDecoder();
      const notice = hostNoticeRef.current;
      if (notice.toLowerCase().includes("taken over")) {
        setStatus("error");
        setMessage(notice);
        return;
      }
      reconnectsRef.current = Math.max(reconnectsRef.current, 0);
      scheduleReconnect("The host closed the stream");
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch((error: unknown) => {
        console.warn("stream-closed listener failed", error);
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [closeDecoder, scheduleReconnect, streamId]);

  // Pointer and keyboard input go to the tile that has focus.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || status !== "live" || !focused) {
      return;
    }
    const send = (x: number, y: number, buttons: number, action: number, sy = 0) => {
      void ipc("send_oyna_pointer", {
        x,
        y,
        buttons,
        action,
        scrollX: 0,
        scrollY: sy,
        streamId,
      }).catch(warnOnReject("send_oyna_pointer"));
    };
    const toFramebuffer = (event: { clientX: number; clientY: number }) => {
      const rect = canvas.getBoundingClientRect();
      return {
        x: clampU16(
          ((event.clientX - rect.left) / Math.max(1, rect.width)) * sizeRef.current.width,
        ),
        y: clampU16(
          ((event.clientY - rect.top) / Math.max(1, rect.height)) * sizeRef.current.height,
        ),
      };
    };
    const buttonBit = (button: number) =>
      button === 0 ? 1 : button === 2 ? 2 : button === 1 ? 4 : 0;

    const onMove = (event: PointerEvent) => {
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 0);
    };
    const onDown = (event: PointerEvent) => {
      event.preventDefault();
      canvas.focus();
      const bit = buttonBit(event.button);
      if (!bit) return;
      buttonsRef.current |= bit;
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 1);
      canvas.setPointerCapture(event.pointerId);
    };
    const onUp = (event: PointerEvent) => {
      const bit = buttonBit(event.button);
      if (!bit) return;
      buttonsRef.current &= ~bit;
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 2);
      if (canvas.hasPointerCapture(event.pointerId)) {
        canvas.releasePointerCapture(event.pointerId);
      }
    };
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 3, event.deltaY > 0 ? -120 : 120);
    };
    const onContextMenu = (event: MouseEvent) => event.preventDefault();
    const held = heldKeysRef.current;
    const sendKey = (domCode: string, keyChar: string | null, down: boolean) => {
      void ipc("send_oyna_key", { domCode, keyChar, down, streamId }).catch(
        warnOnReject("send_oyna_key"),
      );
    };
    const releaseAllKeys = () => {
      for (const [domCode, keyChar] of held) {
        sendKey(domCode, keyChar, false);
      }
      held.clear();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "F5" || event.key === "F12") return;
      event.preventDefault();
      const keyChar = event.key.length === 1 ? event.key : null;
      // Auto-repeat re-sends the same character; only the first press records it.
      if (!held.has(event.code)) {
        held.set(event.code, keyChar);
      }
      sendKey(event.code, held.get(event.code) ?? keyChar, true);
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.key === "F5" || event.key === "F12") return;
      event.preventDefault();
      if (!held.has(event.code)) {
        // Released without a recorded press (focus arrived mid-press): nothing to undo.
        return;
      }
      sendKey(event.code, held.get(event.code) ?? null, false);
      held.delete(event.code);
    };
    const onBlur = () => {
      releaseAllKeys();
      if (buttonsRef.current !== 0) {
        buttonsRef.current = 0;
        send(0, 0, 0, 2);
      }
    };

    canvas.addEventListener("pointermove", onMove);
    canvas.addEventListener("pointerdown", onDown);
    canvas.addEventListener("pointerup", onUp);
    canvas.addEventListener("wheel", onWheel, { passive: false });
    canvas.addEventListener("contextmenu", onContextMenu);
    canvas.addEventListener("keydown", onKeyDown);
    canvas.addEventListener("keyup", onKeyUp);
    canvas.addEventListener("blur", onBlur);
    canvas.focus();
    return () => {
      canvas.removeEventListener("pointermove", onMove);
      canvas.removeEventListener("pointerdown", onDown);
      canvas.removeEventListener("pointerup", onUp);
      canvas.removeEventListener("wheel", onWheel);
      canvas.removeEventListener("contextmenu", onContextMenu);
      canvas.removeEventListener("keydown", onKeyDown);
      canvas.removeEventListener("keyup", onKeyUp);
      canvas.removeEventListener("blur", onBlur);
      releaseAllKeys();
    };
  }, [focused, status, streamId]);

  const retry = () => {
    reconnectsRef.current = 0;
    setAttempt(0);
    setStatus("connecting");
    setMessage("");
    runSerial(() => connectRef.current());
  };

  return (
    <div
      onMouseDown={onFocus}
      style={{
        position: "relative",
        width: "100%",
        height: "100%",
        minHeight: 0,
        background: "#05070c",
        border: focused ? "2px solid #3b82f6" : "2px solid #1f2937",
        borderRadius: 8,
        overflow: "hidden",
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
      }}
    >
      <canvas
        ref={canvasRef}
        tabIndex={0}
        style={{ maxWidth: "100%", maxHeight: "100%", outline: "none", objectFit: "contain" }}
      />
      <div
        style={{
          position: "absolute",
          top: 6,
          left: 8,
          right: 8,
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          pointerEvents: "none",
          fontSize: 11,
          color: "#e5e7eb",
          textShadow: "0 1px 2px #000",
        }}
      >
        <span title="Tiles decode H.264 only. Open the host full-screen for HEVC or AV1.">
          {name}
          {info ? ` · ${info.width}×${info.height}@${info.fps} ${info.transport} · H.264` : ""}
        </span>
        <span style={{ display: "flex", gap: 4 }}>
          {audioAvailable && status === "live" && (
            <button
              onClick={(event) => {
                event.stopPropagation();
                toggleAudio();
              }}
              style={{
                pointerEvents: "auto",
                background: audioOn ? "rgba(37,99,235,0.8)" : "rgba(0,0,0,0.45)",
                color: "#e5e7eb",
                border: "none",
                borderRadius: 4,
                cursor: "pointer",
                padding: "1px 7px",
              }}
              title={audioOn ? t.session.muteHost : t.session.playHostAudio}
            >
              {audioOn ? "🔊" : "🔇"}
            </button>
          )}
          {status === "live" && (
            <button
              onClick={(event) => {
                event.stopPropagation();
                void togglePause();
              }}
              style={{
                pointerEvents: "auto",
                background: paused ? "rgba(202, 138, 4, 0.85)" : "rgba(0,0,0,0.45)",
                color: "#e5e7eb",
                border: "none",
                borderRadius: 4,
                cursor: "pointer",
                padding: "1px 7px",
              }}
              title={paused ? t.session.resumeHost : t.session.pauseHost}
            >
              {paused ? "▶" : "⏸"}
            </button>
          )}
          <button
            onClick={(event) => {
              event.stopPropagation();
              onClose();
            }}
            style={{
              pointerEvents: "auto",
              background: "rgba(0,0,0,0.45)",
              color: "#e5e7eb",
              border: "none",
              borderRadius: 4,
              cursor: "pointer",
              padding: "1px 7px",
            }}
            title={t.session.closeStream}
          >
            ×
          </button>
        </span>
      </div>
      {status === "live" && paused && (
        <div
          style={{
            position: "absolute",
            top: "50%",
            left: "50%",
            transform: "translate(-50%, -50%)",
            padding: "8px 16px",
            borderRadius: 8,
            background: "rgba(15, 23, 42, 0.85)",
            border: "1px solid #ca8a04",
            color: "#fef08a",
            fontSize: 13,
            fontWeight: 600,
            display: "flex",
            alignItems: "center",
            gap: 6,
            pointerEvents: "none",
            boxShadow: "0 4px 16px rgba(0,0,0,0.5)",
          }}
        >
          <span>⏸</span>
          <span>{t.session.streamPaused}</span>
        </div>
      )}
      {status !== "live" && (
        <div
          style={{
            position: "absolute",
            inset: 0,
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            justifyContent: "center",
            gap: 10,
            background: "rgba(5,7,12,0.78)",
            color: "#d1d5db",
            fontSize: 13,
            textAlign: "center",
            padding: 16,
          }}
        >
          <div>
            {status === "connecting" && t.devices.connecting}
            {status === "reconnecting" && `${t.session.reconnectingAttempt} ${attempt})`}
            {status === "error" && t.session.failedToStream}
          </div>
          {message && (
            <div style={{ fontSize: 11, color: "#9ca3af", maxWidth: 360 }}>{message}</div>
          )}
          {status === "error" &&
            (() => {
              if (message.toLowerCase().includes("taken over")) {
                return (
                  <button
                    onClick={() => {
                      takeoverPendingRef.current = true;
                      retry();
                    }}
                    style={{
                      padding: "6px 14px",
                      background: "#ca8a04",
                      color: "#000",
                      fontWeight: 600,
                      border: "none",
                      borderRadius: 6,
                      cursor: "pointer",
                    }}
                  >
                    {t.session.takeBack}
                  </button>
                );
              }
              if (message.toLowerCase().includes("in use by")) {
                return (
                  <button
                    onClick={() => {
                      takeoverPendingRef.current = true;
                      retry();
                    }}
                    style={{
                      padding: "6px 14px",
                      background: "#2563eb",
                      color: "#fff",
                      fontWeight: 600,
                      border: "none",
                      borderRadius: 6,
                      cursor: "pointer",
                    }}
                  >
                    {t.session.moveHere}
                  </button>
                );
              }
              return (
                <button
                  onClick={retry}
                  style={{
                    padding: "6px 14px",
                    background: "#2563eb",
                    color: "#fff",
                    border: "none",
                    borderRadius: 6,
                    cursor: "pointer",
                  }}
                >
                  {t.session.retry}
                </button>
              );
            })()}
        </div>
      )}
    </div>
  );
};
