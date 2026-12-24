# Roku Vision: architecture

Roku Vision is a Rust desktop program for macOS, Windows, and Linux. It shows a Roku Cloud
Emulator device and controls it. In this file, RCE means Roku Cloud Emulator. The
Linux packages have best-effort support ([ADR 0007](adr/0007-linux-packages.md)).

This file gives the facts, the decisions, and the rules of the first version (0.1.0). The
ADRs in `docs/adr/` record the decisions that came later. `docs/live-checks.md` tells how
to run the checks against a live device.

## 1. RCE facts

The public OpenAPI files are Core API 6.0.0 and Instance API 1.3.1. Between 2026-09-29
and today, Roku added one route (`GET /api/v1/usage/trial-status`) and one field
(`running_at`). Roku removed nothing.

| Topic | Fact | Source |
|---|---|---|
| Token | A personal access token from the **Tokens** tab of the RCE web UI. It is a JWT with an expiry date. It belongs to one user in one organisation. Each call sends `Authorization: Bearer <token>` | R2, L |
| Identity | `GET /api/v1/user/me` gives the ID of the user. A device that runs and each run record give `creator_id`, the user who started the run | R4 |
| Hosts | Core API: `https://api.rce.roku.com`. Instance API: `https://device.rce.roku.com/instance/{instance_uuid}` | R4 |
| Account | `GET /api/v1/user/me` gives the user, the organisation, and the limits. `GET /api/v1/usage/trial-status` gives the trial minutes | R4 |
| Devices | List, create (`tv` or `stb`), read, and update (name, note, properties). No route deletes a device | R4 |
| Start | `POST /api/v1/devices/{id}/start` needs `snapshot_id`, `firmware_version_id`, and `max_runtime`. The answer is `202`. The errors are `400`, `402`, `409`, `429`, and `503` | R4 |
| Stop | `POST /api/v1/devices/{id}/stop`. The answer is `202`. A `409` tells that a stop is in progress | R4, L |
| State | `shutdown`, `pending`, or `running`. `wss://api.rce.roku.com/api/v1/devices/{id}/ws` sends each change with a `state_version` | R4 |
| Runs | `GET /api/v1/devices/{id}/runs` gives each run: its times, its run time, and its status | R4 |
| Snapshots | List, create, update, and delete. Each device has one live snapshot and one base snapshot. A start from the base snapshot shows the guided set-up again. Roku deletes a named snapshot 180 days after its last use | R4 |
| Firmware | `GET /api/v1/firmwareVersions` gives an opaque ID and a display name, for example `v16.1.4 b1213` | R4 |
| Usage | `GET /api/v1/usage/user` and `/usage/owner` give billable minutes | R4 |
| Ready | After `running`, `GET /api/v0/utils/readyz` and `GET /api/v0/input/ready` tell when keys work | R4, L |
| Keys | `POST /api/v0/input/keypress\|keydown\|keyup/{key}`. A literal character has the prefix `Lit_` | R4 |
| ECP | `/api/v0/ports/8060/http/{path}` is a proxy to ECP. The device needs developer mode, and "Control by mobile apps" set to Enabled or Permissive. If not, the answer is `403` | R2 |
| Sideload | A `POST` to `plugin_install` with HTTP digest authentication (user `rokudev`) and the token in `X-Authorization`. The guide gives `/api/v0/ports/80/http/plugin_install`. The route `/sideload/plugin_install` also works in live runs. The answer is HTTP 200 for success and for failure | R2, L |
| Consoles | WebSocket bridges to the ports 8080, 8081, 8082, 8085, 8087, 9999, and 49152 to 65535. They accept binary frames only. The firmware log is a WebSocket also | R4 |
| Video | A Janus gateway at `/janus` sends WebRTC. The run record gives the mountpoint, the pin, the API secret, and the ICE servers. The video is H.264 Constrained Baseline, level 4.0, 1920 x 1080, at most 30 frames each second, with a keyframe each 30 frames. The sender ignores a keyframe request. The path uses a TURN relay | R4, L |
| Audio | Opus, 48 kHz, 2 channels, in the same WebRTC session | L |
| Still | No API route gives a still picture. A still comes from the decoded video | R4 |
| Developer mode | No API call turns it on. `POST /api/v0/xi/developer-settings-combo` only opens the screen | R4, L |
| Times | 20 s to 45 s from the start request to `running`. Then 10 s to 13 s until keys work. The first 20 s of video are black | L |
| Price | USD 0.00333333 for each device minute, thus USD 0.20 for each hour | R6 |
| Limits | The trial permits one device and 10 hours. `user/me` gives the limits of a paid account | R1, R4 |
| Terms | The license permits tests of your own apps. It forbids access for third parties | R7 |

