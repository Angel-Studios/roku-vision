#!/usr/bin/env bash
# License: MIT OR Apache-2.0
#
# Run the live check of the stills (docs/live-checks.md).
#
# CAUTION: Each run costs money (about USD 0.20 for each hour). This script
# stops the run that it started, also after a failure, with a trap.
#
# CAUTION: Never start a device of a different CI. Put each such device ID in
# RV_LIVE_PROTECT_IDS.
#
# CAUTION: Do not send Select to a device in the guided set-up. This script
# sends only Down and then Up. A Down key changes the screen language at once.
#
# To run this check against the local stand-in with no cost, run:
#   scripts/live-check-stills-standin.sh
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/live-check-stills.sh [--help]

Run the live check of the stills against RCE (or a local stand-in when
RV_LIVE_SERVER_URL is set).

Environment variables:
  RV_LIVE_TOKEN_FILE        Path to the token file (required).
  RV_LIVE_DEVICE            ID of the test device (required).
  RV_LIVE_SNAPSHOT          Name or ID of the snapshot for the start (required).
  RV_LIVE_WORK_DIR          Work folder outside the repository (required).
  RV_LIVE_PROTECT_IDS       Space-separated device IDs to protect (default: empty).
  RV_LIVE_MAX_RUNTIME       Max runtime as <n>m with n from 1 to 10 (default: 10m).
  RV_LIVE_BUSY_WAIT         Wait in seconds before a retry when busy (default: 600).
  RV_LIVE_SETTLE_SECONDS    Wait after ready before the first still, 0 to 120 (default: 25).
  RV_LIVE_KEY_WAIT_SECONDS  Wait after each key before the next still, 0 to 30 (default: 2).
  RV_LIVE_CLIP_SECONDS      Clip length for the Mac step, 5 to 30 (default: 10).
  RV_LIVE_SKIP_FOCUS_RULE   Set to 1 to record the focus diff as data only (stand-in only).
  RV_LIVE_SERVER_URL        Optional developer test server URL (stand-in only).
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
STILLDIFF_BIN="$TARGET_DIR/debug/examples/stilldiff"
BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

STARTED_RUN_ID=""
STOPPED=0
WORK=""
STEPS_NDJSON=""
OVERALL_OK=1
RUNTIME_SECS="null"
COST_USD="null"
STOP_PROOF="no"
CLIP_PROBE_JSON="null"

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

check_int_range() {
    local name="$1"
    local value="$2"
    local min="$3"
    local max="$4"
    if ! [[ "$value" =~ ^[0-9]+$ ]] || [ "$value" -lt "$min" ] || [ "$value" -gt "$max" ]; then
        printf 'live-check-stills: %s must be %s to %s\n' "$name" "$min" "$max" >&2
        exit 2
    fi
}

cleanup() {
    local exit_code=$?
    trap - EXIT INT TERM
    if [ -n "$STARTED_RUN_ID" ] && [ "$STOPPED" -eq 0 ] && [ -x "$BIN" ]; then
        if [ -n "$WORK" ]; then
            rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
                > "$WORK/steps/15-stop-trap.json" 2>> "$WORK/stderr.log" || true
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
for var in RV_LIVE_TOKEN_FILE RV_LIVE_DEVICE RV_LIVE_SNAPSHOT RV_LIVE_WORK_DIR; do
    if [ -z "${!var:-}" ]; then
        printf 'live-check-stills: %s is required\n' "$var" >&2
        exit 2
    fi
done

if [ ! -r "$RV_LIVE_TOKEN_FILE" ]; then
    printf 'live-check-stills: cannot read RV_LIVE_TOKEN_FILE\n' >&2
    exit 2
fi

RV_LIVE_PROTECT_IDS="${RV_LIVE_PROTECT_IDS:-}"
RV_LIVE_MAX_RUNTIME="${RV_LIVE_MAX_RUNTIME:-10m}"
RV_LIVE_BUSY_WAIT="${RV_LIVE_BUSY_WAIT:-600}"
RV_LIVE_SETTLE_SECONDS="${RV_LIVE_SETTLE_SECONDS:-25}"
RV_LIVE_KEY_WAIT_SECONDS="${RV_LIVE_KEY_WAIT_SECONDS:-2}"
RV_LIVE_CLIP_SECONDS="${RV_LIVE_CLIP_SECONDS:-10}"
RV_LIVE_SKIP_FOCUS_RULE="${RV_LIVE_SKIP_FOCUS_RULE:-0}"
RV_LIVE_SERVER_URL="${RV_LIVE_SERVER_URL:-}"

if ! [[ "$RV_LIVE_MAX_RUNTIME" =~ ^([1-9][0-9]*)m$ ]]; then
    printf 'live-check-stills: RV_LIVE_MAX_RUNTIME must be <n>m (1 to 10)\n' >&2
    exit 2
fi
MAX_MINUTES="${BASH_REMATCH[1]}"
if [ "$MAX_MINUTES" -lt 1 ] || [ "$MAX_MINUTES" -gt 10 ]; then
    printf 'live-check-stills: RV_LIVE_MAX_RUNTIME must be 1m to 10m\n' >&2
    exit 2
fi

if ! [[ "$RV_LIVE_BUSY_WAIT" =~ ^[0-9]+$ ]]; then
    printf 'live-check-stills: RV_LIVE_BUSY_WAIT must be a whole number of seconds\n' >&2
    exit 2
fi

check_int_range RV_LIVE_SETTLE_SECONDS "$RV_LIVE_SETTLE_SECONDS" 0 120
check_int_range RV_LIVE_KEY_WAIT_SECONDS "$RV_LIVE_KEY_WAIT_SECONDS" 0 30
check_int_range RV_LIVE_CLIP_SECONDS "$RV_LIVE_CLIP_SECONDS" 5 30

for pid in $RV_LIVE_PROTECT_IDS; do
    if [ "$pid" = "$RV_LIVE_DEVICE" ]; then
        printf 'live-check-stills: RV_LIVE_DEVICE must not be in RV_LIVE_PROTECT_IDS\n' >&2
        exit 2
    fi
done

WORK_REAL="$(realpath -m "$RV_LIVE_WORK_DIR")"
case "$WORK_REAL/" in
    "$REPO_REAL/"*)
        printf 'live-check-stills: RV_LIVE_WORK_DIR must be outside the repository\n' >&2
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
record_step 01 check-vars PASS

