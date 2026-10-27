import { useCallback, useEffect, useLayoutEffect, useRef, useState, type FC, type MouseEvent, type WheelEvent, type KeyboardEvent } from "react";
import { Channel } from "@tauri-apps/api/core";
import type { StreamingQualityMode, StreamingMetrics } from "../types/ipc";
import retinaShaderCode from "../shaders/retina_lanczos.wgsl?raw";
import { TelemetryOverlay } from "./TelemetryOverlay";
import { FileDropOverlay } from "./FileDropOverlay";
import { ipc, onIpcEvent, warnOnReject } from "../lib/ipc";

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

interface UniformScratch {
  buffer: ArrayBuffer;
  f32: Float32Array;
  u32: Uint32Array;
}

function createUniformScratch(): UniformScratch {
  const buffer = new ArrayBuffer(32);
  return {
    buffer,
    f32: new Float32Array(buffer),
    u32: new Uint32Array(buffer),
  };
}

const MAX_TEXTURE_DIMENSION = 16384;

/**
 * Cap for the idle presentation loop. New frames are presented immediately on
 * arrival (`scheduleRender`); this only bounds how often an unchanged texture is
 * re-presented while idle so the renderer no longer reports an inflated
 * present-rate "FPS". 60 keeps smooth motion without burning GPU cycles.
 */
const PRESENT_HZ = 60;

/**
 * Resizes the remote framebuffer texture in place. This must run
 * synchronously before any `writeTexture` for a frame whose header carries
 * new dimensions, otherwise WebGPU rejects the writes and the viewport keeps
 * stale/black tiles.
 */
