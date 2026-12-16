#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
bash build-transport.sh
DEVICE_ID="${1:?Usage: bash run-device.sh DEVICE_ID [HOST] [PORT] [h264|hevc|av1]}"
HOST_ADDRESS="${2:-${OYNA_WIN_HOST:?Pass HOST or set OYNA_WIN_HOST}}"
HOST_PORT="${3:-5901}"
HOST_CODEC="${4:-hevc}"
CONNECTION_ARGS=()
xcrun devicectl device info lockState --device "$DEVICE_ID" --timeout 15
xcodegen generate
xcodebuild -project Oyna.xcodeproj -scheme Oyna \
  -destination "id=$DEVICE_ID" -derivedDataPath .build-device \
  -allowProvisioningUpdates -allowProvisioningDeviceRegistration \
  build "DEVELOPMENT_TEAM=${DEVELOPMENT_TEAM:-JVSN9NMGVQ}"
xcrun devicectl device install app --device "$DEVICE_ID" \
  .build-device/Build/Products/Debug-iphoneos/Oyna.app
if [[ -n "${PAIRING_FILE:-}" ]]; then
  xcrun devicectl device copy to --device "$DEVICE_ID" --source "$PAIRING_FILE" \
    --destination Documents/pairing.key --domain-type appDataContainer \
    --domain-identifier oyna.abugeek.ios
  CONNECTION_ARGS=(--pairing-document pairing.key)
elif [[ "${PAIR_DEVICE:-0}" == "1" ]]; then
  CONNECTION_ARGS=(--pair-device)
fi
APP_ARGS=(--host "$HOST_ADDRESS" --port "$HOST_PORT" \
  --codec "$HOST_CODEC" ${CONNECTION_ARGS[@]+"${CONNECTION_ARGS[@]}"} --autoconnect)
if [[ "${OYNA_UDP:-0}" == "1" ]]; then
  APP_ARGS+=(--udp)
fi
if [[ -n "${OYNA_INTENT:-}" ]]; then
  APP_ARGS+=(--intent "$OYNA_INTENT")
fi
if [[ "${OYNA_LEGACY_QUALITY:-0}" == "1" ]]; then
  APP_ARGS+=(--legacy-quality)
fi
case "${OYNA_POLICY:-}" in
  shadow) APP_ARGS+=(--policy-shadow) ;;
  active) APP_ARGS+=(--policy-active --policy-shadow) ;;
esac
if [[ "${OYNA_DIAGNOSTICS:-0}" == "1" ]]; then
  APP_ARGS+=(--diagnostics)
fi
xcrun devicectl device process launch --device "$DEVICE_ID" --terminate-existing \
  oyna.abugeek.ios -- "${APP_ARGS[@]}"
