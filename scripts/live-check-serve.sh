#!/usr/bin/env bash
# License: MIT OR Apache-2.0
#
# Run the live check of the session host (docs/live-checks.md).
#
# CAUTION: Each run costs money (about USD 0.20 for each hour). The trap sends
# SIGTERM to serve, waits 90 s at most, and then stops the run with devices stop
# when the run still runs.
#
# CAUTION: Do not stop a run that the script did not start. Before the start, the
# script reads the device. If it is not shutdown, the script waits
# RV_LIVE_BUSY_WAIT and reads again, three times at most. Then it stops with exit
# code 5.
#
# CAUTION: Never start a device of a different program. Put each such device ID
# in RV_LIVE_PROTECT_IDS.
#
# CAUTION: The API token is in the instance file. The script reads it into a
# header file with mode 0600 for curl, and removes the file at the end. The
# script never prints the token.
#
# To run this check against the local stand-in with no cost, run:
#   scripts/live-check-serve-standin.sh
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/live-check-serve.sh [--help]

Run the live check of the session host against RCE (or a local stand-in when
RV_LIVE_SERVER_URL is set).

Environment variables:
  RV_LIVE_TOKEN_FILE         Path to the token file (required).
  RV_LIVE_DEV_PASSWORD_FILE  Path to the developer password file (required).
  RV_LIVE_DEVICE             ID of the test device (required).
  RV_LIVE_SNAPSHOT           Name or ID of the snapshot for the start (required).
  RV_LIVE_WORK_DIR           Work folder outside the repository (required).
  RV_LIVE_PROTECT_IDS        Space-separated device IDs to protect (default: empty).
  RV_LIVE_MAX_RUNTIME        Max runtime as <n>m with n from 1 to 15 (default: 10m).
  RV_LIVE_BUSY_WAIT          Wait in seconds before a retry when busy (default: 600).
  RV_LIVE_SETTLE_SECONDS     Wait after ready before the first still, 0 to 120 (default: 25).
  RV_LIVE_SERVER_URL         Optional developer test server URL (stand-in only).
  RV_LIVE_API_PORT           Loopback port for the local API, 1024 to 65535 (default: 7181).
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

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_REAL="$(realpath "$REPO_ROOT")"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
BIN="$TARGET_DIR/debug/roku-vision"
BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

STARTED_RUN_ID=""
STOPPED=0
SERVE_PID=""
SERVE_NDJSON=""
SERVE_LOG=""
AUTH_HEADER_FILE=""
INSTANCE_FILE=""
DEVICE_ID=""
WORK=""
STEPS_NDJSON=""
OVERALL_OK=1
APP_LIST_LIMITED=0
ECP_OK=0

RUN_ID_JSON="null"
RUNTIME_SECS="null"
COST_USD="null"
PROOF_JSON="null"

rv() {
    "$BIN" --token-file "$RV_LIVE_TOKEN_FILE" "$@"
}

