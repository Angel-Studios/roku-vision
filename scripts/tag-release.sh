#!/usr/bin/env bash
# Make the release tag of the current commit (docs/architecture.md section 6).
set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/tag-release.sh [--dry-run]

Make the next release tag for HEAD and push it to origin. Print the tag.

The tag is v<year>.<week>.<patch>. The year has two digits. The week is the day of the
year divided by 7, plus 1. The patch starts at 0 in each week. All dates are UTC.
If HEAD has a release tag, print that tag and make no new tag.

  --dry-run   Print the tag. Make no tag and push nothing.
  -h, --help  Show this text.
EOF
}

log() {
    printf 'tag-release: %s\n' "$*" >&2
}

die() {
    log "$*"
    exit 1
}

dry_run=0
if [ "$#" -eq 1 ]; then
    case "$1" in
        --dry-run)
            dry_run=1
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

git fetch --quiet --tags origin '+refs/heads/main:refs/remotes/origin/main' >&2 \
    || die "cannot fetch main and the tags from origin"

if ! git merge-base --is-ancestor HEAD refs/remotes/origin/main; then
    die "HEAD is not a commit of origin/main"
fi

# Print the release tags that "git tag --list" gives for the arguments.
release_tags() {
    git tag --list "$@" | awk '/^v[0-9]+\.[0-9]+\.[0-9]+$/'
}

head_tag="$(release_tags --points-at HEAD | sort -t. -k1.2,1n -k2,2n -k3,3n | tail -n 1)"
if [ -n "${head_tag}" ]; then
    log "HEAD has the release tag ${head_tag}"
    printf '%s\n' "${head_tag}"
    exit 0
fi

year="$(date -u +%y)"
day="$(date -u +%j)"
# The prefix 10# reads a number with a zero at the start as a decimal number.
series="v$((10#${year})).$((10#${day} / 7 + 1))"
last_patch="$(release_tags "${series}.*" | cut -d. -f3 | sort -n | tail -n 1)"
if [ -n "${last_patch}" ]; then
    tag="${series}.$((last_patch + 1))"
else
    tag="${series}.0"
fi

if [ "${dry_run}" -eq 1 ]; then
    log "dry run: no tag made"
else
    git tag -a "${tag}" -m "Roku Vision ${tag#v}"
    if ! git push --quiet origin "refs/tags/${tag}" >&2; then
        git tag -d "${tag}" >/dev/null
        die "cannot push ${tag} to origin"
    fi
    log "pushed ${tag}"
fi
printf '%s\n' "${tag}"
