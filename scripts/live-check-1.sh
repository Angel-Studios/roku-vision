#!/usr/bin/env bash
# License: MIT OR Apache-2.0
#
# Run live check 1, the account and control commands (docs/live-checks.md).
#
# CAUTION: A live run against Roku costs money (about USD 0.20 for each hour).
# This script stops the run that it started in a trap, also after a failure.
#
# CAUTION: Never start a device of a different CI. Put each such device ID in
# RV_LIVE_PROTECT_IDS.
#
# How to run this check (for a person):
#   1. Store your RCE token in a file with mode 0600 outside the repository.
#   2. Store your device developer password in a file with mode 0600 outside the repository.
#   3. Pick a work folder outside the repository (for example /tmp/rv-live-1).
#   4. Set the required variables and run:
#        RV_LIVE_TOKEN_FILE=/path/to/token \
#        RV_LIVE_DEV_PASSWORD_FILE=/path/to/dev-password \
#        RV_LIVE_DEVICE=<device-id> \
#        RV_LIVE_SNAPSHOT=<snapshot-name> \
#        RV_LIVE_PROTECT_IDS="<other-id-1> <other-id-2>" \
#        RV_LIVE_MAX_RUNTIME=20m \
#        RV_LIVE_WORK_DIR=/tmp/rv-live-1 \
#        scripts/live-check-1.sh
#   5. Examine <work>/result.json and <work>/redacted/ before you copy recorded files.
#   6. To test the script against the local stand-in with no cost, run:
#        scripts/live-check-1-standin.sh
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/live-check-1.sh [--help]

Run live check 1 against RCE (or a local stand-in when RV_LIVE_SERVER_URL is set).

Environment variables:
  RV_LIVE_TOKEN_FILE         Path to the token file (required).
  RV_LIVE_DEV_PASSWORD_FILE  Path to the developer password file (required).
  RV_LIVE_DEVICE             ID of the test device (required).
  RV_LIVE_SNAPSHOT           Name of the snapshot for the start (required).
  RV_LIVE_PROTECT_IDS        Space-separated device IDs to add to protect (default: empty).
  RV_LIVE_MAX_RUNTIME        Max runtime as <n>m with n from 1 to 20 (default: 20m).
  RV_LIVE_WORK_DIR           Work folder outside the repository (required).
  RV_LIVE_BUSY_WAIT          Wait in seconds between busy tries (default: 600).
  RV_LIVE_SERVER_URL         Optional developer test server URL (stand-in only).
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

# Clear inherited ambient variables that could change token or target selection.
unset RCE_TOKEN RCE_DEV_PASSWORD ROKU_VISION_DEVICE ROKU_VISION_PROFILE

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
REPO_REAL="$(realpath "$REPO_ROOT")"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
BIN="$TARGET_DIR/debug/roku-vision"
BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

STARTED_RUN_ID=""
STOPPED=0
LOGS_PID=""
WORK=""
STEPS_NDJSON=""
OVERALL_OK=1
RUNTIME_SECS="null"
COST_USD="null"
STOP_PROOF="no"
CREATOR_AGREES="no"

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
    # LIMIT is a known device limit (see step 10b). It does not fail the check.
    if [ "$status" != "PASS" ] && [ "$status" != "LIMIT" ]; then
        OVERALL_OK=0
    fi
}

stop_bg_logs() {
    if [ -n "$LOGS_PID" ]; then
        if kill -0 "$LOGS_PID" 2>/dev/null; then
            kill "$LOGS_PID" 2>/dev/null || true
        fi
        wait "$LOGS_PID" 2>/dev/null || true
        LOGS_PID=""
    fi
}

