# ADR 0002: The font licenses of the window

**Status:** Accepted
**Date:** 2026-12-17. The owner accepted it on 2026-12-18, with the `ttf-parser`
advisory entry in `deny.toml`.

## Context

The window uses `egui` 0.38.1 (ADR 0001, decision 1). `egui` gets its default
fonts from the data crate `epaint_default_fonts`. That crate has the license
`(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0`, because it holds font files with
their own licenses. `deny.toml` permits only licenses that agree with `MIT OR Apache-2.0`,
so `cargo deny check` refuses the crate.

The two font licenses permit a font in a program with a different license. They apply to
the font files only. They do not apply to the code of the program.

## Decision

`deny.toml` gets one license exception for the crate `epaint_default_fonts`, with
`OFL-1.1` and `Ubuntu-font-1.0`. The list of permitted licenses stays the same. Each other
crate still needs a license from that list.

## Consequences

- The window has readable text on each system with no font from the system.
- The release package must keep the license notices of the fonts. The package script
  adds them.
- The owner can replace the default fonts with a font that has a permitted license. Then
  the exception goes out.