## 2. Design decisions

| No. | Topic | Selection | Reason |
|---|---|---|---|
| 1 | Window toolkit | `eframe` and `egui` with the `wgpu` renderer | One Rust code base for macOS, Windows, and Linux. A video texture and a small button panel are simple in it |
| 2 | Video receive | A WebRTC receiver in Rust | It works with no window. Thus the shell, the API, and MCP can get a still. A live run proved the design |
| 3 | Video decode | The decoder of the host, behind a `VideoDecoder` trait: VideoToolbox on macOS, Media Foundation on Windows, and the FFmpeg library of the system on Linux | The vendor of the system holds the H.264 patent license. The program contains no H.264 decoder and gets none from a server |
| 4 | Audio | Opus decode and `cpal` output | The web viewer of Roku plays audio. The video path does not depend on audio |
| 5 | Rules | One engine crate holds each rule. Each surface calls the engine | Each surface then operates in the same way |
| 6 | Processes | A session host holds the session. The shell and MCP are clients of its local API | A person and an agent can use one session at the same time |
| 7 | Secrets | Each user gives their own token. The key store of the operating system holds it | No secret is in a config file or in a command argument. No user shares a token |
| 8 | Binary | One binary `roku-vision` with subcommands | One file to install. Windows gets a second small launcher with no console |

### 2.1 Why the program does not use a web view

A web view (Tauri) with the WebRTC of the browser needs less code for video and audio.
The owner did not select it (D2), for three reasons:

1. A still for an agent needs the decoded frames. In a web view, the frames stay in the
   page, and a session with no window is not possible.
2. The Linux web view (WebKitGTK) usually has WebRTC off. Thus the build host cannot run
   the video path in a test.
3. A Rust receiver already passed a live run.

### 2.2 The stack

| Function | Crate | Note |
|---|---|---|
| Async runtime | `tokio`, `tokio-util` | A cancel token and a task tracker own each task |
| HTTP and WebSocket client | `reqwest` with `rustls`, `tokio-tungstenite` | No system TLS library |
| WebRTC | `str0m` 0.26 and a TURN client | A spike compared it with the `webrtc` crate and selected `str0m` |
| H.264 decode | `objc2-video-toolbox` on macOS, `windows` (Media Foundation) on Windows, `libloading` for `libavcodec` on Linux | Section 3.5. The program contains no decoder code |
| Audio | `opus` 0.4 (libopus), `cpal` 0.18 | The window plays the sound |
| Window | `eframe`, `egui`, `egui-wgpu` 0.38 | They need Rust 1.95 or later |
| Shell grammar | `clap` 4 | With the `derive` and `env` features |
| Local API | `axum` 0.8, `utoipa` for the OpenAPI file | |
| MCP | `rmcp` 3 | The stdio transport |
| Key store | `keyring` 4 | macOS Keychain and Windows Credential Manager |
| Stills | `png` and a JPEG encoder | |
| Folders | `etcetera` 0.11 | Config, state, and data folders for each system. The crate `directories` is not used, because it needs `option-ext`, which has the license `MPL-2.0` |

The workspace pins each version. `cargo deny` permits only licenses that agree with
`MIT OR Apache-2.0`.

## 3. Architecture

### 3.1 The parts

```text
 window ----> rv-gui ---+
 shell -----> CLI ------+--> rv-engine --+--> rce-client --> RCE Core API
 HTTP ------> rv-api ---+                |               --> RCE Instance API
 agent --> rv-mcp --> rv-api client      +--> rce-media  --> Janus and TURN
                                         +--> rv-decode  --> frames, stills, sound
```

