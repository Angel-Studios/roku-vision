#!/usr/bin/env bash
# License: MIT OR Apache-2.0
#
# Run live check 2, the video and audio receiver (docs/live-checks.md).
#
# CAUTION: Each run costs money (about USD 0.20 for each hour). This script
# stops the run that it started, also after a failure, with a trap.
#
# CAUTION: Never start a device of a different CI. Put each such device ID in
# RV_LIVE_PROTECT_IDS.
#
# CAUTION: Do not send Select to a device in the guided set-up. The live
# snapshot keeps the last state of the device. The default keys move the focus
# and then move it back.
#
# To run this check against the local stand-in with no cost, run:
#   scripts/live-check-2-standin.sh
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/live-check-2.sh [--help]

Run live check 2 against RCE (or a local stand-in when RV_LIVE_SERVER_URL is set).

Environment variables:
  RV_LIVE_TOKEN_FILE        Path to the token file (required).
  RV_LIVE_DEVICE            ID of the test device (required).
  RV_LIVE_SNAPSHOT          Name or ID of the snapshot for the start (required).
  RV_LIVE_WORK_DIR          Work folder outside the repository (required).
  RV_LIVE_PROTECT_IDS       Space-separated device IDs to protect (default: empty).
  RV_LIVE_MAX_RUNTIME       Max runtime as <n>m with n from 1 to 10 (default: 10m).
  RV_LIVE_PROBE_SECONDS     Probe time for each transport, 10 to 120 (default: 60).
  RV_LIVE_KEYS              Keys to press during each probe (default: "Down Up Right Left").
  RV_LIVE_BUSY_WAIT         Wait in seconds before a retry when busy (default: 600).
  RV_LIVE_AUDIO_GUIDE_CLIP  Optional absolute clip path outside the repository for step 10a.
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
CLIP_BIN="$TARGET_DIR/debug/examples/clip"
REDACT_BIN="$TARGET_DIR/debug/examples/redact"
BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

STARTED_RUN_ID=""
STOPPED=0
KEY_LOOP_PID=""
AG_PID=""
WORK=""
STEPS_NDJSON=""
OVERALL_OK=1
RUNTIME_SECS="null"
COST_USD="null"
STOP_PROOF="no"
UDP_PROBE_JSON="null"
TLS_PROBE_JSON="null"
HAVE_GNU_MS=0

if date +%s%3N 2>/dev/null | grep -qE '^[0-9]+$'; then
    HAVE_GNU_MS=1
fi

now_ms() {
    if [ "$HAVE_GNU_MS" -eq 1 ]; then
        date +%s%3N
    else
        python3 -c 'import time; print(int(time.time() * 1000))'
    fi
}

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

stop_pid() {
    local pid="$1"
    if [ -n "$pid" ]; then
        if kill -0 "$pid" 2>/dev/null; then
            kill "$pid" 2>/dev/null || true
        fi
        wait "$pid" 2>/dev/null || true
    fi
}

cleanup() {
    local exit_code=$?
    trap - EXIT INT TERM
    stop_pid "$KEY_LOOP_PID"
    KEY_LOOP_PID=""
    stop_pid "$AG_PID"
    AG_PID=""
    if [ -n "$STARTED_RUN_ID" ] && [ "$STOPPED" -eq 0 ] && [ -x "$BIN" ]; then
        if [ -n "$WORK" ]; then
            rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
                > "$WORK/steps/12-stop-trap.json" 2>> "$WORK/stderr.log" || true
        else
            rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
                >/dev/null 2>&1 || true
        fi
        STOPPED=1
    fi
    if [ -n "$WORK" ] && [ -d "$WORK/raw" ]; then
        rm -rf "$WORK/raw"
    fi
    exit "$exit_code"
}

trap cleanup EXIT INT TERM

# Step 1: check variables and create the work folder with mode 0700.
for var in RV_LIVE_TOKEN_FILE RV_LIVE_DEVICE RV_LIVE_SNAPSHOT RV_LIVE_WORK_DIR; do
    if [ -z "${!var:-}" ]; then
        printf 'live-check-2: %s is required\n' "$var" >&2
        exit 2
    fi
