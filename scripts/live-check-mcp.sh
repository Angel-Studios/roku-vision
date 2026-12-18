#!/usr/bin/env bash
# License: MIT OR Apache-2.0
#
# Run the live check of the MCP server (docs/live-checks.md).
#
# CAUTION: Each run costs money (about USD 0.20 for each hour). The trap reads the run ID
# from <work>/mcp-result.json. When that run still runs, the trap stops it with
# devices stop <device> --run <run> --wait.
#
# CAUTION: Do not stop a run that the script did not start. Before the start, the script
# reads the device. If it is not shutdown, the script waits RV_LIVE_BUSY_WAIT and reads
# again, three times at most. Then it stops with exit code 5.
#
# CAUTION: Never start a device of a different program. Put each such device ID in
# RV_LIVE_PROTECT_IDS.
#
# To run this check against the local stand-in with no cost, run:
#   scripts/live-check-mcp-standin.sh
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/live-check-mcp.sh [--help]

Run the live check of the MCP server against RCE (or a local stand-in when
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
  RV_LIVE_SERVER_URL         Optional developer test server URL (stand-in only).
  RV_LIVE_STAND_IN           Set to 1 to pass --stand-in to mcp_scenario.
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
SCENARIO_BIN="$TARGET_DIR/debug/examples/mcp_scenario"
BUILD_JOBS="${CARGO_BUILD_JOBS:-12}"

WORK=""
STEPS_NDJSON=""
OVERALL_OK=1
STOPPED=0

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

files_contain_no_token() {
    python3 - "$@" <<'PY'
import pathlib, sys

token_path = pathlib.Path(sys.argv[1])
targets = [pathlib.Path(p) for p in sys.argv[2:]]
secret = token_path.read_text(encoding="utf-8").strip() if token_path.is_file() else ""
if not secret:
    sys.exit(0)
for path in targets:
    if not path.is_file():
        continue
    if secret in path.read_text(encoding="utf-8", errors="replace"):
        sys.exit(1)
sys.exit(0)
PY
}

cleanup() {
    local exit_code=$?
    trap - EXIT INT TERM
    if [ -n "$WORK" ] && [ "$STOPPED" -eq 0 ] && [ -f "$WORK/mcp-result.json" ] && [ -x "$BIN" ]; then
        local rid
        rid="$(jq -r '.run_id // empty' "$WORK/mcp-result.json" 2>/dev/null || true)"
        if [ -n "$rid" ]; then
            local already_closed
            already_closed="$(jq -r 'any(.steps[]?; .step == "14" and .result == "PASS")' \
                "$WORK/mcp-result.json" 2>/dev/null || printf 'false')"
            if [ "$already_closed" != "true" ]; then
                rv_timeout 120 devices stop "$RV_LIVE_DEVICE" --run "$rid" --wait --json \
                    > "$WORK/steps/99-stop-trap.json" 2>> "$WORK/stderr.log" || true
            fi
        fi
        STOPPED=1
    fi
    exit "$exit_code"
}

trap cleanup EXIT INT TERM

for var in RV_LIVE_TOKEN_FILE RV_LIVE_DEV_PASSWORD_FILE RV_LIVE_DEVICE RV_LIVE_SNAPSHOT RV_LIVE_WORK_DIR; do
    if [ -z "${!var:-}" ]; then
        printf 'live-check-mcp: %s is required\n' "$var" >&2
        exit 2
    fi
done

if [ ! -r "$RV_LIVE_TOKEN_FILE" ]; then
    printf 'live-check-mcp: cannot read RV_LIVE_TOKEN_FILE\n' >&2
    exit 2
fi
if [ ! -r "$RV_LIVE_DEV_PASSWORD_FILE" ]; then
    printf 'live-check-mcp: cannot read RV_LIVE_DEV_PASSWORD_FILE\n' >&2
    exit 2
fi

RV_LIVE_PROTECT_IDS="${RV_LIVE_PROTECT_IDS:-}"
RV_LIVE_MAX_RUNTIME="${RV_LIVE_MAX_RUNTIME:-10m}"
RV_LIVE_BUSY_WAIT="${RV_LIVE_BUSY_WAIT:-600}"
RV_LIVE_SERVER_URL="${RV_LIVE_SERVER_URL:-}"
RV_LIVE_STAND_IN="${RV_LIVE_STAND_IN:-0}"

if ! [[ "$RV_LIVE_MAX_RUNTIME" =~ ^([1-9][0-9]*)m$ ]]; then
    printf 'live-check-mcp: RV_LIVE_MAX_RUNTIME must be <n>m (1 to 15)\n' >&2
    exit 2
fi
MAX_MINUTES="${BASH_REMATCH[1]}"
if [ "$MAX_MINUTES" -lt 1 ] || [ "$MAX_MINUTES" -gt 15 ]; then
    printf 'live-check-mcp: RV_LIVE_MAX_RUNTIME must be 1m to 15m\n' >&2
    exit 2
fi

if ! [[ "$RV_LIVE_BUSY_WAIT" =~ ^[0-9]+$ ]]; then
    printf 'live-check-mcp: RV_LIVE_BUSY_WAIT must be a whole number of seconds\n' >&2
    exit 2
fi

for pid in $RV_LIVE_PROTECT_IDS; do
    if [ "$pid" = "$RV_LIVE_DEVICE" ]; then
        printf 'live-check-mcp: RV_LIVE_DEVICE must not be in RV_LIVE_PROTECT_IDS\n' >&2
        exit 2
    fi
done

WORK_REAL="$(realpath -m "$RV_LIVE_WORK_DIR")"
case "$WORK_REAL/" in
    "$REPO_REAL/"*)
        printf 'live-check-mcp: RV_LIVE_WORK_DIR must be outside the repository\n' >&2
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
record_step 00a check-vars PASS

