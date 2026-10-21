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
};

type Status = "idle" | "connecting" | "live" | "error";

const VIDEO_MESSAGE_KIND = 1;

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

function avcCodec(width: number, height: number): string {
  // The level must cover the negotiated frame size: High 4.2 tops out at
  // 1080p, 5.0 covers 1440p, and 5.1 covers 4K.
  const pixels = width * height;
  if (pixels > 2_228_224) {
    return "avc1.640033";
  }
  if (pixels > 1_048_576) {
    return "avc1.640032";
  }
  return "avc1.64002a";
}

export function StreamView({ onClose }: { onClose: () => void }) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const decoderRef = useRef<VideoDecoder | null>(null);
  const latestFrameRef = useRef<VideoFrame | null>(null);
  const buttonsRef = useRef(0);
  const sizeRef = useRef({ width: 1920, height: 1080 });
  const pressedKeysRef = useRef(new Map<string, string | null>());
  const hostModifiersRef = useRef(new Set<string>());
  const syntheticModifiersRef = useRef(new Set<string>());
  const releaseInputRef = useRef<() => void>(() => {});

  const [host, setHost] = useState("192.168.1.3");
  const [port, setPort] = useState("5901");
  const [bitrateKbps, setBitrateKbps] = useState(12_000);
  const [status, setStatus] = useState<Status>("idle");
  const [message, setMessage] = useState("");
  const [info, setInfo] = useState<StreamInfo | null>(null);
  const [frameRate, setFrameRate] = useState(0);
  const frameCountRef = useRef(0);

  const supported = typeof VideoDecoder !== "undefined";

  // Draw the newest decoded frame on the next animation frame. WebCodecs
  // hands us frames on its own thread-ish cadence; keeping only the latest
  // avoids building a queue when the display is briefly slower than the host.
  useEffect(() => {
    let raf = 0;
    const draw = () => {
      const canvas = canvasRef.current;
      const frame = latestFrameRef.current;
      if (canvas && frame) {
        latestFrameRef.current = null;
        if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
          canvas.width = frame.displayWidth;
          canvas.height = frame.displayHeight;
        }
        const ctx = canvas.getContext("2d");
        if (ctx) {
          ctx.drawImage(frame, 0, 0);
        }
        frame.close();
      }
      raf = requestAnimationFrame(draw);
    };
    raf = requestAnimationFrame(draw);
    return () => cancelAnimationFrame(raf);
  }, []);

  useEffect(() => {
    const interval = window.setInterval(() => {
      setFrameRate(frameCountRef.current);
      frameCountRef.current = 0;
    }, 1000);
    return () => window.clearInterval(interval);
  }, []);

  const disconnect = useCallback(async () => {
    releaseInputRef.current();
    await invoke("disconnect_orchard_stream").catch(() => {});
    decoderRef.current?.close();
    decoderRef.current = null;
    latestFrameRef.current?.close();
    latestFrameRef.current = null;
    buttonsRef.current = 0;
    setStatus("idle");
  }, []);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    listen("orchard-stream-closed", () => {
      decoderRef.current?.close();
      decoderRef.current = null;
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
  }, []);

  useEffect(() => {
    return () => {
      releaseInputRef.current();
      void invoke("disconnect_orchard_stream").catch(() => {});
      decoderRef.current?.close();
      decoderRef.current = null;
    };
  }, []);

  const connect = useCallback(async () => {
    if (!supported) {
      setStatus("error");
      setMessage("This WebView2 build does not expose WebCodecs.");
      return;
    }
    if (status === "connecting" || status === "live") {
      return;
    }

    setStatus("connecting");
    setMessage("");
    setInfo(null);
    frameCountRef.current = 0;

    const decoder = new VideoDecoder({
      output: (frame) => {
        frameCountRef.current += 1;
        const previous = latestFrameRef.current;
        latestFrameRef.current = frame;
        previous?.close();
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
        width: 1920,
        height: 1080,
        fps: 60,
        bitrateKbps,
        onFrame: channel,
      });
      // Configure after the handshake so the level matches the real frame size
      // (a 4K stream needs High 5.1, not the 1080p High 4.2).
      try {
        decoder.configure({
          codec: avcCodec(result.width, result.height),
          optimizeForLatency: true,
          hardwareAcceleration: "prefer-hardware",
        });
      } catch (error) {
        await invoke("disconnect_orchard_stream").catch(() => {});
        decoder.close();
        decoderRef.current = null;
        setStatus("error");
        setMessage(`This WebView2 cannot decode H.264: ${String(error)}`);
        return;
      }
      sizeRef.current = { width: result.width, height: result.height };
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
  }, [host, port, bitrateKbps, status, supported]);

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

    const onMove = (event: PointerEvent) => {
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 0);
    };

    const onDown = (event: PointerEvent) => {
      event.preventDefault();
      canvas.focus();
      const bit = event.button === 0 ? 1 : event.button === 2 ? 2 : event.button === 1 ? 4 : 0;
      if (!bit) {
        return;
      }
      buttonsRef.current |= bit;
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
      const { x, y } = toFramebuffer(event);
      send(x, y, buttonsRef.current, 2);
      if (canvas.hasPointerCapture(event.pointerId)) {
        canvas.releasePointerCapture(event.pointerId);
      }
    };

    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const scale = event.deltaMode === 1 ? 40 : event.deltaMode === 2 ? 800 : 1;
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
          action: 2,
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
      buttonsRef.current = 0;
    };
  }, [status]);

  const live = status === "live";

  return (
    <div style={overlayStyle}>
      <div style={panelStyle}>
        <div style={toolbarStyle}>
          <strong style={{ marginRight: 12 }}>OrchardStream</strong>
          <input
            style={inputStyle}
            value={host}
            onChange={(event) => setHost(event.target.value)}
            placeholder="host"
            disabled={live || status === "connecting"}
          />
          <input
            style={{ ...inputStyle, width: 72 }}
            value={port}
            onChange={(event) => setPort(event.target.value)}
            placeholder="port"
            disabled={live || status === "connecting"}
          />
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
            title="Stream bitrate"
          >
            <option value={8_000}>8 Mbps</option>
            <option value={12_000}>12 Mbps</option>
            <option value={15_000}>15 Mbps</option>
            <option value={20_000}>20 Mbps</option>
            <option value={30_000}>30 Mbps</option>
          </select>
          {live ? (
            <button style={buttonStyle} onClick={() => void disconnect()}>
              Disconnect
            </button>
          ) : (
            <button style={buttonStyle} onClick={() => void connect()} disabled={status === "connecting"}>
              {status === "connecting" ? "Connecting…" : "Connect"}
            </button>
          )}
          <span style={statusStyle}>
            {live && info
              ? `${info.width}×${info.height} @ ${info.fps} fps · ${frameRate} fps decoded`
              : status === "connecting"
                ? "connecting…"
                : message || (supported ? "idle" : "WebCodecs unavailable")}
          </span>
          <button style={{ ...buttonStyle, marginLeft: "auto" }} onClick={onClose}>
            Close
          </button>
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
              cursor: "default",
              display: live ? "block" : "none",
            }}
          />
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
  alignItems: "center",
  gap: 8,
  padding: "10px 12px",
  borderBottom: "1px solid #1c2230",
  color: "#dbe2f0",
  fontSize: 13,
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
  flex: 1,
  minHeight: 0,
  display: "flex",
  alignItems: "center",
  justifyContent: "center",
  background: "#000",
  padding: 8,
};