function resizeGpuTexture(gpu: WebGpuResources, width: number, height: number): boolean {
  const targetWidth = Math.max(1, Math.floor(width));
  const targetHeight = Math.max(1, Math.floor(height));
  const maxDimension = Math.min(MAX_TEXTURE_DIMENSION, gpu.device.limits.maxTextureDimension2D);
  if (targetWidth > maxDimension || targetHeight > maxDimension) {
    return false;
  }
  if (gpu.currentWidth === targetWidth && gpu.currentHeight === targetHeight) {
    return true;
  }
  gpu.texture.destroy();
  gpu.texture = gpu.device.createTexture({
    size: [targetWidth, targetHeight],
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
  gpu.currentWidth = targetWidth;
  gpu.currentHeight = targetHeight;
  return true;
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
  const [rendererReady, setRendererReady] = useState<boolean>(false);
  const [filterMode, setFilterMode] = useState<number>(2); // 2 = Lanczos3 + CAS, 1 = Bicubic, 0 = Bilinear
  const [qualityMode, setQualityMode] = useState<StreamingQualityMode>("BalancedAdaptive");
  const [metrics, setMetrics] = useState<StreamingMetrics | null>(null);
  const [showTelemetry, setShowTelemetry] = useState<boolean>(false);
  const [isDragging, setIsDragging] = useState<boolean>(false);
  const [transferProgress, setTransferProgress] = useState<number | null>(null);
  const [transferFileName, setTransferFileName] = useState<string | null>(null);
  const [edgeGlow, setEdgeGlow] = useState<"left" | "right" | null>(null);
  const [edgeGlowProgress, setEdgeGlowProgress] = useState<number>(0);
  const [audioMuted, setAudioMuted] = useState<boolean>(false);
  const [remoteDisplays, setRemoteDisplays] = useState<Array<{ id: number; name: string; width: number; height: number; is_primary: boolean }>>([]);
  const [activeDisplayId, setActiveDisplayId] = useState<number | null>(null);
  const [remoteCursor, setRemoteCursor] = useState<{ x: number; y: number } | null>(null);
  const [isLocalMouseActive, setIsLocalMouseActive] = useState<boolean>(false);
  const [isRecording, setIsRecording] = useState<boolean>(false);
  const [recordDurationSec, setRecordDurationSec] = useState<number>(0);

  const audioCtxRef = useRef<AudioContext | null>(null);
  const nextAudioTimeRef = useRef<number>(0);
  const localMouseTimerRef = useRef<number | null>(null);
  const isLocalMouseActiveRef = useRef<boolean>(false);
  const mediaRecorderRef = useRef<MediaRecorder | null>(null);
  const recordedChunksRef = useRef<Blob[]>([]);
  const recordIntervalRef = useRef<number | null>(null);
  const edgeDwellTimerRef = useRef<number | null>(null);
  const edgeDwellStartRef = useRef<number | null>(null);
  const edgeAnimRef = useRef<number | null>(null);
  const buttonMaskRef = useRef<number>(0);
  const frameCountRef = useRef<number>(0);
  const hasFrameRef = useRef<boolean>(false);
  const gpuResourcesRef = useRef<WebGpuResources | null>(null);
  const uniformScratchRef = useRef<UniformScratch>(createUniformScratch());
  const renderPendingRef = useRef<boolean>(false);
  const renderFrameRef = useRef<number | null>(null);
  const pointerFrameRef = useRef<number | null>(null);
  const pendingPointerRef = useRef<{ x: number; y: number; mask: number } | null>(null);
  const cursorFrameRef = useRef<number | null>(null);
  const pendingCursorRef = useRef<{ x: number; y: number } | null>(null);
  // Stable per-component base for frame channel ids (initialized lazily in the
  // attach effect), plus a monotonic sequence so every attach uses a fresh id.
  const frameChannelBaseRef = useRef<string | null>(null);
  const frameChannelSeqRef = useRef<number>(0);
  const filterModeRef = useRef<number>(filterMode);
  useEffect(() => {
    filterModeRef.current = filterMode;
  }, [filterMode]);

  // Canvas bitmap size is driven imperatively. React must not re-apply the
  // same width/height attribute after a frame handler resized it, because
  // assigning `canvas.width` clears the bitmap.
  useLayoutEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const targetWidth = Math.max(1, width);
    const targetHeight = Math.max(1, height);
    if (canvas.width !== targetWidth) canvas.width = targetWidth;
    if (canvas.height !== targetHeight) canvas.height = targetHeight;
  }, [width, height]);

  // Auto-focus canvas when connected or active device changes
  useEffect(() => {
    if (connected && canvasRef.current) {
      canvasRef.current.focus();
    }
  }, [connected, macId]);

  // Clean up keyboard hook capture and release keys on unmount or disconnection
  useEffect(() => {
    return () => {
      ipc("set_viewport_capture_active", { active: false }).catch((err: unknown) => {
        console.warn("Failed to deactivate viewport capture:", err);
      });
      ipc("release_all_keys", { macId }).catch((err: unknown) => {
        console.warn("Failed to release keys on unmount:", err);
      });
    };
  }, [macId]);

  // Periodic OrchardStream QoS telemetry feedback polling
  useEffect(() => {
    if (!connected) {
      hasFrameRef.current = false;
      return;
    }
    const fetchMetrics = () => {
      ipc("get_streaming_metrics", { macId })
        .then((m) => setMetrics(m))
        .catch(warnOnReject("get_streaming_metrics"));
    };
    fetchMetrics();
    const intervalId = setInterval(fetchMetrics, 1000);
    return () => clearInterval(intervalId);
  }, [connected, macId]);

  // Push the selected quality preset to the backend whenever it changes or a
  // session comes up. The writer task otherwise starts on Apple's lossy 0x3ea
  // tier, so without this the negotiated codec would not match the preset the
  // user actually picked (and would stay lossy after a reconnect).
  useEffect(() => {
    if (!connected) return;
    ipc("set_streaming_quality_mode", { macId, mode: qualityMode }).catch(
      (err: unknown) => {
        console.warn("Failed to apply streaming quality mode:", err);
      },
    );
  }, [connected, macId, qualityMode]);

  // Clean up AudioContext on unmount
  useEffect(() => {
    return () => {
      if (audioCtxRef.current) {
        void audioCtxRef.current.close().catch(warnOnReject("set_streaming_quality_mode"));
        audioCtxRef.current = null;
      }
    };
  }, []);

  // WebAudio API real-time audio playback listener
  useEffect(() => {
    if (!connected) return;
    const decodeBase64 = (value: string): Uint8Array => {
      const binary = atob(value);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i++) {
        bytes[i] = binary.charCodeAt(i);
      }
      return bytes;
    };
    const unlistenAudio = onIpcEvent("peer-audio-frame", (event) => {
      if (event.payload.mac_id !== macId || audioMuted) return;
      try {
        if (!audioCtxRef.current) {
          const AudioContextClass = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
          audioCtxRef.current = new AudioContextClass();
        }
        const ctx = audioCtxRef.current;
        if (ctx.state === "suspended") {
          void ctx.resume();
        }
        const rawBytes = decodeBase64(event.payload.pcm_i16_le_base64);
        const sampleCount = Math.floor(rawBytes.length / 2);
        if (sampleCount === 0) return;
        const int16 = new Int16Array(rawBytes.buffer, rawBytes.byteOffset, sampleCount);
        const channels = event.payload.channels || 1;
        const sampleRate = event.payload.sample_rate || 44100;
        const frames = Math.floor(sampleCount / channels);
        if (frames === 0) return;
        const audioBuffer = ctx.createBuffer(channels, frames, sampleRate);
        for (let ch = 0; ch < channels; ch++) {
          const channelData = audioBuffer.getChannelData(ch);
          for (let i = 0; i < frames; i++) {
            const sample = int16[i * channels + ch] ?? 0;
            channelData[i] = sample / 32768.0;
          }
        }
        const source = ctx.createBufferSource();
        source.buffer = audioBuffer;
        source.connect(ctx.destination);
        const now = ctx.currentTime;
        if (nextAudioTimeRef.current < now || nextAudioTimeRef.current > now + 0.35) {
          nextAudioTimeRef.current = now + 0.015;
        }
        const startTime = nextAudioTimeRef.current;
        source.start(startTime);
        nextAudioTimeRef.current = startTime + audioBuffer.duration;
      } catch (err: unknown) {
        console.warn("Audio playback error:", err);
      }
    });

    return () => {
      unlistenAudio.then((u) => u()).catch(warnOnReject("event unlisten"));
      nextAudioTimeRef.current = 0;
    };
  }, [connected, macId, audioMuted]);

  // Listen for remote multi-display list updates
  useEffect(() => {
    if (!connected) return;
    const unlistenDisplays = onIpcEvent("peer-displays-updated", (event) => {
      if (event.payload.mac_id !== macId) return;
      setRemoteDisplays(event.payload.displays);
      if (event.payload.active_display_id !== undefined) {
        setActiveDisplayId(event.payload.active_display_id);
      }
    });

    return () => {
      unlistenDisplays.then((u) => u()).catch(warnOnReject("event unlisten"));
    };
  }, [connected, macId]);

  // Listen for remote cursor position updates (CursorPos -232). Coalesce to
  // one React update per animation frame to avoid re-render storms.
  useEffect(() => {
    if (!connected) return;
    const unlistenCursorMoved = onIpcEvent("peer-cursor-moved", (event) => {
      if (event.payload.peerId !== macId) return;
      pendingCursorRef.current = { x: event.payload.x, y: event.payload.y };
      if (cursorFrameRef.current !== null) return;
      cursorFrameRef.current = window.requestAnimationFrame(() => {
        cursorFrameRef.current = null;
        const pending = pendingCursorRef.current;
        pendingCursorRef.current = null;
        if (pending) {
          setRemoteCursor(pending);
        }
      });
    });

    return () => {
      unlistenCursorMoved.then((u) => u()).catch(warnOnReject("event unlisten"));
      if (cursorFrameRef.current !== null) {
        window.cancelAnimationFrame(cursorFrameRef.current);
        cursorFrameRef.current = null;
      }
    };
  }, [connected, macId]);

  // Preset changes are applied by the effect above, which keeps a single code
  // path for "user picked a preset" and "session just connected".
  const handleQualityModeChange = (mode: StreamingQualityMode) => {
    setQualityMode(mode);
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

  useEffect(() => {

    const unlisten = onIpcEvent("file-transfer-progress", (event) => {
      if (event.payload.mac_id === macId) {
        setTransferProgress(event.payload.pct);
        if (event.payload.completed) {
          setTimeout(() => {
            setTransferProgress(null);
            setTransferFileName(null);
            setIsDragging(false);
          }, 800);
        }
      }
    });

    return () => {
      unlisten.then((fn) => fn()).catch(warnOnReject("event unlisten"));
    };
  }, [macId]);

  const handleDropFiles = async (files: FileList) => {
    if (files.length === 0) return;
    try {
      for (let i = 0; i < files.length; i++) {
        const file = files[i];
        if (!file) continue;
        setTransferFileName(file.name);
        setTransferProgress(0);

        const buffer = await file.arrayBuffer();
        const bytes = new Uint8Array(buffer);
        await ipc("transfer_file_to_peer", {
          macId,
          fileName: file.name,
          data: bytes,
        });
      }
      setTransferProgress(100);
      setTimeout(() => {
        setTransferProgress(null);
        setTransferFileName(null);
        setIsDragging(false);
      }, 1000);
    } catch (err) {
      console.error("Failed to transfer file to peer:", err);
      setTransferProgress(null);
      setTransferFileName(null);
      setIsDragging(false);
    }
  };

  // Clean up dwell timer on unmount
  useEffect(() => {
    return () => {
      cancelEdgeDwell();
    };
  }, [cancelEdgeDwell]);

  // WebGPU Initialization with fallback to Canvas2D. This effect intentionally
  // runs once: re-creating the device on every resolution change used to drop
  // frames (and leave black tiles) while the new adapter was being requested.
  // Resolution changes are handled synchronously by `resizeGpuTexture`.
  useEffect(() => {
    let disposed = false;
    let createdDevice: GPUDevice | null = null;
    const canvas = canvasRef.current;
    if (!canvas) return;

    const initialWidth = Math.max(1, Math.min(MAX_TEXTURE_DIMENSION, canvas.width || 1));
    const initialHeight = Math.max(1, Math.min(MAX_TEXTURE_DIMENSION, canvas.height || 1));

    const setupGpu = async () => {
      if (!navigator.gpu) {
        setIsWebGpu(false);
        setRendererReady(true);
        return;
      }
      try {
        const adapter = await navigator.gpu.requestAdapter({ powerPreference: "high-performance" });
        if (disposed) return;
        if (!adapter) {
          setIsWebGpu(false);
          setRendererReady(true);
          return;
        }
        const device = await adapter.requestDevice();
        if (disposed) {
          device.destroy();
          return;
        }
        createdDevice = device;
        const context = canvas.getContext("webgpu");
        if (disposed) {
          device.destroy();
          createdDevice = null;
          return;
        }
        if (!context) {
          device.destroy();
          createdDevice = null;
          setIsWebGpu(false);
          setRendererReady(true);
          return;
        }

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
          size: [initialWidth, initialHeight],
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

        if (!disposed) {
          gpuResourcesRef.current = {
            device,
            context,
            pipeline,
            uniformBuffer,
            sampler,
            texture,
            bindGroup,
            currentWidth: initialWidth,
            currentHeight: initialHeight,
          };
          setIsWebGpu(true);
          setRendererReady(true);
        } else {
          device.destroy();
          createdDevice = null;
        }
      } catch (err) {
        if (!disposed) {
          console.warn("WebGPU setup skipped or failed, using Canvas2D:", err);
          setIsWebGpu(false);
          setRendererReady(true);
        }
      }
    };

    setupGpu().catch((err: unknown) => {
      if (!disposed) {
        console.warn("Failed to setup GPU:", err);
        setIsWebGpu(false);
        setRendererReady(true);
      }
    });

    return () => {
      disposed = true;
      if (renderFrameRef.current !== null) {
        window.cancelAnimationFrame(renderFrameRef.current);
        renderFrameRef.current = null;
      }
      if (gpuResourcesRef.current) {
        gpuResourcesRef.current.context.unconfigure();
        gpuResourcesRef.current.texture.destroy();
        gpuResourcesRef.current.uniformBuffer.destroy();
        gpuResourcesRef.current.device.destroy();
        gpuResourcesRef.current = null;
      } else if (createdDevice) {
        createdDevice.destroy();
        createdDevice = null;
      }
    };
  }, []);

  // Recreate texture when the peer resolution changes. Frame headers can
  // arrive before React props update, so `handleBinaryFrame` also calls this.
  useEffect(() => {
    const gpu = gpuResourcesRef.current;
    if (gpu) {
      resizeGpuTexture(gpu, width, height);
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

    const { buffer, f32, u32 } = uniformScratchRef.current;
    f32[0] = gpu.currentWidth;
    f32[1] = gpu.currentHeight;
    f32[2] = canvas.width;
    f32[3] = canvas.height;
    f32[4] = 0.85; // CAS sharpness
    u32[5] = mode;

    gpu.device.queue.writeBuffer(gpu.uniformBuffer, 0, buffer);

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

  // Coalesce on-demand render passes when outside the active VSync loop.
  const scheduleRender = useCallback(() => {
    if (renderPendingRef.current) return;
    renderPendingRef.current = true;
    renderFrameRef.current = window.requestAnimationFrame(() => {
      renderFrameRef.current = null;
      renderPendingRef.current = false;
      const gpu = gpuResourcesRef.current;
      if (gpu) {
        renderWebGpu(gpu, filterModeRef.current);
      }
    });
  }, [renderWebGpu]);

  // Presentation loop while connected: keeps the WebGPU swapchain active and
  // presents the latest GPU texture. Capped at PRESENT_HZ so the renderer stops
  // pointlessly re-presenting an unchanged texture hundreds of times per second
  // (which previously inflated the "FPS" readout to ~300 while the true stream
  // rate was far lower). A frame is still presented immediately when a new one
  // arrives, so the cap never adds latency.
  useEffect(() => {
    if (!connected || !rendererReady) return;
    let rafId: number | null = null;
    let active = true;
    let lastPresent = 0;
    // Tolerance so a 60 Hz rAF loop is not accidentally quantized down to
    // ~54 fps: the browser's timestamps jitter a little below the nominal
    // 16.67 ms interval, and a strict comparison then skips every ninth frame.
    // Subtracting 1 ms still prevents double-presenting on 120 Hz displays
    // (8.3 ms intervals stay below the threshold), so the cap remains exact.
    const minIntervalMs = 1000 / PRESENT_HZ - 1;

    const tick = (timestamp: number) => {
      if (!active) return;
      if (hasFrameRef.current && timestamp - lastPresent >= minIntervalMs) {
        const gpu = gpuResourcesRef.current;
        if (gpu) {
          renderWebGpu(gpu, filterModeRef.current);
          lastPresent = timestamp;
          frameCountRef.current += 1;
        }
      }
      rafId = window.requestAnimationFrame(tick);
    };

    rafId = window.requestAnimationFrame(tick);
    return () => {
      active = false;
      if (rafId !== null) {
        window.cancelAnimationFrame(rafId);
      }
    };
  }, [connected, rendererReady, renderWebGpu]);

  // Zero-copy binary frame handling. Frame dimensions come from the batch
  // header, not React props: a resize can reach the UI before `peer-resized`
  // is re-rendered, and writing into a stale texture silently drops rects.
  const handleBinaryFrame = useCallback((buffer: ArrayBuffer) => {
    const view = new DataView(buffer);
    if (view.byteLength < 8) return;
    const frameWidth = view.getUint16(0, true);
    const frameHeight = view.getUint16(2, true);
    const rectCount = view.getUint16(4, true);
    if (frameWidth === 0 || frameHeight === 0) return;
    hasFrameRef.current = true;
    let offset = 8;

    const canvas = canvasRef.current;
    if (!canvas) return;

    const gpu = gpuResourcesRef.current;
    if (gpu) {
      if (!resizeGpuTexture(gpu, frameWidth, frameHeight)) return;
      if (canvas.width !== gpu.currentWidth) canvas.width = gpu.currentWidth;
      if (canvas.height !== gpu.currentHeight) canvas.height = gpu.currentHeight;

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

        const visibleWidth = Math.min(rw, Math.max(0, frameWidth - rx));
        const visibleHeight = Math.min(rh, Math.max(0, frameHeight - ry));
        if (visibleWidth === 0 || visibleHeight === 0) continue;

        gpu.device.queue.writeTexture(
          { texture: gpu.texture, origin: { x: rx, y: ry, z: 0 } },
          rgba,
          { bytesPerRow: rw * 4, rowsPerImage: rh },
          { width: visibleWidth, height: visibleHeight, depthOrArrayLayers: 1 }
        );
      }
      scheduleRender();
      return;
    }

    if (!rendererReady) return;

    // Canvas2D Fallback
    if (canvas.width !== frameWidth) canvas.width = frameWidth;
    if (canvas.height !== frameHeight) canvas.height = frameHeight;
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
      if (rx >= frameWidth || ry >= frameHeight || rw === 0 || rh === 0) continue;
      const imgData = new ImageData(bytes, rw, rh);
      ctx.putImageData(imgData, rx, ry);
    }
  }, [rendererReady, scheduleRender]);

  // Subscribe to the Tauri binary Channel only once a renderer is ready and
  // the session is actually connected. `connected` must be in the deps: the
  // viewport mounts (and becomes renderer-ready) before the first connection,
  // and without it the channel would never attach on the first connect.
  // Attaching later is safe: the session replies with a full refresh on
  // attach, so the first frame can never be lost to a GPU setup race.
  //
  // Each attach uses a fresh channel id and detaches its own id on cleanup:
  // several viewports can watch the same peer (1x2/2x2 layouts), and a stale
  // detach from a StrictMode remount can never remove a newer channel.
  useEffect(() => {
    if (!connected || !rendererReady) return;
    if (frameChannelBaseRef.current === null) {
      frameChannelBaseRef.current = `vp-${Math.random().toString(36).slice(2, 10)}`;
    }
    const channelId = `${frameChannelBaseRef.current}-${++frameChannelSeqRef.current}`;
    const frameChannel = new Channel<ArrayBuffer>();
    frameChannel.onmessage = (buffer: ArrayBuffer) => {
      handleBinaryFrame(buffer);
    };

    ipc("stream_frames", { macId, channelId, onFrame: frameChannel }).catch((err: unknown) => {
      console.warn("Failed to subscribe to binary frame channel:", err);
    });
    return () => {
      ipc("detach_frame_stream", { macId, channelId }).catch(warnOnReject("detach_frame_stream"));
    };
  }, [connected, macId, handleBinaryFrame, rendererReady]);

  // Hardware cursor synchronization
  useEffect(() => {
    const unlistenCursor = onIpcEvent("mac-cursor-update", (event) => {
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
    // Prefer the live canvas size: frame headers resize it synchronously and
    // React props can lag a few milliseconds behind a peer resolution change.
    const remoteWidth = canvas.width > 1 ? canvas.width : width;
    const remoteHeight = canvas.height > 1 ? canvas.height : height;
    if (remoteWidth <= 0 || remoteHeight <= 0) return [0, 0];
    const rect = canvas.getBoundingClientRect();
    const rx = Math.max(0, Math.min(remoteWidth - 1, Math.round(((e.clientX - rect.left) / rect.width) * remoteWidth)));
    const ry = Math.max(0, Math.min(remoteHeight - 1, Math.round(((e.clientY - rect.top) / rect.height) * remoteHeight)));
    return [rx, ry];
  };

  const flushPendingPointer = useCallback(() => {
    const pending = pendingPointerRef.current;
    pendingPointerRef.current = null;
    if (!pending) return;
    ipc("send_pointer_event", {
      macId,
      buttonMask: pending.mask,
      x: pending.x,
      y: pending.y,
    }).catch((err: unknown) => {
      console.warn("Failed to send coalesced pointer event:", err);
    });
  }, [macId]);

  const queuePointerMove = useCallback((x: number, y: number) => {
    pendingPointerRef.current = { x, y, mask: buttonMaskRef.current };
    if (pointerFrameRef.current !== null) return;
    pointerFrameRef.current = window.requestAnimationFrame(() => {
      pointerFrameRef.current = null;
      flushPendingPointer();
    });
  }, [flushPendingPointer]);

  const sendPointerNow = useCallback((x: number, y: number) => {
    if (pointerFrameRef.current !== null) {
      window.cancelAnimationFrame(pointerFrameRef.current);
      pointerFrameRef.current = null;
    }
    pendingPointerRef.current = null;
    ipc("send_pointer_event", {
      macId,
      buttonMask: buttonMaskRef.current,
      x,
      y,
    }).catch((err: unknown) => {
      console.warn("Failed to send pointer event:", err);
    });
  }, [macId]);

  const handleMouseMove = (e: MouseEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    if (!isLocalMouseActiveRef.current) {
      isLocalMouseActiveRef.current = true;
      setIsLocalMouseActive(true);
    }
    if (localMouseTimerRef.current) {
      window.clearTimeout(localMouseTimerRef.current);
    }
    localMouseTimerRef.current = window.setTimeout(() => {
      isLocalMouseActiveRef.current = false;
      setIsLocalMouseActive(false);
    }, 1500);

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
    queuePointerMove(x, y);
  };

  const handleMouseDown = (e: MouseEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    e.currentTarget.focus();
    const [x, y] = toRemoteCoords(e);
    if (e.button === 0) buttonMaskRef.current |= 1;
    if (e.button === 1) buttonMaskRef.current |= 2;
    if (e.button === 2) buttonMaskRef.current |= 4;
    sendPointerNow(x, y);
  };

  const handleMouseUp = (e: MouseEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    const [x, y] = toRemoteCoords(e);
    if (e.button === 0) buttonMaskRef.current &= ~1;
    if (e.button === 1) buttonMaskRef.current &= ~2;
    if (e.button === 2) buttonMaskRef.current &= ~4;
    sendPointerNow(x, y);
  };

  const handleWheel = (e: WheelEvent<HTMLCanvasElement>) => {
    if (!connected) return;
    const [x, y] = toRemoteCoords(e);
    ipc("send_wheel_event", {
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
    ipc("send_windows_key", {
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
    ipc("send_windows_key", {
      macId,
      domCode: e.code,
      keyChar: ch,
      down: false,
    }).catch((err: unknown) => {
      console.warn("Failed to send key up event:", err);
    });
  };

  const handleTakeSnapshot = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    try {
      if (gpuResourcesRef.current) {
        renderWebGpu(gpuResourcesRef.current, filterModeRef.current);
      }
      const dataUrl = canvas.toDataURL("image/png");
      const a = document.createElement("a");
      a.href = dataUrl;
      const ts = new Date().toISOString().replace(/[:.]/g, "-");
      a.download = `orchardpane-snapshot-${macId}-${ts}.png`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
    } catch (err: unknown) {
      console.warn("Failed to capture snapshot:", err);
    }
  }, [macId, renderWebGpu]);

  useEffect(() => {
    const onSnapshotEvent = (e: Event) => {
      const custom = e as CustomEvent<{ macId?: string }>;
      if (!custom.detail?.macId || custom.detail.macId === macId) {
        handleTakeSnapshot();
      }
    };
    window.addEventListener("orchard-snapshot", onSnapshotEvent);
    return () => window.removeEventListener("orchard-snapshot", onSnapshotEvent);
  }, [handleTakeSnapshot, macId]);

  const startRecording = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    try {
      if (gpuResourcesRef.current) {
        renderWebGpu(gpuResourcesRef.current, filterModeRef.current);
      }
      const stream = canvas.captureStream(60);
      let mimeType = "video/webm;codecs=vp9";
      if (!MediaRecorder.isTypeSupported(mimeType)) {
        mimeType = "video/webm";
      }
      const recorder = new MediaRecorder(stream, { mimeType });
      recordedChunksRef.current = [];
      recorder.ondataavailable = (e) => {
        if (e.data.size > 0) {
          recordedChunksRef.current.push(e.data);
        }
      };
      recorder.onstop = () => {
        if (recordedChunksRef.current.length > 0) {
          const blob = new Blob(recordedChunksRef.current, { type: mimeType });
          const url = URL.createObjectURL(blob);
          const a = document.createElement("a");
          a.href = url;
          const ts = new Date().toISOString().replace(/[:.]/g, "-");
          a.download = `orchardpane-recording-${macId}-${ts}.webm`;
          document.body.appendChild(a);
          a.click();
          document.body.removeChild(a);
          URL.revokeObjectURL(url);
        }
        recordedChunksRef.current = [];
      };

      recorder.start(1000);
      mediaRecorderRef.current = recorder;
      setIsRecording(true);
      setRecordDurationSec(0);
      recordIntervalRef.current = window.setInterval(() => {
        setRecordDurationSec((s) => s + 1);
      }, 1000);
    } catch (err: unknown) {
      console.warn("Failed to start session recording:", err);
    }
  }, [macId, renderWebGpu]);

  const stopRecording = useCallback(() => {
    if (mediaRecorderRef.current && mediaRecorderRef.current.state !== "inactive") {
      mediaRecorderRef.current.stop();
      mediaRecorderRef.current = null;
    }
    if (recordIntervalRef.current) {
      clearInterval(recordIntervalRef.current);
      recordIntervalRef.current = null;
    }
    setIsRecording(false);
  }, []);

  const toggleRecording = useCallback(() => {
    if (isRecording) {
      stopRecording();
    } else {
      startRecording();
    }
  }, [isRecording, startRecording, stopRecording]);

  useEffect(() => {
    return () => {
      if (recordIntervalRef.current) clearInterval(recordIntervalRef.current);
      if (mediaRecorderRef.current && mediaRecorderRef.current.state !== "inactive") {
        mediaRecorderRef.current.stop();
      }
      if (localMouseTimerRef.current) {
        window.clearTimeout(localMouseTimerRef.current);
      }
      if (renderFrameRef.current !== null) {
        window.cancelAnimationFrame(renderFrameRef.current);
        renderFrameRef.current = null;
      }
      if (pointerFrameRef.current !== null) {
        window.cancelAnimationFrame(pointerFrameRef.current);
        pointerFrameRef.current = null;
      }
    };
  }, []);

  const formatRecordTime = (secs: number) => {
    const m = Math.floor(secs / 60);
    const s = secs % 60;
    return `${m.toString().padStart(2, "0")}:${s.toString().padStart(2, "0")}`;
  };

  const handleSwitchDisplay = (displayId: number) => {
    setActiveDisplayId(displayId);
    ipc("switch_remote_display", { macId, displayId }).catch((err: unknown) => {
      console.warn("Failed to switch remote display:", err);
    });
  };

  const handleFocus = () => {
    if (!connected) return;
    ipc("set_viewport_capture_active", { active: true }).catch((err: unknown) => {
      console.warn("Failed to activate viewport capture:", err);
    });
  };

  const handleBlur = () => {
    cancelEdgeDwell();
    ipc("set_viewport_capture_active", { active: false }).catch((err: unknown) => {
      console.warn("Failed to deactivate viewport capture:", err);
    });
    ipc("release_all_keys", { macId }).catch((err: unknown) => {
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
        setIsLocalMouseActive(false);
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
      <div
        style={{
          position: "relative",
          display: "inline-flex",
          alignItems: "center",
          justifyContent: "center",
          maxWidth: "100%",
          maxHeight: "100%",
        }}
      >
        <canvas
          ref={canvasRef}
          tabIndex={0}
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

        {/* Remote Presenter Cursor Overlay (Zero dirty tiles, no double cursors) */}
        {remoteCursor && !isLocalMouseActive && (
          <div
            style={{
              position: "absolute",
              left: `${(remoteCursor.x / width) * 100}%`,
              top: `${(remoteCursor.y / height) * 100}%`,
              pointerEvents: "none",
              transform: "translate(-2px, -2px)",
              zIndex: 40,
              transition: "left 0.04s linear, top 0.04s linear",
            }}
          >
            <svg width="24" height="24" viewBox="0 0 24 24" fill="none">
              <path
                d="M3 3l7 18 3-7 7-3L3 3z"
                fill="#3b82f6"
                stroke="#ffffff"
                strokeWidth="1.5"
                strokeLinejoin="round"
              />
            </svg>
            <span
              style={{
                marginLeft: 14,
                marginTop: -6,
                display: "inline-block",
                fontSize: 10,
                background: "rgba(59, 130, 246, 0.9)",
                color: "#ffffff",
                padding: "1px 5px",
                borderRadius: 3,
                fontWeight: 600,
                whiteSpace: "nowrap",
                boxShadow: "0 2px 4px rgba(0,0,0,0.4)",
              }}
            >
              Remote Presenter
            </span>
          </div>
        )}
      </div>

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

        {/* Multi-Monitor Selector */}
        {remoteDisplays.length > 1 && (
          <select
            value={activeDisplayId ?? remoteDisplays[0]?.id}
            onChange={(e) => handleSwitchDisplay(Number(e.target.value))}
            onMouseDown={(e) => e.stopPropagation()}
            style={{
              background: "rgba(15,20,32,0.85)",
              border: "1px solid #3b82f6",
              padding: "4px 8px",
              borderRadius: 6,
              fontSize: 11,
              color: "#93c5fd",
              cursor: "pointer",
              outline: "none",
            }}
            title="Switch Remote Monitor"
          >
            {remoteDisplays.map((d) => (
              <option key={d.id} value={d.id}>
                🖥 {d.name || `Display ${d.id}`} ({d.width}×{d.height}){d.is_primary ? " ★" : ""}
              </option>
            ))}
          </select>
        )}

        <button
          onMouseDown={(e) => e.preventDefault()}
          onClick={handleTakeSnapshot}
          style={{
            background: "rgba(15,20,32,0.85)",
            border: "1px solid #263047",
            padding: "4px 8px",
            borderRadius: 6,
            fontSize: 11,
            color: "#93c5fd",
            cursor: "pointer",
          }}
          title="Capture Lossless PNG Snapshot"
        >
          📷 Snapshot
        </button>

        <button
          onMouseDown={(e) => e.preventDefault()}
          onClick={toggleRecording}
          style={{
            background: isRecording ? "rgba(239, 68, 68, 0.25)" : "rgba(15,20,32,0.85)",
            border: isRecording ? "1px solid #ef4444" : "1px solid #263047",
            padding: "4px 8px",
            borderRadius: 6,
            fontSize: 11,
            color: isRecording ? "#fca5a5" : "#94a3b8",
            cursor: "pointer",
            display: "flex",
            alignItems: "center",
            gap: 5,
          }}
          title={isRecording ? "Stop Recording Session" : "Start 60 FPS WebM Session Recording"}
        >
          <span
            style={{
              width: 8,
              height: 8,
              borderRadius: isRecording ? 2 : 4,
              background: isRecording ? "#ef4444" : "#9ca3af",
              display: "inline-block",
            }}
          />
          {isRecording ? `REC ${formatRecordTime(recordDurationSec)}` : "Record"}
        </button>

        <button
          onMouseDown={(e) => e.preventDefault()}
          onClick={() => setAudioMuted((prev) => !prev)}
          style={{
            background: audioMuted ? "rgba(239, 68, 68, 0.2)" : "rgba(34, 197, 94, 0.2)",
            border: audioMuted ? "1px solid #ef4444" : "1px solid #22c55e",
            padding: "4px 8px",
            borderRadius: 6,
            fontSize: 11,
            color: audioMuted ? "#fca5a5" : "#86efac",
            cursor: "pointer",
          }}
          title={audioMuted ? "Unmute Peer Audio" : "Mute Peer Audio"}
        >
          {audioMuted ? "🔇 Muted" : "🔊 Audio"}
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
            ? `${isWebGpu ? "⚡ WebGPU" : "🎨 Canvas2D"} • ${width}×${height} • ${metrics ? metrics.stream_fps : 0} fps stream${metrics ? ` • ${metrics.rtt_ms.toFixed(1)}ms RTT • ${(metrics.network_kbps / 1000).toFixed(1)} Mbps net` : ""}`
            : "Disconnected — Click Connect to start remote session"}
        </div>
      </div>
    </div>
  );
};

export const RemoteViewport = MacViewport;