cleanup() {
    local exit_code=$?
    trap - EXIT INT TERM
    stop_bg_logs
    if [ -n "$STARTED_RUN_ID" ] && [ "$STOPPED" -eq 0 ] && [ -x "$BIN" ]; then
        printf 'trap: stop started run %s\n' "$STARTED_RUN_ID" >&2
        if [ -n "$WORK" ]; then
            rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
                > "$WORK/steps/20-stop-trap.json" 2>> "$WORK/stderr.log" || true
        else
            rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
                >/dev/null 2>&1 || true
        fi
        STOPPED=1
    fi
    exit "$exit_code"
}

trap cleanup EXIT INT TERM

# Step 1: check variables and create the work folder with mode 0700.
for var in RV_LIVE_TOKEN_FILE RV_LIVE_DEV_PASSWORD_FILE RV_LIVE_DEVICE RV_LIVE_SNAPSHOT RV_LIVE_WORK_DIR; do
    if [ -z "${!var:-}" ]; then
        printf 'live-check-1: %s is required\n' "$var" >&2
        exit 2
    fi
done

if [ ! -r "$RV_LIVE_TOKEN_FILE" ]; then
    printf 'live-check-1: cannot read RV_LIVE_TOKEN_FILE\n' >&2
    exit 2
fi
if [ ! -r "$RV_LIVE_DEV_PASSWORD_FILE" ]; then
    printf 'live-check-1: cannot read RV_LIVE_DEV_PASSWORD_FILE\n' >&2
    exit 2
fi

RV_LIVE_PROTECT_IDS="${RV_LIVE_PROTECT_IDS:-}"
RV_LIVE_MAX_RUNTIME="${RV_LIVE_MAX_RUNTIME:-20m}"
RV_LIVE_BUSY_WAIT="${RV_LIVE_BUSY_WAIT:-600}"
RV_LIVE_SERVER_URL="${RV_LIVE_SERVER_URL:-}"

if ! [[ "$RV_LIVE_MAX_RUNTIME" =~ ^([1-9][0-9]*)m$ ]]; then
    printf 'live-check-1: RV_LIVE_MAX_RUNTIME must be <n>m (1 to 20)\n' >&2
    exit 2
fi
MAX_MINUTES="${BASH_REMATCH[1]}"
if [ "$MAX_MINUTES" -lt 1 ] || [ "$MAX_MINUTES" -gt 20 ]; then
    printf 'live-check-1: RV_LIVE_MAX_RUNTIME must be 1m to 20m\n' >&2
    exit 2
fi

if ! [[ "$RV_LIVE_BUSY_WAIT" =~ ^[0-9]+$ ]]; then
    printf 'live-check-1: RV_LIVE_BUSY_WAIT must be a whole number of seconds\n' >&2
    exit 2
fi

for pid in $RV_LIVE_PROTECT_IDS; do
    if [ "$pid" = "$RV_LIVE_DEVICE" ]; then
        printf 'live-check-1: RV_LIVE_DEVICE must not be in RV_LIVE_PROTECT_IDS\n' >&2
        exit 2
    fi
done

WORK_REAL="$(realpath -m "$RV_LIVE_WORK_DIR")"
case "$WORK_REAL/" in
    "$REPO_REAL/"*)
        printf 'live-check-1: RV_LIVE_WORK_DIR must be outside the repository\n' >&2
        exit 2
        ;;
esac

if [ -n "$RV_LIVE_SERVER_URL" ]; then
    printf 'test server\n'
fi

WORK="$WORK_REAL"
mkdir -p "$WORK"
chmod 0700 "$WORK"
mkdir -p "$WORK/config" "$WORK/state" "$WORK/data" "$WORK/raw" "$WORK/steps"
STEPS_NDJSON="$WORK/steps/steps.ndjson"
: > "$STEPS_NDJSON"
: > "$WORK/stderr.log"
record_step 01 check-vars PASS

# Step 2: build the binary and create the channel archive.
ARCHIVE="$WORK/channel.zip"
rm -f "$ARCHIVE"
(
    cd "$REPO_ROOT"
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 20m cargo build -p roku-vision --locked \
        >> "$WORK/stderr.log" 2>&1
)
(
    cd "$REPO_ROOT/scripts/live-check/channel"
    python3 -m zipfile -c "$ARCHIVE" manifest source components
)
record_step 02 build-and-archive PASS

