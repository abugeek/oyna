#!/usr/bin/env bash
# Real iPhone smoke test against a running macOS host.
#
# Requires: Xcode, an unlocked iPhone with Developer Mode and Local Network
# permission, and (for paired hosts) PAIRING_FILE pointing at the host key.
#
#   DEVICE_ID=... HOST=192.168.1.4 PORT=5901 bash scripts/smoke-ios-real-device.sh
#   UDP=0 ...   # force TCP (default requests UDP)
#
# The script builds/installs through docs/ios-client/run-device.sh, waits for the app
# to write its diagnostics file, then checks that frames were decoded and which
# transport was negotiated. It does not replace the camera latency probe.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DEVICE_ID="${DEVICE_ID:?Set DEVICE_ID to the iPhone UDID}"
HOST="${HOST:-192.168.1.4}"
PORT="${PORT:-5901}"
CODEC="${CODEC:-hevc}"
DURATION="${DURATION:-20}"
STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="$ROOT/.tmp/smoke-ios-$STAMP"
mkdir -p "$OUT"

echo "== Oyna iPhone smoke: $HOST:$PORT =="
if ! python3 - "$HOST" "$PORT" <<'PY'
import socket, sys
host, port = sys.argv[1], int(sys.argv[2])
with socket.create_connection((host, port), timeout=3):
    pass
PY
then
  echo "TCP $HOST:$PORT is not reachable" >&2
  exit 1
fi
echo "TCP listener reachable."

echo "Building, installing, and launching the app..."
OYNA_DIAGNOSTICS=1 OYNA_UDP="${UDP:-1}" bash "$ROOT/docs/ios-client/run-device.sh" \
  "$DEVICE_ID" "$HOST" "$PORT" "$CODEC"

echo "Waiting ${DURATION}s for stream metrics..."
sleep "$DURATION"

METRICS="$OUT/stream-metrics.json"
xcrun devicectl device copy from --device "$DEVICE_ID" \
  --source Documents/stream-metrics.json --destination "$METRICS" \
  --domain-type appDataContainer --domain-identifier dev.oyna.mobile || true

if [[ ! -f "$METRICS" ]]; then
  echo "No stream-metrics.json was copied; open the app Diagnostics screen and retry." >&2
  exit 2
fi

python3 - "$METRICS" "${UDP:-1}" <<'PY'
import json, sys
path, want_udp = sys.argv[1], sys.argv[2] == "1"
with open(path, "r", encoding="utf-8") as handle:
    metrics = json.load(handle)
frames = int(metrics.get("frameCount", metrics.get("frames", 0)))
transport = str(metrics.get("transport", ""))
print(f"frames={frames} transport={transport}")
if frames <= 0:
    raise SystemExit("no decoded frames: handshake or decode failed")
if not transport:
    raise SystemExit("metrics did not report a transport")
if want_udp and "UDP" not in transport.upper():
    raise SystemExit(f"requested UDP but negotiated {transport!r}")
print("iPhone smoke passed.")
PY

echo "Metrics: $METRICS"
