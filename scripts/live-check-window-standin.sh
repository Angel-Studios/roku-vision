#!/usr/bin/env bash
# License: MIT OR Apache-2.0
#
# Run scripts/live-check-window.sh against the local RCE stand-in example.
#
# This check needs a desktop session (a display and a GPU). It is a manual
# check, and no automatic gate runs it.
set -euo pipefail

run_timeout() {
    local limit="$1"
    shift
    if command -v timeout >/dev/null 2>&1; then
        timeout "$limit" "$@"
    elif command -v gtimeout >/dev/null 2>&1; then
        gtimeout "$limit" "$@"
    else
        "$@"
    fi
}

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

STANDIN_PID=""
TMP_ROOT="$(mktemp -d /tmp/rv-live-check-window-standin.XXXXXX)"
STANDIN_LOG="$TMP_ROOT/standin.log"
WORK_DIR="${RV_LIVE_WORK_DIR:-$TMP_ROOT/work}"

cleanup() {
    local exit_code=$?
    trap - EXIT INT TERM
    if [ -n "$STANDIN_PID" ]; then
        if kill -0 "$STANDIN_PID" 2>/dev/null; then
            kill "$STANDIN_PID" 2>/dev/null || true
        fi
        wait "$STANDIN_PID" 2>/dev/null || true
    fi
    rm -rf "$TMP_ROOT"
    exit "$exit_code"
}

trap cleanup EXIT INT TERM

(
    cd "$REPO_ROOT"
    export CARGO_BUILD_JOBS="$BUILD_JOBS"
    run_timeout 20m nice -n 19 \
        cargo build -p rv-testkit --locked --example standin
)

STANDIN_BIN="$TARGET_DIR/debug/examples/standin"
"$STANDIN_BIN" --live-check > "$STANDIN_LOG" 2>&1 < /dev/null &
STANDIN_PID=$!

deadline=$(( $(date +%s) + 30 ))
ready=0
while [ "$(date +%s)" -le "$deadline" ]; do
    if grep -qxF "ready" "$STANDIN_LOG" 2>/dev/null; then
        ready=1
        break
    fi
    if ! kill -0 "$STANDIN_PID" 2>/dev/null; then
        printf 'live-check-window-standin: stand-in exited early\n' >&2
        cat "$STANDIN_LOG" >&2
        exit 1
    fi
    sleep 0.1
done

if [ "$ready" -ne 1 ]; then
    printf 'live-check-window-standin: stand-in did not become ready\n' >&2
    cat "$STANDIN_LOG" >&2
    exit 1
fi

read_field() {
    local key="$1"
    sed -n "s/^${key}: //p" "$STANDIN_LOG" | head -n 1
}

URL="$(read_field url)"
DEVICE_ID="$(read_field device_id)"
TOKEN_FILE="$(read_field token_file)"
SNAPSHOT="$(read_field snapshot)"

RV_LIVE_SERVER_URL="$URL" \
RV_LIVE_TOKEN_FILE="$TOKEN_FILE" \
RV_LIVE_DEVICE="$DEVICE_ID" \
RV_LIVE_SNAPSHOT="$SNAPSHOT" \
RV_LIVE_SETTLE_SECONDS="1" \
RV_LIVE_SKIP_FOCUS_RULE="1" \
RV_LIVE_MIN_FRAMES="30" \
RV_LIVE_MAX_RUNTIME="5m" \
RV_LIVE_BUSY_WAIT="1" \
RV_LIVE_SCREEN_CAPTURE="" \
RV_LIVE_WORK_DIR="$WORK_DIR" \
"$REPO_ROOT/scripts/live-check-window.sh"