done

if [ ! -r "$RV_LIVE_TOKEN_FILE" ]; then
    printf 'live-check-2: cannot read RV_LIVE_TOKEN_FILE\n' >&2
    exit 2
fi

RV_LIVE_PROTECT_IDS="${RV_LIVE_PROTECT_IDS:-}"
RV_LIVE_MAX_RUNTIME="${RV_LIVE_MAX_RUNTIME:-10m}"
RV_LIVE_PROBE_SECONDS="${RV_LIVE_PROBE_SECONDS:-60}"
RV_LIVE_KEYS="${RV_LIVE_KEYS:-Down Up Right Left}"
RV_LIVE_BUSY_WAIT="${RV_LIVE_BUSY_WAIT:-600}"
RV_LIVE_AUDIO_GUIDE_CLIP="${RV_LIVE_AUDIO_GUIDE_CLIP:-}"
RV_LIVE_SERVER_URL="${RV_LIVE_SERVER_URL:-}"

if ! [[ "$RV_LIVE_MAX_RUNTIME" =~ ^([1-9][0-9]*)m$ ]]; then
    printf 'live-check-2: RV_LIVE_MAX_RUNTIME must be <n>m (1 to 10)\n' >&2
    exit 2
fi
MAX_MINUTES="${BASH_REMATCH[1]}"
if [ "$MAX_MINUTES" -lt 1 ] || [ "$MAX_MINUTES" -gt 10 ]; then
    printf 'live-check-2: RV_LIVE_MAX_RUNTIME must be 1m to 10m\n' >&2
    exit 2
fi

if ! [[ "$RV_LIVE_PROBE_SECONDS" =~ ^[0-9]+$ ]] \
    || [ "$RV_LIVE_PROBE_SECONDS" -lt 10 ] \
    || [ "$RV_LIVE_PROBE_SECONDS" -gt 120 ]; then
    printf 'live-check-2: RV_LIVE_PROBE_SECONDS must be 10 to 120\n' >&2
    exit 2
fi

if ! [[ "$RV_LIVE_BUSY_WAIT" =~ ^[0-9]+$ ]]; then
    printf 'live-check-2: RV_LIVE_BUSY_WAIT must be a whole number of seconds\n' >&2
    exit 2
fi

for key in $RV_LIVE_KEYS; do
    lower="$(printf '%s' "$key" | tr '[:upper:]' '[:lower:]')"
    if [ "$lower" = "select" ] || [ "$lower" = "enter" ]; then
        printf 'live-check-2: RV_LIVE_KEYS must not contain Select or Enter\n' >&2
        exit 2
    fi
done

for pid in $RV_LIVE_PROTECT_IDS; do
    if [ "$pid" = "$RV_LIVE_DEVICE" ]; then
        printf 'live-check-2: RV_LIVE_DEVICE must not be in RV_LIVE_PROTECT_IDS\n' >&2
        exit 2
    fi
done

WORK_REAL="$(realpath -m "$RV_LIVE_WORK_DIR")"
case "$WORK_REAL/" in
    "$REPO_REAL/"*)
        printf 'live-check-2: RV_LIVE_WORK_DIR must be outside the repository\n' >&2
        exit 2
        ;;
esac

