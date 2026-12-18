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

## Amendment: Bundled `Geist` and `Geist Mono` fonts (2026-12-18)

The window (`crates/rv-gui`) also bundles five static `.ttf` files from the
`vercel/geist-font` `v1.10.0` release archive (`geist-font-v1.10.0.zip`).
Those files use the SIL Open Font License 1.1 (`OFL-1.1`): `Geist-Regular.ttf`,
`Geist-Medium.ttf`, `Geist-SemiBold.ttf`, `GeistMono-Regular.ttf`, and
`GeistMono-Medium.ttf`.

The repository stores these files and `OFL.txt` in `crates/rv-gui/assets/fonts/`.
[docs/source.md](../source.md) records the project, the release archive, the tag commit
SHA, and the file list. `epaint_default_fonts` stays in the dependency graph so `egui`
keeps its default symbol fallbacks (`egui-icons`).

Because `OFL-1.1` applies to the font files only, it does not change the `MIT OR
Apache-2.0` license of Roku Vision. A headless build with `--no-default-features` does
not include `rv-gui` or any font files. `scripts/package.sh` copies `OFL.txt` into each
release package as `FONT-LICENSE-OFL-1.1.txt`. It goes into
`Roku Vision.app/Contents/Resources/` on macOS and into the root folder of the Windows
`.zip`.
