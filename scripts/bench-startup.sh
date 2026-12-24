#!/usr/bin/env sh
# scripts/bench-startup.sh — Cold-start latency benchmark for ash (PLAN-105).
set -eu

ASH_BIN="${1:-ash/target/release/ash}"
ITERATIONS="${ITERATIONS:-20}"
WARMUP="${WARMUP:-2}"

if [ ! -x "$ASH_BIN" ]; then
    echo "bench-startup: executable not found at $ASH_BIN" >&2
    exit 1
fi

# Probe whether `date +%s%N` returns pure nanoseconds (GNU coreutils) or literal `N` (macOS/BSD).
USE_PY_TIME=0
_probe="$(date +%s%N 2>/dev/null || true)"
case "$_probe" in
    ''|*[!0-9]*) USE_PY_TIME=1 ;;
esac

now_ns() {
    if [ "$USE_PY_TIME" -eq 0 ]; then
        date +%s%N
    else
        python3 -c 'import time; print(time.time_ns())'
    fi
}

measure_cmd() {
    label="$1"
    shift
    i=0
    while [ "$i" -lt "$WARMUP" ]; do
        "$@" >/dev/null 2>&1 || true
        i=$((i + 1))
    done

    tmp="$(mktemp)"
    i=0
    while [ "$i" -lt "$ITERATIONS" ]; do
        start_ns="$(now_ns)"
        "$@" >/dev/null 2>&1 || true
        end_ns="$(now_ns)"
        echo "$(( (end_ns - start_ns) / 1000 ))" >> "$tmp"
        i=$((i + 1))
    done

    sort -n "$tmp" | awk -v label="$label" -v n="$ITERATIONS" '
        { a[NR] = $1 / 1000.0 }
        END {
            p50_i = int((NR - 1) * 0.50) + 1
            p95_i = int((NR - 1) * 0.95) + 1
            printf "%-28s min=%7.2fms  p50=%7.2fms  p95=%7.2fms  max=%7.2fms  (n=%d)\n", label, a[1], a[p50_i], a[p95_i], a[NR], n
        }'
    rm -f "$tmp"
}

echo "Cold-start benchmark (${ITERATIONS} iterations, ${WARMUP} warmup)"
echo "ash binary: $ASH_BIN"
measure_cmd "ash --version" "$ASH_BIN" --version
measure_cmd "ash -c true" "$ASH_BIN" -c true

for sh_name in fish bash zsh; do
    if command -v "$sh_name" >/dev/null 2>&1; then
        measure_cmd "$sh_name -c true" "$sh_name" -c true
    fi
done
