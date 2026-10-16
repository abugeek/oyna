import React, { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

interface DirtyRect {
  x: number;
  y: number;
  width: number;
  height: number;
  rgba_base64: string;
}

interface FrameBatchPayload {
  mac_id: string;
  rects: DirtyRect[];
}

interface Props {
  macId: string;
  width: number;
  height: number;
  connected: boolean;
  onEdgePortalTrigger?: (direction: "left" | "right") => void;
}

export const MacViewport: React.FC<Props> = ({
  macId,
  width,
  height,
  connected,
  onEdgePortalTrigger,
}) => {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [fps, setFps] = useState<number>(0);
  const buttonMaskRef = useRef<number>(0);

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
      unlistenPromise.then((unlisten) => unlisten());
    };
  }, [macId]);

  const toRemoteCoords = (e: React.MouseEvent<HTMLCanvasElement>): [number, number] => {
    const canvas = canvasRef.current;
    if (!canvas) return [0, 0];
    const rect = canvas.getBoundingClientRect();
    const rx = Math.max(0, Math.min(width - 1, Math.round(((e.clientX - rect.left) / rect.width) * width)));
    const ry = Math.max(0, Math.min(height - 1, Math.round(((e.clientY - rect.top) / rect.height) * height)));
    return [rx, ry];
  };

  const handleMouseMove = (e: React.MouseEvent<HTMLCanvasElement>) => {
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
    }).catch(() => {});
  };

  const handleMouseDown = (e: React.MouseEvent<HTMLCanvasElement>) => {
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
    }).catch(() => {});
  };

  const handleMouseUp = (e: React.MouseEvent<HTMLCanvasElement>) => {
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
    }).catch(() => {});
  };

  const handleWheel = (e: React.WheelEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    const [x, y] = toRemoteCoords(e);
    invoke("send_wheel_event", {
      macId,
      x,
      y,
      deltaX: e.deltaX,
      deltaY: e.deltaY,
    }).catch(() => {});
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    if (e.ctrlKey && e.code === "Backquote") return;
    e.preventDefault();
    const ch = e.key.length === 1 ? e.key : null;
    invoke("send_windows_key", {
      macId,
      domCode: e.code,
      keyChar: ch,
      down: true,
    }).catch(() => {});
  };

  const handleKeyUp = (e: React.KeyboardEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    if (e.ctrlKey && e.code === "Backquote") return;
    e.preventDefault();
    const ch = e.key.length === 1 ? e.key : null;
    invoke("send_windows_key", {
      macId,
      domCode: e.code,
      keyChar: ch,
      down: false,
    }).catch(() => {});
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
        style={{
          maxWidth: "100%",
          maxHeight: "100%",
          objectFit: "contain",
          outline: "none",
          boxShadow: "0 20px 50px rgba(0,0,0,0.65)",
          borderRadius: 6,
          background: "#0f1420",
        }}
      />
      <div style={{ position: "absolute", bottom: 12, right: 16, background: "rgba(15,20,32,0.82)", border: "1px solid #263047", padding: "4px 10px", borderRadius: 6, fontSize: 11, color: "#93c5fd" }}>
        {connected ? `Live Stream • ${width}×${height} • ${fps} upd/s` : "Disconnected — Click Connect to start macOS Screen Sharing"}
      </div>
    </div>
  );
};
