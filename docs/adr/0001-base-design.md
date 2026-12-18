# ADR 0001: The base design

**Status:** Accepted
**Date:** 2026-12-17

## Context

Roku Vision is a public Rust desktop program for macOS and Windows with the license
`MIT OR Apache-2.0`. It shows a Roku Cloud Emulator (RCE) device and controls it through
four surfaces: a window, a shell, a local HTTP API, and an MCP server. The program also
builds and runs on Linux, because the build host and the test container are Linux. The
owner made the base decisions of [docs/architecture.md](../architecture.md) section 8 on
2026-12-17.

## Decisions

| No. | Topic | Decision | Reason |
|---|---|---|---|
| 1 | Window toolkit | `eframe` and `egui` with the `wgpu` renderer | One Rust code base for macOS, Windows, and Linux; simple video texture and button panel |
| 2 | Video receive | A WebRTC receiver in Rust | Works with no window, so shell, API, and MCP get stills; a live run proved the design |
| 3 | Video decode | Host decoder behind `VideoDecoder`: VideoToolbox (macOS), Media Foundation (Windows), system FFmpeg `libavcodec` (Linux) | System vendor holds the H.264 patent license; program holds no decoder and gets none from a server |
| 4 | Audio | Opus decode and `cpal` output in the last feature chunk | Matches the web viewer of Roku; video path does not depend on audio |
| 5 | Rules | One engine crate (`rv-engine`) holds each rule; each surface calls it | Each surface operates in the same way |
| 6 | Processes | One session host holds the session; shell and MCP call its local API | A person and an agent use one session at the same time |
| 7 | Secrets | Each user gives their own token; the key store of the operating system holds it | No secret in a config file or command argument; no shared token |
| 8 | Binary | One binary `roku-vision` with subcommands, plus a Windows launcher with no console | One file to install; Windows gets a small launcher with no console |

## Crates and layer rules

The workspace has nine crates:

| Crate | Content |
|---|---|
| `rce-client` | Core API and Instance API client: HTTP, WebSocket, wire types, error map, selection rules, digest authentication, and `Secret` |
| `rce-media` | Janus signaling, TURN client, WebRTC stack, H.264 access units, and Opus packets |
| `rv-decode` | `VideoDecoder` trait, three host decoder backends, color convert, PNG and JPEG stills, and Opus decode |
| `rv-engine` | Account operations, session actor, session rules, timers, key queue, and log buffers |
| `rv-api` | Local HTTP API server, typed client, and instance files |
| `rv-mcp` | MCP tools on stdio |
| `rv-gui` | Window views, video display, and remote panel |
| `roku-vision` | Binary with the `clap` grammar and crate composition |
| `rv-testkit` | Stand-ins for Core API, Instance API, Janus, and TURN, with recorded data for tests |

The five layer rules are:

1. Only `rv-engine` starts or stops a device.
2. A surface adds no rule. It changes its input to engine operations.
3. `rce-client`, `rce-media`, and `rv-decode` depend on no workspace crate. They do not
   know the engine or a surface.
4. The feature `gui` of `roku-vision` is on by default. A build without it has no window
   and no `wgpu`.
5. Each crate has `#![forbid(unsafe_code)]`, except `rv-decode`. In `rv-decode`, each
   `unsafe` block has a `SAFETY` comment.

## Owner decisions

| ID | Decision | Answer |
|---|---|---|
| D0 | The token | Each user gives their own token. |
| D1 | Repository and code reuse | Public repository with the license `MIT OR Apache-2.0`. No code from a private project. New code only, from the facts. |
| D2 | Window stack | `egui` with `wgpu`, and a WebRTC receiver in Rust. |
| D3 | H.264 decoder | Host decoder: VideoToolbox, Media Foundation, and the system FFmpeg library on Linux. The owner refused the Cisco binary because of its terms. |
| D4 | Audio in the first version | Yes. |
| D5 | Start defaults | Live snapshot, 60 minutes maximum run time, and a stop at exit for an owned run. |
| D6 | Protected devices | Config list of name patterns, empty by default. |
| D7 | Gates and manual checks | Hosted GitHub runners for Linux, macOS, and Windows; manual checks on a Mac test host of the owner; no manual check on Windows. |
| D8 | Signatures | No code signature at first. |
| D9 | Live checks | The owner supplies a token and a test device with developer mode on; their details stay out of the repository. |

## Refused options

- **A web view (Tauri) with browser WebRTC (D2):** The owner refused a web view for three
  reasons. First, a still for an agent needs decoded frames. In a web view, frames stay in
  the page, and a session with no window is not possible. Second, the Linux web view
  (WebKitGTK) usually has WebRTC off, so the build host cannot test the video path. Third,
  a Rust receiver already passed a live run.
- **The OpenH264 binary of Cisco (D3):** The owner did not accept the license terms of the
  Cisco binary.
- **A shared or built-in token (D0):** Each user gives their own personal access token for
  RCE. The program holds no shared token and no built-in token.

## Consequences

- The program holds no H.264 decoder and gets none from a server. A host with no decoder
  has no video and no stills, but keys and control commands still work.
- `rv-decode` is the one workspace crate that permits `unsafe` code. Each `unsafe` block
  needs a `SAFETY` comment.
- Each host decoder runs only on its own system. CI is the first place that tests the
  macOS and Windows decoders.
- Linux CI and Linux test containers need the FFmpeg libraries (`libavcodec` version 60 to
  62). Without those libraries, the Linux decode tests fail.
- Windows gets only the automatic CI gates, with no manual check.
- Each surface calls `rv-engine`, so the window, the shell, the local API, and MCP apply
  the same rules.
- The source rule forbids code, tests, and recorded data from a private project. All code
  in this repository is new or comes from a public project with a record in
  [docs/source.md](../source.md).

## References

- [docs/architecture.md section 2: Design decisions](../architecture.md#2-design-decisions)
- [docs/architecture.md section 3: Architecture](../architecture.md#3-architecture)
- [docs/architecture.md section 8: Owner decisions](../architecture.md#8-owner-decisions)
