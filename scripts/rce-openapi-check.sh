#!/usr/bin/env bash
# Compare or update the stored RCE OpenAPI summaries for risk R3 of docs/architecture.md.
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/rce-openapi-check.sh [--update | --compare-file <name> <file>]

Download the public RCE OpenAPI files and compare their summaries with docs/rce-openapi/.

  (no option)                    Compare the live files with the stored summaries.
  --update                       Replace the stored summaries from the live files.
  --compare-file <name> <file>   Test option: compare a local file with the stored summary.
  -h, --help                     Show this text.
EOF
}

update=0
compare_name=""
compare_file=""

if [ "$#" -eq 1 ]; then
    case "$1" in
        --update)
            update=1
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
elif [ "$#" -eq 3 ] && [ "$1" = "--compare-file" ]; then
    compare_name="$2"
    compare_file="$3"
    if [ -z "${compare_name}" ] || [[ "${compare_name}" == */* ]] || [ -z "${compare_file}" ]; then
        usage >&2
        exit 2
    fi
elif [ "$#" -ne 0 ]; then
    usage >&2
    exit 2
fi

if [ -n "${compare_file}" ] && [[ "${compare_file}" != /* ]]; then
    compare_file="${PWD}/${compare_file}"
fi

cd "$(dirname "${BASH_SOURCE[0]}")/.."

require_cmd() {
    local cmd="$1"
    if ! command -v "${cmd}" >/dev/null 2>&1; then
        printf 'rce-openapi: %s is not installed\n' "${cmd}" >&2
        exit 1
    fi
}

require_cmd jq
if [ -z "${compare_file}" ]; then
    require_cmd curl
fi
if ! command -v sha256sum >/dev/null 2>&1 && ! command -v shasum >/dev/null 2>&1; then
    printf 'rce-openapi: sha256sum or shasum is not installed\n' >&2
    exit 1
fi

file_sha256() {
    local target="$1"
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "${target}" | awk '{print $1}'
    else
        shasum -a 256 "${target}" | awk '{print $1}'
    fi
}

make_summary() {
    local name="$1"
    local norm_file="$2"
    local sha256
    sha256="$(file_sha256 "${norm_file}")"

    jq --sort-keys --indent 2 --arg api "${name}" --arg sha256 "${sha256}" '
        ["get", "put", "post", "delete", "options", "head", "patch", "trace"] as $methods |
        {
            api: $api,
            version: (.info.version // "unknown"),
            sha256: $sha256,
            paths: (
                (.paths // {})
                | with_entries(
                    .value |= (
                        if type == "object" then
                            [keys[] | ascii_downcase | select(. as $k | $methods | index($k)) | ascii_upcase]
                            | unique
                            | sort
                        else
                            []
                        end
                    )
                )
            ),
            schemas: (
                (.components.schemas // {})
                | with_entries(
                    .value |= (
                        if (type == "object") and (.properties | type == "object") then
                            (.properties | keys | sort)
                        else
                            []
                        end
                    )
                )
            )
        }
    ' "${norm_file}"
}

tmpdir="$(mktemp -d)"
cleanup() {
    rm -rf "${tmpdir}"
}
trap cleanup EXIT

changed=0

compare_summaries() {
    local name="$1"
    local stored_file="$2"
    local new_summary="$3"

    local new_version
    new_version="$(jq -r '.version // "unknown"' "${new_summary}")"

    if [ ! -f "${stored_file}" ]; then
        printf 'rce-openapi: stored summary %s is absent\n' "${stored_file}" >&2
        printf 'rce-openapi: %s absent -> %s: changed\n' "${name}" "${new_version}"
        changed=1
        return 0
    fi

    local stored_version stored_sha new_sha
    stored_version="$(jq -r '.version // "unknown"' "${stored_file}")"
    stored_sha="$(jq -r '.sha256 // ""' "${stored_file}")"
    new_sha="$(jq -r '.sha256 // ""' "${new_summary}")"

    if [ "${stored_sha}" = "${new_sha}" ]; then
        printf 'rce-openapi: %s %s -> %s: same\n' "${name}" "${stored_version}" "${new_version}"
        return 0
    fi

    printf 'rce-openapi: %s %s -> %s: changed\n' "${name}" "${stored_version}" "${new_version}"
    local diff_lines
    diff_lines="$(jq -rn --slurpfile old "${stored_file}" --slurpfile new "${new_summary}" '
        ($old[0].paths // {}) as $op | ($new[0].paths // {}) as $np |
        ($old[0].schemas // {}) as $os | ($new[0].schemas // {}) as $ns |
        (
            [(($np | keys_unsorted) - ($op | keys_unsorted)) | sort[] | "+ path \(.)"] +
            [(($op | keys_unsorted) - ($np | keys_unsorted)) | sort[] | "- path \(.)"] +
            [($np | to_entries | sort_by(.key)[] | .key as $p |
                (.value - ($op[$p] // [])) | sort[] | "+ \(.) \($p)")] +
            [($op | to_entries | sort_by(.key)[] | .key as $p |
                (.value - ($np[$p] // [])) | sort[] | "- \(.) \($p)")] +
            [(($ns | keys_unsorted) - ($os | keys_unsorted)) | sort[] | "+ schema \(.)"] +
            [(($os | keys_unsorted) - ($ns | keys_unsorted)) | sort[] | "- schema \(.)"] +
            [($ns | to_entries | sort_by(.key)[] | .key as $s |
                (.value - ($os[$s] // [])) | sort[] | "+ field \($s).\(.)")] +
            [($os | to_entries | sort_by(.key)[] | .key as $s |
                (.value - ($ns[$s] // [])) | sort[] | "- field \($s).\(.)")]
        )[]
    ')"

    if [ -z "${diff_lines}" ]; then
        printf 'rce-openapi: %s: only text changed (descriptions or examples)\n' "${name}"
    else
        printf '%s\n' "${diff_lines}"
    fi
    changed=1
}

process_raw_file() {
    local name="$1"
    local raw_file="$2"
    local label="$3"
    local norm_file="${tmpdir}/${name}.norm.json"
    local summary_file="${tmpdir}/${name}.summary.json"
    local stored_file="docs/rce-openapi/${name}.summary.json"

    if ! jq --sort-keys . "${raw_file}" > "${norm_file}"; then
        printf 'rce-openapi: failed to normalize JSON from %s\n' "${label}" >&2
        exit 1
    fi

    if ! make_summary "${name}" "${norm_file}" > "${summary_file}"; then
        printf 'rce-openapi: failed to build summary for %s\n' "${name}" >&2
        exit 1
    fi

    local new_version
    new_version="$(jq -r '.version // "unknown"' "${summary_file}")"

    if [ "${update}" -eq 1 ]; then
        mkdir -p docs/rce-openapi
        cp "${summary_file}" "${stored_file}"
        printf 'rce-openapi: %s updated to %s\n' "${name}" "${new_version}"
        return 0
    fi

    compare_summaries "${name}" "${stored_file}" "${summary_file}"
}

check_spec() {
    local name="$1"
    local url="$2"
    local raw_file="${tmpdir}/${name}.raw.json"

    if ! curl --silent --show-error --fail --location --retry 3 --max-time 60 \
        --output "${raw_file}" "${url}"; then
        printf 'rce-openapi: failed to download %s\n' "${url}" >&2
        exit 1
    fi

    process_raw_file "${name}" "${raw_file}" "${url}"
}

if [ -n "${compare_file}" ]; then
    if [ ! -f "${compare_file}" ]; then
        printf 'rce-openapi: file %s does not exist\n' "${compare_file}" >&2
        exit 1
    fi
    process_raw_file "${compare_name}" "${compare_file}" "${compare_file}"
else
    check_spec core-api "https://docs.rce.roku.com/core-api/openapi.json"
    check_spec instance-api "https://docs.rce.roku.com/instance-api/openapi.json"
fi

if [ "${changed}" -ne 0 ]; then
    exit 1
fi
