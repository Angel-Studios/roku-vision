#!/usr/bin/env bash
# License: MIT OR Apache-2.0
#
# Run the live check of the window (docs/live-checks.md): the video, the keys, the window
# host API, the audio decode, the audio output state, and the mute.
#
# CAUTION: Each run costs money (about USD 0.20 for each hour). This script
# stops the run that it started, also after a failure, with a trap.
#
# CAUTION: Never start a device of a different program. Put each such device ID
# in RV_LIVE_PROTECT_IDS.
#
# CAUTION: Do not send Select to the device. The window script sends only arrow
# keys, so the home screen stays.
#
# To run this check against the local stand-in with no cost (on a desktop with
# a display and a GPU), run:
#   scripts/live-check-window-standin.sh
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/live-check-window.sh [--help]

Run live check 3 of the window against RCE (or a local stand-in when
RV_LIVE_SERVER_URL is set).

Environment variables:
  RV_LIVE_TOKEN_FILE       Path to the token file (required).
  RV_LIVE_DEVICE           ID of the test device (required).
  RV_LIVE_SNAPSHOT         Name or ID of the snapshot for the start (required).
  RV_LIVE_WORK_DIR         Work folder outside the repository (required).
  RV_LIVE_PROTECT_IDS      Space-separated device IDs to protect (default: empty).
  RV_LIVE_MAX_RUNTIME      Max runtime as <n>m with n from 1 to 15 (default: 10m).
  RV_LIVE_BUSY_WAIT        Wait in seconds before a retry when busy (default: 600).
  RV_LIVE_SETTLE_SECONDS   Wait after video frames before still 1, 0 to 120 (default: 25).
  RV_LIVE_SCREEN_CAPTURE   Optional screen capture command; path goes last (default: empty).
  RV_LIVE_SKIP_FOCUS_RULE  Set to 1 to record the key diff as data only (stand-in only).
  RV_LIVE_MIN_FRAMES       Minimum presented frames for the video rule (default: 300).
  RV_LIVE_MIN_FPS          Minimum frame rate for the video rule (default: 20).
  RV_LIVE_SERVER_URL       Optional developer test server URL (stand-in only).
EOF
}

if [ "$#" -gt 0 ]; then
    case "$1" in
        -h|--help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            exit 2
            ;;
    esac
fi

# Never enable shell trace output.
set +x

# Clear ambient variables that change token or target selection.
unset RCE_TOKEN RCE_DEV_PASSWORD ROKU_VISION_DEVICE ROKU_VISION_PROFILE

resolve_path() {
    local target="$1"
    if realpath -m "$target" 2>/dev/null; then
        return 0
    fi
    if command -v python3 >/dev/null 2>&1; then
        python3 -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$target"
        return 0
    fi
    realpath "$target"
}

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
REPO_REAL="$(resolve_path "$REPO_ROOT")"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
BIN="$TARGET_DIR/release/roku-vision"
STILLDIFF_BIN="$TARGET_DIR/debug/examples/stilldiff"
BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

STARTED_RUN_ID=""
STOPPED=0
OPEN_PID=""
DEVICE_ID=""
INSTANCE_FILE=""
WORK=""
STEPS_NDJSON=""
OPEN_JSON=""
OPEN_LOG=""
OVERALL_OK=1

RUN_ID_JSON="null"
RUNTIME_SECS="null"
COST_USD="null"
RUN_PROOF="null"
CLOSE_JSON="null"
WINDOW_JSON="null"
WINDOW_HOST_JSON="null"
SCRIPT_JSON="null"
OPEN_EXIT_CODE_JSON="null"

SCREEN_ENABLED="false"
SCREEN_MARK_SEEN="false"
MARK_SEEN="false"
MARK_WAITED=0
SCREEN_EXIT_CODE="null"
SCREEN_EXISTS="false"

rv() {
    "$BIN" --token-file "$RV_LIVE_TOKEN_FILE" "$@"
}

rv_timeout() {
    local limit="$1"
    shift
    run_timeout "$limit" "$BIN" --token-file "$RV_LIVE_TOKEN_FILE" "$@"
}

record_step() {
    local num="$1"
    local name="$2"
    local status="$3"
    printf 'step %s %s: %s\n' "$num" "$name" "$status"
    if [ -n "$STEPS_NDJSON" ]; then
        jq -cn --arg step "$num" --arg name "$name" --arg status "$status" \
            '{step: $step, name: $name, status: $status}' >> "$STEPS_NDJSON"
    fi
    if [ "$status" = "FAIL" ]; then
        OVERALL_OK=0
    fi
}

