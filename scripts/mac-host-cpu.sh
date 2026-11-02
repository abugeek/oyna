#!/bin/sh
# Average and peak CPU of an Oyna host process over a fixed window.
#
# Plan 08 target: host CPU (Mac mini, 1440p60) < 5 % averaged over 60 s of
# continuous screen change. Run the motion/flash tool on the captured display
# first, then:
#
#   scripts/mac-host-cpu.sh 60
#   scripts/mac-host-cpu.sh 60 12345        # an explicit pid
#
# The process is found by name when no pid is given: the menu-bar app
# ("Oyna Host") or the CLI ("oyna-host").
set -eu

seconds="${1:-60}"
pid="${2:-}"

if [ -z "$pid" ]; then
    pid="$(pgrep -f "/Oyna Host.app/Contents/MacOS/Oyna Host" | head -1 || true)"
    if [ -z "$pid" ]; then
        pid="$(pgrep -x oyna-host | head -1 || true)"
    fi
fi
if [ -z "$pid" ]; then
    echo "mac-host-cpu: no Oyna host process found (pass a pid)" >&2
    exit 1
fi

# A host runs several threads; `top -pid` reports the whole process. The first
# sample of `top -l` is a since-boot average, so each sample is a fresh `top`
# with two iterations and the second value is the one-second rate.
samples=0
sum=0
peak=0
start="$(date +%s)"
while [ $(( $(date +%s) - start )) -lt "$seconds" ]; do
    cpu="$(top -l 2 -s 1 -pid "$pid" -stats pid,cpu 2>/dev/null | awk -v p="$pid" '$1 == p { v = $2 } END { if (v != "") print v }')"
    if [ -z "$cpu" ]; then
        echo "mac-host-cpu: could not read CPU for pid $pid" >&2
        exit 1
    fi
    samples=$((samples + 1))
    sum="$(awk -v a="$sum" -v b="$cpu" 'BEGIN { printf "%.4f", a + b }')"
    peak="$(awk -v a="$peak" -v b="$cpu" 'BEGIN { print (b > a) ? b : a }')"
done

mean="$(awk -v s="$sum" -v n="$samples" 'BEGIN { printf "%.2f", s / n }')"
echo "pid=$pid seconds=$seconds samples=$samples mean_cpu_pct=$mean peak_cpu_pct=$peak"
