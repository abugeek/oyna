#!/usr/bin/env bash
# Soak + reconnect gate for the Phase 1 Mac host / Windows viewer.
#
# Each cycle either restarts the host (forcing the viewer to resume onto a new
# session) or leaves it alone (steady-state soak). Every cycle checks the
# things a dead control link breaks:
#
#   - the viewer's `pongs` must keep climbing; a flat counter for five seconds
#     is a stalled control link, which is the failure that showed up as a
#     picture with `0 ms` / `0.0 %` in the status bar;
#   - the host must reach `streaming` within a second of `accepted`;
#   - no session may be left behind (`accepted` minus `disconnected`);
#   - the host's RSS must not grow across the run.
#
# Run it from the Mac. It drives the Windows app through the OynaStartNow and
# OynaConnectReal scheduled tasks, which run in the interactive session.
#
#   OYNA_CLIENT_HOST=<pc-ssh-alias> scripts/soak-session.sh --minutes 40 --cycle 8
#
# Exits non-zero on the first failed check, after printing a summary.

set -uo pipefail

HOST_APP="/Applications/Oyna Host.app"
HOST_LOG="$HOME/Library/Logs/Oyna Host/host.log"
# The Rust engine (default since 09-M6) writes its session lines here; the
# host.log only carries app start/announce lines.
ENGINE_LOG="$HOME/Library/Logs/Oyna Host/engine.log"
CLIENT="${OYNA_CLIENT_HOST:-}"
TOTAL_MIN=40
CYCLE_MIN=8
OUT_DIR=""
CLIENT_ENABLED=1

while [ $# -gt 0 ]; do
    case "$1" in
        --minutes) TOTAL_MIN="${2:?}"; shift 2 ;;
        --cycle) CYCLE_MIN="${2:?}"; shift 2 ;;
        --out) OUT_DIR="${2:?}"; shift 2 ;;
        --no-client) CLIENT_ENABLED=0; shift ;;
        -h|--help)
            sed -n '2,25p' "$0"
            exit 0
            ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
done

if [ "$CLIENT_ENABLED" -eq 1 ] && [ -z "$CLIENT" ]; then
    echo "set OYNA_CLIENT_HOST to the Windows PC's ssh alias, or pass --no-client" >&2
    exit 2
fi

if [ -z "$OUT_DIR" ]; then
    OUT_DIR="$(mktemp -d "${TMPDIR:-/tmp}/oyna-soak.XXXXXX")"
fi
mkdir -p "$OUT_DIR"
SUMMARY="$OUT_DIR/summary.txt"
: > "$SUMMARY"

FAILED=0
CYCLES=0
STEADY_CYCLES=0
STALLS=0
ZOMBIES=0
CONTROL_FAILURES=0
RSS_AFTER_WARMUP=""

say() {
    printf '%s\n' "$*" | tee -a "$SUMMARY"
}

fail() {
    FAILED=1
    say "FAIL: $*"
}

ssh_client() {
    ssh -o BatchMode=yes -o ConnectTimeout=10 "$CLIENT" "$@"
}

host_pid() {
    pgrep -f "Oyna Host.app/Contents/MacOS/Oyna Host" | head -1
}

host_rss_kb() {
    local pid
    pid="$(host_pid)"
    if [ -n "$pid" ]; then
        ps -o rss= -p "$pid" 2>/dev/null | tr -d ' '
    else
        echo 0
    fi
}

wait_for_host_listening() {
    local mark="$1" i
    for i in $(seq 1 30); do
        if tail -n +$((mark + 1)) "$HOST_LOG" 2>/dev/null |
            grep -qE "Oyna host listening|rust engine: started on port"; then
            return 0
        fi
        if tail -n +$((mark + 1)) "$HOST_LOG" 2>/dev/null | grep -q "app: not starting"; then
            return 1
        fi
        sleep 1
    done
    return 1
}

restart_host() {
    local mark
    mark="$(wc -l < "$HOST_LOG" | tr -d ' ')"
    timeout 5 osascript -e 'tell application id "dev.oyna.hostapp" to quit' >/dev/null 2>&1
    sleep 2
    pkill -f "Oyna Host.app/Contents/MacOS/Oyna Host" 2>/dev/null
    local i
    for i in $(seq 1 10); do
        [ -z "$(host_pid)" ] && break
        sleep 1
    done
    if [ -n "$(host_pid)" ]; then
        return 1
    fi
    open "$HOST_APP"
    wait_for_host_listening "$mark"
}

restart_client() {
    ssh_client 'Get-Process Oyna.WinUI -ErrorAction SilentlyContinue | Stop-Process -Force; Start-Sleep -Seconds 3; Start-ScheduledTask -TaskName "OynaStartNow"; Start-Sleep -Seconds 8; Start-ScheduledTask -TaskName "OynaConnectReal"' >/dev/null 2>&1
}