read_json_or_null() {
    local path="$1"
    if [ -f "$path" ] && jq -e . "$path" >/dev/null 2>&1; then
        jq -c . "$path"
    else
        printf 'null'
    fi
}

read_run_id_from_log() {
    if [ -n "$OPEN_LOG" ] && [ -f "$OPEN_LOG" ]; then
        sed -n 's/^window: run \([0-9][0-9]*\) (started)$/\1/p' "$OPEN_LOG" | head -n 1 || true
    fi
}

read_run_id_from_open_json() {
    if [ -n "$OPEN_JSON" ] && [ -f "$OPEN_JSON" ]; then
        jq -r 'if (.close.run_id // null) != null then (.close.run_id | tostring) else "" end' \
            "$OPEN_JSON" 2>/dev/null || true
    fi
}

open_already_stopped() {
    local rid="$1"
    if [ -z "$OPEN_JSON" ] || [ ! -f "$OPEN_JSON" ]; then
        return 1
    fi
    jq -e --arg rid "$rid" '
        .close != null
        and (.close.run_id | tostring) == $rid
        and .close.stop_sent == true
        and .close.shutdown == true
    ' "$OPEN_JSON" >/dev/null 2>&1
}

check_int_range() {
    local name="$1"
    local value="$2"
    local min="$3"
    local max="$4"
    if ! [[ "$value" =~ ^[0-9]+$ ]] || [ "$value" -lt "$min" ] || [ "$value" -gt "$max" ]; then
        printf 'live-check-window: %s must be %s to %s\n' "$name" "$min" "$max" >&2
        exit 2
    fi
}

wait_device_idle() {
    local out_file="$1"
    local try status
    for try in 1 2 3; do
        rv devices show "$RV_LIVE_DEVICE" --json > "$out_file" 2>> "$WORK/stderr.log"
        status="$(jq -r '.status' "$out_file")"
        if [ "$status" = "shutdown" ]; then
            return 0
        fi
        if [ "$try" -lt 3 ]; then
            sleep "$RV_LIVE_BUSY_WAIT"
        fi
    done
    return 1
}

wait_screen_mark() {
    local mark_deadline
    if [ "$MARK_WAITED" -eq 1 ]; then
        return 0
    fi
    MARK_WAITED=1
    mark_deadline=$(( $(date +%s) + 240 ))
    while [ "$(date +%s)" -le "$mark_deadline" ]; do
        if grep -qxF "script: mark screen" "$OPEN_LOG" 2>/dev/null; then
            MARK_SEEN="true"
            return 0
        fi
        if ! kill -0 "$OPEN_PID" 2>/dev/null; then
            if grep -qxF "script: mark screen" "$OPEN_LOG" 2>/dev/null; then
                MARK_SEEN="true"
            fi
            return 0
        fi
        sleep 0.2
    done
}

files_contain_no_token() {
    python3 - "$@" <<'PY'
import json, pathlib, sys

instance_path = pathlib.Path(sys.argv[1])
rce_token_path = pathlib.Path(sys.argv[2])
target_paths = [pathlib.Path(p) for p in sys.argv[3:]]

secrets = []
if instance_path.is_file():
    data = json.loads(instance_path.read_text(encoding="utf-8"))
    tok = data.get("token")
    if isinstance(tok, str) and tok:
        secrets.append(tok)
if rce_token_path.is_file():
    tok = rce_token_path.read_text(encoding="utf-8").strip()
    if tok:
        secrets.append(tok)

for path in target_paths:
    if not path.is_file():
        continue
    text = path.read_text(encoding="utf-8", errors="replace")
    for secret in secrets:
        if secret in text:
            sys.exit(1)
sys.exit(0)
PY
}

stop_open_process() {
    local pid="$1"
    local deadline
    if [ -z "$pid" ]; then
        return 0
    fi
    if kill -0 "$pid" 2>/dev/null; then
        kill -TERM "$pid" 2>/dev/null || true
        deadline=$(( $(date +%s) + 90 ))
        while kill -0 "$pid" 2>/dev/null; do
            if [ "$(date +%s)" -ge "$deadline" ]; then
                kill -KILL "$pid" 2>/dev/null || true
                break
            fi
            sleep 0.5
        done
    fi
    wait "$pid" 2>/dev/null || true
}

