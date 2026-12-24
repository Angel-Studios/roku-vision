# ADR 0006: The release tag gives the version

**Status:** Accepted
**Date:** 2026-12-24

## Context

The workflow `release.yml` built the packages for a `v*` tag and made a draft release. A
person made the tag by hand. The tag had to agree with the version in `Cargo.toml`, so
each release also needed a version commit. The owner asked for a flow where a script makes
the tag, and the tag gives a release with the packages.

## Decision

1. The script `scripts/tag-release.sh` makes the tag. The workflow `tag-release.yml` runs
   it on `main` and then starts `release.yml` for the tag.
2. The tag is `v<year>.<week>.<patch>`. The date gives the year and the week, and the
   script counts the patch. Thus no person selects a version.
3. The tag is the source of the version. `scripts/package.sh set-version` writes it to
   `Cargo.toml` and `Cargo.lock` in the release job only. No commit changes the version.
4. `release.yml` publishes the release immediately, not as a draft.
5. `tag-release.yml` starts `release.yml` directly, because GitHub starts no workflow for a
   tag that `GITHUB_TOKEN` pushes. Thus the flow needs no other key.

## Consequences

- A release needs one start of one workflow, and no version commit.
- The version tells the date of the release. It does not tell if a change breaks an
  interface.
- A build from source shows the development version of `Cargo.toml`, also at a release tag.
- After the first release with a date version, a lower version such as `0.2.0` sorts
  before it.