# Step 3: write config.toml and export the three folder variables.
write_config() {
    local protect_line="$1"
    {
        if [ -n "$protect_line" ]; then
            printf '%s\n' "$protect_line"
        fi
        printf '[developer]\n'
        printf 'key_store = "file"\n'
        printf 'record_dir = "%s/raw"\n' "$WORK"
        if [ -n "$RV_LIVE_SERVER_URL" ]; then
            printf 'server_url = "%s"\n' "$RV_LIVE_SERVER_URL"
        fi
    } > "$WORK/config/config.toml"
}

write_config ""
export ROKU_VISION_CONFIG_DIR="$WORK/config"
export ROKU_VISION_STATE_DIR="$WORK/state"
export ROKU_VISION_DATA_DIR="$WORK/data"
record_step 03 write-config PASS

# Step 4: read user profile and keep user ID.
rv me --json > "$WORK/steps/04-me.json" 2>> "$WORK/stderr.log"
USER_ID="$(jq -r '.user.id' "$WORK/steps/04-me.json")"
if [ -z "$USER_ID" ] || [ "$USER_ID" = "null" ]; then
    record_step 04 me FAIL
    exit 1
fi
record_step 04 me PASS

# Step 5: list devices and populate the protect list.
rv devices list --json > "$WORK/steps/05-devices-list.json" 2>> "$WORK/stderr.log"
PROTECT_NAMES=()
for pid in $RV_LIVE_PROTECT_IDS; do
    name="$(jq -r --arg id "$pid" '.[] | select((.id | tostring) == $id) | .name' \
        "$WORK/steps/05-devices-list.json" | head -n 1)"
    if [ -z "$name" ] || [ "$name" = "null" ]; then
        printf 'live-check-1: protect device ID %s not found\n' "$pid" >&2
        record_step 05 protect-list FAIL
        exit 1
    fi
    if [[ "$name" == *'*'* ]] || [[ "$name" == *'?'* ]] || [[ "$name" == *'"'* ]] || [[ "$name" == *'\'* ]]; then
        printf 'live-check-1: protect device name contains a forbidden character\n' >&2
        record_step 05 protect-list FAIL
        exit 1
    fi
    PROTECT_NAMES+=("\"$name\"")
done
if [ "${#PROTECT_NAMES[@]}" -gt 0 ]; then
    joined="$(IFS=', '; printf '%s' "${PROTECT_NAMES[*]}")"
    write_config "protect = [$joined]"
fi
record_step 05 protect-list PASS

# Step 6: verify the test device is not busy (3 tries at most).
BUSY_OK=0
for try in 1 2 3; do
    rv devices show "$RV_LIVE_DEVICE" --json > "$WORK/steps/06-device-show.json" 2>> "$WORK/stderr.log"
    status="$(jq -r '.status' "$WORK/steps/06-device-show.json")"
    if [ "$status" != "running" ] && [ "$status" != "pending" ]; then
        BUSY_OK=1
        break
    fi
    if [ "$try" -lt 3 ]; then
        sleep "$RV_LIVE_BUSY_WAIT"
    fi
done
if [ "$BUSY_OK" -ne 1 ]; then
    record_step 06 device-idle FAIL
    printf 'live-check-1: device busy\n' >&2
    exit 5
fi
record_step 06 device-idle PASS

# Step 7: start the device and wait for running (3 tries at most on exit code 5).
START_OK=0
for try in 1 2 3; do
    rc=0
    START_SENT_AT="$(date -u +%Y-%m-%dT%H:%M:%S)"
    rv devices start "$RV_LIVE_DEVICE" \
        --snapshot "$RV_LIVE_SNAPSHOT" \
        --max-runtime "$RV_LIVE_MAX_RUNTIME" \
        --wait --timeout 5m --json \
        > "$WORK/steps/07-start.json" 2>> "$WORK/stderr.log" || rc=$?
    if [ "$rc" -eq 0 ]; then
        START_OK=1
        break
    fi
    if [ "$rc" -ne 5 ]; then
        # The start request can succeed before a later failure, for example a wait
        # that reached its time limit. Give the owned run to the trap, so it stops.
        if rv devices show "$RV_LIVE_DEVICE" --json \
            > "$WORK/steps/07-start-failure-show.json" 2>> "$WORK/stderr.log"; then
            # Accept a run of this user that started after this script sent the start.
            owned_run="$(jq -r --arg since "$START_SENT_AT" '
                if .run == null then ""
                elif .run.class == "owned" then .run.run_id
                elif .run.class == "user" and (.run.started_at // "") >= $since then .run.run_id
                else "" end' "$WORK/steps/07-start-failure-show.json")"
            if [ -n "$owned_run" ]; then
                STARTED_RUN_ID="$owned_run"
            fi
        fi
        record_step 07 start-device FAIL
        exit "$rc"
    fi
    if [ "$try" -lt 3 ]; then
        sleep "$RV_LIVE_BUSY_WAIT"
    fi
done
if [ "$START_OK" -ne 1 ]; then
    record_step 07 start-device FAIL
    printf 'live-check-1: device busy\n' >&2
    exit 5
fi
STARTED_RUN_ID="$(jq -r '.run_id' "$WORK/steps/07-start.json")"
if [ -z "$STARTED_RUN_ID" ] || [ "$STARTED_RUN_ID" = "null" ]; then
    record_step 07 start-device FAIL
    exit 1
fi
record_step 07 start-device PASS

# Step 8: wait until the instance is ready.
if rv devices wait "$RV_LIVE_DEVICE" --ready --timeout 3m --json \
    > "$WORK/steps/08-wait-ready.json" 2>> "$WORK/stderr.log"; then
    record_step 08 wait-ready PASS
else
    record_step 08 wait-ready FAIL
fi

# Step 9: send Home key.
if rv key press Home --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/09-key-home.json" 2>> "$WORK/stderr.log"; then
    record_step 09 key-home PASS
else
    record_step 09 key-home FAIL
fi

# Step 10: read device-info, the app list, and the active app. Each read runs on its own,
# so one refusal does not hide the result of the others.
ECP_OK=0
if rv ecp get query/device-info --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/10a-ecp-device-info.json" 2>> "$WORK/stderr.log"; then
    ECP_OK=1
    record_step 10a ecp-device-info PASS
else
    record_step 10a ecp-device-info FAIL
fi

# Step 10b: in the ECP mode "Limited" of "Control by mobile apps", the device refuses
# query/apps with HTTP 403, but it permits device-info, active-app, and launch. Record this
# as the known device limit LIMIT only when device-info passed and the error is that 403.
# Each other result is a FAIL.
rc=0
rv app list --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/10b-app-list.json" 2>> "$WORK/stderr.log" || rc=$?
if [ "$rc" -eq 0 ]; then
    record_step 10b app-list PASS
elif [ "$rc" -eq 9 ] && [ "$ECP_OK" -eq 1 ] \
    && jq -e '.error.kind == "device_refused" and (.error.message | contains("(HTTP 403)"))' \
        "$WORK/steps/10b-app-list.json" > /dev/null 2>&1; then
    record_step 10b app-list LIMIT
else
    record_step 10b app-list FAIL
fi

if rv app active --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/10c-app-active.json" 2>> "$WORK/stderr.log"; then
    record_step 10c app-active PASS
else
    record_step 10c app-active FAIL
fi

# Step 11: start BrightScript logs in the background.
BS_LOG="$WORK/steps/11-logs-brightscript.jsonl"
: > "$BS_LOG"
rv logs brightscript --device "$RV_LIVE_DEVICE" --duration 90s --json \
    > "$BS_LOG" 2>> "$WORK/stderr.log" &
LOGS_PID=$!
sleep 0.5
if kill -0 "$LOGS_PID" 2>/dev/null; then
    record_step 11 logs-brightscript-start PASS
else
    record_step 11 logs-brightscript-start FAIL
fi

# Step 12: sideload install.
if rv sideload install "$ARCHIVE" \
    --dev-password-file "$RV_LIVE_DEV_PASSWORD_FILE" \
    --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/12-sideload-install.json" 2>> "$WORK/stderr.log"; then
    outcome="$(jq -r '.outcome' "$WORK/steps/12-sideload-install.json")"
    if [ "$outcome" = "installed" ] || [ "$outcome" = "identical" ]; then
        record_step 12 sideload-install PASS
    else
        record_step 12 sideload-install FAIL
    fi
else
    record_step 12 sideload-install FAIL
fi

# Step 13: wait up to 45 s for the channel marker line.
MARKER="roku-vision live check: channel started"
MARKER_FOUND=0
deadline=$(( $(date +%s) + 45 ))
while [ "$(date +%s)" -le "$deadline" ]; do
    if grep -qF "$MARKER" "$BS_LOG" 2>/dev/null; then
        MARKER_FOUND=1
        break
    fi
    sleep 0.2
done
stop_bg_logs
if [ "$MARKER_FOUND" -eq 1 ]; then
    record_step 13 wait-marker PASS
else
    record_step 13 wait-marker FAIL
fi

# Step 14: press Home, launch dev with rvcheck=1, verify active app is dev.
if rv key press Home --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/14-key-home.json" 2>> "$WORK/stderr.log" \
    && rv app launch dev --param rvcheck=1 --device "$RV_LIVE_DEVICE" --json \
        > "$WORK/steps/14-app-launch.json" 2>> "$WORK/stderr.log" \
    && rv app active --device "$RV_LIVE_DEVICE" --json \
        > "$WORK/steps/14-app-active.json" 2>> "$WORK/stderr.log" \
    && [ "$(jq -r '.app.id' "$WORK/steps/14-app-active.json")" = "dev" ]; then
    record_step 14 launch-and-active PASS
else
    record_step 14 launch-and-active FAIL
fi

# Step 15: send text rv.
if rv text rv --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/15-text.json" 2>> "$WORK/stderr.log"; then
    record_step 15 text PASS
else
    record_step 15 text FAIL
fi

# Step 16: read firmware logs.
if rv logs firmware --from-start --lines 20 --duration 15s --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/16-logs-firmware.jsonl" 2>> "$WORK/stderr.log"; then
    record_step 16 logs-firmware PASS
else
    record_step 16 logs-firmware FAIL
fi

# Step 17: read console port 8080 for 5 s.
if rv console 8080 --duration 5s --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/17-console.jsonl" 2>> "$WORK/stderr.log"; then
    record_step 17 console PASS
else
    record_step 17 console FAIL
fi

# Step 18: sideload delete.
if rv sideload delete \
    --dev-password-file "$RV_LIVE_DEV_PASSWORD_FILE" \
    --device "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/18-sideload-delete.json" 2>> "$WORK/stderr.log"; then
    record_step 18 sideload-delete PASS
else
    record_step 18 sideload-delete FAIL
fi

# Step 19: verify the active run while it runs. The runs list of RCE does not hold an active
# run until it ends, so read the run of the device. The run ID is the started run, the class
# is owned (the journal holds it), and creator_id equals the user ID (risk R12).
if rv devices show "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/19-device-run.json" 2>> "$WORK/stderr.log"; then
    run_match="$(jq -r --arg rid "$STARTED_RUN_ID" --arg uid "$USER_ID" '
        .run != null
        and (.run.run_id | tostring) == $rid
        and .run.class == "owned"
        and ((.run.creator_id | ascii_downcase) == ($uid | ascii_downcase))
    ' "$WORK/steps/19-device-run.json")"
    if [ "$run_match" = "true" ]; then
        CREATOR_AGREES="yes"
        record_step 19 verify-run PASS
    else
        record_step 19 verify-run FAIL
    fi
else
    record_step 19 verify-run FAIL
fi
# Record the runs list while the run is active, as data for the recorded answers.
rv devices runs "$RV_LIVE_DEVICE" --limit 3 --json \
    > "$WORK/steps/19-runs-active.json" 2>> "$WORK/stderr.log" || true

# Step 20: stop the started run and wait.
if rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
    > "$WORK/steps/20-stop.json" 2>> "$WORK/stderr.log"; then
    STOPPED=1
    RUNTIME_SECS="$(jq -c '.runtime_secs // null' "$WORK/steps/20-stop.json")"
    COST_USD="$(jq -c '.cost_usd // null' "$WORK/steps/20-stop.json")"
    record_step 20 stop-device PASS
else
    record_step 20 stop-device FAIL
fi

# Step 21: verify the stop proof. Select the run by run ID, not by its place in the list.
# After the stop, the class is user, because the stop removes the run from the journal.
if rv devices runs "$RV_LIVE_DEVICE" --limit 5 --json \
    > "$WORK/steps/21-runs-proof.json" 2>> "$WORK/stderr.log"; then
    proof="$(jq -r --arg rid "$STARTED_RUN_ID" --arg uid "$USER_ID" '
        [.[] | select((.run_id | tostring) == $rid)] | first
        | if . == null then "absent"
          elif (.ended_at // "") == "" then "running"
          elif ((.creator_id | ascii_downcase) != ($uid | ascii_downcase)) then "creator"
          else "ok" end
    ' "$WORK/steps/21-runs-proof.json")"
    if [ "$proof" = "ok" ]; then
        STOP_PROOF="yes"
        record_step 21 stop-proof PASS
    else
        record_step 21 stop-proof FAIL
    fi
else
    record_step 21 stop-proof FAIL
fi

# Step 22: redact raw records and remove raw folder on success.
rm -rf "$WORK/redacted"
if (
    cd "$REPO_ROOT"
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 10m \
        cargo run -p rv-testkit --locked --example redact -- "$WORK/raw" "$WORK/redacted" \
        > "$WORK/steps/22-redact.log" 2>&1
); then
    rm -rf "$WORK/raw"
    record_step 22 redact PASS
else
    record_step 22 redact FAIL
fi

# Step 23: write result.json and print the summary.
jq -n \
    --argjson run_id "$STARTED_RUN_ID" \
    --argjson runtime_secs "$RUNTIME_SECS" \
    --argjson cost_usd "$COST_USD" \
    --arg stop_proof "$STOP_PROOF" \
    --arg creator_id_agrees "$CREATOR_AGREES" \
    --slurpfile steps "$STEPS_NDJSON" \
    '{
        run_id: $run_id,
        runtime_secs: $runtime_secs,
        cost_usd: $cost_usd,
        stop_proof: ($stop_proof == "yes"),
        creator_id_agrees: ($creator_id_agrees == "yes"),
        steps: $steps
    }' > "$WORK/result.json"

record_step 23 result-file PASS

printf 'run_id: %s\n' "$STARTED_RUN_ID"
printf 'runtime_secs: %s\n' "$RUNTIME_SECS"
printf 'cost_usd: %s\n' "$COST_USD"
printf 'stop_proof: %s\n' "$STOP_PROOF"
printf 'creator_id_agrees: %s\n' "$CREATOR_AGREES"
printf 'device_limits: %s\n' "$(jq -r 'select(.status == "LIMIT") | .step' "$STEPS_NDJSON" | tr '\n' ' ')"

if [ "$OVERALL_OK" -eq 1 ]; then
    exit 0
else
    exit 1
fi
