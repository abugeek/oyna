#!/usr/bin/env python3
"""Measure glass-to-glass latency and A/V skew from an external camera recording.

Record the host and client displays (and optionally the client speaker) with one
high-frame-rate camera while scripts/latency-flash.ps1 alternates a full-screen
white/black pattern and plays a short click. Then:

    python scripts/measure-latency.py capture.mp4 --fps 240 \
        --host-roi 0,0,960,540 --client-roi 960,0,960,540

The script detects luminance rising edges inside each ROI. Each host flash is
matched to the first client flash after it; the difference is true
glass-to-glass latency including display scanout (one camera frame of
quantization remains). Audio onsets are matched to client flashes to report
A/V skew at the viewer.

Requirements: Python 3.9+, numpy, opencv-python, and ffmpeg on PATH for the
audio track. The camera must see both screens in the same frame and must not
auto-expose aggressively. Use a manual/fixed exposure if possible.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
import wave
from collections.abc import Iterable
from pathlib import Path

try:
    import cv2
    import numpy as np
except ImportError as error:  # pragma: no cover - dependency message
    raise SystemExit("install numpy and opencv-python: pip install numpy opencv-python") from error


def parse_roi(value: str) -> tuple[int, int, int, int]:
    parts = [int(part) for part in value.split(",")]
    if len(parts) != 4 or min(parts[2:]) <= 0:
        raise argparse.ArgumentTypeError("ROI must be x,y,width,height")
    return parts[0], parts[1], parts[2], parts[3]


def percentile(values: Iterable[float], fraction: float) -> float:
    ordered = sorted(values)
    if not ordered:
        return 0.0
    return ordered[min(len(ordered) - 1, int(len(ordered) * fraction))]


def luma_series(capture: cv2.VideoCapture, roi: tuple[int, int, int, int], limit: int | None):
    x, y, width, height = roi
    values: list[float] = []
    frame = 0
    while limit is None or frame < limit:
        ok, image = capture.read()
        if not ok:
            break
        frame_image = image[y : y + height, x : x + width]
        if frame_image.size == 0:
            raise SystemExit(f"ROI {roi} is outside the {image.shape[1]}x{image.shape[0]} video")
        gray = cv2.cvtColor(frame_image, cv2.COLOR_BGR2GRAY)
        values.append(float(np.mean(gray)))
        frame += 1
    return values


def smooth(values: list[float], radius: int = 1) -> list[float]:
    if radius <= 0 or not values:
        return values
    kernel = np.ones(radius * 2 + 1, dtype=np.float64) / (radius * 2 + 1)
    return np.convolve(np.asarray(values), kernel, mode="same").tolist()


def rising_edges(
    values: list[float], fps: float, min_contrast: float, refractory_ms: float
) -> list[float]:
    if not values:
        return []
    smoothed = smooth(values)
    low, high = min(smoothed), max(smoothed)
    if high - low < min_contrast:
        return []
    threshold = (low + high) / 2.0
    edges: list[float] = []
    last = -1e9
    for index in range(1, len(smoothed)):
        if smoothed[index - 1] <= threshold < smoothed[index]:
            timestamp_ms = index * 1000.0 / fps
            if timestamp_ms - last >= refractory_ms:
                edges.append(timestamp_ms)
                last = timestamp_ms
    return edges


def extract_audio(path: Path) -> tuple[np.ndarray, int] | None:
    if shutil.which("ffmpeg") is None:
        return None
    with tempfile.TemporaryDirectory(prefix="orchard-latency-") as directory:
        wav_path = Path(directory) / "audio.wav"
        result = subprocess.run(
            [
                "ffmpeg",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-i",
                str(path),
                "-vn",
                "-ac",
                "1",
                "-ar",
                "48000",
                "-f",
                "wav",
                str(wav_path),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if result.returncode != 0 or not wav_path.exists():
            return None
        with wave.open(str(wav_path), "rb") as handle:
            rate = handle.getframerate()
            channels = handle.getnchannels()
            width = handle.getsampwidth()
            raw = handle.readframes(handle.getnframes())
        if width != 2:
            return None
        samples = np.frombuffer(raw, dtype="<i2").astype(np.float64)
        if channels > 1:
            samples = samples.reshape(-1, channels).mean(axis=1)
        return samples, rate


def audio_onsets(samples: np.ndarray, rate: int, threshold_ratio: float = 0.18) -> list[float]:
    if samples.size == 0:
        return []
    envelope = np.abs(samples)
    window = max(1, rate // 200)  # 5 ms
    envelope = np.convolve(envelope, np.ones(window) / window, mode="same")
    peak = float(envelope.max())
    if peak <= 0:
        return []
    threshold = peak * threshold_ratio
    edges: list[float] = []
    silent_for = rate // 40  # 25 ms required between clicks
    last = -silent_for
    for index, value in enumerate(envelope):
        if value > threshold and index - last >= silent_for:
            # Refine to the first sample near the threshold in this burst.
            start = max(0, index - window)
            while start < index and envelope[start] < threshold:
                start += 1
            edges.append(start * 1000.0 / rate)
            last = index
    return edges


def match_after(host_edges: list[float], client_edges: list[float], max_ms: float) -> list[float]:
    latencies: list[float] = []
    for host in host_edges:
        candidates = [client - host for client in client_edges if 0.0 <= client - host <= max_ms]
        if candidates:
            latencies.append(min(candidates))
    return latencies


def av_skew(client_edges: list[float], audio_edges: list[float], max_ms: float) -> list[float]:
    offsets: list[float] = []
    for audio in audio_edges:
        candidates = [audio - client for client in client_edges if abs(audio - client) <= max_ms]
        if candidates:
            offsets.append(min(candidates, key=abs))
    return offsets


def summarize(values: list[float]) -> dict[str, float]:
    if not values:
        return {"samples": 0, "p50_ms": 0.0, "p95_ms": 0.0, "max_ms": 0.0, "min_ms": 0.0}
    return {
        "samples": len(values),
        "p50_ms": round(percentile(values, 0.50), 2),
        "p95_ms": round(percentile(values, 0.95), 2),
        "max_ms": round(max(values), 2),
        "min_ms": round(min(values), 2),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("video", type=Path)
    parser.add_argument("--fps", type=float, default=0.0, help="override camera fps")
    parser.add_argument("--host-roi", type=parse_roi, default=None, help="x,y,width,height")
    parser.add_argument("--client-roi", type=parse_roi, default=None, help="x,y,width,height")
    parser.add_argument("--max-latency-ms", type=float, default=2000.0)
    parser.add_argument("--min-contrast", type=float, default=25.0)
    parser.add_argument("--refractory-ms", type=float, default=80.0)
    parser.add_argument("--audio-threshold", type=float, default=0.18)
    parser.add_argument("--json", type=Path, default=None, help="write full results here")
    args = parser.parse_args()

    if not args.video.exists():
        raise SystemExit(f"video not found: {args.video}")
    capture = cv2.VideoCapture(str(args.video))
    if not capture.isOpened():
        raise SystemExit(f"could not open {args.video}")
    fps = args.fps or float(capture.get(cv2.CAP_PROP_FPS) or 0.0)
    if fps <= 0:
        raise SystemExit("camera fps is unknown; pass --fps")
    frame_count = int(capture.get(cv2.CAP_PROP_FRAME_COUNT) or 0) or None
    width = int(capture.get(cv2.CAP_PROP_FRAME_WIDTH))
    height = int(capture.get(cv2.CAP_PROP_FRAME_HEIGHT))
    host_roi = args.host_roi or (0, 0, max(1, width // 2), height)
    client_roi = args.client_roi or (width // 2, 0, max(1, width - width // 2), height)

    host_luma = luma_series(capture, host_roi, frame_count)
    capture.set(cv2.CAP_PROP_POS_FRAMES, 0)
    client_luma = luma_series(capture, client_roi, frame_count)
    capture.release()

    host_edges = rising_edges(host_luma, fps, args.min_contrast, args.refractory_ms)
    client_edges = rising_edges(client_luma, fps, args.min_contrast, args.refractory_ms)
    latencies = match_after(host_edges, client_edges, args.max_latency_ms)
    audio = extract_audio(args.video)
    offsets = (
        av_skew(
            client_edges,
            audio_onsets(audio[0], audio[1], args.audio_threshold),
            args.max_latency_ms,
        )
        if audio
        else []
    )

    result = {
        "video": str(args.video),
        "camera_fps": fps,
        "frame_size": [width, height],
        "rois": {"host": host_roi, "client": client_roi},
        "host_flashes": len(host_edges),
        "client_flashes": len(client_edges),
        "glass_to_glass": summarize(latencies),
        "av_skew": summarize(offsets),
        "notes": [
            "glass_to_glass is client flash minus host flash on the same camera clock",
            "av_skew is audio onset minus client flash onset; positive means audio is late",
            "camera frame quantization is 1000/camera_fps ms",
        ],
    }
    text = json.dumps(result, indent=2)
    print(text)
    if args.json:
        args.json.write_text(text + "\n", encoding="utf-8")
    if result["glass_to_glass"]["samples"] == 0:
        print(
            "warning: no host/client flash pairs; check ROIs, polarity, and --min-contrast",
            file=sys.stderr,
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