rv_timeout() {
    local secs="$1"
    shift
    timeout "$secs" "$BIN" --token-file "$RV_LIVE_TOKEN_FILE" "$@"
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
    if [ "$status" != "PASS" ] && [ "$status" != "DATA" ] && [ "$status" != "LIMIT" ]; then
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

check_int_range() {
    local name="$1"
    local value="$2"
    local min="$3"
    local max="$4"
    if ! [[ "$value" =~ ^[0-9]+$ ]] || [ "$value" -lt "$min" ] || [ "$value" -gt "$max" ]; then
        printf 'live-check-serve: %s must be %s to %s\n' "$name" "$min" "$max" >&2
        exit 2
    fi
}

read_run_id_from_ndjson() {
    if [ -n "$SERVE_NDJSON" ] && [ -f "$SERVE_NDJSON" ]; then
        jq -Rr '
            fromjson?
            | if .event == "state" then (.run_id // .state.run_id // .state.proof.run_id // empty)
              elif .event == "closed" then (.outcome.run_id // .outcome.proof.run_id // empty)
              else empty end
        ' "$SERVE_NDJSON" 2>/dev/null | head -n 1 || true
    fi
}

read_run_id_from_status() {
    if [ -n "$SERVE_PID" ] && kill -0 "$SERVE_PID" 2>/dev/null && [ -x "$BIN" ]; then
        rv_timeout 10 session status --json 2>/dev/null \
            | jq -r 'if .attached == false and .run_id != null then .run_id else empty end' \
            2>/dev/null || true
    fi
}

refresh_started_run_id() {
    local rid=""
    if [ -n "$STARTED_RUN_ID" ]; then
        return 0
    fi
    rid="$(read_run_id_from_ndjson)"
    if [ -z "$rid" ]; then
        rid="$(read_run_id_from_status)"
    fi
    if [ -n "$rid" ] && [ "$rid" != "null" ]; then
        STARTED_RUN_ID="$rid"
        RUN_ID_JSON="$rid"
    fi
}

serve_already_stopped() {
    local rid="$1"
    if [ -z "$SERVE_NDJSON" ] || [ ! -f "$SERVE_NDJSON" ]; then
        return 1
    fi
    jq -se --arg rid "$rid" '
        [.[] | select(.event == "closed")] | last
        | . != null
          and ((.outcome.run_id // .outcome.proof.run_id) | tostring) == $rid
          and .outcome.stop_sent == true
          and .outcome.shutdown == true
    ' "$SERVE_NDJSON" >/dev/null 2>&1
}

wait_pid_exit() {
    local pid="$1"
    local seconds="$2"
    local deadline
    deadline=$(( $(date +%s) + seconds ))
    while kill -0 "$pid" 2>/dev/null; do
        if [ "$(date +%s)" -ge "$deadline" ]; then
            return 1
        fi
        sleep 0.2
    done
    return 0
}

files_contain_no_token() {
    python3 - "$@" <<'PY'
import pathlib, sys, json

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

wait_device_idle() {
    local out_file="$1"
    local try status
    for try in 1 2 3; do
        rv_timeout 60 devices show "$RV_LIVE_DEVICE" --json > "$out_file" 2>> "$WORK/stderr.log"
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

cleanup() {
    local exit_code=$?
    trap - EXIT INT TERM
    if [ -n "$AUTH_HEADER_FILE" ]; then
        rm -f "$AUTH_HEADER_FILE"
    fi
    refresh_started_run_id || true
    if [ -n "$SERVE_PID" ]; then
        if kill -0 "$SERVE_PID" 2>/dev/null; then
            kill -TERM "$SERVE_PID" 2>/dev/null || true
            if ! wait_pid_exit "$SERVE_PID" 90; then
                # A second SIGTERM ends serve at once.
                kill -TERM "$SERVE_PID" 2>/dev/null || true
                wait_pid_exit "$SERVE_PID" 10 || kill -KILL "$SERVE_PID" 2>/dev/null || true
            fi
        fi
        wait "$SERVE_PID" 2>/dev/null || true
        SERVE_PID=""
    fi
    if [ -z "$STARTED_RUN_ID" ]; then
        STARTED_RUN_ID="$(read_run_id_from_ndjson || true)"
    fi
    if [ -n "$STARTED_RUN_ID" ] && [ "$STOPPED" -eq 0 ] && [ -x "$BIN" ]; then
        if serve_already_stopped "$STARTED_RUN_ID"; then
            STOPPED=1
        else
            if [ -n "$WORK" ]; then
                rv_timeout 120 devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
                    > "$WORK/steps/99-stop-trap.json" 2>> "$WORK/stderr.log" || true
            else
                rv_timeout 120 devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
                    >/dev/null 2>&1 || true
            fi
            STOPPED=1
        fi
    fi
    exit "$exit_code"
}

trap cleanup EXIT INT TERM

# Step 1: check variables, create the work folder, build the binary, and pack the archive.
for var in RV_LIVE_TOKEN_FILE RV_LIVE_DEV_PASSWORD_FILE RV_LIVE_DEVICE RV_LIVE_SNAPSHOT RV_LIVE_WORK_DIR; do
    if [ -z "${!var:-}" ]; then
        printf 'live-check-serve: %s is required\n' "$var" >&2
        exit 2
    fi
done

if [ ! -r "$RV_LIVE_TOKEN_FILE" ]; then
    printf 'live-check-serve: cannot read RV_LIVE_TOKEN_FILE\n' >&2
    exit 2
fi
if [ ! -r "$RV_LIVE_DEV_PASSWORD_FILE" ]; then
    printf 'live-check-serve: cannot read RV_LIVE_DEV_PASSWORD_FILE\n' >&2
    exit 2
fi

RV_LIVE_PROTECT_IDS="${RV_LIVE_PROTECT_IDS:-}"
RV_LIVE_MAX_RUNTIME="${RV_LIVE_MAX_RUNTIME:-10m}"
RV_LIVE_BUSY_WAIT="${RV_LIVE_BUSY_WAIT:-600}"
RV_LIVE_SETTLE_SECONDS="${RV_LIVE_SETTLE_SECONDS:-25}"
RV_LIVE_SERVER_URL="${RV_LIVE_SERVER_URL:-}"
RV_LIVE_API_PORT="${RV_LIVE_API_PORT:-7181}"

if ! [[ "$RV_LIVE_MAX_RUNTIME" =~ ^([1-9][0-9]*)m$ ]]; then
    printf 'live-check-serve: RV_LIVE_MAX_RUNTIME must be <n>m (1 to 15)\n' >&2
    exit 2
fi
MAX_MINUTES="${BASH_REMATCH[1]}"
if [ "$MAX_MINUTES" -lt 1 ] || [ "$MAX_MINUTES" -gt 15 ]; then
    printf 'live-check-serve: RV_LIVE_MAX_RUNTIME must be 1m to 15m\n' >&2
    exit 2
fi

if ! [[ "$RV_LIVE_BUSY_WAIT" =~ ^[0-9]+$ ]]; then
    printf 'live-check-serve: RV_LIVE_BUSY_WAIT must be a whole number of seconds\n' >&2
    exit 2
fi

check_int_range RV_LIVE_SETTLE_SECONDS "$RV_LIVE_SETTLE_SECONDS" 0 120
check_int_range RV_LIVE_API_PORT "$RV_LIVE_API_PORT" 1024 65535

for pid in $RV_LIVE_PROTECT_IDS; do
    if [ "$pid" = "$RV_LIVE_DEVICE" ]; then
        printf 'live-check-serve: RV_LIVE_DEVICE must not be in RV_LIVE_PROTECT_IDS\n' >&2
        exit 2
    fi
done

WORK_REAL="$(realpath -m "$RV_LIVE_WORK_DIR")"
case "$WORK_REAL/" in
    "$REPO_REAL/"*)
        printf 'live-check-serve: RV_LIVE_WORK_DIR must be outside the repository\n' >&2
        exit 2
        ;;
esac

WORK="$WORK_REAL"
mkdir -p "$WORK"
chmod 0700 "$WORK"
mkdir -p "$WORK/config" "$WORK/state" "$WORK/data" "$WORK/steps" "$WORK/stills"
STEPS_NDJSON="$WORK/steps/steps.ndjson"
: > "$STEPS_NDJSON"
: > "$WORK/stderr.log"
SERVE_NDJSON="$WORK/serve.ndjson"
SERVE_LOG="$WORK/serve.log"
record_step 01a check-vars PASS

ARCHIVE="$WORK/channel.zip"
rm -f "$ARCHIVE"
(
    cd "$REPO_ROOT"
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 30m \
        cargo build -p roku-vision --locked >> "$WORK/stderr.log" 2>&1
)
(
    cd "$REPO_ROOT/scripts/live-check/channel"
    timeout 60 python3 -m zipfile -c "$ARCHIVE" manifest source components
)
record_step 01b build-and-archive PASS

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

rv_timeout 60 me --json > "$WORK/steps/02-me.json" 2>> "$WORK/stderr.log"
USER_ID="$(jq -r '.user.id' "$WORK/steps/02-me.json")"
if [ -z "$USER_ID" ] || [ "$USER_ID" = "null" ]; then
    record_step 02b me FAIL
    exit 1
fi
record_step 02b me PASS

rv_timeout 60 devices list --json > "$WORK/steps/02-devices-list.json" 2>> "$WORK/stderr.log"
PROTECT_NAMES=()
for pid in $RV_LIVE_PROTECT_IDS; do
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
if [ "${#PROTECT_NAMES[@]}" -gt 0 ]; then
    joined="$(IFS=', '; printf '%s' "${PROTECT_NAMES[*]}")"
    write_config "protect = [$joined]"
fi
record_step 02c protect-list PASS

# Step 3: verify that the test device is shutdown.
if ! wait_device_idle "$WORK/steps/03-idle.json"; then
    record_step 03 device-idle FAIL
    printf 'live-check-serve: device busy\n' >&2
    exit 5
fi
DEVICE_ID="$(jq -r '.id // ""' "$WORK/steps/03-idle.json")"
if [ -z "$DEVICE_ID" ]; then
    DEVICE_ID="$RV_LIVE_DEVICE"
fi
INSTANCE_FILE="$WORK/state/instances/${DEVICE_ID}.json"
record_step 03 device-idle PASS

# Step 4: start serve in the background.
: > "$SERVE_NDJSON"
: > "$SERVE_LOG"
# Start the binary directly so SERVE_PID is the PID of serve, not a subshell.
"$BIN" --token-file "$RV_LIVE_TOKEN_FILE" serve "$RV_LIVE_DEVICE" \
    --snapshot "$RV_LIVE_SNAPSHOT" \
    --max-runtime "$RV_LIVE_MAX_RUNTIME" \
    --api-listen "127.0.0.1:${RV_LIVE_API_PORT}" \
    --json > "$SERVE_NDJSON" 2> "$SERVE_LOG" < /dev/null &
SERVE_PID=$!
sleep 0.2
if kill -0 "$SERVE_PID" 2>/dev/null; then
    record_step 04 serve-start PASS
else
    record_step 04 serve-start FAIL
    exit 1
fi
refresh_started_run_id || true

# Step 5: wait for the instance file (60 s at most).
INSTANCE_OK=0
deadline=$(( $(date +%s) + 60 ))
while [ "$(date +%s)" -le "$deadline" ]; do
    if ! kill -0 "$SERVE_PID" 2>/dev/null; then
        break
    fi
    if [ -f "$INSTANCE_FILE" ] \
        && rv_timeout 15 instances --json > "$WORK/steps/05-instances.json" 2>> "$WORK/stderr.log" \
        && jq -e --arg did "$DEVICE_ID" 'any(.[]; (.device_id | tostring) == $did)' \
            "$WORK/steps/05-instances.json" >/dev/null 2>&1; then
        INSTANCE_OK=1
        break
    fi
    sleep 0.25
done
if [ "$INSTANCE_OK" -eq 1 ]; then
    record_step 05 wait-instance PASS
else
    record_step 05 wait-instance FAIL
    exit 1
fi
refresh_started_run_id || true

# Step 6: wait for ready, wait for live video, then settle.
rc=0
rv_timeout 240 session wait --state ready --timeout 3m --json \
    > "$WORK/steps/06a-wait-ready.json" 2>> "$WORK/stderr.log" || rc=$?
refresh_started_run_id || true
if [ "$rc" -eq 0 ] && jq -e '.state.state == "ready"' "$WORK/steps/06a-wait-ready.json" >/dev/null 2>&1; then
    record_step 06a wait-ready PASS
else
    record_step 06a wait-ready FAIL
fi

rc=0
rv_timeout 120 session wait --video-live --timeout 60s --json \
    > "$WORK/steps/06b-wait-video-live.json" 2>> "$WORK/stderr.log" || rc=$?
if [ "$rc" -eq 0 ] && jq -e '.video.state == "live"' "$WORK/steps/06b-wait-video-live.json" >/dev/null 2>&1; then
    record_step 06b wait-video-live PASS
else
    record_step 06b wait-video-live FAIL
fi

if [ "$RV_LIVE_SETTLE_SECONDS" -gt 0 ]; then
    sleep "$RV_LIVE_SETTLE_SECONDS"
fi
record_step 06c settle PASS

STILL_1="$WORK/stills/still-1.png"
STILL_2="$WORK/stills/still-2.png"
STILL_3="$WORK/stills/still-3.png"
STILL_4="$WORK/stills/still-4.png"

# Step 7: capture still 1 (1920 x 1080 with active area full on the live device).
rc=0
rv_timeout 120 screenshot -o "$STILL_1" --json \
    > "$WORK/steps/07-still-1.json" 2>> "$WORK/stderr.log" || rc=$?
if [ "$rc" -eq 0 ] && [ -s "$STILL_1" ] && jq -e '
    .image.width == 1920 and .image.height == 1080
    and .active_area.rule == "full"
' "$WORK/steps/07-still-1.json" >/dev/null 2>&1; then
    record_step 07 still-1 PASS
elif [ -n "$RV_LIVE_SERVER_URL" ] && [ "$rc" -eq 0 ] && [ -s "$STILL_1" ] && jq -e '
    .frame.width == 1920 and .frame.height == 1080
    and .image.width == 1280 and .image.height == 720
    and .active_area.rule == "ui_1280x720"
' "$WORK/steps/07-still-1.json" >/dev/null 2>&1; then
    # The stand-in replays a recorded language screen clip (ui_1280x720).
    record_step 07 still-1 DATA
else
    record_step 07 still-1 FAIL
fi

run_stable_wait() {
    local step_num="$1"
    local step_name="$2"
    local out_file="$3"
    local rc=0
    rv_timeout 60 session wait --stable --timeout 10s --json \
        > "$out_file" 2>> "$WORK/stderr.log" || rc=$?
    if [ "$rc" -eq 0 ]; then
        record_step "$step_num" "$step_name" PASS
    elif [ "$rc" -eq 7 ]; then
        # A stable wait time limit is recorded as data, not as a failure.
        record_step "$step_num" "$step_name" DATA
    else
        record_step "$step_num" "$step_name" FAIL
    fi
}

# Step 8: press Down, wait for a stable picture, and capture still 2.
if rv_timeout 60 key press Down --json > "$WORK/steps/08a-key-down.json" 2>> "$WORK/stderr.log"; then
    record_step 08a key-down PASS
else
    record_step 08a key-down FAIL
fi
run_stable_wait 08b wait-stable "$WORK/steps/08b-wait-stable.json"
if rv_timeout 120 screenshot -o "$STILL_2" --json \
    > "$WORK/steps/08c-still-2.json" 2>> "$WORK/stderr.log" && [ -s "$STILL_2" ]; then
    record_step 08c still-2 PASS
else
    record_step 08c still-2 FAIL
fi

# Step 9: press Up, wait for a stable picture, and capture still 3.
if rv_timeout 60 key press Up --json > "$WORK/steps/09a-key-up.json" 2>> "$WORK/stderr.log"; then
    record_step 09a key-up PASS
else
    record_step 09a key-up FAIL
fi
run_stable_wait 09b wait-stable "$WORK/steps/09b-wait-stable.json"
if rv_timeout 120 screenshot -o "$STILL_3" --json \
    > "$WORK/steps/09c-still-3.json" 2>> "$WORK/stderr.log" && [ -s "$STILL_3" ]; then
    record_step 09c still-3 PASS
else
    record_step 09c still-3 FAIL
fi

# Step 10: read device-info, the app list, and the active app.
if rv_timeout 60 ecp get query/device-info --json \
    > "$WORK/steps/10a-ecp-device-info.json" 2>> "$WORK/stderr.log"; then
    ECP_OK=1
    record_step 10a ecp-device-info PASS
else
    record_step 10a ecp-device-info FAIL
fi

rc=0
rv_timeout 60 app list --json > "$WORK/steps/10b-app-list.json" 2>> "$WORK/stderr.log" || rc=$?
if [ "$rc" -eq 0 ]; then
    record_step 10b app-list PASS
elif [ "$rc" -eq 9 ] && [ "$ECP_OK" -eq 1 ] \
    && jq -e '.error.kind == "device_refused" and (.error.message | contains("(HTTP 403)"))' \
        "$WORK/steps/10b-app-list.json" >/dev/null 2>&1; then
    APP_LIST_LIMITED=1
    record_step 10b app-list LIMIT
else
    record_step 10b app-list FAIL
fi

if rv_timeout 60 app active --json > "$WORK/steps/10c-app-active.json" 2>> "$WORK/stderr.log"; then
    record_step 10c app-active PASS
else
    record_step 10c app-active FAIL
fi

# Step 11: install the test channel through sideload.
if rv_timeout 240 sideload install "$ARCHIVE" \
    --dev-password-file "$RV_LIVE_DEV_PASSWORD_FILE" --json \
    > "$WORK/steps/11-sideload-install.json" 2>> "$WORK/stderr.log"; then
    outcome="$(jq -r '.outcome // ""' "$WORK/steps/11-sideload-install.json")"
    if [ "$outcome" = "installed" ] || [ "$outcome" = "identical" ]; then
        record_step 11 sideload-install PASS
    else
        record_step 11 sideload-install FAIL
    fi
else
    record_step 11 sideload-install FAIL
fi

# Step 12: read BrightScript logs with cursors and check --after.
MARKER="roku-vision live check: channel started"
BS_LOG_1="$WORK/steps/12a-logs-brightscript.jsonl"
BS_LOG_2="$WORK/steps/12b-logs-brightscript-after.jsonl"
LAST_CURSOR=""

rc=0
rv_timeout 60 logs brightscript --after 0 --duration 20s --json \
    > "$BS_LOG_1" 2>> "$WORK/stderr.log" || rc=$?
if [ "$rc" -eq 0 ] && jq -se --arg marker "$MARKER" '
    length > 0
    and all(.[]; (.cursor | type == "number") and .cursor >= 1)
    and ([.[].cursor] as $c | [range(1; $c | length) | $c[.] > $c[. - 1]] | all)
    and any(.[]; (.text // "") | contains($marker))
' "$BS_LOG_1" >/dev/null 2>&1; then
    LAST_CURSOR="$(jq -sr '[.[].cursor] | last' "$BS_LOG_1")"
    record_step 12a logs-brightscript PASS
else
    record_step 12a logs-brightscript FAIL
fi

if [ -n "$LAST_CURSOR" ]; then
    rc=0
    rv_timeout 30 logs brightscript --after "$LAST_CURSOR" --duration 2s --json \
        > "$BS_LOG_2" 2>> "$WORK/stderr.log" || rc=$?
    if [ "$rc" -eq 0 ] && jq -se --argjson last "$LAST_CURSOR" '
        all(.[]; (.cursor | type == "number") and .cursor > $last)
        and ([.[].cursor] as $c | [range(1; $c | length) | $c[.] > $c[. - 1]] | all)
    ' "$BS_LOG_2" >/dev/null 2>&1; then
        record_step 12b logs-brightscript-after PASS
    else
        record_step 12b logs-brightscript-after FAIL
    fi
else
    record_step 12b logs-brightscript-after FAIL
fi

# Step 13: send text rv and check that the active app is dev.
if rv_timeout 60 text rv --json > "$WORK/steps/13a-text.json" 2>> "$WORK/stderr.log"; then
    record_step 13a text PASS
else
    record_step 13a text FAIL
fi
if rv_timeout 60 app active --json > "$WORK/steps/13b-app-active.json" 2>> "$WORK/stderr.log" \
    && [ "$(jq -r '.app.id // ""' "$WORK/steps/13b-app-active.json")" = "dev" ]; then
    record_step 13b app-active-dev PASS
else
    record_step 13b app-active-dev FAIL
fi

# Step 14: press Home, wait for a stable picture, and capture still 4.
if rv_timeout 60 key press Home --json > "$WORK/steps/14a-key-home.json" 2>> "$WORK/stderr.log"; then
    record_step 14a key-home PASS
else
    record_step 14a key-home FAIL
fi
run_stable_wait 14b wait-stable "$WORK/steps/14b-wait-stable.json"
if rv_timeout 120 screenshot -o "$STILL_4" --json \
    > "$WORK/steps/14c-still-4.json" 2>> "$WORK/stderr.log" && [ -s "$STILL_4" ]; then
    record_step 14c still-4 PASS
else
    record_step 14c still-4 FAIL
fi

# Step 15: check instances output and verify no token leaks.
rc=0
rv_timeout 30 instances --json \
    > "$WORK/steps/15-instances.json" 2> "$WORK/steps/15-instances.err" || rc=$?
cat "$WORK/steps/15-instances.err" >> "$WORK/stderr.log"
if [ "$rc" -eq 0 ] \
    && jq -e --arg did "$DEVICE_ID" --argjson pid "$SERVE_PID" '
        any(.[]; (.device_id | tostring) == $did and .pid == $pid and .state == "ready")
    ' "$WORK/steps/15-instances.json" >/dev/null 2>&1 \
    && files_contain_no_token "$INSTANCE_FILE" "$RV_LIVE_TOKEN_FILE" \
        "$WORK/steps/15-instances.json" "$WORK/steps/15-instances.err"; then
    record_step 15 instances PASS
else
    record_step 15 instances FAIL
fi

# Step 16: run the five refusal and health checks with curl.
AUTH_HEADER_FILE="$WORK/curl-auth.header"
rm -f "$AUTH_HEADER_FILE"
if [ -f "$INSTANCE_FILE" ] && jq -e '(.token // "") != ""' "$INSTANCE_FILE" >/dev/null 2>&1; then
    (
        umask 077
        jq -r '"Authorization: Bearer " + .token' "$INSTANCE_FILE" > "$AUTH_HEADER_FILE"
    )
    chmod 0600 "$AUTH_HEADER_FILE"
fi

API_BASE="http://127.0.0.1:${RV_LIVE_API_PORT}"

check_curl_status() {
    local step_num="$1"
    local step_name="$2"
    local expected="$3"
    local body_file="$4"
    shift 4
    local code="000"
    code="$(timeout 30 curl --noproxy '*' --max-time 15 -sS -o "$body_file" -w '%{http_code}' \
        "$@" 2>> "$WORK/stderr.log" || printf '000')"
    if [ "$code" = "$expected" ] \
        && files_contain_no_token "$INSTANCE_FILE" "$RV_LIVE_TOKEN_FILE" "$body_file"; then
        record_step "$step_num" "$step_name" PASS
    else
        record_step "$step_num" "$step_name" FAIL
    fi
}

check_curl_status 16a refusal-no-token 401 "$WORK/steps/16a-no-token.json" \
    "${API_BASE}/v1/session"
check_curl_status 16b refusal-wrong-token 401 "$WORK/steps/16b-wrong-token.json" \
    -H "Authorization: Bearer invalid-token" "${API_BASE}/v1/session"
if [ -s "$AUTH_HEADER_FILE" ]; then
    check_curl_status 16c refusal-bad-host 403 "$WORK/steps/16c-bad-host.json" \
        -H "@${AUTH_HEADER_FILE}" -H "Host: evil.example" "${API_BASE}/v1/session"
    check_curl_status 16d refusal-bad-origin 403 "$WORK/steps/16d-bad-origin.json" \
        -H "@${AUTH_HEADER_FILE}" -H "Origin: http://evil.example" "${API_BASE}/v1/session"
else
    record_step 16c refusal-bad-host FAIL
    record_step 16d refusal-bad-origin FAIL
fi
check_curl_status 16e health-no-token 200 "$WORK/steps/16e-health.json" \
    "${API_BASE}/v1/health"

rm -f "$AUTH_HEADER_FILE"
AUTH_HEADER_FILE=""

# Step 17: close the session with --stop and verify the proof.
rc=0
rv_timeout 180 session close --stop --json \
    > "$WORK/steps/17-close.json" 2>> "$WORK/stderr.log" || rc=$?
if [ "$rc" -eq 0 ] && jq -e '
    .reason == "explicit_stop"
    and .stop_sent == true
    and .shutdown == true
    and .proof != null
    and (.proof.ended_at // "") != ""
    and .proof.runtime_secs != null
    and .proof.cost_usd != null
' "$WORK/steps/17-close.json" >/dev/null 2>&1; then
    record_step 17 session-close PASS
else
    record_step 17 session-close FAIL
fi

if jq -e '.stop_sent == true and .shutdown == true' "$WORK/steps/17-close.json" >/dev/null 2>&1; then
    STOPPED=1
fi
if [ -z "$STARTED_RUN_ID" ]; then
    close_rid="$(jq -r '.run_id // .proof.run_id // ""' "$WORK/steps/17-close.json" 2>/dev/null || true)"
    if [ -n "$close_rid" ]; then
        STARTED_RUN_ID="$close_rid"
        RUN_ID_JSON="$close_rid"
    fi
fi
PROOF_JSON="$(jq -c '.proof // null' "$WORK/steps/17-close.json" 2>/dev/null || printf 'null')"
RUNTIME_SECS="$(jq -c '.proof.runtime_secs // null' "$WORK/steps/17-close.json" 2>/dev/null || printf 'null')"
COST_USD="$(jq -c '.proof.cost_usd // null' "$WORK/steps/17-close.json" 2>/dev/null || printf 'null')"

# Step 18: wait 30 s at most for serve to end with exit code 0 and no instance file.
serve_exited=0
serve_rc=1
if wait_pid_exit "$SERVE_PID" 30; then
    serve_exited=1
    serve_rc=0
    wait "$SERVE_PID" || serve_rc=$?
    SERVE_PID=""
fi
if [ "$serve_exited" -eq 1 ] && [ "$serve_rc" -eq 0 ] && [ ! -e "$INSTANCE_FILE" ]; then
    record_step 18 serve-exit PASS
else
    record_step 18 serve-exit FAIL
fi

# Step 19: verify that the run record has ended_at.
if [ -n "$STARTED_RUN_ID" ] \
    && rv_timeout 60 devices runs "$RV_LIVE_DEVICE" --limit 10 --json \
        > "$WORK/steps/19-runs.json" 2>> "$WORK/stderr.log" \
    && jq -e --arg rid "$STARTED_RUN_ID" '
        [.[] | select((.run_id | tostring) == $rid)] | first
        | . != null and (.ended_at // "") != ""
    ' "$WORK/steps/19-runs.json" >/dev/null 2>&1; then
    record_step 19 runs-proof PASS
else
    record_step 19 runs-proof FAIL
fi

# Step 20: check serve.log for one request line per route of steps 7 to 17.
APPS_STATUS=200
if [ "$APP_LIST_LIMITED" -eq 1 ]; then
    APPS_STATUS=502
fi
if python3 - "$SERVE_LOG" "$APPS_STATUS" <<'PY'
import pathlib, re, sys

log_path = pathlib.Path(sys.argv[1])
apps_status = int(sys.argv[2])
text = log_path.read_text(encoding="utf-8", errors="replace") if log_path.is_file() else ""

pattern = re.compile(r"^api: (\S+) (\S+) (\d+) (\d+) ms$")
seen = set()
for line in text.splitlines():
    m = pattern.match(line)
    if m:
        seen.add((m.group(1), m.group(2), int(m.group(3))))

required = [
    ("GET", "/v1/session/screenshot", 200),
    ("POST", "/v1/session/keys", 200),
    ("POST", "/v1/session/wait", 200),
    ("GET", "/v1/session/apps", apps_status),
    ("GET", "/v1/session/active-app", 200),
    ("GET", "/v1/session/ecp/{*path}", 200),
    ("POST", "/v1/session/sideload", 200),
    ("GET", "/v1/session/logs/{source}", 200),
    ("POST", "/v1/session/text", 200),
    ("GET", "/v1/session", 200),
    ("GET", "/v1/health", 200),
    ("POST", "/v1/session/close", 200),
]
missing = [item for item in required if item not in seen]
if missing:
    for method, route, status in missing:
        sys.stderr.write(f"missing route line: api: {method} {route} {status}\n")
    sys.exit(1)
sys.exit(0)
PY
then
    record_step 20 route-log PASS
else
    record_step 20 route-log FAIL
fi

# Step 21: write result.json and print the final verdict.
rm -f "$WORK/curl-auth.header"
record_step 21 result-file PASS

ROUTE_LINES_JSON="$(jq -Rsc 'split("\n") | map(select(startswith("api: ")))' "$SERVE_LOG" 2>/dev/null || printf '[]')"

jq -n \
    --argjson run_id "$RUN_ID_JSON" \
    --argjson runtime_secs "$RUNTIME_SECS" \
    --argjson cost_usd "$COST_USD" \
    --argjson proof "$PROOF_JSON" \
    --arg p1 "$STILL_1" \
    --arg p2 "$STILL_2" \
    --arg p3 "$STILL_3" \
    --arg p4 "$STILL_4" \
    --argjson m1 "$(read_json_or_null "$WORK/steps/07-still-1.json")" \
    --argjson m2 "$(read_json_or_null "$WORK/steps/08c-still-2.json")" \
    --argjson m3 "$(read_json_or_null "$WORK/steps/09c-still-3.json")" \
    --argjson m4 "$(read_json_or_null "$WORK/steps/14c-still-4.json")" \
    --argjson route_lines "$ROUTE_LINES_JSON" \
    --slurpfile steps "$STEPS_NDJSON" \
    '{
        run_id: $run_id,
        runtime_secs: $runtime_secs,
        cost_usd: $cost_usd,
        proof: $proof,
        stills: {
            still_1: {path: $p1, meta: $m1},
            still_2: {path: $p2, meta: $m2},
            still_3: {path: $p3, meta: $m3},
            still_4: {path: $p4, meta: $m4}
        },
        route_lines: $route_lines,
        steps: $steps
    }' > "$WORK/result.json"

printf '%s/result.json\n' "$WORK"

if [ "$OVERALL_OK" -eq 1 ]; then
    printf 'live-check-serve: PASS\n'
    exit 0
else
    printf 'live-check-serve: FAIL\n'
    exit 1
fi
