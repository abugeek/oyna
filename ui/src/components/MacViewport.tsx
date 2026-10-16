import { useEffect, useRef, useState, type FC, type MouseEvent, type WheelEvent, type KeyboardEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { FrameBatchPayload, CursorUpdatePayload } from "../types/ipc";

interface Props {
  macId: string;
  width: number;
  height: number;
  connected: boolean;
  onEdgePortalTrigger?: (direction: "left" | "right") => void;
}

export const MacViewport: FC<Props> = ({
  macId,
  width,
  height,
  connected,
  onEdgePortalTrigger,
}) => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [fps, setFps] = useState<number>(0);
  const [cursorStyle, setCursorStyle] = useState<string>("default");
  const buttonMaskRef = useRef<number>(0);

  // Auto-focus canvas when connected or active device changes
  useEffect(() => {
    if (connected && canvasRef.current) {
      canvasRef.current.focus();
    }
  }, [connected, macId]);

  // Clean up keyboard hook capture and release keys on unmount or disconnection
  useEffect(() => {
    return () => {
      invoke("set_viewport_capture_active", { active: false }).catch((err: unknown) => {
        console.warn("Failed to deactivate viewport capture:", err);
      });
      invoke("release_all_keys", { macId }).catch((err: unknown) => {
        console.warn("Failed to release keys on unmount:", err);
      });
    };
  }, [macId]);

  useEffect(() => {
    let frameCount = 0;
    const timer = setInterval(() => {
      setFps(frameCount);
      frameCount = 0;
    }, 1000);

    const unlistenPromise = listen<FrameBatchPayload>("mac-frame-update", (event) => {
      if (event.payload.mac_id !== macId) return;
      const canvas = canvasRef.current;
      if (!canvas) return;
      const ctx = canvas.getContext("2d");
      if (!ctx) return;

      frameCount += 1;
      for (const rect of event.payload.rects) {
        const binary = atob(rect.rgba_base64);
        const bytes = new Uint8ClampedArray(binary.length);
        for (let i = 0; i < binary.length; i++) {
          bytes[i] = binary.charCodeAt(i);
        }
        const imgData = new ImageData(bytes, rect.width, rect.height);
        ctx.putImageData(imgData, rect.x, rect.y);
      }
    });

    return () => {
      clearInterval(timer);
      unlistenPromise.then((unlisten) => unlisten()).catch((err: unknown) => {
        console.warn("Failed to unlisten from frame updates:", err);
      });
    };
  }, [macId]);

  useEffect(() => {
    const unlistenCursor = listen<CursorUpdatePayload>("mac-cursor-update", (event) => {
      if (event.payload.mac_id !== macId) return;
      const { width: cWidth, height: cHeight, hotspot_x, hotspot_y, rgba_base64 } = event.payload.cursor;
      if (cWidth === 0 || cHeight === 0) {
        setCursorStyle("none");
        return;
      }
      try {
        const offscreen = document.createElement("canvas");
        offscreen.width = cWidth;
        offscreen.height = cHeight;
        const oCtx = offscreen.getContext("2d");
        if (!oCtx) return;
        const binary = atob(rgba_base64);
        const bytes = new Uint8ClampedArray(binary.length);
        for (let i = 0; i < binary.length; i++) {
          bytes[i] = binary.charCodeAt(i);
        }
        const imgData = new ImageData(bytes, cWidth, cHeight);
        oCtx.putImageData(imgData, 0, 0);
        const dataUrl = offscreen.toDataURL("image/png");
        setCursorStyle(`url(${dataUrl}) ${hotspot_x} ${hotspot_y}, default`);
      } catch (err: unknown) {
        console.warn("Failed to render hardware cursor:", err);
      }
    });

    return () => {
      unlistenCursor.then((unlisten) => unlisten()).catch((err: unknown) => {
        console.warn("Failed to unlisten from cursor updates:", err);
      });
    };
  }, [macId]);

  const toRemoteCoords = (e: MouseEvent<HTMLCanvasElement>): [number, number] => {
    const canvas = canvasRef.current;
    if (!canvas) return [0, 0];
    const rect = canvas.getBoundingClientRect();
    const rx = Math.max(0, Math.min(width - 1, Math.round(((e.clientX - rect.left) / rect.width) * width)));
    const ry = Math.max(0, Math.min(height - 1, Math.round(((e.clientY - rect.top) / rect.height) * height)));
    return [rx, ry];
  };

  const handleMouseMove = (e: MouseEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    const [x, y] = toRemoteCoords(e);
    if (onEdgePortalTrigger) {
      if (x <= 1) onEdgePortalTrigger("left");
      else if (x >= width - 2) onEdgePortalTrigger("right");
    }
    invoke("send_pointer_event", {
      macId,
      buttonMask: buttonMaskRef.current,
      x,
      y,
    }).catch((err: unknown) => {
      console.warn("Failed to send pointer move event:", err);
    });
  };

  const handleMouseDown = (e: MouseEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    e.currentTarget.focus();
    const [x, y] = toRemoteCoords(e);
    if (e.button === 0) buttonMaskRef.current |= 1;
    if (e.button === 1) buttonMaskRef.current |= 2;
    if (e.button === 2) buttonMaskRef.current |= 4;
    invoke("send_pointer_event", {
      macId,
      buttonMask: buttonMaskRef.current,
      x,
      y,
    }).catch((err: unknown) => {
      console.warn("Failed to send pointer down event:", err);
    });
  };

  const handleMouseUp = (e: MouseEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    const [x, y] = toRemoteCoords(e);
    if (e.button === 0) buttonMaskRef.current &= ~1;
    if (e.button === 1) buttonMaskRef.current &= ~2;
    if (e.button === 2) buttonMaskRef.current &= ~4;
    invoke("send_pointer_event", {
      macId,
      buttonMask: buttonMaskRef.current,
      x,
      y,
    }).catch((err: unknown) => {
      console.warn("Failed to send pointer up event:", err);
    });
  };

  const handleWheel = (e: WheelEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    const [x, y] = toRemoteCoords(e);
    invoke("send_wheel_event", {
      macId,
      x,
      y,
      deltaX: e.deltaX,
      deltaY: e.deltaY,
    }).catch((err: unknown) => {
      console.warn("Failed to send wheel event:", err);
    });
  };

  const handleKeyDown = (e: KeyboardEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    if (e.ctrlKey && e.code === "Backquote") return;
    e.preventDefault();
    const ch = e.key.length === 1 ? e.key : null;
    invoke("send_windows_key", {
      macId,
      domCode: e.code,
      keyChar: ch,
      down: true,
    }).catch((err: unknown) => {
      console.warn("Failed to send key down event:", err);
    });
  };

  const handleKeyUp = (e: KeyboardEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    if (e.ctrlKey && e.code === "Backquote") return;
    e.preventDefault();
    const ch = e.key.length === 1 ? e.key : null;
    invoke("send_windows_key", {
      macId,
      domCode: e.code,
      keyChar: ch,
      down: false,
    }).catch((err: unknown) => {
      console.warn("Failed to send key up event:", err);
    });
  };

  const handleFocus = () => {
    if (!connected) return;
    invoke("set_viewport_capture_active", { active: true }).catch((err: unknown) => {
      console.warn("Failed to activate viewport capture:", err);
    });
  };

  const handleBlur = () => {
    invoke("set_viewport_capture_active", { active: false }).catch((err: unknown) => {
      console.warn("Failed to deactivate viewport capture:", err);
    });
    invoke("release_all_keys", { macId }).catch((err: unknown) => {
      console.warn("Failed to release keys on blur:", err);
    });
  };

  return (
    <div style={{ flex: 1, position: "relative", display: "grid", placeItems: "center", background: "#06080c", overflow: "hidden" }}>
      <canvas
        ref={canvasRef}
        tabIndex={0}
        width={width}
        height={height}
        onContextMenu={(e) => e.preventDefault()}
        onMouseMove={handleMouseMove}
        onMouseDown={handleMouseDown}
        onMouseUp={handleMouseUp}
        onWheel={handleWheel}
        onKeyDown={handleKeyDown}
        onKeyUp={handleKeyUp}
        onFocus={handleFocus}
        onBlur={handleBlur}
        style={{
          maxWidth: "100%",
          maxHeight: "100%",
          objectFit: "contain",
          outline: "none",
          boxShadow: "0 20px 50px rgba(0,0,0,0.65)",
          borderRadius: 6,
          background: "#0f1420",
          cursor: cursorStyle,
        }}
      />
      <div style={{ position: "absolute", bottom: 12, right: 16, background: "rgba(15,20,32,0.82)", border: "1px solid #263047", padding: "4px 10px", borderRadius: 6, fontSize: 11, color: "#93c5fd" }}>
        {connected ? `Live Stream • ${width}×${height} • ${fps} upd/s` : "Disconnected — Click Connect to start remote session"}
      </div>
    </div>
  );
};

export const RemoteViewport = MacViewport;