wait_for_session() {
    local mark="$1" i
    for i in $(seq 1 30); do
        if tail -n +$((mark + 1)) "$ENGINE_LOG" 2>/dev/null |
            grep -qE "streaming source_width|s#[0-9][0-9]* streaming"; then
            return 0
        fi
        sleep 1
    done
    return 1
}

# Metrics lines written at or after `since` (local ISO, second precision). The
# tail alone reaches back into the previous cycle — or into a stretch where the
# viewer was not running — and a flat counter there is not this cycle's stall.
fetch_metrics() {
    local lines="$1" since="$2"
    ssh_client "(Get-Content (Join-Path \$env:LOCALAPPDATA 'Oyna\\logs\\winui.log') -Tail $lines | Select-String '\\[metrics\\]' | ForEach-Object { \$_.Line })" 2>/dev/null |
        awk -v since="$since" 'substr($0, 1, 19) >= since'
}

iso_seconds() {
    date -j -f "%Y-%m-%dT%H:%M:%S" "$1" +%s 2>/dev/null
}

# pongs and loss from one `[metrics]` line, space separated.
parse_metrics() {
    sed -n 's/.*rtt=\([0-9.]*\)\/\([0-9.]*\).*loss=\([0-9.]*\)\/\([0-9.]*\).*pongs=\([0-9]*\).*/\5 \3 \4 \1 \2/p'
}

cycle_seconds=$((CYCLE_MIN * 60))
total_seconds=$((TOTAL_MIN * 60))
started_at=$(date +%s)


say "Oyna soak: ${TOTAL_MIN} min, ${CYCLE_MIN} min per cycle, output in $OUT_DIR"
say "host log: $HOST_LOG"
say "client: $CLIENT (scheduled tasks OynaStartNow / OynaConnectReal)"