| Crate | Content | Depends on |
|---|---|---|
| `rce-client` | The Core API and Instance API client: HTTP, WebSocket, wire types, the error map, the selection rules, digest authentication, and the `Secret` type | No workspace crate |
| `rce-media` | Janus signaling, the TURN client, the WebRTC stack, H.264 access units, and Opus packets | No workspace crate |
| `rv-decode` | The `VideoDecoder` trait, the three host decoder backends, the color convert, PNG and JPEG stills, and the Opus decode | No workspace crate |
| `rv-engine` | The account operations, the session actor, the rules of section 3.3, the timers, the key queue, and the log buffers | The three crates above |
| `rv-api` | The local HTTP API server, its typed client, and the instance files | `rv-engine` (the server only) |
| `rv-mcp` | The MCP tools | `rv-api` (the client), `rv-engine` |
| `rv-gui` | The Devices window and the device windows | `rv-engine` |
| `roku-vision` | The binary: the `clap` grammar and the composition | Each crate |
| `rv-testkit` | Stand-ins for the Core API, the Instance API, Janus, and TURN, with recorded data | Tests only |

The layer rules:

1. Only `rv-engine` starts or stops a device.
2. A surface adds no rule. It changes its input to engine operations.
3. `rce-client` and `rce-media` do not know the engine or a surface.
4. The feature `gui` of the binary is on by default. A build without it has no window and
   no `wgpu`.
5. Each crate has `#![forbid(unsafe_code)]`. The one exception is `rv-decode`, because a
   host decoder is a C or COM interface. There, each `unsafe` block has a `SAFETY` comment.

### 3.2 The processes

A session host is a process that holds sessions. `roku-vision open` is a host with
windows. It holds one session for each device window
([ADR 0005](adr/0005-window-for-each-device.md)). `roku-vision serve` is a host with no
window, and it holds one session. A host serves the local API on `127.0.0.1` and writes
an instance file for each session.

A client is a shell command or `roku-vision mcp`. A client reads the instance file and
calls the local API. The instance file is `instances/<device id>.json` in the state
folder. It holds the process ID, the device, the API address, and the API token. Only the
user can read the file.

When no host runs, a command still works:

| Command type | Behavior with no host |
|---|---|
| Account commands (`devices`, `snapshots`, `firmware`, `usage`) | The command calls RCE through the engine in its own process |
| Control commands (`key`, `text`, `app`, `ecp`, `sideload`, `logs`) | The command calls the instance of a device that runs |
| `screenshot` | The command opens the video for 3 s to 6 s, saves one frame, and closes |
| `mcp` | The MCP server starts a host when a tool needs a session |

The Devices window of `open` shows the token screen and the device list. It stays open
while the process runs. Each device window shows one session, and has a **Devices**
button that brings the Devices window to the front. Thus one `open` host can hold two
devices, each device in its own window. Two `serve` hosts serve two devices.

### 3.3 The session

The session has these states:

| State | Condition |
|---|---|
| `Starting` | The engine sent the start request. The device status is `pending` |
| `Booting` | The device status is `running`. The instance does not accept keys yet |
| `Ready` | `readyz` and `input/ready` pass. Keys work. The video connects at the same time |
| `Stopping` | The engine sent the stop request |
| `Stopped` | The device status is `shutdown`. The run record gives the proof |
| `Failed` | A step failed. The state holds the cause |

The video has its own state: `Off`, `Connecting`, `Live`, `Retry`, or `Failed`. A video
failure does not stop the session, because keys still work.

If the device already runs, the engine attaches to it and sends no start.

Each user has their own token, but the devices belong to the organisation. Thus one user
can see a run of a different user. The engine reads the user ID from
`GET /api/v1/user/me` and compares it with `creator_id` of the run. Each run is in one of
three classes:

| Class | Definition | At the exit of the host |
|---|---|---|
| Owned run | This host started the run. The engine recorded its run ID | The host stops it |
| User run | The same user started the run in a different program, for example in the web UI | The host leaves it. `reap` lists it |
| Foreign run | A different user started the run | The host leaves it |

The session rules:

1. Each start sends `max_runtime`.
2. A stop compares the run ID first.
3. At exit, the engine stops only an owned run.
4. An explicit stop command can stop a user run. For a foreign run, it also needs
   `--force`.
5. An attach to a foreign run needs an approval: a question in the window, or the option
   `--allow-foreign`.
6. A read gets one more try after a server error, a timeout, or a connection error before
   an answer. A start and a stop get no second try.
7. A start from the base snapshot needs an explicit option.
8. A start or a stop of a protected device needs an explicit option. The protect list is
   a list of name patterns in the config. It is empty by default (D6).
9. The state WebSocket gives the state changes. A poll is the fallback.

### 3.4 The video path

