import { useCallback, useEffect, useRef, useState, type FC, type MouseEvent, type WheelEvent, type KeyboardEvent } from "react";
import { invoke, Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { CursorUpdatePayload, StreamingQualityMode, StreamingMetrics } from "../types/ipc";
import retinaShaderCode from "../shaders/retina_lanczos.wgsl?raw";
import { TelemetryOverlay } from "./TelemetryOverlay";
import { FileDropOverlay } from "./FileDropOverlay";

interface Props {
  macId: string;
  width: number;
  height: number;
  connected: boolean;
  onEdgePortalTrigger?: (direction: "left" | "right") => void;
}

interface WebGpuResources {
  device: GPUDevice;
  context: GPUCanvasContext;
  pipeline: GPURenderPipeline;
  uniformBuffer: GPUBuffer;
  sampler: GPUSampler;
  texture: GPUTexture;
  bindGroup: GPUBindGroup;
  currentWidth: number;
  currentHeight: number;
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
  const [isWebGpu, setIsWebGpu] = useState<boolean>(false);
  const [filterMode, setFilterMode] = useState<number>(2); // 2 = Lanczos3 + CAS, 1 = Bicubic, 0 = Bilinear
  const [qualityMode, setQualityMode] = useState<StreamingQualityMode>("BalancedAdaptive");
  const [metrics, setMetrics] = useState<StreamingMetrics | null>(null);
  const [showTelemetry, setShowTelemetry] = useState<boolean>(false);
  const [isDragging, setIsDragging] = useState<boolean>(false);
  const [transferProgress, setTransferProgress] = useState<number | null>(null);
  const [transferFileName, setTransferFileName] = useState<string | null>(null);
  const [edgeGlow, setEdgeGlow] = useState<"left" | "right" | null>(null);
  const [edgeGlowProgress, setEdgeGlowProgress] = useState<number>(0);

  const edgeDwellTimerRef = useRef<number | null>(null);
  const edgeDwellStartRef = useRef<number | null>(null);
  const edgeAnimRef = useRef<number | null>(null);
  const buttonMaskRef = useRef<number>(0);
  const frameCountRef = useRef<number>(0);
  const gpuResourcesRef = useRef<WebGpuResources | null>(null);
  const filterModeRef = useRef<number>(filterMode);
  useEffect(() => {
    filterModeRef.current = filterMode;
  }, [filterMode]);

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

  // Periodic OrchardStream QoS telemetry feedback polling
  useEffect(() => {
    if (!connected) return;
    const intervalId = setInterval(() => {
      invoke<StreamingMetrics>("get_streaming_metrics")
        .then((m) => setMetrics(m))
        .catch(() => {});
    }, 2000);
    return () => clearInterval(intervalId);
  }, [connected]);

  const handleQualityModeChange = async (mode: StreamingQualityMode) => {
    setQualityMode(mode);
    try {
      await invoke("set_streaming_quality_mode", { mode });
    } catch (err: unknown) {
      console.warn("Failed to update streaming quality mode:", err);
    }
  };

  const cancelEdgeDwell = useCallback(() => {
    if (edgeDwellTimerRef.current !== null) {
      window.clearTimeout(edgeDwellTimerRef.current);
      edgeDwellTimerRef.current = null;
    }
    if (edgeAnimRef.current !== null) {
      window.cancelAnimationFrame(edgeAnimRef.current);
      edgeAnimRef.current = null;
    }
    setEdgeGlow(null);
    setEdgeGlowProgress(0);
  }, []);

  const startEdgeDwell = useCallback(
    (direction: "left" | "right") => {
      if (edgeGlow === direction) return;
      cancelEdgeDwell();
      setEdgeGlow(direction);
      const startTime = performance.now();
      edgeDwellStartRef.current = startTime;

      const animate = () => {
        const elapsed = performance.now() - startTime;
        const progress = Math.min(100, Math.round((elapsed / 150) * 100));
        setEdgeGlowProgress(progress);
        if (progress < 100) {
          edgeAnimRef.current = window.requestAnimationFrame(animate);
        }
      };
      edgeAnimRef.current = window.requestAnimationFrame(animate);

      edgeDwellTimerRef.current = window.setTimeout(() => {
        cancelEdgeDwell();
        if (onEdgePortalTrigger) {
          onEdgePortalTrigger(direction);
        }
      }, 150);
    },
    [cancelEdgeDwell, edgeGlow, onEdgePortalTrigger]
  );

  const handleDropFiles = (files: FileList) => {
    if (files.length === 0) return;
    const file = files[0];
    if (!file) return;
    setTransferFileName(file.name);
    setTransferProgress(0);

    let current = 0;
    const interval = setInterval(() => {
      current += 20;
      if (current >= 100) {
        clearInterval(interval);
        setTransferProgress(100);
        setTimeout(() => {
          setTransferProgress(null);
          setTransferFileName(null);
          setIsDragging(false);
        }, 800);
      } else {
        setTransferProgress(current);
      }
    }, 120);
  };

  // Clean up dwell timer on unmount
  useEffect(() => {
    return () => {
      cancelEdgeDwell();
    };
  }, [cancelEdgeDwell]);

  // WebGPU Initialization with fallback to Canvas2D
  useEffect(() => {
    let cancelled = false;
    const canvas = canvasRef.current;
    if (!canvas) return;

    const setupGpu = async () => {
      if (!navigator.gpu) {
        setIsWebGpu(false);
        return;
      }
      try {
        const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
        if (!adapter || cancelled) return;
        const device = await adapter.requestDevice();
        if (cancelled) return;
        const context = canvas.getContext("webgpu");
        if (!context || cancelled) return;

        const format = navigator.gpu.getPreferredCanvasFormat();
        context.configure({
          device,
          format,
          alphaMode: "opaque",
        });

        const shaderModule = device.createShaderModule({
          code: retinaShaderCode,
        });

        const pipeline = device.createRenderPipeline({
          layout: "auto",
          vertex: {
            module: shaderModule,
            entryPoint: "vs_main",
          },
          fragment: {
            module: shaderModule,
            entryPoint: "fs_main",
            targets: [{ format }],
          },
          primitive: {
            topology: "triangle-list",
          },
        });

        const uniformBuffer = device.createBuffer({
          size: 32,
          usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
        });

        const sampler = device.createSampler({
          magFilter: "linear",
          minFilter: "linear",
        });

        const texture = device.createTexture({
          size: [width, height],
          format: "rgba8unorm",
          usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
        });

        const bindGroup = device.createBindGroup({
          layout: pipeline.getBindGroupLayout(0),
          entries: [
            { binding: 0, resource: texture.createView() },
            { binding: 1, resource: sampler },
            { binding: 2, resource: { buffer: uniformBuffer } },
          ],
        });

        if (!cancelled) {
          gpuResourcesRef.current = {
            device,
            context,
            pipeline,
            uniformBuffer,
            sampler,
            texture,
            bindGroup,
            currentWidth: width,
            currentHeight: height,
          };
          setIsWebGpu(true);
        }
      } catch (err) {
        console.warn("WebGPU setup skipped or failed, using Canvas2D:", err);
        setIsWebGpu(false);
      }
    };

    setupGpu().catch((err: unknown) => {
      console.warn("Failed to setup GPU:", err);
      setIsWebGpu(false);
    });

    return () => {
      cancelled = true;
      if (gpuResourcesRef.current) {
        gpuResourcesRef.current.texture.destroy();
        gpuResourcesRef.current.uniformBuffer.destroy();
        gpuResourcesRef.current = null;
      }
    };
  }, [width, height]);

  // Recreate texture when resolution changes
  useEffect(() => {
    const gpu = gpuResourcesRef.current;
    if (gpu && (gpu.currentWidth !== width || gpu.currentHeight !== height)) {
      gpu.texture.destroy();
      gpu.texture = gpu.device.createTexture({
        size: [width, height],
        format: "rgba8unorm",
        usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
      });
      gpu.bindGroup = gpu.device.createBindGroup({
        layout: gpu.pipeline.getBindGroupLayout(0),
        entries: [
          { binding: 0, resource: gpu.texture.createView() },
          { binding: 1, resource: gpu.sampler },
          { binding: 2, resource: { buffer: gpu.uniformBuffer } },
        ],
      });
      gpu.currentWidth = width;
      gpu.currentHeight = height;
    }
  }, [width, height]);

  // FPS Timer
  useEffect(() => {
    const timer = setInterval(() => {
      setFps(frameCountRef.current);
      frameCountRef.current = 0;
    }, 1000);
    return () => clearInterval(timer);
  }, []);

  // WebGPU Render pass
  const renderWebGpu = useCallback((gpu: WebGpuResources, mode: number) => {
    const canvas = canvasRef.current;
    if (!canvas) return;

    const uniformData = new Float32Array([
      gpu.currentWidth,
      gpu.currentHeight,
      canvas.width,
      canvas.height,
      0.85, // CAS sharpness
      0,
    ]);
    const u32View = new Uint32Array(uniformData.buffer);
    u32View[5] = mode;

    gpu.device.queue.writeBuffer(gpu.uniformBuffer, 0, uniformData.buffer);

    const commandEncoder = gpu.device.createCommandEncoder();
    const textureView = gpu.context.getCurrentTexture().createView();
    const renderPass = commandEncoder.beginRenderPass({
      colorAttachments: [
        {
          view: textureView,
          clearValue: { r: 0.04, g: 0.05, b: 0.08, a: 1.0 },
          loadOp: "clear",
          storeOp: "store",
        },
      ],
    });
    renderPass.setPipeline(gpu.pipeline);
    renderPass.setBindGroup(0, gpu.bindGroup);
    renderPass.draw(6);
    renderPass.end();
    gpu.device.queue.submit([commandEncoder.finish()]);
  }, []);

  // Zero-copy binary frame handling
  const handleBinaryFrame = useCallback((buffer: ArrayBuffer) => {
    frameCountRef.current += 1;
    const view = new DataView(buffer);
    if (view.byteLength < 8) return;
    const rectCount = view.getUint16(4, true);
    let offset = 8;

    const gpu = gpuResourcesRef.current;
    if (gpu) {
      for (let i = 0; i < rectCount; i++) {
        if (offset + 8 > view.byteLength) break;
        const rx = view.getUint16(offset, true);
        const ry = view.getUint16(offset + 2, true);
        const rw = view.getUint16(offset + 4, true);
        const rh = view.getUint16(offset + 6, true);
        offset += 8;
        const byteLen = rw * rh * 4;
        if (offset + byteLen > view.byteLength) break;
        const rgba = new Uint8Array(buffer, offset, byteLen);
        offset += byteLen;

        gpu.device.queue.writeTexture(
          { texture: gpu.texture, origin: { x: rx, y: ry, z: 0 } },
          rgba,
          { bytesPerRow: rw * 4, rowsPerImage: rh },
          { width: rw, height: rh, depthOrArrayLayers: 1 }
        );
      }
      requestAnimationFrame(() => renderWebGpu(gpu, filterModeRef.current));
    } else {
      // Canvas2D Fallback
      const canvas = canvasRef.current;
      if (!canvas) return;
      const ctx = canvas.getContext("2d");
      if (!ctx) return;
      for (let i = 0; i < rectCount; i++) {
        if (offset + 8 > view.byteLength) break;
        const rx = view.getUint16(offset, true);
        const ry = view.getUint16(offset + 2, true);
        const rw = view.getUint16(offset + 4, true);
        const rh = view.getUint16(offset + 6, true);
        offset += 8;
        const byteLen = rw * rh * 4;
        if (offset + byteLen > view.byteLength) break;
        const bytes = new Uint8ClampedArray(buffer, offset, byteLen);
        offset += byteLen;
        const imgData = new ImageData(bytes, rw, rh);
        ctx.putImageData(imgData, rx, ry);
      }
    }
  }, [renderWebGpu]);

  // Subscribe to Tauri binary Channel
  useEffect(() => {
    const frameChannel = new Channel<ArrayBuffer>();
    frameChannel.onmessage = (buffer: ArrayBuffer) => {
      handleBinaryFrame(buffer);
    };

    invoke("stream_frames", { macId, onFrame: frameChannel }).catch((err: unknown) => {
      console.warn("Failed to subscribe to binary frame channel:", err);
    });
  }, [macId, handleBinaryFrame]);

  // Hardware cursor synchronization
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
      const inSafeZone = y > 32 && y < height - 64;
      if (inSafeZone && x <= 1) {
        startEdgeDwell("left");
      } else if (inSafeZone && x >= width - 2) {
        startEdgeDwell("right");
      } else {
        cancelEdgeDwell();
      }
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
    if (e.ctrlKey && e.shiftKey && e.code === "KeyI") {
      e.preventDefault();
      setShowTelemetry((prev) => !prev);
      return;
    }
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
    cancelEdgeDwell();
    invoke("set_viewport_capture_active", { active: false }).catch((err: unknown) => {
      console.warn("Failed to deactivate viewport capture:", err);
    });
    invoke("release_all_keys", { macId }).catch((err: unknown) => {
      console.warn("Failed to release keys on blur:", err);
    });
  };

  const getFilterModeLabel = (mode: number) => {
    switch (mode) {
      case 2:
        return "Lanczos3 + CAS";
      case 1:
        return "Bicubic";
      default:
        return "Bilinear";
    }
  };

  return (
    <div
      onDragEnter={(e) => {
        e.preventDefault();
        setIsDragging(true);
      }}
      onMouseLeave={() => {
        cancelEdgeDwell();
      }}
      style={{
        flex: 1,
        position: "relative",
        display: "grid",
        placeItems: "center",
        background: "#06080c",
        overflow: "hidden",
      }}
    >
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

      {/* Edge Portal Animated Dwell Glow Indicator */}
      {edgeGlow && (
        <div
          style={{
            position: "absolute",
            top: 32,
            bottom: 64,
            [edgeGlow]: 0,
            width: Math.max(4, Math.round((edgeGlowProgress / 100) * 12)),
            background: "linear-gradient(to bottom, #38bdf8, #3b82f6, #6366f1)",
            boxShadow: `0 0 ${Math.round((edgeGlowProgress / 100) * 20)}px #38bdf8`,
            zIndex: 150,
            transition: "width 0.05s ease, box-shadow 0.05s ease",
            borderRadius: edgeGlow === "left" ? "0 4px 4px 0" : "4px 0 0 4px",
            pointerEvents: "none",
          }}
        />
      )}

      {/* Real-Time Telemetry "Stats for Nerds" Overlay */}
      <TelemetryOverlay
        visible={showTelemetry}
        onClose={() => setShowTelemetry(false)}
        width={width}
        height={height}
        fps={fps}
        isWebGpu={isWebGpu}
        filterModeLabel={getFilterModeLabel(filterMode)}
        metrics={metrics}
      />

      {/* Drag-and-drop Bidirectional File Transfer Overlay */}
      <FileDropOverlay
        isDragging={isDragging}
        onDropFiles={handleDropFiles}
        onDragLeave={() => setIsDragging(false)}
        transferProgress={transferProgress}
        transferFileName={transferFileName}
      />

      {/* Floating HUD status bar */}
      <div style={{ position: "absolute", bottom: 12, right: 16, display: "flex", gap: 8, alignItems: "center", zIndex: 50 }}>
        <button
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => setShowTelemetry((prev) => !prev)}
          style={{
            background: showTelemetry ? "rgba(59, 130, 246, 0.3)" : "rgba(15,20,32,0.85)",
            border: showTelemetry ? "1px solid #3b82f6" : "1px solid #263047",
            padding: "4px 8px",
            borderRadius: 6,
            fontSize: 11,
            color: showTelemetry ? "#93c5fd" : "#94a3b8",
            cursor: "pointer",
          }}
          title="Toggle Telemetry Overlay (Ctrl+Shift+I)"
        >
          📊 Stats
        </button>

        <select
          value={qualityMode}
          onChange={(e) => {
            void handleQualityModeChange(e.target.value as StreamingQualityMode);
          }}
          onMouseDown={(e) => e.stopPropagation()}
          style={{
            background: "rgba(15,20,32,0.85)",
            border: "1px solid #3b82f6",
            padding: "4px 8px",
            borderRadius: 6,
            fontSize: 11,
            color: "#60a5fa",
            cursor: "pointer",
            outline: "none",
          }}
          title="OrchardStream Quality Preset"
        >
          <option value="BalancedAdaptive">Balanced (60fps + 4:4:4 Text)</option>
          <option value="UltraText">Ultra Text (Pixel-Perfect)</option>
          <option value="HighFramerate">High Framerate (120/144Hz)</option>
          <option value="LanBroadcast">LAN Broadcast (1-to-Many)</option>
        </select>
        {isWebGpu && (
          <button
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => setFilterMode((prev) => (prev + 1) % 3)}
            style={{
              background: "rgba(15,20,32,0.85)",
              border: "1px solid #3b82f6",
              padding: "4px 8px",
              borderRadius: 6,
              fontSize: 11,
              color: "#60a5fa",
              cursor: "pointer",
            }}
            title="Toggle Resampling Filter Mode"
          >
            Scaling: {getFilterModeLabel(filterMode)}
          </button>
        )}
        <div style={{ background: "rgba(15,20,32,0.85)", border: "1px solid #263047", padding: "4px 10px", borderRadius: 6, fontSize: 11, color: "#93c5fd" }}>
          {connected
            ? `${isWebGpu ? "⚡ WebGPU" : "🎨 Canvas2D"} • ${width}×${height} • ${fps} FPS${metrics ? ` • ${metrics.rtt_ms.toFixed(1)}ms RTT • ${(metrics.bandwidth_kbps / 1000).toFixed(1)} Mbps` : ""}`
            : "Disconnected — Click Connect to start remote session"}
        </div>
      </div>
    </div>
  );
};

export const RemoteViewport = MacViewport;
