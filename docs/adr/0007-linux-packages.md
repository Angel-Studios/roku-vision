# ADR 0007: The Linux packages

**Status:** Accepted
**Date:** 2026-12-24

## Context

The program built and ran on Linux for development only. The owner asked for Linux
packages in each release: a `.tar.gz` and a `.deb`.

## Decision

1. `scripts/package.sh linux` makes the two packages for x86_64 with `tar` and `dpkg-deb`.
   As in ADR 0003, the repository uses no package tool.
2. The release job builds the program on Ubuntu 24.04. This system sets the minimum
   `glibc` version. It is also the oldest Ubuntu release with `libavcodec` 60.
3. The packages contain no FFmpeg. The program loads the library of the system
   (decision D3), and the `.deb` depends on `libavcodec` 60, 61, or 62.
4. The `.deb` also names the CA certificates and the libraries that the window loads at
   run time, because the program file does not name them. It reads the minimum `glibc` from the program file.
5. The release job installs the `.deb` and runs `roku-vision doctor`. A package with no
   usable decoder stops the release.
6. The support is best effort. No person examines each release on Linux.

## Consequences

- Ubuntu 22.04 and Debian 12 cannot use the packages.
- A new FFmpeg major version needs a change in `rv-decode` and in
  `packaging/linux/control.in`.
- A new window library version can load a different system library. Then
  `packaging/linux/control.in` needs a change.
- No package repository exists, so `apt upgrade` does not update the program.