```text
Janus WebSocket and TURN relay --> WebRTC (RTP) --> H.264 access units --> decoder thread
                                                                              |
                                                   newest frame <-------------+
                                                    |        |
                                          window texture    still (PNG, JPEG)
```

- The receiver is new code. Its base is the Janus protocol, the RFCs, and the facts of
  section 1.
- Janus needs the token at the WebSocket, the API secret in each message, and the pin at
  `watch`.
- The TURN client tries UDP port 3478 first, then TLS on TCP port 443.
- The assembler puts the RTP packets together into access units. It asks for a lost
  packet again (NACK).
- The decoder runs on its own thread and keeps only the newest frame. A slow consumer
  loses frames. It does not add delay.
- After a damaged frame, the decoder waits for the next keyframe. That takes 1.7 s at
  most.
- If the receiver fails, the engine connects again. The delay between two tries goes
  from 1 s up to 30 s.
- The window sends each frame to the GPU as one texture. A YUV shader is a later option
  for more speed.
- The option `--no-video` makes a session with no Janus connection.

### 3.5 The decoder

The program uses the H.264 decoder of the host (D3). It contains no decoder, and it gets
none from a server. The vendor of the system holds the patent license.

| System | Decoder | Interface | Output |
|---|---|---|---|
| macOS | VideoToolbox (`VTDecompressionSession`) | `objc2-video-toolbox`, `objc2-core-media`, `objc2-core-video` | NV12 or BGRA pixel buffer |
| Windows | The H.264 decoder transform of Media Foundation | The `windows` crate | NV12 sample |
| Linux | `libavcodec` of the system FFmpeg, loaded at run time | `libloading`, with a small hand-written interface | YUV 4:2:0 frame |

- Each backend gets Annex-B access units and gives frames in one common type. The color
  convert to RGBA is common code.
- VideoToolbox needs the AVCC form: the backend makes the format description from the
  SPS and the PPS, and changes each start code to a length.
- Each backend asks for low delay and for no frame reorder. The stream has no B-frames.
- The macOS and Windows decoders use the GPU when it is available. They also work with
  no window.
- The Linux backend uses the FFmpeg library of the system. It supports the `libavcodec` versions 60 to
  62 and uses only functions and fields that are the same in these versions.
- With no decoder, the session has no video and no still. Keys and each control command
  still work. `doctor` reports the decoder and its version.
- The decode test of each backend runs only on its own system. Thus CI is the first
  place that runs the macOS and the Windows backend.

### 3.6 The audio path

The offer of Janus has an Opus line. The receiver accepts it, and `rv-decode` decodes
each packet. A buffer of about 80 ms feeds `cpal`. The window has a mute button and a
volume control. A host with no window opens no audio device. The first version has no
logic that aligns audio with video, because the two paths have almost no delay.

### 3.7 The input path

- One queue for each session keeps the key order. The engine sends one request at a time.
- A press sends `keydown`, and a release sends `keyup`. Thus a held key works.
- When a device window loses focus, it sends `keyup` for each held key.
- Each text character becomes `Lit_<character>` with URL encoding.

The keyboard map of the window agrees with the web viewer of Roku:

| Keyboard | Roku key |
|---|---|
| Arrow keys | `Up`, `Down`, `Left`, `Right` |
| Enter | `Select` |
| Esc | `Back` |
| Home | `Home` |
| Backspace | `Backspace` |
| A character key | `Lit_<character>` |
| Paste | The clipboard text, one `Lit_` key for each character |

Each other remote key has a button on the panel. It also has a shortcut with Ctrl or
Cmd. The config file can change the map.

### 3.8 The secrets

Each user gives their own token. The rules for the token:

- The first start of the window asks for the token. `auth login` reads it from a prompt
  with no echo, or from stdin.
- The program reads `GET /api/v1/user/me` as a check. Then it stores the token in the key
  store of that user.
- For one command, the token can also come from `--token-file` or from the variable
  `RCE_TOKEN`. These two sources come before the key store.
- No option accepts the token text as an argument, because a process list shows
  arguments.
- The program sends the token only to `api.rce.roku.com` and `device.rce.roku.com`. It
  follows no redirect to a different host.
- No route of the local API and no MCP tool gives or accepts the token.
- `auth status` shows the user, the organisation, and the expiry date. It never shows the
  token.
- A token belongs to one user in one organisation. A user with two organisations uses
  two profiles (`--profile <name>`).
