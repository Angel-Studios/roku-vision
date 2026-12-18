#!/usr/bin/env bash
# License: MIT OR Apache-2.0
#
# Run the live check of the engine session (docs/live-checks.md).
#
# CAUTION: Each run costs money (about USD 0.20 for each hour). This script
# stops each run that it started, also after a failure, with a trap.
#
# CAUTION: Never start a device of a different program. Put each such device ID
# in RV_LIVE_PROTECT_IDS.
#
# CAUTION: Do not send Select to a device in the guided set-up. The session
# example sends only Down and then Up, so the screen ends where it started.
#
# To run this check against the local stand-in with no cost, run:
#   scripts/live-check-session-standin.sh
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/live-check-session.sh [--help]

Run the live check of the session against RCE (or a local stand-in when
RV_LIVE_SERVER_URL is set).

Environment variables:
  RV_LIVE_TOKEN_FILE       Path to the token file (required).
  RV_LIVE_DEVICE           ID of the test device (required).
  RV_LIVE_SNAPSHOT         Name or ID of the snapshot for the start (required).
  RV_LIVE_WORK_DIR         Work folder outside the repository (required).
  RV_LIVE_PROTECT_IDS      Space-separated device IDs to protect (default: empty).
  RV_LIVE_MAX_RUNTIME      Max runtime as <n>m with n from 1 to 10 (default: 10m).
  RV_LIVE_BUSY_WAIT        Wait in seconds before a retry when busy (default: 600).
  RV_LIVE_SETTLE_SECONDS   Wait after ready before the first still, 0 to 120 (default: 25).
  RV_LIVE_SKIP_FOCUS_RULE  Set to 1 to record the focus diff as data only (stand-in only).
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

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_REAL="$(realpath "$REPO_ROOT")"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
BIN="$TARGET_DIR/debug/roku-vision"
SESSION_BIN="$TARGET_DIR/debug/examples/session"
STILLDIFF_BIN="$TARGET_DIR/debug/examples/stilldiff"
BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

STARTED_RUN_ID=""
STOPPED=0
SESSION_PID=""
WORK=""
STEPS_NDJSON=""
PART_A_NDJSON=""
PART_B_ACTIVE=0
OVERALL_OK=1

PART_A_RUN_ID="null"
PART_A_RUNTIME="null"
PART_A_COST="null"
PART_A_PROOF="null"

PART_B_RUN_ID="null"
PART_B_RUNTIME="null"
PART_B_COST="null"
PART_B_PROOF="null"