if [ -n "$RV_LIVE_AUDIO_GUIDE_CLIP" ]; then
    case "$RV_LIVE_AUDIO_GUIDE_CLIP" in
        /*) ;;
        *)
            printf 'live-check-2: RV_LIVE_AUDIO_GUIDE_CLIP must be an absolute path\n' >&2
            exit 2
            ;;
    esac
    AG_REAL="$(realpath -m "$RV_LIVE_AUDIO_GUIDE_CLIP")"
    case "$AG_REAL" in
        "$REPO_REAL"|"$REPO_REAL/"*)
            printf 'live-check-2: RV_LIVE_AUDIO_GUIDE_CLIP must be outside the repository\n' >&2
            exit 2
            ;;
    esac
    if [ -e "$AG_REAL" ]; then
        printf 'live-check-2: RV_LIVE_AUDIO_GUIDE_CLIP must not exist\n' >&2
        exit 2
    fi
    RV_LIVE_AUDIO_GUIDE_CLIP="$AG_REAL"
fi

WORK="$WORK_REAL"
mkdir -p "$WORK"
chmod 0700 "$WORK"
mkdir -p "$WORK/config" "$WORK/state" "$WORK/data" "$WORK/raw" "$WORK/steps"
STEPS_NDJSON="$WORK/steps/steps.ndjson"
: > "$STEPS_NDJSON"
: > "$WORK/stderr.log"
record_step 01 check-vars PASS

# Step 2: build the binary and the clip and redact examples.
(
    cd "$REPO_ROOT"
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 30m \
        cargo build -p roku-vision -p rce-media -p rv-testkit --examples --bins --locked \
        >> "$WORK/stderr.log" 2>&1
)
record_step 02 build PASS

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

run_bg_keys() {
    local start_ms="$1"
    local log_file="$2"
    local sleep_pid=""
    trap '[ -n "$sleep_pid" ] && kill "$sleep_pid" 2>/dev/null || true; exit 0' TERM INT
    # Wait 25 s for the initial black video window (design fact F10).
    sleep 25 &
    sleep_pid=$!
    wait "$sleep_pid" || exit 0
    sleep_pid=""
    read -r -a keys_arr <<< "$RV_LIVE_KEYS"
    local count="${#keys_arr[@]}"
    if [ "$count" -eq 0 ]; then
        exit 0
    fi
    local idx=0
    while true; do
        local key="${keys_arr[$idx]}"
        local rc=0
        rv key press "$key" --device "$RV_LIVE_DEVICE" --json \
            >/dev/null 2>> "$WORK/stderr.log" || rc=$?
        local elapsed_ms=$(( $(now_ms) - start_ms ))
        jq -cn --arg key "$key" --argjson ms "$elapsed_ms" --argjson exit_code "$rc" \
            '{key: $key, ms: $ms, exit_code: $exit_code}' >> "$log_file"
        idx=$(( (idx + 1) % count ))
        sleep 5 &
        sleep_pid=$!
        wait "$sleep_pid" || exit 0
        sleep_pid=""
    done
}

run_probe() {
    local step_num="$1"
    local step_name="$2"
    local transport="$3"
    local clip_path="$4"
    local out_json="$WORK/steps/${step_num}-${step_name}.json"
    local keys_log="$WORK/steps/${step_num}-keys.ndjson"
    : > "$keys_log"
    rm -f "$clip_path"

    local start_ms
    start_ms="$(now_ms)"
    if [ -n "$RV_LIVE_KEYS" ]; then
        run_bg_keys "$start_ms" "$keys_log" &
        KEY_LOOP_PID=$!
    fi

    local rc=0
    rv video probe \
        --device "$RV_LIVE_DEVICE" \
        --turn "$transport" \
        --duration "${RV_LIVE_PROBE_SECONDS}s" \
        --clip "$clip_path" \
        --json > "$out_json" 2>> "$WORK/stderr.log" || rc=$?

    stop_pid "$KEY_LOOP_PID"
    KEY_LOOP_PID=""

    local summary
    if [ "$rc" -ne 0 ] || ! jq -e '.transport != null' "$out_json" >/dev/null 2>&1; then
        summary="$(jq -cn --arg transport "$transport" --argjson exit_code "$rc" \
            '{status: "FAIL", transport: $transport, exit_code: $exit_code}')"
        record_step "$step_num" "$step_name" FAIL
    else
        summary="$(jq -c --arg transport "$transport" --argjson n "$RV_LIVE_PROBE_SECONDS" '
            {
                transport: .transport,
                complete: .complete,
                duration_ms: .duration_ms,
                units: .video.units,
                keyframes: .video.keyframes,
                keyframes_with_parameter_sets: .video.keyframes_with_parameter_sets,
                nacks_sent: .video.nacks_sent,
                lost_packets: .video.lost_packets,
                recovered_packets: .video.recovered_packets,
                dropped_units: .video.dropped_units,
                audio_packets: .audio.packets,
                rules: {
                    transport: (.transport == $transport and .fallback == null),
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
        ' "$out_json")"
        local probe_status
        probe_status="$(printf '%s' "$summary" | jq -r '.status')"
        record_step "$step_num" "$step_name" "$probe_status"
    fi

    if [ "$transport" = "udp" ]; then
        UDP_PROBE_JSON="$summary"
    else
        TLS_PROBE_JSON="$summary"
    fi
}

# Step 9: UDP probe.
run_probe 09 probe-udp udp "$WORK/clip-udp.rvclip"

# Step 10: TLS probe.
# The stand-in TURN server uses a self-signed certificate that the platform
# trust store does not trust. In stand-in mode (RV_LIVE_SERVER_URL set), record
# the TLS probe as SKIP; SKIP does not fail the check.
if [ -n "$RV_LIVE_SERVER_URL" ]; then
    TLS_PROBE_JSON='{"status":"SKIP","transport":"tls"}'
    record_step 10 probe-tls SKIP
else
    run_probe 10 probe-tls tls "$WORK/clip-tls.rvclip"
fi

# Step 10a: optional Audio Guide probe (data only).
if [ -n "$RV_LIVE_AUDIO_GUIDE_CLIP" ]; then
    AG_KEYS_LOG="$WORK/steps/10a-keys.ndjson"
    : > "$AG_KEYS_LOG"
    ag_start_ms="$(now_ms)"
    rv video probe \
        --device "$RV_LIVE_DEVICE" \
        --turn udp \
        --duration 30s \
        --clip "$RV_LIVE_AUDIO_GUIDE_CLIP" \
        --json > "$WORK/steps/10a-probe.json" 2>> "$WORK/stderr.log" &
    AG_PID=$!

    send_ag_key() {
        local key="$1"
        local rc=0
        rv key press "$key" --device "$RV_LIVE_DEVICE" --json \
            >/dev/null 2>> "$WORK/stderr.log" || rc=$?
        local elapsed_ms=$(( $(now_ms) - ag_start_ms ))
        jq -cn --arg key "$key" --argjson ms "$elapsed_ms" --argjson exit_code "$rc" \
            '{key: $key, ms: $ms, exit_code: $exit_code}' >> "$AG_KEYS_LOG"
    }

    sleep 3
    for _ in 1 2 3 4; do send_ag_key Info; sleep 0.5; done
    sleep 2
    for _ in 1 2 3; do send_ag_key Down; sleep 2; done
    for _ in 1 2; do send_ag_key Up; sleep 2; done
    sleep 5
    for _ in 1 2 3 4; do send_ag_key Info; sleep 0.5; done

    wait "$AG_PID" || true
    AG_PID=""
    if [ -f "$RV_LIVE_AUDIO_GUIDE_CLIP" ]; then
        rm -f "${RV_LIVE_AUDIO_GUIDE_CLIP}.opus"
        "$CLIP_BIN" ogg "$RV_LIVE_AUDIO_GUIDE_CLIP" "${RV_LIVE_AUDIO_GUIDE_CLIP}.opus" \
            >> "$WORK/stderr.log" 2>&1 || true
    fi
    record_step 10a audio-guide DATA
fi

# Step 11: verify the active run ID matches step 7.
if rv devices show "$RV_LIVE_DEVICE" --json \
    > "$WORK/steps/11-device-show.json" 2>> "$WORK/stderr.log" \
    && [ "$(jq -r '.run.run_id // ""' "$WORK/steps/11-device-show.json")" = "$STARTED_RUN_ID" ]; then
    record_step 11 verify-run PASS
else
    record_step 11 verify-run FAIL
fi

# Step 12: stop the started run and wait.
if rv devices stop "$RV_LIVE_DEVICE" --run "$STARTED_RUN_ID" --wait --json \
    > "$WORK/steps/12-stop.json" 2>> "$WORK/stderr.log"; then
    STOPPED=1
    RUNTIME_SECS="$(jq -c '.runtime_secs // null' "$WORK/steps/12-stop.json")"
    COST_USD="$(jq -c '.cost_usd // null' "$WORK/steps/12-stop.json")"
    record_step 12 stop-device PASS
else
    record_step 12 stop-device FAIL
fi

# Step 13: confirm the stop proof in the runs list.
if rv devices runs "$RV_LIVE_DEVICE" --limit 5 --json \
    > "$WORK/steps/13-runs-proof.json" 2>> "$WORK/stderr.log"; then
    proof="$(jq -r --arg rid "$STARTED_RUN_ID" '
        [.[] | select((.run_id | tostring) == $rid)] | first
        | if . == null then "absent"
          elif (.ended_at // "") == "" then "running"
          else "ok" end
    ' "$WORK/steps/13-runs-proof.json")"
    if [ "$proof" = "ok" ]; then
        STOP_PROOF="yes"
        record_step 13 stop-proof PASS
    else
        record_step 13 stop-proof FAIL
    fi
else
    record_step 13 stop-proof FAIL
fi

# Step 14: compute clip stats for each recorded probe clip.
STATS_OK=1
if [ -f "$WORK/clip-udp.rvclip" ]; then
    "$CLIP_BIN" stats "$WORK/clip-udp.rvclip" \
        > "$WORK/clip-udp-stats.json" 2>> "$WORK/stderr.log" || STATS_OK=0
fi
if [ -f "$WORK/clip-tls.rvclip" ]; then
    "$CLIP_BIN" stats "$WORK/clip-tls.rvclip" \
        > "$WORK/clip-tls-stats.json" 2>> "$WORK/stderr.log" || STATS_OK=0
fi
if [ "$STATS_OK" -eq 1 ]; then
    record_step 14 clip-stats PASS
else
    record_step 14 clip-stats FAIL
fi

# Step 15: redact Janus and RCE raw records, then remove the raw folder.
rm -rf "$WORK/redacted-janus" "$WORK/redacted-rce"
REDACT_OK=1
if ! nice -n 19 timeout 10m "$REDACT_BIN" --janus "$WORK/raw" "$WORK/redacted-janus" \
    > "$WORK/steps/15-redact-janus.log" 2>&1; then
    REDACT_OK=0
fi
if ! nice -n 19 timeout 10m "$REDACT_BIN" "$WORK/raw" "$WORK/redacted-rce" \
    > "$WORK/steps/15-redact-rce.log" 2>&1; then
    REDACT_OK=0
fi
rm -rf "$WORK/raw"
if [ "$REDACT_OK" -eq 1 ]; then
    record_step 15 redact PASS
else
    record_step 15 redact FAIL
fi

# Step 16: write result.json and print its path.
record_step 16 result-file PASS
jq -n \
    --argjson run_id "$STARTED_RUN_ID" \
    --argjson runtime_secs "$RUNTIME_SECS" \
    --argjson cost_usd "$COST_USD" \
    --arg stop_proof "$STOP_PROOF" \
    --argjson udp "$UDP_PROBE_JSON" \
    --argjson tls "$TLS_PROBE_JSON" \
    --slurpfile steps "$STEPS_NDJSON" \
    '{
        run_id: $run_id,
        runtime_secs: $runtime_secs,
        cost_usd: $cost_usd,
        stop_proof: ($stop_proof == "yes"),
        probes: {
            udp: $udp,
            tls: $tls
        },
        steps: $steps
    }' > "$WORK/result.json"

printf '%s/result.json\n' "$WORK"

if [ "$OVERALL_OK" -eq 1 ]; then
    exit 0
else
    exit 1
fi