- The program reads the `exp` claim of the token. It warns 14 days before the expiry.

The rules for the other secrets:

- The sideload needs the developer password of the device. It comes from
  `--dev-password-file`, the variable `RCE_DEV_PASSWORD`, or a key store entry for the
  device.
- The `Secret` type has no readable `Debug` text. A log cannot show a token, a Janus pin,
  or a TURN credential.
- No test file and no recorded data in the repository holds a real secret or a real
  account name.

### 3.9 The cost and the stop rules

- The default `max_runtime` is 60 minutes (D5). The engine refuses a value above the
  account limit `max_project_runtime`.
- The default snapshot is the live snapshot, which is the last state of the device (D5).
- At exit, the host stops an owned run (D5). The option `--keep-running` prevents that.
  The host never stops a run that it attached to.
- After the stop request, the host waits for `shutdown` for 60 s at most. Then it reads
  the run record and shows the run time and the cost.
- A journal file records each owned run. At the next start, the program tells the user
  about an owned run that still runs.
- The command `reap` lists each run of the user that still runs. It reads the API and the
  journal. It stops the runs after an approval.
- The idle stop ends a session after a set time with no input. It is off for `open`. It
  is 15 minutes for a host that MCP started.
- The status line shows the run time, the time that stays until `max_runtime`, and the
  cost.
- The window warns 5 minutes before `max_runtime`. RCE has no route that adds time.

## 4. The source rule

Roku Vision is public (D1). These rules apply to each change:

1. No code, no test, and no recorded data comes from a private repository.
2. A design uses only public documents and the facts of section 1: the
   OpenAPI files, the Roku guides, the Janus protocol, and the RFCs for STUN, TURN, RTP,
   and HTTP digest authentication.
3. Roku Vision makes its own recorded data in the live checks. Before a commit, a tool
   removes each secret, each account name, and each device serial number.
4. Code from a public project keeps its license notice. `docs/source.md` records the
   project and the commit.
5. No file in the repository names a private host, a private device, or a private
   repository.

## 5. Tests and gates

| Level | Content |
|---|---|
| Unit | The wire types, the selection rules, the error map, digest authentication, the key map, and the state machine |
| Stand-in | A full session in one process: start, ready, video replay, keys, sideload, stop, and proof |
| Decoder | A recorded clip decodes to the expected frames, in each backend on its own system. The compare permits a small difference between decoders |
| Shell | `assert_cmd` runs each command against the stand-in. The tests examine the JSON and the exit code |
| API and MCP | Each route and each tool has a test. An `rmcp` client drives the MCP tests |
| Window | The key map and the view state are pure functions with tests. The tests draw no window |
| Live check | A script starts the test device, gets a still, sends a key, installs a package, stops, and reads the proof. It also makes the recorded data (D9) |

No automatic test calls Roku. The repository has no token as a CI secret.

The test level of each system (D7):

| System | Automatic gates | Manual check |
|---|---|---|
| Linux | Each pull request, on a hosted GitHub runner | The build host |
| macOS | Each pull request, on a hosted GitHub runner | The Mac test host of the owner, for the window, the decoder, and the sound |
| Windows | Each pull request, on a hosted GitHub runner | None. The owner accepts the result of the automatic gates |

The Linux gates need the FFmpeg libraries (`libavcodec`, version 60 to 62). The CI job
and each Linux test container install the package first. Without the libraries, the
Linux decode tests fail. They do not skip.

The gates are in `scripts/gates.sh`, with a `--fast` form for the inner loop:

