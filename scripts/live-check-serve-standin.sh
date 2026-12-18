#!/usr/bin/env bash
# License: MIT OR Apache-2.0
#
# Run scripts/live-check-serve.sh against the local RCE stand-in example.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

STANDIN_PID=""
TMP_ROOT="$(mktemp -d /tmp/rv-live-check-serve-standin.XXXXXX)"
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
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 20m \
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
        printf 'live-check-serve-standin: stand-in exited early\n' >&2
        cat "$STANDIN_LOG" >&2
        exit 1
    fi
    sleep 0.1
done

if [ "$ready" -ne 1 ]; then
    printf 'live-check-serve-standin: stand-in did not become ready\n' >&2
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
DEV_PASSWORD_FILE="$(read_field dev_password_file)"
SNAPSHOT="$(read_field snapshot)"
API_PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1]); s.close()')"

RV_LIVE_SERVER_URL="$URL" \
RV_LIVE_TOKEN_FILE="$TOKEN_FILE" \
RV_LIVE_DEV_PASSWORD_FILE="$DEV_PASSWORD_FILE" \
RV_LIVE_DEVICE="$DEVICE_ID" \
RV_LIVE_SNAPSHOT="$SNAPSHOT" \
RV_LIVE_SETTLE_SECONDS="1" \
RV_LIVE_MAX_RUNTIME="5m" \
RV_LIVE_BUSY_WAIT="1" \
RV_LIVE_API_PORT="$API_PORT" \
RV_LIVE_WORK_DIR="$WORK_DIR" \
"$REPO_ROOT/scripts/live-check-serve.sh"
