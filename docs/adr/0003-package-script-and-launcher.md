# ADR 0003: The package script and the window launcher crate

**Status:** Accepted
**Date:** 2026-12-17

## Context

The first version needed a package tool. A check compared `cargo-packager` and
`cargo-dist`. The packages are a macOS `Roku Vision.app` for Apple
silicon and Intel in a `.dmg`, and a Windows `.zip` with `roku-vision.exe` and a window
launcher with no console (decision 8 of ADR 0001). ADR 0001 tells that the
workspace has nine crates.

The check gave these results.
`cargo-dist` makes no `.app`, no `.dmg`, and no universal binary. `cargo-packager` makes
no Windows `.zip` and does not join the two macOS binaries. The Windows installer engines
of the two tools have the licenses MS-RL (WiX 3) and CPL-1.0 (the NSIS LZMA stub).

## Decision

1. The repository uses no package tool. The script `scripts/package.sh` makes the two
   packages with the tools of the hosted runners: `lipo`, `codesign` (an ad-hoc
   signature only), `hdiutil`, and 7-Zip. The workflow `.github/workflows/release.yml`
   runs it for a version tag.
2. The window launcher is a tenth crate, `roku-vision-window`. It has only `std`, the
   subsystem `windows`, and `#![forbid(unsafe_code)]`. It starts `roku-vision` from its
   own folder with no console window. The layer rules of ADR 0001 apply to it. It
   depends on no workspace crate.
3. `cargo-about` writes the third-party license notices of each package.

## Consequences

- The packages hold only the programs of Roku Vision, its license files, its README,
  and the third-party notices. No installer engine is in a package.
- The release job needs no package tool build. Each action has a pinned commit SHA.
- The workspace layout test lists ten crates.
- An installer, a signature with a developer identity, or an update (plan 12) needs a
  new check. That check can select `cargo-packager` after an owner decision about the
  license of the Windows installer engine.