rv() {
    "$BIN" --token-file "$RV_LIVE_TOKEN_FILE" "$@"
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

read_open_run_id() {
    local path="$1"
    if [ -f "$path" ]; then
        jq -Rr 'fromjson? | select(.step == "open" and .run_id != null) | .run_id' \
            "$path" 2>/dev/null | head -n 1 || true
    fi
}

part_a_already_stopped() {
    local rid="$1"
    if [ -z "$PART_A_NDJSON" ] || [ ! -f "$PART_A_NDJSON" ]; then
        return 1
    fi
    jq -se --arg rid "$rid" '
        [.[] | select(.step == "close")] | last
        | . != null
          and (.outcome.run_id | tostring) == $rid
          and .outcome.stop_sent == true
          and .outcome.shutdown == true
    ' "$PART_A_NDJSON" >/dev/null 2>&1
}

check_int_range() {
    local name="$1"
    local value="$2"
    local min="$3"
    local max="$4"
    if ! [[ "$value" =~ ^[0-9]+$ ]] || [ "$value" -lt "$min" ] || [ "$value" -gt "$max" ]; then
        printf 'live-check-session: %s must be %s to %s\n' "$name" "$min" "$max" >&2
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

cleanup() {
    local exit_code=$?
    trap - EXIT INT TERM
    if [ -n "$SESSION_PID" ]; then
        if kill -0 "$SESSION_PID" 2>/dev/null; then
            kill "$SESSION_PID" 2>/dev/null || true
        fi
        wait "$SESSION_PID" 2>/dev/null || true
        SESSION_PID=""
    fi
    if [ "$PART_B_ACTIVE" -eq 0 ] && [ -z "$STARTED_RUN_ID" ]; then
        STARTED_RUN_ID="$(read_open_run_id "$PART_A_NDJSON")"
    fi
    if [ -n "$STARTED_RUN_ID" ] && [ "$STOPPED" -eq 0 ] && [ -x "$BIN" ]; then
        if [ "$PART_B_ACTIVE" -eq 0 ] && part_a_already_stopped "$STARTED_RUN_ID"; then
            STOPPED=1
        else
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
        printf 'live-check-session: %s is required\n' "$var" >&2
        exit 2
    fi
done

if [ ! -r "$RV_LIVE_TOKEN_FILE" ]; then
    printf 'live-check-session: cannot read RV_LIVE_TOKEN_FILE\n' >&2
    exit 2
fi

RV_LIVE_PROTECT_IDS="${RV_LIVE_PROTECT_IDS:-}"
RV_LIVE_MAX_RUNTIME="${RV_LIVE_MAX_RUNTIME:-10m}"
RV_LIVE_BUSY_WAIT="${RV_LIVE_BUSY_WAIT:-600}"
RV_LIVE_SETTLE_SECONDS="${RV_LIVE_SETTLE_SECONDS:-25}"
RV_LIVE_SKIP_FOCUS_RULE="${RV_LIVE_SKIP_FOCUS_RULE:-0}"
RV_LIVE_SERVER_URL="${RV_LIVE_SERVER_URL:-}"

if ! [[ "$RV_LIVE_MAX_RUNTIME" =~ ^([1-9][0-9]*)m$ ]]; then
    printf 'live-check-session: RV_LIVE_MAX_RUNTIME must be <n>m (1 to 10)\n' >&2
    exit 2
fi
MAX_MINUTES="${BASH_REMATCH[1]}"
if [ "$MAX_MINUTES" -lt 1 ] || [ "$MAX_MINUTES" -gt 10 ]; then
    printf 'live-check-session: RV_LIVE_MAX_RUNTIME must be 1m to 10m\n' >&2
    exit 2
fi

if ! [[ "$RV_LIVE_BUSY_WAIT" =~ ^[0-9]+$ ]]; then
    printf 'live-check-session: RV_LIVE_BUSY_WAIT must be a whole number of seconds\n' >&2
    exit 2
fi

check_int_range RV_LIVE_SETTLE_SECONDS "$RV_LIVE_SETTLE_SECONDS" 0 120

for pid in $RV_LIVE_PROTECT_IDS; do
    if [ "$pid" = "$RV_LIVE_DEVICE" ]; then
        printf 'live-check-session: RV_LIVE_DEVICE must not be in RV_LIVE_PROTECT_IDS\n' >&2
        exit 2
    fi
done

WORK_REAL="$(realpath -m "$RV_LIVE_WORK_DIR")"
case "$WORK_REAL/" in
    "$REPO_REAL/"*)
        printf 'live-check-session: RV_LIVE_WORK_DIR must be outside the repository\n' >&2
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
record_step 01a check-vars PASS

(
    cd "$REPO_ROOT"
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 30m \
        cargo build -p roku-vision --locked >> "$WORK/stderr.log" 2>&1
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 30m \
        cargo build -p rv-engine --example session --locked >> "$WORK/stderr.log" 2>&1
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 30m \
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

# Step 3: Part A, idle check and session start.
if ! wait_device_idle "$WORK/steps/03-idle.json"; then
    record_step 03a part-a-idle FAIL
    exit 5
fi
record_step 03a part-a-idle PASS

PART_A_NDJSON="$WORK/steps/03-session-start.ndjson"
: > "$PART_A_NDJSON"
STARTED_RUN_ID=""
STOPPED=0

part_a_args=(
    --token-file "$RV_LIVE_TOKEN_FILE"
    --state-dir "$WORK/state"
    --device "$RV_LIVE_DEVICE"
    --out "$WORK/stills"
    --mode start
    --snapshot "$RV_LIVE_SNAPSHOT"
    --max-runtime "$RV_LIVE_MAX_RUNTIME"
    --settle "${RV_LIVE_SETTLE_SECONDS}s"
)
if [ -n "$RV_LIVE_SERVER_URL" ]; then
    part_a_args+=(--server-url "$RV_LIVE_SERVER_URL")
fi

timeout 15m "$SESSION_BIN" "${part_a_args[@]}" > "$PART_A_NDJSON" 2>> "$WORK/stderr.log" < /dev/null &
SESSION_PID=$!
while kill -0 "$SESSION_PID" 2>/dev/null; do
    if [ -z "$STARTED_RUN_ID" ]; then
        STARTED_RUN_ID="$(read_open_run_id "$PART_A_NDJSON")"
    fi
    sleep 0.2
done
part_a_rc=0
wait "$SESSION_PID" || part_a_rc=$?
SESSION_PID=""

if [ -z "$STARTED_RUN_ID" ]; then
    STARTED_RUN_ID="$(read_open_run_id "$PART_A_NDJSON")"
fi
if [ -n "$STARTED_RUN_ID" ]; then
    PART_A_RUN_ID="$STARTED_RUN_ID"
fi

if [ "$part_a_rc" -eq 0 ] && jq -se '
    ([.[] | select(.step == "event" and .event.event == "state") | .event.state.state] | any(. == "ready"))
    and ([.[] | select(.step == "event" and .event.event == "video") | .event.video.state] | any(. == "live"))
    and ([.[] | select(.step == "close")] | last
         | . != null
           and .outcome.reason == "stop_at_exit"
           and .outcome.stop_sent == true
           and .outcome.shutdown == true
           and .outcome.proof != null
           and (.outcome.proof.ended_at // "") != "")
' "$PART_A_NDJSON" >/dev/null 2>&1; then
    record_step 03b part-a-session PASS
else
    record_step 03b part-a-session FAIL
fi

if [ -n "$STARTED_RUN_ID" ] && part_a_already_stopped "$STARTED_RUN_ID"; then
    STOPPED=1
fi

PART_A_PROOF="$(jq -sc '[.[] | select(.step == "close")] | last | .outcome.proof // null' \
    "$PART_A_NDJSON" 2>/dev/null || printf 'null')"
PART_A_RUNTIME="$(printf '%s' "$PART_A_PROOF" | jq -c '.runtime_secs // null' 2>/dev/null || printf 'null')"
PART_A_COST="$(printf '%s' "$PART_A_PROOF" | jq -c '.cost_usd // null' 2>/dev/null || printf 'null')"

STILL_1="$WORK/stills/1-start.png"
STILL_2="$WORK/stills/2-down.png"
STILL_3="$WORK/stills/3-up.png"
STILL_ATTACH="$WORK/stills/1-attach.png"

if [ -f "$STILL_1" ] && [ -f "$STILL_2" ] && [ -f "$STILL_3" ] && jq -se '
    [.[] | select(.step == "still" and (.name == "1-start" or .name == "2-down" or .name == "3-up"))]
    | length == 3 and all(.view.frame.width == 1920 and .view.frame.height == 1080)
' "$PART_A_NDJSON" >/dev/null 2>&1; then
    record_step 03c part-a-stills PASS
else
    record_step 03c part-a-stills FAIL
fi

# Step 4: diff still 1 vs still 2 and still 1 vs still 3.
DIFF_1_2="$WORK/steps/04-diff-1-2.json"
DIFF_1_3="$WORK/steps/04-diff-1-3.json"

rc=0
if [ -f "$STILL_1" ] && [ -f "$STILL_2" ]; then
    "$STILLDIFF_BIN" "$STILL_1" "$STILL_2" > "$DIFF_1_2" 2>> "$WORK/stderr.log" || rc=$?
else
    rc=1
fi
if [ "$rc" -ne 0 ] || ! jq -e '.changed_fraction != null' "$DIFF_1_2" >/dev/null 2>&1; then
    record_step 04a diff-1-2 FAIL
elif [ "$RV_LIVE_SKIP_FOCUS_RULE" = "1" ]; then
    record_step 04a diff-1-2 DATA
elif jq -e '.changed_fraction >= 0.005' "$DIFF_1_2" >/dev/null 2>&1; then
    record_step 04a diff-1-2 PASS
else
    record_step 04a diff-1-2 FAIL
fi

rc=0
if [ -f "$STILL_1" ] && [ -f "$STILL_3" ]; then
    "$STILLDIFF_BIN" "$STILL_1" "$STILL_3" > "$DIFF_1_3" 2>> "$WORK/stderr.log" || rc=$?
else
    rc=1
fi
if [ "$rc" -eq 0 ] && jq -e '.changed_fraction != null' "$DIFF_1_3" >/dev/null 2>&1; then
    record_step 04b diff-1-3 DATA
else
    record_step 04b diff-1-3 FAIL
fi

# Step 5: confirm the Part A run record has ended_at.
if [ -n "$STARTED_RUN_ID" ] && rv devices runs "$RV_LIVE_DEVICE" --limit 5 --json \
    > "$WORK/steps/05-part-a-runs.json" 2>> "$WORK/stderr.log" \
    && jq -e --arg rid "$STARTED_RUN_ID" '
        [.[] | select((.run_id | tostring) == $rid)] | first
        | . != null and (.ended_at // "") != ""
    ' "$WORK/steps/05-part-a-runs.json" >/dev/null 2>&1; then
    record_step 05 part-a-runs-proof PASS
else
    record_step 05 part-a-runs-proof FAIL
fi

# Stop a leftover Part A run before Part B if it did not stop cleanly.
if [ -n "$STARTED_RUN_ID" ] && [ "$STOPPED" -eq 0 ]; then
    rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
        > "$WORK/steps/05-part-a-fallback-stop.json" 2>> "$WORK/stderr.log" || true
    STOPPED=1
fi

# Step 6: Part B, idle check, start, and wait until ready.
PART_B_ACTIVE=1
STARTED_RUN_ID=""
STOPPED=0

if ! wait_device_idle "$WORK/steps/06-idle.json"; then
    record_step 06a part-b-idle FAIL
    exit 5
fi
record_step 06a part-b-idle PASS

rc=0
rv devices start "$RV_LIVE_DEVICE" \
    --snapshot "$RV_LIVE_SNAPSHOT" \
    --max-runtime "$RV_LIVE_MAX_RUNTIME" \
    --wait --timeout 3m --json \
    > "$WORK/steps/06-start.json" 2>> "$WORK/stderr.log" || rc=$?
if [ "$rc" -ne 0 ]; then
    record_step 06b part-b-start FAIL
    exit "$rc"
fi
STARTED_RUN_ID="$(jq -r '.run_id // ""' "$WORK/steps/06-start.json")"
if [ -z "$STARTED_RUN_ID" ]; then
    record_step 06b part-b-start FAIL
    exit 1
fi
PART_B_RUN_ID="$STARTED_RUN_ID"
record_step 06b part-b-start PASS

if rv devices wait "$RV_LIVE_DEVICE" --ready --timeout 3m --json \
    > "$WORK/steps/06-wait-ready.json" 2>> "$WORK/stderr.log"; then
    record_step 06c part-b-wait-ready PASS
else
    record_step 06c part-b-wait-ready FAIL
fi

# Step 7: run the session example in attach mode.
PART_B_NDJSON="$WORK/steps/07-session-attach.ndjson"
: > "$PART_B_NDJSON"
part_b_args=(
    --token-file "$RV_LIVE_TOKEN_FILE"
    --state-dir "$WORK/state"
    --device "$RV_LIVE_DEVICE"
    --out "$WORK/stills"
    --mode attach
    --settle "${RV_LIVE_SETTLE_SECONDS}s"
)
if [ -n "$RV_LIVE_SERVER_URL" ]; then
    part_b_args+=(--server-url "$RV_LIVE_SERVER_URL")
fi

part_b_rc=0
timeout 10m "$SESSION_BIN" "${part_b_args[@]}" > "$PART_B_NDJSON" 2>> "$WORK/stderr.log" < /dev/null || part_b_rc=$?
if [ "$part_b_rc" -eq 0 ] && [ -f "$STILL_ATTACH" ] && jq -se '
    [.[] | select(.step == "close")] | last
    | . != null
      and .outcome.reason == "attached"
      and .outcome.stop_sent == false
' "$PART_B_NDJSON" >/dev/null 2>&1; then
    record_step 07 part-b-attach PASS
else
    record_step 07 part-b-attach FAIL
fi

# Step 8: confirm the device still runs the same run ID.
if rv devices show "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/08-device-show.json" 2>> "$WORK/stderr.log" \
    && [ "$(jq -r '.status' "$WORK/steps/08-device-show.json")" = "running" ] \
    && [ "$(jq -r '.run.run_id // ""' "$WORK/steps/08-device-show.json")" = "$STARTED_RUN_ID" ]; then
    record_step 08 part-b-verify-run PASS
else
    record_step 08 part-b-verify-run FAIL
fi

# Step 9: stop the Part B run and confirm the run record has ended_at.
if rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
    > "$WORK/steps/09-stop.json" 2>> "$WORK/stderr.log"; then
    STOPPED=1
    PART_B_RUNTIME="$(jq -c '.runtime_secs // null' "$WORK/steps/09-stop.json")"
    PART_B_COST="$(jq -c '.cost_usd // null' "$WORK/steps/09-stop.json")"
    record_step 09a part-b-stop PASS
else
    record_step 09a part-b-stop FAIL
fi

if rv devices runs "$RV_LIVE_DEVICE" --limit 5 --json \
    > "$WORK/steps/09-part-b-runs.json" 2>> "$WORK/stderr.log"; then
    PART_B_PROOF="$(jq -c --arg rid "$STARTED_RUN_ID" '
        [.[] | select((.run_id | tostring) == $rid)] | first // null
    ' "$WORK/steps/09-part-b-runs.json")"
    if printf '%s' "$PART_B_PROOF" | jq -e '. != null and (.ended_at // "") != ""' >/dev/null 2>&1; then
        record_step 09b part-b-runs-proof PASS
    else
        record_step 09b part-b-runs-proof FAIL
    fi
else
    record_step 09b part-b-runs-proof FAIL
fi

# Step 10: write result.json and print the final verdict.
record_step 10 result-file PASS
jq -n \
    --argjson a_run_id "$PART_A_RUN_ID" \
    --argjson a_runtime "$PART_A_RUNTIME" \
    --argjson a_cost "$PART_A_COST" \
    --argjson a_proof "$PART_A_PROOF" \
    --argjson b_run_id "$PART_B_RUN_ID" \
    --argjson b_runtime "$PART_B_RUNTIME" \
    --argjson b_cost "$PART_B_COST" \
    --argjson b_proof "$PART_B_PROOF" \
    --arg p1 "$STILL_1" \
    --arg p2 "$STILL_2" \
    --arg p3 "$STILL_3" \
    --arg pa "$STILL_ATTACH" \
    --argjson d12 "$(read_json_or_null "$DIFF_1_2")" \
    --argjson d13 "$(read_json_or_null "$DIFF_1_3")" \
    --slurpfile steps "$STEPS_NDJSON" \
    '{
        part_a: {
            run_id: $a_run_id,
            runtime_secs: $a_runtime,
            cost_usd: $a_cost,
            proof: $a_proof
        },
        part_b: {
            run_id: $b_run_id,
            runtime_secs: $b_runtime,
            cost_usd: $b_cost,
            proof: $b_proof
        },
        stills: {
            start: $p1,
            down: $p2,
            up: $p3,
            attach: $pa
        },
        diffs: {
            start_vs_down: $d12,
            start_vs_up: $d13
        },
        steps: $steps
    }' > "$WORK/result.json"

printf '%s/result.json\n' "$WORK"

if [ "$OVERALL_OK" -eq 1 ]; then
    printf 'live-check-session: PASS\n'
    exit 0
else
    printf 'live-check-session: FAIL\n'
    exit 1
fi