cleanup() {
    local exit_code=$?
    local show_json=""
    local need_stop=0
    trap - EXIT INT TERM

    if [ -n "$OPEN_PID" ]; then
        stop_open_process "$OPEN_PID"
        OPEN_PID=""
    fi

    if [ -z "$STARTED_RUN_ID" ]; then
        STARTED_RUN_ID="$(read_run_id_from_log)"
    fi
    if [ -z "$STARTED_RUN_ID" ]; then
        STARTED_RUN_ID="$(read_run_id_from_open_json)"
    fi

    if [ -n "$STARTED_RUN_ID" ] && [ "$STOPPED" -eq 0 ] && [ -x "$BIN" ]; then
        if [ -n "$WORK" ]; then
            show_json="$WORK/steps/99-device-show-trap.json"
            if rv devices show "$RV_LIVE_DEVICE" --json > "$show_json" 2>> "$WORK/stderr.log"; then
                if jq -e --arg rid "$STARTED_RUN_ID" '
                    (.status == "pending" or .status == "running")
                    and ((.run.run_id // "") | tostring) == $rid
                ' "$show_json" >/dev/null 2>&1; then
                    need_stop=1
                else
                    STOPPED=1
                fi
            elif ! open_already_stopped "$STARTED_RUN_ID"; then
                need_stop=1
            fi
        elif ! open_already_stopped "$STARTED_RUN_ID"; then
            need_stop=1
        fi

        if [ "$need_stop" -eq 1 ]; then
            if [ -n "$WORK" ]; then
                rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
                    > "$WORK/steps/99-stop-trap.json" 2>> "$WORK/stderr.log" || true
            else
                rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
                    >/dev/null 2>&1 || true
            fi
            STOPPED=1
        fi
    fi

    exit "$exit_code"
}

trap cleanup EXIT INT TERM

# Step 1: check variables, create the work folder (mode 0700), and build binaries.
for var in RV_LIVE_TOKEN_FILE RV_LIVE_DEVICE RV_LIVE_SNAPSHOT RV_LIVE_WORK_DIR; do
    if [ -z "${!var:-}" ]; then
        printf 'live-check-window: %s is required\n' "$var" >&2
        exit 2
    fi
done

if [ ! -r "$RV_LIVE_TOKEN_FILE" ]; then
    printf 'live-check-window: cannot read RV_LIVE_TOKEN_FILE\n' >&2
    exit 2
fi

RV_LIVE_PROTECT_IDS="${RV_LIVE_PROTECT_IDS:-}"
RV_LIVE_MAX_RUNTIME="${RV_LIVE_MAX_RUNTIME:-10m}"
RV_LIVE_BUSY_WAIT="${RV_LIVE_BUSY_WAIT:-600}"
RV_LIVE_SETTLE_SECONDS="${RV_LIVE_SETTLE_SECONDS:-25}"
RV_LIVE_SCREEN_CAPTURE="${RV_LIVE_SCREEN_CAPTURE:-}"
RV_LIVE_SKIP_FOCUS_RULE="${RV_LIVE_SKIP_FOCUS_RULE:-0}"
RV_LIVE_MIN_FRAMES="${RV_LIVE_MIN_FRAMES:-300}"
RV_LIVE_MIN_FPS="${RV_LIVE_MIN_FPS:-20}"
RV_LIVE_SERVER_URL="${RV_LIVE_SERVER_URL:-}"

if ! [[ "$RV_LIVE_MAX_RUNTIME" =~ ^([1-9][0-9]*)m$ ]]; then
    printf 'live-check-window: RV_LIVE_MAX_RUNTIME must be <n>m (1 to 15)\n' >&2
    exit 2
fi
MAX_MINUTES="${BASH_REMATCH[1]}"
if [ "$MAX_MINUTES" -lt 1 ] || [ "$MAX_MINUTES" -gt 15 ]; then
    printf 'live-check-window: RV_LIVE_MAX_RUNTIME must be 1m to 15m\n' >&2
    exit 2
fi

if ! [[ "$RV_LIVE_BUSY_WAIT" =~ ^[0-9]+$ ]]; then
    printf 'live-check-window: RV_LIVE_BUSY_WAIT must be a whole number of seconds\n' >&2
    exit 2
fi

check_int_range RV_LIVE_SETTLE_SECONDS "$RV_LIVE_SETTLE_SECONDS" 0 120

if ! [[ "$RV_LIVE_MIN_FRAMES" =~ ^[1-9][0-9]*$ ]]; then
    printf 'live-check-window: RV_LIVE_MIN_FRAMES must be a positive integer\n' >&2
    exit 2
fi

if ! [[ "$RV_LIVE_MIN_FPS" =~ ^(0|[1-9][0-9]*)(\.[0-9]+)?$ ]]; then
    printf 'live-check-window: RV_LIVE_MIN_FPS must be a non-negative number\n' >&2
    exit 2
fi

if [ "$RV_LIVE_SKIP_FOCUS_RULE" != "0" ] && [ "$RV_LIVE_SKIP_FOCUS_RULE" != "1" ]; then
    printf 'live-check-window: RV_LIVE_SKIP_FOCUS_RULE must be 0 or 1\n' >&2
    exit 2
fi

PROTECT_IDS=()
if [ -n "$RV_LIVE_PROTECT_IDS" ]; then
    read -r -a PROTECT_IDS <<< "$RV_LIVE_PROTECT_IDS" || true
fi
if [ "${#PROTECT_IDS[@]}" -gt 0 ]; then
    for pid in "${PROTECT_IDS[@]}"; do
        if [ "$pid" = "$RV_LIVE_DEVICE" ]; then
            printf 'live-check-window: RV_LIVE_DEVICE must not be in RV_LIVE_PROTECT_IDS\n' >&2
            exit 2
        fi
    done
fi

WORK_REAL="$(resolve_path "$RV_LIVE_WORK_DIR")"
case "$WORK_REAL/" in
    "$REPO_REAL/"*)
        printf 'live-check-window: RV_LIVE_WORK_DIR must be outside the repository\n' >&2
        exit 2
        ;;
esac

WORK="$WORK_REAL"
mkdir -p "$WORK"
chmod 0700 "$WORK"
mkdir -p "$WORK/config" "$WORK/state" "$WORK/data" "$WORK/steps"
STEPS_NDJSON="$WORK/steps/steps.ndjson"
: > "$STEPS_NDJSON"
: > "$WORK/stderr.log"
record_step 01a check-vars PASS

(
    cd "$REPO_ROOT"
    export CARGO_BUILD_JOBS="$BUILD_JOBS"
    run_timeout 30m nice -n 19 \
        cargo build --release -p roku-vision --locked >> "$WORK/stderr.log" 2>&1
    run_timeout 30m nice -n 19 \
        cargo build -p rv-decode --example stilldiff --locked >> "$WORK/stderr.log" 2>&1
)
record_step 01b build PASS

# Step 2: write config.toml, read me, and check the protect list.
write_config() {
    local protect_line="$1"
    {
        if [ -n "$protect_line" ]; then
            printf '%s\n' "$protect_line"
        fi
        printf '[developer]\n'
        printf 'key_store = "file"\n'
        if [ -n "$RV_LIVE_SERVER_URL" ]; then
            printf 'server_url = "%s"\n' "$RV_LIVE_SERVER_URL"
        fi
    } > "$WORK/config/config.toml"
}

write_config ""
export ROKU_VISION_CONFIG_DIR="$WORK/config"
export ROKU_VISION_STATE_DIR="$WORK/state"
export ROKU_VISION_DATA_DIR="$WORK/data"
unset RCE_TOKEN
record_step 02a write-config PASS

rv me --json > "$WORK/steps/02-me.json" 2>> "$WORK/stderr.log"
USER_ID="$(jq -r '.user.id' "$WORK/steps/02-me.json")"
if [ -z "$USER_ID" ] || [ "$USER_ID" = "null" ]; then
    record_step 02b me FAIL
    exit 1
fi
record_step 02b me PASS

rv devices list --json > "$WORK/steps/02-devices-list.json" 2>> "$WORK/stderr.log"
PROTECT_NAMES=()
if [ "${#PROTECT_IDS[@]}" -gt 0 ]; then
    for pid in "${PROTECT_IDS[@]}"; do
        name="$(jq -r --arg id "$pid" '.[] | select((.id | tostring) == $id) | .name' \
            "$WORK/steps/02-devices-list.json" | head -n 1)"
        if [ -z "$name" ] || [ "$name" = "null" ]; then
            record_step 02c protect-list FAIL
            exit 1
        fi
        if [[ "$name" == *'*'* ]] || [[ "$name" == *'?'* ]] || [[ "$name" == *'"'* ]] || [[ "$name" == *'\'* ]]; then
            record_step 02c protect-list FAIL
            exit 1
        fi
        PROTECT_NAMES+=("\"$name\"")
    done
fi
if [ "${#PROTECT_NAMES[@]}" -gt 0 ]; then
    joined="$(IFS=', '; printf '%s' "${PROTECT_NAMES[*]}")"
    write_config "protect = [$joined]"
fi
record_step 02c protect-list PASS

# Step 3: wait until the device is idle.
if ! wait_device_idle "$WORK/steps/03-idle.json"; then
    record_step 03 device-idle FAIL
    exit 5
fi
DEVICE_ID="$(jq -r '.id // ""' "$WORK/steps/03-idle.json")"
if [ -z "$DEVICE_ID" ]; then
    DEVICE_ID="$RV_LIVE_DEVICE"
fi
INSTANCE_FILE="$WORK/state/instances/${DEVICE_ID}.json"
record_step 03 device-idle PASS

# Step 4: write window.script.
WINDOW_SCRIPT="$WORK/window.script"
STILL_1="$WORK/still-1.png"
STILL_2="$WORK/still-2.png"
STILL_3="$WORK/still-3.png"
WINDOW_1="$WORK/window-1.png"
WINDOW_2="$WORK/window-2.png"
SCREEN_PNG="$WORK/screen.png"
OPEN_JSON="$WORK/open.json"
OPEN_LOG="$WORK/open.log"

cat > "$WINDOW_SCRIPT" <<EOF
wait ready 180s
wait video 60s
wait frames 60 30s
sleep ${RV_LIVE_SETTLE_SECONDS}s
still ${STILL_1}
window-shot ${WINDOW_1}
mark screen
sleep 3s
key ArrowDown
sleep 2s
expect-held 0
still ${STILL_2}
keydown ArrowRight
sleep 300ms
focus off
expect-held 0
focus on
sleep 2s
key ArrowLeft
sleep 1s
key ArrowUp
sleep 2s
still ${STILL_3}
window-shot ${WINDOW_2}
sound off
sleep 1s
sound on
volume 50
sleep 1s
sleep 5s
close
EOF
record_step 04 write-script PASS

# Step 5: start roku-vision open in the background.
: > "$OPEN_JSON"
: > "$OPEN_LOG"
OPEN_START_TS="$(date +%s)"
OPEN_DEADLINE=$(( OPEN_START_TS + (MAX_MINUTES + 2) * 60 ))

"$BIN" --token-file "$RV_LIVE_TOKEN_FILE" --json open "$RV_LIVE_DEVICE" \
    --snapshot "$RV_LIVE_SNAPSHOT" \
    --max-runtime "$RV_LIVE_MAX_RUNTIME" \
    --always-on-top \
    --stats 5s \
    --script "$WINDOW_SCRIPT" \
    > "$OPEN_JSON" 2> "$OPEN_LOG" < /dev/null &
OPEN_PID=$!
record_step 05 start-open PASS

# Step 6: read the run ID from open.log (120 s at most) and verify the device runs it.
run_id_deadline=$(( $(date +%s) + 120 ))
while [ "$(date +%s)" -le "$run_id_deadline" ]; do
    STARTED_RUN_ID="$(read_run_id_from_log)"
    if [ -n "$STARTED_RUN_ID" ]; then
        break
    fi
    if ! kill -0 "$OPEN_PID" 2>/dev/null; then
        STARTED_RUN_ID="$(read_run_id_from_log)"
        break
    fi
    sleep 0.2
done

if [ -n "$STARTED_RUN_ID" ]; then
    RUN_ID_JSON="$STARTED_RUN_ID"
    record_step 06a open-run-id PASS
    if rv devices show "$RV_LIVE_DEVICE" --json \
        > "$WORK/steps/06-device-show.json" 2>> "$WORK/stderr.log" \
        && jq -e --arg rid "$STARTED_RUN_ID" '
            (.status == "pending" or .status == "running")
            and ((.run.run_id // "") | tostring) == $rid
        ' "$WORK/steps/06-device-show.json" >/dev/null 2>&1; then
        record_step 06b verify-run PASS
    else
        record_step 06b verify-run FAIL
    fi
else
    record_step 06a open-run-id FAIL
    record_step 06b verify-run FAIL
fi

# Step 7: run the optional screen capture at script: mark screen (data only).
if [ -n "$RV_LIVE_SCREEN_CAPTURE" ]; then
    capture_cmd=()
    read -r -a capture_cmd <<< "$RV_LIVE_SCREEN_CAPTURE" || true
    if [ "${#capture_cmd[@]}" -gt 0 ]; then
        SCREEN_ENABLED="true"
        wait_screen_mark
        SCREEN_MARK_SEEN="$MARK_SEEN"
        if [ "$SCREEN_MARK_SEEN" = "true" ]; then
            screen_rc=0
            run_timeout 30s "${capture_cmd[@]}" "$SCREEN_PNG" >> "$WORK/stderr.log" 2>&1 || screen_rc=$?
            SCREEN_EXIT_CODE="$screen_rc"
            if [ -f "$SCREEN_PNG" ]; then
                SCREEN_EXISTS="true"
            fi
        fi
        record_step 07 screen-capture DATA
    else
        record_step 07 screen-capture SKIP
    fi
else
    record_step 07 screen-capture SKIP
fi

# Step 7b: check the window host at script: mark screen.
INSTANCES_JSON="$WORK/steps/07b-instances.json"
INSTANCES_ERR="$WORK/steps/07b-instances.err"
APP_ACTIVE_JSON="$WORK/steps/07c-app-active.json"
wait_screen_mark
if [ "$MARK_SEEN" = "true" ]; then
    rc=0
    rv_timeout 30s instances --json \
        > "$INSTANCES_JSON" 2> "$INSTANCES_ERR" || rc=$?
    cat "$INSTANCES_ERR" >> "$WORK/stderr.log"
    no_token=0
    if files_contain_no_token "$INSTANCE_FILE" "$RV_LIVE_TOKEN_FILE" \
        "$INSTANCES_JSON" "$INSTANCES_ERR" 2>> "$WORK/stderr.log"; then
        no_token=1
        WINDOW_HOST_JSON="$(read_json_or_null "$INSTANCES_JSON")"
    fi
    if [ "$rc" -eq 0 ] \
        && [ "$no_token" -eq 1 ] \
        && [ -f "$INSTANCE_FILE" ] \
        && jq -e --arg did "$DEVICE_ID" --argjson pid "$OPEN_PID" '
            any(.[];
                (.device_id | tostring) == $did
                and .window == true
                and .pid == $pid
                and (.api_url | type == "string")
                and .api_url != ""
            )
        ' "$INSTANCES_JSON" >/dev/null 2>&1; then
        record_step 07b instances-window PASS
    else
        record_step 07b instances-window FAIL
    fi

    rc=0
    rv_timeout 60s app active --json \
        > "$APP_ACTIVE_JSON" 2>> "$WORK/stderr.log" || rc=$?
    if [ "$rc" -eq 0 ]; then
        record_step 07c app-active-host PASS
    else
        record_step 07c app-active-host FAIL
    fi
else
    record_step 07b instances-window FAIL
    record_step 07c app-active-host FAIL
fi

# Step 8: wait for the open process and check its log and JSON output.
OPEN_TIMED_OUT=0
while kill -0 "$OPEN_PID" 2>/dev/null; do
    if [ "$(date +%s)" -ge "$OPEN_DEADLINE" ]; then
        OPEN_TIMED_OUT=1
        break
    fi
    sleep 0.5
done

if [ "$OPEN_TIMED_OUT" -eq 1 ]; then
    stop_open_process "$OPEN_PID"
    OPEN_EXIT_CODE=124
    OPEN_PID=""
else
    OPEN_EXIT_CODE=0
    wait "$OPEN_PID" || OPEN_EXIT_CODE=$?
    OPEN_PID=""
fi
OPEN_EXIT_CODE_JSON="$OPEN_EXIT_CODE"

if [ -z "$STARTED_RUN_ID" ]; then
    STARTED_RUN_ID="$(read_run_id_from_log)"
fi
if [ -z "$STARTED_RUN_ID" ]; then
    STARTED_RUN_ID="$(read_run_id_from_open_json)"
fi
if [ -n "$STARTED_RUN_ID" ] && [[ "$STARTED_RUN_ID" =~ ^[0-9]+$ ]]; then
    RUN_ID_JSON="$STARTED_RUN_ID"
fi

OPEN_JSON_VALID=0
if [ -f "$OPEN_JSON" ] && jq -e . "$OPEN_JSON" >/dev/null 2>&1; then
    OPEN_JSON_VALID=1
    CLOSE_JSON="$(jq -c '.close // null' "$OPEN_JSON")"
    WINDOW_JSON="$(jq -c '.window // null' "$OPEN_JSON")"
    SCRIPT_JSON="$(jq -c '.script // null' "$OPEN_JSON")"
    RUNTIME_SECS="$(jq -c '.close.proof.runtime_secs // null' "$OPEN_JSON")"
    COST_USD="$(jq -c '.close.proof.cost_usd // null' "$OPEN_JSON")"
fi

if [ -n "$STARTED_RUN_ID" ] && open_already_stopped "$STARTED_RUN_ID"; then
    STOPPED=1
fi

if [ "$OPEN_TIMED_OUT" -eq 0 ] \
    && [ "$OPEN_EXIT_CODE" -eq 0 ] \
    && [ "$OPEN_JSON_VALID" -eq 1 ] \
    && grep -iqE '^window: state ready$' "$OPEN_LOG" 2>/dev/null \
    && grep -iqE '^window: video live' "$OPEN_LOG" 2>/dev/null; then
    record_step 08a open-run PASS
else
    record_step 08a open-run FAIL
fi

if [ "$OPEN_JSON_VALID" -eq 1 ] && jq -e \
    --argjson min_frames "$RV_LIVE_MIN_FRAMES" \
    --argjson min_fps "$RV_LIVE_MIN_FPS" '
    .window != null
    and (.window.frames_presented // 0) >= $min_frames
    and (.window.fps // 0) >= $min_fps
' "$OPEN_JSON" >/dev/null 2>&1; then
    record_step 08b video-stats PASS
else
    record_step 08b video-stats FAIL
fi

if [ -s "$WINDOW_1" ] && [ -s "$WINDOW_2" ]; then
    record_step 08c window-shots PASS
else
    record_step 08c window-shots FAIL
fi

if [ -s "$STILL_1" ] && [ -s "$STILL_2" ] && [ -s "$STILL_3" ]; then
    record_step 08d stills-exist PASS
else
    record_step 08d stills-exist FAIL
fi

if [ "$OPEN_JSON_VALID" -eq 1 ] && jq -e '
    .script != null and .script.ok == true
' "$OPEN_JSON" >/dev/null 2>&1; then
    record_step 08e script-ok PASS
else
    record_step 08e script-ok FAIL
fi

if [ "$OPEN_JSON_VALID" -eq 1 ] && jq -e '
    .close != null
    and .close.reason == "stop_at_exit"
    and .close.stop_sent == true
    and .close.shutdown == true
    and .close.proof != null
    and (.close.proof.ended_at // "") != ""
    and .close.proof.runtime_secs != null
    and .close.proof.cost_usd != null
' "$OPEN_JSON" >/dev/null 2>&1; then
    record_step 08f close-outcome PASS
else
    record_step 08f close-outcome FAIL
fi

if grep -qE '^api: GET /v1/session/active-app 200 [0-9]+ ms$' "$OPEN_LOG" 2>/dev/null \
    && [ ! -e "$INSTANCE_FILE" ]; then
    record_step 08g window-host-end PASS
else
    record_step 08g window-host-end FAIL
fi

if [ "$OPEN_JSON_VALID" -eq 1 ] && jq -e '
    (.window.audio.buffer.packets // 0) > 0
    and (.window.audio.buffer.decode_errors // -1) == 0
' "$OPEN_JSON" >/dev/null 2>&1; then
    record_step 08h audio-decode PASS
else
    record_step 08h audio-decode FAIL
fi

AUDIO_STATE="unknown"
AUDIO_DEVICE=""
if [ "$OPEN_JSON_VALID" -eq 1 ]; then
    AUDIO_STATE="$(jq -r '.window.audio.output.state // "unknown"' "$OPEN_JSON")"
    AUDIO_DEVICE="$(jq -r '.window.audio.output.device // ""' "$OPEN_JSON")"
fi
if [ -n "$AUDIO_DEVICE" ]; then
    printf 'audio output: %s %s\n' "$AUDIO_STATE" "$AUDIO_DEVICE"
else
    printf 'audio output: %s\n' "$AUDIO_STATE"
fi
record_step 08i audio-output DATA

if [ "$OPEN_JSON_VALID" -eq 0 ]; then
    record_step 08j audio-mute FAIL
elif [ "$AUDIO_STATE" != "playing" ]; then
    record_step 08j audio-mute SKIP
elif jq -e '
    (.window.audio.out.muted_frames // 0) > 0
    and (.window.audio.out.frames // 0) > (.window.audio.out.muted_frames // 0)
' "$OPEN_JSON" >/dev/null 2>&1; then
    record_step 08j audio-mute PASS
else
    record_step 08j audio-mute FAIL
fi

# Step 9: diff still 1 vs still 2, and still 1 vs still 3.
DIFF_1_2="$WORK/steps/09-diff-1-2.json"
DIFF_1_3="$WORK/steps/09-diff-1-3.json"

rc=0
if [ -f "$STILL_1" ] && [ -f "$STILL_2" ]; then
    "$STILLDIFF_BIN" "$STILL_1" "$STILL_2" > "$DIFF_1_2" 2>> "$WORK/stderr.log" || rc=$?
else
    rc=1
fi
if [ "$rc" -ne 0 ] || ! jq -e '.changed_fraction != null' "$DIFF_1_2" >/dev/null 2>&1; then
    record_step 09a diff-1-2 FAIL
elif [ "$RV_LIVE_SKIP_FOCUS_RULE" = "1" ]; then
    record_step 09a diff-1-2 DATA
elif jq -e '.changed_fraction >= 0.005' "$DIFF_1_2" >/dev/null 2>&1; then
    record_step 09a diff-1-2 PASS
else
    record_step 09a diff-1-2 FAIL
fi

rc=0
if [ -f "$STILL_1" ] && [ -f "$STILL_3" ]; then
    "$STILLDIFF_BIN" "$STILL_1" "$STILL_3" > "$DIFF_1_3" 2>> "$WORK/stderr.log" || rc=$?
else
    rc=1
fi
if [ "$rc" -eq 0 ] && jq -e '.changed_fraction != null' "$DIFF_1_3" >/dev/null 2>&1; then
    record_step 09b diff-1-3 DATA
else
    record_step 09b diff-1-3 FAIL
fi

# Step 10: confirm the run record has ended_at.
if [ -n "$STARTED_RUN_ID" ] && rv devices runs "$RV_LIVE_DEVICE" --limit 5 --json \
    > "$WORK/steps/10-runs.json" 2>> "$WORK/stderr.log"; then
    RUN_PROOF="$(jq -c --arg rid "$STARTED_RUN_ID" '
        [.[] | select((.run_id | tostring) == $rid)] | first // null
    ' "$WORK/steps/10-runs.json")"
    if [ "$RUNTIME_SECS" = "null" ]; then
        RUNTIME_SECS="$(printf '%s' "$RUN_PROOF" | jq -c '.runtime_secs // null')"
    fi
    if [ "$COST_USD" = "null" ]; then
        COST_USD="$(printf '%s' "$RUN_PROOF" | jq -c '.cost_usd // null')"
    fi
    if printf '%s' "$RUN_PROOF" | jq -e '. != null and (.ended_at // "") != ""' >/dev/null 2>&1; then
        record_step 10 runs-proof PASS
    else
        record_step 10 runs-proof FAIL
    fi
else
    record_step 10 runs-proof FAIL
fi

# Step 11: write result.json and print the final summary.
record_step 11 result-file PASS
jq -n \
    --argjson run_id "$RUN_ID_JSON" \
    --argjson runtime_secs "$RUNTIME_SECS" \
    --argjson cost_usd "$COST_USD" \
    --argjson open_exit_code "$OPEN_EXIT_CODE_JSON" \
    --argjson proof "$RUN_PROOF" \
    --argjson close "$CLOSE_JSON" \
    --argjson window "$WINDOW_JSON" \
    --argjson window_host "$WINDOW_HOST_JSON" \
    --argjson script "$SCRIPT_JSON" \
    --arg still_1 "$STILL_1" \
    --arg still_2 "$STILL_2" \
    --arg still_3 "$STILL_3" \
    --arg window_1 "$WINDOW_1" \
    --arg window_2 "$WINDOW_2" \
    --argjson screen_enabled "$SCREEN_ENABLED" \
    --argjson screen_mark_seen "$SCREEN_MARK_SEEN" \
    --argjson screen_exit_code "$SCREEN_EXIT_CODE" \
    --argjson screen_exists "$SCREEN_EXISTS" \
    --arg screen_path "$SCREEN_PNG" \
    --argjson diff_1_2 "$(read_json_or_null "$DIFF_1_2")" \
    --argjson diff_1_3 "$(read_json_or_null "$DIFF_1_3")" \
    --slurpfile steps "$STEPS_NDJSON" \
    '{
        run_id: $run_id,
        runtime_secs: $runtime_secs,
        cost_usd: $cost_usd,
        open_exit_code: $open_exit_code,
        proof: $proof,
        close: $close,
        window: $window,
        window_host: $window_host,
        script: $script,
        stills: {
            still_1: $still_1,
            still_2: $still_2,
            still_3: $still_3
        },
        window_shots: {
            window_1: $window_1,
            window_2: $window_2
        },
        screen_capture: {
            enabled: $screen_enabled,
            mark_seen: $screen_mark_seen,
            exit_code: $screen_exit_code,
            exists: $screen_exists,
            path: $screen_path
        },
        diffs: {
            still_1_vs_2: $diff_1_2,
            still_1_vs_3: $diff_1_3
        },
        steps: $steps
    }' > "$WORK/result.json"

jq -r '
    "summary: run_id=\(.run_id) runtime_secs=\(.runtime_secs) cost_usd=\(.cost_usd) "
    + "frames=\(.window.frames_presented // "null") fps=\(.window.fps // "null") "
    + "convert_ms=\(.window.convert_ms.mean_ms // "null")/\(.window.convert_ms.p95_ms // "null")/\(.window.convert_ms.max_ms // "null") "
    + "upload_ms=\(.window.upload_ms.mean_ms // "null")/\(.window.upload_ms.p95_ms // "null")/\(.window.upload_ms.max_ms // "null") "
    + "diff_1_2=\(.diffs.still_1_vs_2.changed_fraction // "null") "
    + "audio=\(.window.audio.output.state // "null")/\(.window.audio.buffer.packets // "null")/\(.window.audio.out.muted_frames // "null")"
' "$WORK/result.json"
printf '%s/result.json\n' "$WORK"

if [ "$OVERALL_OK" -eq 1 ]; then
    printf 'live-check-window: PASS\n'
    exit 0
else
    printf 'live-check-window: FAIL\n'
    exit 1
fi