ARCHIVE="$WORK/channel.zip"
rm -f "$ARCHIVE"
(
    cd "$REPO_ROOT"
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 30m \
        cargo build -p roku-vision --locked >> "$WORK/stderr.log" 2>&1
    CARGO_BUILD_JOBS="$BUILD_JOBS" nice -n 19 timeout 30m \
        cargo build -p rv-mcp --example mcp_scenario --locked >> "$WORK/stderr.log" 2>&1
)
(
    cd "$REPO_ROOT/scripts/live-check/channel"
    timeout 60 python3 -m zipfile -c "$ARCHIVE" manifest source components
)
record_step 00b build-and-archive PASS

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

rv_timeout 60 me --json > "$WORK/steps/00c-me.json" 2>> "$WORK/stderr.log"
USER_ID="$(jq -r '.user.id' "$WORK/steps/00c-me.json")"
if [ -z "$USER_ID" ] || [ "$USER_ID" = "null" ]; then
    record_step 00c me FAIL
    exit 1
fi
record_step 00c me PASS

rv_timeout 60 devices list --json > "$WORK/steps/00d-devices-list.json" 2>> "$WORK/stderr.log"
PROTECT_NAMES=()
for pid in $RV_LIVE_PROTECT_IDS; do
    name="$(jq -r --arg id "$pid" '.[] | select((.id | tostring) == $id) | .name' \
        "$WORK/steps/00d-devices-list.json" | head -n 1)"
    if [ -z "$name" ] || [ "$name" = "null" ]; then
        record_step 00d protect-list FAIL
        exit 1
    fi
    if [[ "$name" == *'*'* ]] || [[ "$name" == *'?'* ]] || [[ "$name" == *'"'* ]] || [[ "$name" == *'\'* ]]; then
        record_step 00d protect-list FAIL
        exit 1
    fi
    PROTECT_NAMES+=("\"$name\"")
done
if [ "${#PROTECT_NAMES[@]}" -gt 0 ]; then
    joined="$(IFS=', '; printf '%s' "${PROTECT_NAMES[*]}")"
    write_config "protect = [$joined]"
fi
record_step 00d protect-list PASS

if ! wait_device_idle "$WORK/steps/00e-idle.json"; then
    record_step 00e device-idle FAIL
    printf 'live-check-mcp: device busy\n' >&2
    exit 5
fi
record_step 00e device-idle PASS

SCENARIO_ARGS=(
    --bin "$BIN"
    --device "$RV_LIVE_DEVICE"
    --snapshot "$RV_LIVE_SNAPSHOT"
    --max-runtime-minutes "$MAX_MINUTES"
    --archive "$ARCHIVE"
    --work "$WORK"
    --token-file "$RV_LIVE_TOKEN_FILE"
    --dev-password-file "$RV_LIVE_DEV_PASSWORD_FILE"
)
if [ "$RV_LIVE_STAND_IN" = "1" ]; then
    SCENARIO_ARGS+=(--stand-in)
fi

scenario_rc=0
timeout 15m "$SCENARIO_BIN" "${SCENARIO_ARGS[@]}" 2>> "$WORK/stderr.log" || scenario_rc=$?
if [ "$scenario_rc" -eq 0 ]; then
    record_step 16 scenario-client PASS
else
    record_step 16 scenario-client FAIL
fi

RUN_ID="$(jq -r '.run_id // empty' "$WORK/mcp-result.json" 2>/dev/null || true)"
HOST_PID="$(jq -r '.host_pid // empty' "$WORK/mcp-result.json" 2>/dev/null || true)"

if [ ! -d "$WORK/state/instances" ] || [ -z "$(ls -A "$WORK/state/instances" 2>/dev/null)" ]; then
    record_step 17 no-instance-file PASS
else
    record_step 17 no-instance-file FAIL
fi

if [ -z "$HOST_PID" ] || wait_pid_exit "$HOST_PID" 5; then
    record_step 18 no-host-process PASS
else
    record_step 18 no-host-process FAIL
fi

if [ -n "$RUN_ID" ] \
    && rv_timeout 60 devices runs "$RV_LIVE_DEVICE" --limit 10 --json \
        > "$WORK/steps/19-runs.json" 2>> "$WORK/stderr.log" \
    && jq -e --arg rid "$RUN_ID" '
        [.[] | select((.run_id | tostring) == $rid)] | first
        | . != null and (.ended_at // "") != ""
    ' "$WORK/steps/19-runs.json" >/dev/null 2>&1; then
    STOPPED=1
    record_step 19 runs-ended PASS
else
    record_step 19 runs-ended FAIL
fi

if files_contain_no_token "$RV_LIVE_TOKEN_FILE" "$WORK/mcp-result.json" "$WORK/mcp.log" "$WORK/stderr.log"; then
    record_step 20 no-token-leak PASS
else
    record_step 20 no-token-leak FAIL
fi

MCP_RESULT_JSON="null"
if [ -f "$WORK/mcp-result.json" ] && jq -e . "$WORK/mcp-result.json" >/dev/null 2>&1; then
    MCP_RESULT_JSON="$(jq -c . "$WORK/mcp-result.json")"
fi

jq -n \
    --argjson mcp "$MCP_RESULT_JSON" \
    --slurpfile wrapper_steps "$STEPS_NDJSON" \
    '{mcp: $mcp, wrapper_steps: $wrapper_steps}' > "$WORK/result.json"

printf '%s/result.json\n' "$WORK"

if [ "$OVERALL_OK" -eq 1 ]; then
    printf 'live-check-mcp: PASS\n'
    exit 0
else
    printf 'live-check-mcp: FAIL\n'
    exit 1
fi
