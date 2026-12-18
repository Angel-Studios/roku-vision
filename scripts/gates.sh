#!/usr/bin/env bash
# Run the workspace gates that docs/architecture.md section 5 defines.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/gates.sh [--fast]

Run the gates of docs/architecture.md section 5 from the workspace root.

  (no option)  Run the five gates.
  --fast       Run gates 1 to 3 only: format, lint, and test.
  -h, --help   Show this text.
EOF
}

fast=0
if [ "$#" -eq 1 ]; then
    case "$1" in
        --fast)
            fast=1
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            exit 2
            ;;
    esac
elif [ "$#" -gt 1 ]; then
    usage >&2
    exit 2
fi

cd "$(dirname "${BASH_SOURCE[0]}")/.."

# A shared build host permits 16 jobs at most; set a lower value in the environment when necessary.
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-16}"

require_tool() {
    local subcommand="$1"
    local tool="cargo-${subcommand}"
    if ! cargo "${subcommand}" --version >/dev/null 2>&1; then
        printf 'gates: %s is not installed. Install it with: cargo install --locked %s\n' \
            "${tool}" "${tool}" >&2
        exit 1
    fi
}

run_gate() {
    local num="$1"
    local name="$2"
    shift 2
    printf '==> gate %s: %s\n' "${num}" "${name}"
    local status=0
    "$@" || status=$?
    if [ "${status}" -ne 0 ]; then
        printf 'gates: gate %s (%s) failed\n' "${num}" "${name}" >&2
        exit "${status}"
    fi
}

run_gate_docs() {
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
}

run_gate_dependencies() {
    cargo deny check || return $?
    cargo machete || return $?
    # Check that the binary builds with the window feature off.
    cargo check -p roku-vision --no-default-features --locked || return $?
    # Check that wgpu is absent from the dependency graph with the window feature off.
    ! cargo tree -p roku-vision --no-default-features --edges normal --invert wgpu --locked
}

require_tool nextest
if [ "${fast}" -eq 0 ]; then
    require_tool deny
    require_tool machete
fi

run_gate 1 format cargo fmt --all --check
run_gate 2 lint cargo clippy --workspace --all-targets --locked -- -D warnings
run_gate 3 test cargo nextest run --workspace --locked

if [ "${fast}" -eq 1 ]; then
    printf 'gates: all 3 gates passed\n'
    exit 0
fi

run_gate 4 docs run_gate_docs
run_gate 5 dependencies run_gate_dependencies
printf 'gates: all 5 gates passed\n'