# Step 2: build the binary and the stilldiff example.
(
    cd "$REPO_ROOT"
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 30m \
        cargo build -p roku-vision -p rv-decode --bins --examples --locked \
        >> "$WORK/stderr.log" 2>&1
)
record_step 02 build PASS

# Step 3: write config.toml with no record_dir and export the three folder variables.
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
record_step 03 write-config PASS

# Step 4: read the user profile and keep the user ID.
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
        record_step 05 protect-list FAIL
        exit 1
    fi
    if [[ "$name" == *'*'* ]] || [[ "$name" == *'?'* ]] || [[ "$name" == *'"'* ]] || [[ "$name" == *'\'* ]]; then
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

# Step 6: confirm the test device is idle (3 tries at most).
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
    exit 5
fi
record_step 06 device-idle PASS

# Step 7: start the device and wait until it runs (3 tries at most on exit 5).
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
        if rv devices show "$RV_LIVE_DEVICE" --json \
            > "$WORK/steps/07-start-failure-show.json" 2>> "$WORK/stderr.log"; then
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

# Step 9: wait RV_LIVE_SETTLE_SECONDS for the initial black video window (fact F8).
if [ "$RV_LIVE_SETTLE_SECONDS" -gt 0 ]; then
    sleep "$RV_LIVE_SETTLE_SECONDS"
fi
record_step 09 settle-wait PASS

capture_ui_still() {
    local step_num="$1"
    local step_name="$2"
    local out_png="$3"
    local out_json="$4"
    local key_name="$5"
    local key_ok=1

    if [ -n "$key_name" ]; then
        if ! rv key press "$key_name" --device "$RV_LIVE_DEVICE" --json \
            > "$WORK/steps/${step_num}-key-${key_name}.json" 2>> "$WORK/stderr.log"; then
            key_ok=0
        fi
        if [ "$RV_LIVE_KEY_WAIT_SECONDS" -gt 0 ]; then
            sleep "$RV_LIVE_KEY_WAIT_SECONDS"
        fi
    fi

    local rc=0
    rv screenshot --device "$RV_LIVE_DEVICE" -o "$out_png" --json \
        > "$out_json" 2>> "$WORK/stderr.log" || rc=$?

    if [ "$key_ok" -eq 1 ] && [ "$rc" -eq 0 ] && [ -f "$out_png" ] && jq -e '
        .active_area.rule == "ui_1280x720"
        and .image.width == 1280 and .image.height == 720
        and .frame.width == 1920 and .frame.height == 1080
    ' "$out_json" >/dev/null 2>&1; then
        record_step "$step_num" "$step_name" PASS
    else
        record_step "$step_num" "$step_name" FAIL
    fi
}

STILL_1="$WORK/stills/1-start.png"
STILL_2="$WORK/stills/2-down.png"
STILL_3="$WORK/stills/3-up.png"
STILL_4="$WORK/stills/4-full.png"
STILL_5="$WORK/stills/5-clip-linux.png"

# Step 10: capture the start still.
capture_ui_still 10 still-1 "$STILL_1" "$WORK/steps/10-still-1.json" ""

# Step 11: press Down, wait, and capture still 2.
capture_ui_still 11 still-2 "$STILL_2" "$WORK/steps/11-still-2.json" "Down"

# Step 12: press Up, wait, and capture still 3.
capture_ui_still 12 still-3 "$STILL_3" "$WORK/steps/12-still-3.json" "Up"

# Step 13: capture the full-frame still.
rc=0
rv screenshot --full-frame --device "$RV_LIVE_DEVICE" -o "$STILL_4" --json \
    > "$WORK/steps/13-still-4.json" 2>> "$WORK/stderr.log" || rc=$?
if [ "$rc" -eq 0 ] && [ -f "$STILL_4" ] && jq -e '
    .image.width == 1920 and .image.height == 1080
    and .crop.x == 0 and .crop.y == 0
    and .crop.width == 1920 and .crop.height == 1080
' "$WORK/steps/13-still-4.json" >/dev/null 2>&1; then
    record_step 13 still-4 PASS
else
    record_step 13 still-4 FAIL
fi

# Step 14: record the short clip for the Mac VideoToolbox comparison.
MAC_CLIP="$WORK/mac-clip.rvclip"
rm -f "$MAC_CLIP"
PROBE_JSON="$WORK/steps/14-clip-probe.json"
rc=0
rv video probe \
    --device "$RV_LIVE_DEVICE" \
    --turn udp \
    --duration "${RV_LIVE_CLIP_SECONDS}s" \
    --clip "$MAC_CLIP" \
    --json > "$PROBE_JSON" 2>> "$WORK/stderr.log" || rc=$?

if [ "$rc" -ne 0 ] || ! jq -e '.transport != null' "$PROBE_JSON" >/dev/null 2>&1; then
    CLIP_PROBE_JSON="$(jq -cn --argjson exit_code "$rc" '{status: "FAIL", exit_code: $exit_code}')"
    record_step 14 clip-probe FAIL
else
    CLIP_PROBE_JSON="$(jq -c --argjson n "$RV_LIVE_CLIP_SECONDS" '
        . + {
            rules: {
                transport: (.transport == "udp" and .fallback == null),
                time: (.complete == true and (.duration_ms // 0) >= ($n * 1000)),
                video_units: ((.video.units // 0) >= ($n * 10)),
                keyframes: ((.video.keyframes // 0) >= (($n / 2) | floor)
                    and (.video.keyframes_with_parameter_sets // 0) == (.video.keyframes // 0)),
                keyframe_interval: (.video.keyframe_interval_ms != null
                    and (.video.keyframe_interval_ms.max // 0) <= 2500),
                size: (.video.width == 1920 and .video.height == 1080),
                audio: ((.audio.packets // 0) >= ($n * 40)),
                loss: ((.video.dropped_units // 0) <= 2)
            }
        }
        | .status = (if ([.rules[]] | all) then "PASS" else "FAIL" end)
    ' "$PROBE_JSON")"
    probe_status="$(printf '%s' "$CLIP_PROBE_JSON" | jq -r '.status')"
    record_step 14 clip-probe "$probe_status"
fi

# Step 15: verify the active run ID, stop the run, and confirm the stop proof.
if rv devices show "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/15-device-show.json" 2>> "$WORK/stderr.log" \
    && [ "$(jq -r '.run.run_id // ""' "$WORK/steps/15-device-show.json")" = "$STARTED_RUN_ID" ]; then
    record_step 15a verify-run PASS
else
    record_step 15a verify-run FAIL
fi

if rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
    > "$WORK/steps/15-stop.json" 2>> "$WORK/stderr.log"; then
    STOPPED=1
    RUNTIME_SECS="$(jq -c '.runtime_secs // null' "$WORK/steps/15-stop.json")"
    COST_USD="$(jq -c '.cost_usd // null' "$WORK/steps/15-stop.json")"
    record_step 15b stop-device PASS
else
    record_step 15b stop-device FAIL
fi

if rv devices runs "$RV_LIVE_DEVICE" --limit 5 --json \
    > "$WORK/steps/15-runs-proof.json" 2>> "$WORK/stderr.log"; then
    proof="$(jq -r --arg rid "$STARTED_RUN_ID" '
        [.[] | select((.run_id | tostring) == $rid)] | first
        | if . == null then "absent"
          elif (.ended_at // "") == "" then "running"
          else "ok" end
    ' "$WORK/steps/15-runs-proof.json")"
    if [ "$proof" = "ok" ]; then
        STOP_PROOF="yes"
        record_step 15c stop-proof PASS
    else
        record_step 15c stop-proof FAIL
    fi
else
    record_step 15c stop-proof FAIL
fi

# Step 16: render a still from the recorded clip with no device and no token.
rc=0
"$BIN" screenshot --clip "$MAC_CLIP" --at 3s -o "$STILL_5" --json \
    > "$WORK/steps/16-still-5-clip.json" 2>> "$WORK/stderr.log" || rc=$?
if [ "$rc" -eq 0 ] && [ -f "$STILL_5" ] && jq -e '.source == "clip"' \
    "$WORK/steps/16-still-5-clip.json" >/dev/null 2>&1; then
    record_step 16 still-5-clip PASS
else
    record_step 16 still-5-clip FAIL
fi

# Step 17: diff still 1 vs still 2 (focus rule) and still 1 vs still 3 (data only).
DIFF_1_2="$WORK/steps/17-diff-1-2.json"
DIFF_1_3="$WORK/steps/17-diff-1-3.json"

rc=0
if [ -f "$STILL_1" ] && [ -f "$STILL_2" ]; then
    "$STILLDIFF_BIN" "$STILL_1" "$STILL_2" > "$DIFF_1_2" 2>> "$WORK/stderr.log" || rc=$?
else
    rc=1
fi
if [ "$rc" -ne 0 ] || ! jq -e '.changed_fraction != null' "$DIFF_1_2" >/dev/null 2>&1; then
    record_step 17a diff-1-2 FAIL
elif [ "$RV_LIVE_SKIP_FOCUS_RULE" = "1" ]; then
    record_step 17a diff-1-2 DATA
elif jq -e '.changed_fraction >= 0.005' "$DIFF_1_2" >/dev/null 2>&1; then
    record_step 17a diff-1-2 PASS
else
    record_step 17a diff-1-2 FAIL
fi

rc=0
if [ -f "$STILL_1" ] && [ -f "$STILL_3" ]; then
    "$STILLDIFF_BIN" "$STILL_1" "$STILL_3" > "$DIFF_1_3" 2>> "$WORK/stderr.log" || rc=$?
else
    rc=1
fi
if [ "$rc" -eq 0 ] && jq -e '.changed_fraction != null' "$DIFF_1_3" >/dev/null 2>&1; then
    record_step 17b diff-1-3 DATA
else
    record_step 17b diff-1-3 FAIL
fi

# Step 18: write result.json and print its path.
record_step 18 result-file PASS
jq -n \
    --argjson run_id "$STARTED_RUN_ID" \
    --argjson runtime_secs "$RUNTIME_SECS" \
    --argjson cost_usd "$COST_USD" \
    --arg stop_proof "$STOP_PROOF" \
    --arg p1 "$STILL_1" \
    --arg p2 "$STILL_2" \
    --arg p3 "$STILL_3" \
    --arg p4 "$STILL_4" \
    --arg p5 "$STILL_5" \
    --argjson v1 "$(read_json_or_null "$WORK/steps/10-still-1.json")" \
    --argjson v2 "$(read_json_or_null "$WORK/steps/11-still-2.json")" \
    --argjson v3 "$(read_json_or_null "$WORK/steps/12-still-3.json")" \
    --argjson v4 "$(read_json_or_null "$WORK/steps/13-still-4.json")" \
    --argjson v5 "$(read_json_or_null "$WORK/steps/16-still-5-clip.json")" \
    --argjson d12 "$(read_json_or_null "$DIFF_1_2")" \
    --argjson d13 "$(read_json_or_null "$DIFF_1_3")" \
    --argjson clip_probe "$CLIP_PROBE_JSON" \
    --slurpfile steps "$STEPS_NDJSON" \
    '{
        run_id: $run_id,
        runtime_secs: $runtime_secs,
        cost_usd: $cost_usd,
        stop_proof: ($stop_proof == "yes"),
        stills: {
            start: $p1,
            down: $p2,
            up: $p3,
            full: $p4,
            clip_linux: $p5
        },
        views: {
            start: $v1,
            down: $v2,
            up: $v3,
            full: $v4,
            clip_linux: $v5
        },
        diffs: {
            start_vs_down: $d12,
            start_vs_up: $d13
        },
        clip_probe: $clip_probe,
        steps: $steps
    }' > "$WORK/result.json"

printf '%s/result.json\n' "$WORK"

if [ "$OVERALL_OK" -eq 1 ]; then
    exit 0
else
    exit 1
fi
