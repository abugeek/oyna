#!/usr/bin/env bash
# ./hour-test.sh PHONE_IP: waits for the Android phone to be unplugged, then sends 1 MB to every
# variant after 1, 5 and 20 minutes, and again after a further hour of silence.
# The run counts only if `low` fails: Honor freezes nothing while the phone charges or shows the app.
set -uo pipefail
cd "$(dirname "$0")/rust"
ADB="${ANDROID_HOME:-$HOME/Library/Android/sdk}/platform-tools/adb"
ip=$1
plugged() { "$ADB" devices | grep -q "device$"; }
say() { echo "$(date '+%H:%M:%S') $*"; }
round() {
  plugged && say "NOTE: the cable is in, so this round does not count"
  say "round: $1"
  port=5977
  for idea in low normal wake exempt manual; do
    echo "  $idea: $(DROP_SPIKE_PORT=$port ./target/release/send "$ip" 1 2>&1 | tail -1 | cut -c1-80)"
    port=$((port + 2))
  done
}
[[ "${2:-}" == now ]] && { round now; exit; }
say "waiting for the cable to come out"
state=
for _ in $(seq 8640); do
  now=$("$ADB" shell 'for i in "" .normal .wake .exempt .manual; do p=oyna.abugeek.dropspike$i
    echo "$p notifications=$(dumpsys package $p | grep -c "POST_NOTIFICATIONS: granted=true") exempt=$(dumpsys deviceidle whitelist | grep -c "$p,")"; done' 2>/dev/null)
  plugged || break
  [[ -n "$now" ]] && state=$now
  sleep 5
done
plugged && { say "never unplugged"; exit 1; }
say "unplugged; last seen state:"; echo "$state"
sleep 60;   round "1 minute"
sleep 200;  round "5 minutes"
sleep 850;  round "20 minutes"
sleep 3600; round "after an hour of silence"
say "end"
