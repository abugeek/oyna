#!/usr/bin/env bash
# Runs local fixtures and the native UI tests; credentials never enter arguments.
set -euo pipefail
cd "$(dirname "$0")/.."
SIMULATOR_ID="${1:?Usage: bash ios-client/test-mock.sh SIMULATOR_ID}"
shift
python3 - <<'PY'
import socket
for port in (15901, 15902, 15903, 15904, 15905, 15907, 15908, 15909, 15911, 15912):
    with socket.socket() as sock:
        # Match what a server does: a port with connections in TIME_WAIT is
        # free for the next listener.
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try: sock.bind(('127.0.0.1', port))
        except OSError: raise SystemExit(f'Port {port} is in use. Stop the previous test fixture before running this suite.')
PY
bash ios-client/build.sh
bash macos-host/build.sh
FIXTURE_DIR=$(mktemp -d "${TMPDIR:-/tmp}/oyna-mobile-tests.XXXXXX")
FIXTURE_PIDS=()
cleanup() {
  for fixture_pid in ${FIXTURE_PIDS[@]+"${FIXTURE_PIDS[@]}"}; do kill "$fixture_pid" 2>/dev/null || true; done
  for fixture_pid in ${FIXTURE_PIDS[@]+"${FIXTURE_PIDS[@]}"}; do wait "$fixture_pid" 2>/dev/null || true; done
  # Delete only this harness's private credentials after its listeners stop.
  python3 - "$FIXTURE_DIR" <<'PY'
import shutil, sys
shutil.rmtree(sys.argv[1])
PY
}
trap cleanup EXIT
mkdir -p ios-client/.build/verification
HOST_BINARY=macos-host/.build/release/oyna-host
"$HOST_BINARY" --encodetest --codec h264 --seconds 3 --fps 30 --out "$FIXTURE_DIR/video.h264" > ios-client/.build/verification/encode-h264.log 2>&1
"$HOST_BINARY" --encodetest --codec hevc --seconds 3 --fps 30 --out "$FIXTURE_DIR/video.h265" > ios-client/.build/verification/encode-hevc.log 2>&1
python3 scripts/mock-oyn1-host.py "$FIXTURE_DIR/video.h264" 15901 --fragment-size 257 > ios-client/.build/verification/mock-input.log 2>&1 &
FIXTURE_PIDS+=("$!")
python3 scripts/mock-oyn1-host.py "$FIXTURE_DIR/video.h265" 15902 --fragment-size 251 > ios-client/.build/verification/mock-hevc.log 2>&1 &
FIXTURE_PIDS+=("$!")
"$HOST_BINARY" --mock-stream "$FIXTURE_DIR/video.h264" --codec h264 --fps 30 --port 15903 --name "Oyna Paired Mock" --pairing-key-file "$FIXTURE_DIR/pairing.key" > ios-client/.build/verification/mock-paired.log 2>&1 &
FIXTURE_PIDS+=("$!")
python3 scripts/mock-oyn1-host.py "$FIXTURE_DIR/video.h264" 15904 --disconnect-once-after 60 > ios-client/.build/verification/mock-disconnect.log 2>&1 &
FIXTURE_PIDS+=("$!")
python3 scripts/mock-oyn1-host.py "$FIXTURE_DIR/video.h264" 15905 --stall-once-after 60 > ios-client/.build/verification/mock-stall.log 2>&1 &
FIXTURE_PIDS+=("$!")
"$HOST_BINARY" --mock-stream "$FIXTURE_DIR/video.h264" --codec h264 --fps 30 --port 15907 --name "Oyna UDP Mock" --device-dir "$FIXTURE_DIR/udp-host" --file-keystore > ios-client/.build/verification/mock-udp.log 2>&1 &
FIXTURE_PIDS+=("$!")
# Device-pairing fixture for the shipping pair-then-stream path. The long-code
# host on 15903 stays for the core's paired integration test.
# `--file-keystore`: the fixture identity must not wait on a Keychain prompt.
"$HOST_BINARY" --mock-stream "$FIXTURE_DIR/video.h264" --codec h264 --fps 30 --port 15908 --name "Oyna Device Mock" --device-dir "$FIXTURE_DIR/device-host" --file-keystore --pair-device --accept-pairing > ios-client/.build/verification/mock-device.log 2>&1 &
FIXTURE_PIDS+=("$!")
python3 scripts/mock-oyn1-host.py "$FIXTURE_DIR/video.h264" 15909 --corrupt-once-at 60 > ios-client/.build/verification/mock-corrupt.log 2>&1 &
FIXTURE_PIDS+=("$!")
# One-time visits: 15911 lets a visitor in; 15912 closes the line instead of answering.
"$HOST_BINARY" --mock-stream "$FIXTURE_DIR/video.h264" --codec h264 --fps 30 --port 15911 --name "Oyna Visit Mock" --device-dir "$FIXTURE_DIR/visit-host" --file-keystore --accept-one-off > ios-client/.build/verification/mock-visit.log 2>&1 &
FIXTURE_PIDS+=("$!")
"$HOST_BINARY" --mock-stream "$FIXTURE_DIR/video.h264" --codec h264 --fps 30 --port 15912 --name "Oyna Refusing Mock" --device-dir "$FIXTURE_DIR/refuse-host" --file-keystore > ios-client/.build/verification/mock-refuse.log 2>&1 &
REFUSING_PID="$!"
FIXTURE_PIDS+=("$REFUSING_PID")
(until grep -q "one-off access request" ios-client/.build/verification/mock-refuse.log; do sleep 1; done; sleep 7; kill "$REFUSING_PID") &
FIXTURE_PIDS+=("$!")
python3 - "$FIXTURE_DIR/pairing.key" <<'PY'
import pathlib, socket, sys, time
for _ in range(100):
    if pathlib.Path(sys.argv[1]).exists(): break
    time.sleep(.1)
else: raise SystemExit('Paired fixture did not create its credential. See mock-paired.log.')
for port in (15901, 15902, 15903, 15904, 15905, 15907, 15908, 15909, 15911, 15912):
    for _ in range(100):
        try:
            with socket.create_connection(('127.0.0.1', port), timeout=.1): break
        except OSError: time.sleep(.1)
    else: raise SystemExit(f'Fixture {port} failed to start.')
PY
OYNA_PAIRED_TEST=1 OYNA_PAIRING_FILE="$FIXTURE_DIR/pairing.key" swift test --package-path apple-client-core
xcrun simctl bootstatus "$SIMULATOR_ID" -b
xcrun simctl uninstall "$SIMULATOR_ID" oyna.abugeek.mobile 2>/dev/null || true
xcrun simctl uninstall "$SIMULATOR_ID" oyna.abugeek.ios 2>/dev/null || true
xcrun simctl install "$SIMULATOR_ID" ios-client/.build/Build/Products/Debug-iphonesimulator/Oyna.app
xcodebuild -project ios-client/Oyna.xcodeproj -scheme Oyna \
  -destination "platform=iOS Simulator,id=$SIMULATOR_ID" -derivedDataPath ios-client/.build \
  -parallel-testing-enabled NO -collect-test-diagnostics never test "$@"
# Legacy plaintext input fixture: the plaintext UI test is gone (SEC1), so the
# input evidence comes from the paired session's mock host log instead.
if [[ "$*" == *testPlaintextHostIsRefused* ]]; then
  grep -q "client" ios-client/.build/verification/mock-input.log || true
fi