1. `cargo fmt --all --check`
2. `cargo clippy --workspace --all-targets --locked -- -D warnings`
3. `cargo nextest run --workspace --locked`
4. `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
5. `cargo deny check` and `cargo machete`

In CI (`.github/workflows/ci.yml`), four jobs run these gates (see
[ADR 0004](adr/0004-windows-tests-cross-build.md)). `Gates (Linux)` runs all five gates
on Linux. `Build the Windows tests (Linux)` cross-compiles the `x86_64-pc-windows-msvc`
test binaries with `cargo-xwin`, packs a nextest archive, and runs Windows `clippy`.
`Test (Windows)` runs that archive on Windows with `cargo-nextest` and needs no Rust
toolchain. `Gates 1 to 3 (macOS)` runs format, lint, and test on macOS.

A test binary from an archive runs on a host where the build folder does not exist. Do not
read a path from `env!("CARGO_MANIFEST_DIR")`, `env!("CARGO_BIN_EXE_<name>")`, or
`env!("CARGO")` directly in a test. Use the run-time helpers of `rv-testkit`:
`workspace_root()`, the fixture functions, `bin_path()`, and `redact_example()`.

CAUTION: Run each long build or test under `nice` and `timeout`, with at most 16 jobs on
a shared build host.

The repository pins one Rust version in `rust-toolchain.toml`. A file `AGENTS.md` holds
the project rules: the ASD-STE100 language, no AI attribution, the gates, and the source
rule of section 4.

## 6. Package and release

| System | Package | Note |
|---|---|---|
| macOS | `Roku Vision.app` for Apple silicon and Intel, in a `.dmg` or a `.zip` | No signature at first (D8). The README gives the approval step of macOS |
| Windows | `roku-vision.exe` and the window launcher, in a `.zip` | No signature at first (D8) |
| Linux | `roku-vision` for x86_64, in a `.tar.gz` and a `.deb` | Best-effort support. The packages contain no FFmpeg ([ADR 0007](adr/0007-linux-packages.md)) |

To make a release, start the workflow `Tag release` on `main`:

```sh
gh workflow run tag-release.yml --ref main
```

1. The workflow runs `scripts/tag-release.sh`. The script makes the tag
   `v<year>.<week>.<patch>` for the newest commit of `main`, for example `v26.52.0`.
2. The workflow starts `release.yml` for that tag.
3. `release.yml` builds the packages with the version of the tag.
4. `release.yml` publishes a GitHub release with the packages and `SHA256SUMS.txt`.

If a release build fails, start the failed jobs again. If `main` did not change, you can
also start `Tag release` again, because it uses the tag of the commit again.
`scripts/tag-release.sh --dry-run` prints the next tag and changes nothing.

The version in `Cargo.toml` applies to development builds only.
[ADR 0003](adr/0003-package-script-and-launcher.md) records the package script and the
window launcher. [ADR 0006](adr/0006-release-tag.md) records the release tag.

## 7. Risks

| No. | Risk | Answer |
|---|---|---|
| R1 | A device stays on and costs money | `max_runtime` on each start, the stop at exit, the journal with `reap`, and the idle stop |
| R2 | A network blocks UDP port 3478, and no video comes | TURN on TLS port 443 is the fallback. Live check 2 passed on UDP and on TLS. `doctor` reports the two paths |
| R3 | RCE is a pilot, and its API can change | The decode ignores unknown fields. A scheduled job compares the public OpenAPI files with the stored copies. In 11 weeks, Roku added only one route and one field |
| R4 | A host decoder is absent: a Windows edition with no media features, a hosted CI runner with no Media Foundation, or a Linux host with no FFmpeg | The CI runs on each hosted runner. `doctor` names the absent part and the fix. The session still works with no video |
| R5 | One part of the stack fails on one system (`wgpu`, the crypto build of the WebRTC stack, `cpal`) | A spike proved the stack on each system. `eframe` has the `glow` renderer as a fallback |
| R6 | The sideload route changes | The route is a config value. The client tries the route of the guide first. After a `404`, it tries `/sideload/plugin_install` |
| R7 | The device screen goes black after a time with no input | The set-up text tells the user to turn off the power save option. A key press wakes the device. The function of the "Wake Device" button of the web UI is not known |
| R8 | A user stops or disturbs a run of a different user, or a CI device | The run classes of section 3.3, and the protect list |
| R9 | The Roku terms | The program uses only documented routes. The local API accepts only the local computer. Roku says that it supports only its web remote |
| R10 | macOS shows a key store prompt for each new build with no signature | `RCE_TOKEN` and `--token-file` work with no key store. A signature is a later item |
| R11 | The frame copy to the GPU is slow on a weak computer | The YUV shader (later item) |
| R12 | `creator_id` of a run does not agree with the user ID of `user/me` | Live check 1 examines it. The fallback is the journal, and `creator_username` of the run record |
| R13 | The new receiver is more work than a copy of proven code | A spike selected the stack with the least new code. Live check 2 passes on each TURN transport |
| R14 | No person examines the window on Windows, and the build host cannot run the macOS or Windows decoder | The owner accepts this for Windows. The automatic gates run each backend on its own system for each pull request. The Mac test host gives the live check |
| R15 | The name has the word "Roku", which is a trademark | The README tells that Roku, Inc. does not make or support the program. The owner can change the name |
| R16 | The decoder backends are `unsafe` platform code | The code stays in one crate with a small interface. Each backend has a decode test, and a test with damaged input |

## 8. Owner decisions

The owner made these decisions on 2026-12-17.

| ID | Decision | Answer |
|---|---|---|
| D0 | The token | Each user gives their own token |
| D1 | The repository and the code reuse | A public repository with the license `MIT OR Apache-2.0`. No code from a private project. The code is new, from the facts only |
| D2 | The window stack | `egui` with `wgpu`, and a WebRTC receiver in Rust |
| D3 | The H.264 decoder | The decoder of the host: VideoToolbox, Media Foundation, and the system FFmpeg library on Linux. The owner refused the Cisco binary because of its terms |
| D4 | Audio in the first version | Yes |
| D5 | The start defaults | The live snapshot, 60 minutes, and a stop at exit for an owned run |
| D6 | The protected devices | A config list of name patterns. The program has an empty default |
| D7 | The gates and the manual checks | Hosted GitHub runners for Linux, macOS, and Windows. The Mac test host of the owner for the manual Mac checks. No manual check on Windows |
| D8 | The signatures | No signature at first |
| D9 | The live checks | The owner supplies a token and a test device with developer mode on. Their details stay out of the repository |

The owner made these decisions on 2026-12-18:

- The MCP server closes each `serve` host that it started, and keeps a window host open.
  The use of a host with a run of a different user needs `allow_foreign`.
- The font license exception of [ADR 0002](adr/0002-window-font-licenses.md), and the
  `ttf-parser` advisory entry in `deny.toml`.
- The macOS bundle identifier is `com.angel.roku-vision`. The first version is 0.1.0.
- The Keychain check of risk R10 is not necessary, because the app works on the Mac.
- The Microsoft license terms of the CRT and Windows SDK packages, which `cargo-xwin`
  downloads for the Windows test build of [ADR 0004](adr/0004-windows-tests-cross-build.md).

The owner made these decisions on 2026-12-24 ([ADR 0006](adr/0006-release-tag.md)):

- A release has a date version, for example `26.52.0`. The version 0.1.0 stays the
  development version in `Cargo.toml`.
- The release build publishes the GitHub release immediately, with no draft.
- Each release has a `.tar.gz` and a `.deb` for Linux ([ADR 0007](adr/0007-linux-packages.md)).

## 9. Later items

1. Local proxies for other Roku tools: ECP, the installer, and the console ports. Then
   the BrightScript extension of VS Code and `roku-deploy` work with an RCE device.
2. Decode with no copy from the GPU to the CPU, for a lower processor load.
3. A video record to a file. The H.264 stream needs no new encode.
4. A wait for text in the picture (OCR).
5. MCP on HTTP from the session host.
6. A YUV shader in the window.
7. Code signatures, an installer for Windows, and an automatic update.
8. One window with more than one device.
9. Deferred viewports for the device windows, if many windows give too much load on the
   GPU ([ADR 0005](adr/0005-window-for-each-device.md)).

## 10. Sources

| ID | Source |
|---|---|
| R1 | Roku Cloud Emulator User's Guide, <https://developer.roku.com/dev/docs/rce> (changed 2026-11-19) |
| R2 | RCE API reference, <https://developer.roku.com/dev/docs/rce-api-guide> (changed 2026-10-14) |
| R4 | The OpenAPI files: <https://docs.rce.roku.com/core-api/openapi.json> (6.0.0) and <https://docs.rce.roku.com/instance-api/openapi.json> (1.3.1), read on 2026-12-17 |
| R6 | AWS Marketplace, "Roku Cloud Emulator", <https://aws.amazon.com/marketplace/pp/prodview-2tgxu23jpyueq> |
| R7 | The EULA on the AWS Marketplace page. Not read again on 2026-12-17 |
| R8 | RCE release notes, <https://developer.roku.com/dev/docs/rce-release-notes> (changed 2026-11-19) |
| CL | The binary license of Cisco for OpenH264, version 1.0, <https://www.openh264.org/BINARY_LICENSE.txt>, read on 2026-12-17. The owner refused it (D3) |
| L | Live runs of the owner on RCE, 2026-10 to 2026-12 |

A Roku guide page is available as Markdown: add `.md` to its URL.