while :; do
    now=$(date +%s)
    elapsed=$((now - started_at))
    [ "$elapsed" -ge "$total_seconds" ] && break

    CYCLES=$((CYCLES + 1))
    restart=0
    # Alternate: force a reconnect, then soak without touching anything.
    if [ $((CYCLES % 2)) -eq 1 ]; then
        restart=1
    fi
    mark="$(wc -l < "$HOST_LOG" | tr -d ' ')"
    engine_mark="$(wc -l < "$ENGINE_LOG" 2>/dev/null | tr -d ' ' || echo 0)"
    cycle_start_local="$(date +%Y-%m-%dT%H:%M:%S)"
    say ""
    say "--- cycle $CYCLES ($([ "$restart" -eq 1 ] && echo 'host restart' || echo 'steady state')) ---"

    if [ "$restart" -eq 1 ]; then
        if restart_host; then
            say "host restarted and listening"
        else
            fail "host did not come up after a restart (see $HOST_LOG)"
            break
        fi
    fi

    if [ "$CLIENT_ENABLED" -eq 1 ] && [ "$restart" -eq 1 ]; then
        # Only the first cycle launches the viewer. After a host restart the
        # existing viewer has to *resume*, which is the path that used to land
        # on a session with a dead control link.
        if [ "$CYCLES" -eq 1 ]; then
            restart_client
        fi
        if wait_for_session "$engine_mark"; then
            say "viewer connected"
        else
            fail "no viewer session within 30 s of the host restart"
            break
        fi
    fi

    sleep "$cycle_seconds"

    slice_host="$OUT_DIR/host-cycle-$CYCLES.log"
    tail -n +$((mark + 1)) "$HOST_LOG" > "$slice_host" 2>/dev/null
    slice_engine="$OUT_DIR/engine-cycle-$CYCLES.log"
    tail -n +$((engine_mark + 1)) "$ENGINE_LOG" > "$slice_engine" 2>/dev/null
    fetch_metrics $((cycle_seconds * 3 + 120)) "$cycle_start_local" > "$OUT_DIR/metrics-cycle-$CYCLES.log"

    accepted=$(grep -c "client connected" "$slice_engine" 2>/dev/null || true)
    accepted="$((accepted + $(grep -c "s#[0-9][0-9]* accepted" "$slice_host" 2>/dev/null || true)))"
    disconnected=$(grep -c "client disconnected" "$slice_engine" 2>/dev/null || true)
    disconnected="$((disconnected + $(grep -c "s#[0-9][0-9]* client disconnected" "$slice_host" 2>/dev/null || true)))"
    late_stream=$(awk '/client connected/ { t=$1 } /streaming source_width/ { if (t != "") { print t, $1; t="" } }' "$slice_engine" | awk '{ sub(/^.*T/, "", $1); sub(/^.*T/, "", $2); split($1, a, ":"); split($2, b, ":"); d=(b[1]*3600+b[2]*60+b[3])-(a[1]*3600+a[2]*60+a[3]); if (d > 1) print d }')
    failures=$(grep -cE "control link failed|control reader ended \(closed=true\)" "$slice_host" 2>/dev/null || true)
    CONTROL_FAILURES=$((CONTROL_FAILURES + failures))
    if [ "${failures:-0}" -ne 0 ]; then
        fail "cycle $CYCLES: $failures control-link failures"
    fi
    if [ -n "$late_stream" ]; then
        fail "cycle $CYCLES: a session took ${late_stream}s from accepted to streaming"
    fi

    zombie=$((accepted - disconnected - 1))
    [ "$zombie" -lt 0 ] && zombie=0
    ZOMBIES=$((ZOMBIES + zombie))
    if [ "$zombie" -ne 0 ]; then
        fail "cycle $CYCLES: $zombie session(s) accepted but never disconnected"
    fi

    metrics_file="$OUT_DIR/metrics-cycle-$CYCLES.log"
    samples=$(grep -c "\[metrics\]" "$metrics_file" 2>/dev/null || true)
    stalls=$(awk '
        BEGIN { prev = -1; prev_t = ""; stalls = 0; gaps = 0 }
        {
            if (match($0, /pongs=[0-9]+/)) {
                pongs = substr($0, RSTART + 6, RLENGTH - 6) + 0
                t = substr($0, 1, 19)
                if (prev >= 0 && pongs == prev) { stalls++ }
                if (prev_t != "" && (t < prev_t)) { gaps++ }
                prev = pongs; prev_t = t
            }
        }
        END { print stalls }' "$metrics_file")
    # Consecutive equal samples are only a stall if the counter never moves for
    # five samples in a row; a single repeat is a sampling race.
    flat_run=$(awk '
        BEGIN { prev = -1; run = 0; worst = 0 }
        {
            if (match($0, /pongs=[0-9]+/)) {
                p = substr($0, RSTART + 6, RLENGTH - 6) + 0
                if (prev >= 0 && p == prev) { run++ } else { run = 0 }
                if (run > worst) { worst = run }
                prev = p
            }
        }
        END { print worst }' "$metrics_file")
    if [ "${flat_run:-0}" -ge 5 ]; then
        STALLS=$((STALLS + 1))
        fail "cycle $CYCLES: pongs did not move for $flat_run consecutive samples"
    fi

    last=$(grep "\[metrics\]" "$metrics_file" | tail -1)
    pongs=$(printf '%s\n' "$last" | parse_metrics | awk '{print $1}')
    loss=$(printf '%s\n' "$last" | parse_metrics | awk '{print $2}')
    loss95=$(printf '%s\n' "$last" | parse_metrics | awk '{print $3}')
    say "samples=$samples accepted=$accepted disconnected=$disconnected pongs=$pongs loss=$loss/$loss95%"
    [ -n "$(grep -E "OYN2 ABR" "$slice_host")" ] && say "ABR: $(grep -E 'OYN2 ABR' "$slice_host" | tail -2 | tr '\n' ' ')"

    rss="$(host_rss_kb)"
    if [ "$CYCLES" -gt 1 ] && [ -n "$rss" ] && [ "$rss" -gt 0 ]; then
        RSS_AFTER_WARMUP="$RSS_AFTER_WARMUP $rss"
    fi
    say "host rss: ${rss} kB"

    if [ -z "$(grep "\[metrics\]" "$metrics_file")" ]; then
        fail "cycle $CYCLES: the viewer logged no metrics"
        break
    fi
    last_ts="$(tail -1 "$metrics_file" | cut -c1-19)"
    last_epoch="$(iso_seconds "$last_ts")"
    now_epoch="$(date +%s)"
    if [ -n "$last_epoch" ] && [ "$now_epoch" -gt "$last_epoch" ] && [ $((now_epoch - last_epoch)) -gt 10 ]; then
        fail "cycle $CYCLES: the viewer's metrics stopped $((now_epoch - last_epoch))s ago"
        break
    fi
    if [ "$restart" -eq 0 ]; then
        STEADY_CYCLES=$((STEADY_CYCLES + 1))
    fi
done

say ""
say "=== summary ==="
say "cycles: $CYCLES (steady-state: $STEADY_CYCLES)"
say "control-link failures: $CONTROL_FAILURES"
say "pong stalls: $STALLS"
say "zombie sessions: $ZOMBIES"
# RSS is measured after the first cycle: the process that was running before
# the soak had a different workload and the first restart resets it anyway.
if [ -n "$RSS_AFTER_WARMUP" ]; then
    set -- $RSS_AFTER_WARMUP
    rss_min=$1
    rss_last=$1
    for value in "$@"; do
        [ "$value" -lt "$rss_min" ] && rss_min=$value
        rss_last=$value
    done
    say "host rss after warm-up: min ${rss_min} kB, last ${rss_last} kB"
    if [ "$rss_min" -gt 0 ] && [ $((rss_last * 100 / rss_min)) -gt 140 ]; then
        fail "host RSS ended at $((rss_last * 100 / rss_min))% of its minimum"
    fi
fi

if [ "$FAILED" -eq 0 ]; then
    say "PASS"
    exit 0
fi
say "FAILED"
exit 1
