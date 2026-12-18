# ADR 0004: Build the Windows tests on Linux

**Status:** Accepted
**Date:** 2026-12-18. The owner accepted it on 2026-12-18, with the Microsoft license
terms of the CRT and Windows SDK packages.

## Context

Decision D7 requires automatic gates on Linux, macOS, and Windows for each pull request.
Before this change, the Windows CI job built and ran the full gates on Windows in 30 to
35 minutes. The Rust build took most of that time.

A hosted Linux runner builds the workspace much faster than a Windows runner. The release
target for Windows is `x86_64-pc-windows-msvc`. `cargo-xwin` cross-compiles that target
on Linux, and `cargo-nextest` packs the test binaries into an archive for a different host.

## Decision

1. `.github/workflows/ci.yml` replaces the single matrix job with four jobs:
   - `Gates (Linux)` runs all five gates on Linux.
   - `Build the Windows tests (Linux)` cross-compiles the `x86_64-pc-windows-msvc` test
     binaries on Linux with `cargo-xwin` and packs them in a nextest archive. Then it runs
     `cargo clippy` for that target, so code behind `cfg(windows)` gets lint checks.
   - `Test (Windows)` runs the archive on Windows with `cargo-nextest`. This job builds
     nothing and needs no Rust toolchain.
   - `Gates 1 to 3 (macOS)` runs format, lint, and test on macOS. macOS cannot
     cross-compile from Linux because the C dependencies need the Apple SDK, and the job
     is short.
2. Only Linux runs gates 4 and 5. `cargo deny` and `cargo machete` do not depend on the
   system. `cargo doc --no-deps` does not document private items, and the code behind
   `cfg(windows)` and `cfg(target_os = "macos")` is private.
3. The Windows cross job turns off debug info and gives `/DEBUG:NONE` to the linker. PDB
   files filled the disk of the Linux runner, and the archive does not use them.
4. Tests do not read paths directly from `env!("CARGO_MANIFEST_DIR")`,
   `env!("CARGO_BIN_EXE_<name>")`, or `env!("CARGO")`, because the build folder does not
   exist on the test host. They use the run-time helpers of `rv-testkit`:
   `workspace_root()`, the fixture functions, `bin_path()`, and `redact_example()`.
   `.config/nextest.toml` adds the `redact` example binary to the archive.

## Consequences

- Each pull request still runs the tests on Linux, macOS, and Windows (decision D7).
- The Windows test job needs no Rust build and no Rust toolchain on Windows.
- Each new test uses the run-time helpers of `rv-testkit` in place of build-time `env!`
  paths.
- `cargo-xwin` downloads the Microsoft CRT and Windows SDK (about 1 GB), and CI caches
  that download. The Microsoft license terms of these packages apply to each download.
  The owner accepted these terms on 2026-12-18. The other option was the target
  `x86_64-pc-windows-gnu` with the MinGW tools from Ubuntu. That target is not the target
  of the release.
