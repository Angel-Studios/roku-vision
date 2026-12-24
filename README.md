# Roku Vision

Roku Vision is a Rust desktop program for macOS, Windows, and Linux. It shows a Roku Cloud
Emulator (RCE) device and controls it. The Linux packages have best-effort support.
Each user gives their own personal access token for RCE.

The program has four surfaces:

- A Devices window, and a window for each device with the device video and a remote
  panel.
- A shell command line for full use cases.
- A local HTTP API on the local computer.
- An MCP server on stdio for agents.

The Devices window stays open while the program runs. Click **Start** or **Attach** in
the device list to open a device in its own window. Each device window has a **Devices**
button that brings the Devices window to the front. **Show** in the device list brings
the window of that device to the front. A close of a device window closes its session
with the stop rules. When device windows are open, a close of the Devices window asks
first. Then it closes all windows.

In a device window, the `Sound on` / `Sound off` button and the volume control change only
the sound of that window. The option `open --mute` starts each device window with the
sound off, and the `V-`, `Mute`, and `V+` buttons send keys to the device.

The panel button on the status line hides the remote panel. Click it again to show the
panel at the same side. The `Remote:` button moves the panel to the right side, to the
left side, or hides it. The option `open --remote` sets the side at the start.

## Status

Version 0.1.0 has the four surfaces:

- The window (`roku-vision open`): the device video, the sound with a mute and a volume
  control, the remote panel, and the status line.
- The shell: the account, device, snapshot, control, log, and care commands.
- The local API of a session host (`roku-vision serve`, and each window session).
- The MCP server on stdio (`roku-vision mcp`).

Live checks on a test device passed for the control commands, the video receiver, the
stills, the engine session, the window, the session host, and the MCP server with an
agent. The owner heard the device sound in the window on macOS. No package of a release exists
yet. [docs/architecture.md](docs/architecture.md) gives the design, and
[docs/live-checks.md](docs/live-checks.md) tells how to run the live checks.

## Install on macOS

The package `roku-vision-<version>-macos-universal.dmg` is on the GitHub release page.
It runs on Apple silicon and on Intel, with macOS 11 or later.

1. Download `roku-vision-<version>-macos-universal.dmg` from the GitHub release page.
2. Open the `.dmg` file.
3. Drag `Roku Vision.app` to `Applications`.

The app has no signature with a developer identity and no notarization. Thus macOS stops
the first start of the app.

On macOS 15 and later:

1. Open `Roku Vision.app` one time.
2. Click **Done** in the warning window.
3. Open **System Settings > Privacy & Security**.
4. Click **Open Anyway** next to the message for Roku Vision.
5. Confirm with your password.

On macOS 14 and earlier:

1. Control-click `Roku Vision.app` in Finder.
2. Click **Open** in the menu.
3. Click **Open** in the dialog.

macOS can show a message that the app is damaged.

CAUTION: Run this command only for a package from the release page of this project.

Run this command to remove the download mark:

```sh
xattr -dr com.apple.quarantine "/Applications/Roku Vision.app"
```

The app holds the same program as the shell command. To use it from the shell, make a
link in a folder on your `PATH`.

1. Make `/usr/local/bin` if it does not exist.
2. Run this command to make the link:

   ```sh
   sudo ln -sf "/Applications/Roku Vision.app/Contents/MacOS/roku-vision" /usr/local/bin/roku-vision
   ```

3. Run `roku-vision version` to check the command.

macOS can show a key store prompt at the first token read after each new version. It asks
for the login keychain password because the app has no signature with a developer
identity. Click **Always Allow**. `RCE_TOKEN` and `--token-file` work with no key store.

## Install on Windows

The package `roku-vision-<version>-windows-x86_64.zip` is on the GitHub release page. It
runs on Windows 10 or 11 on `x64`. Windows on Arm runs it in emulation.

1. Download `roku-vision-<version>-windows-x86_64.zip` from the GitHub release page.
2. Extract the zip file into a folder, for example `%LOCALAPPDATA%\Programs\Roku Vision`.

The package holds two programs:

- `roku-vision.exe` is the shell command. It is a console program. It also opens the
  window.
- `roku-vision-window.exe` opens the window with no console window.

On the first start, SmartScreen can show "Windows protected your PC". SmartScreen shows
this message because the programs have no signature.

1. Click **More info**.
2. Click **Run anyway**.

To add the app to the Start menu:

1. Right-click `roku-vision-window.exe`.
2. Click **Pin to Start**.

To use the shell command from any folder:

1. Open **Settings > System > About > Advanced system settings > Environment Variables**.
2. Add the folder with `roku-vision.exe` to the `Path` variable of the user.
3. Open a new terminal.
4. Run `roku-vision version` to check the command.

The launcher `roku-vision-window.exe` writes the output of the program to
`%TEMP%\roku-vision-window.log`. Read this file when the window does not open.

## Install on Linux

The Linux packages have best-effort support: the automatic tests run on Linux, but no
person examines each release on it. Two packages are on the GitHub release page:

| Package | Use it for |
|---|---|
| `roku-vision_<version>_amd64.deb` | Ubuntu 24.04 or later, and Debian 13 or later |
| `roku-vision-<version>-linux-x86_64.tar.gz` | Other distributions |

### Requirements

| Requirement | Why |
|---|---|
| An x86_64 (Intel or AMD) processor | No package for Arm exists |
| `glibc` 2.39 or later | The program does not start with an older version |
| FFmpeg 6, 7, or 8 (`libavcodec.so.60`, `.61`, or `.62`) with an H.264 decoder | The device video and the stills |
| ALSA (`libasound.so.2`) | The program does not start without it |
| The CA certificates of the system (package `ca-certificates`) | The secure connection to RCE |
| A Wayland or X11 desktop, with a Vulkan or OpenGL driver | The window |
| A key store with the Secret Service interface, for example GNOME Keyring or KWallet | `roku-vision auth login` stores the token in it |

Ubuntu 22.04 and Debian 12 are too old for the packages.

The shell commands need no desktop. Without a key store, give the token with `RCE_TOKEN`
or `--token-file <path>`. The window also needs one of these to open.

### Install the `.deb` package

`apt` also installs the necessary libraries.

1. Download `roku-vision_<version>_amd64.deb` from the GitHub release page.
2. Open a terminal in the download folder.
3. Install the package. Keep the `./` before the file name:

   ```sh
   sudo apt install ./roku-vision_<version>_amd64.deb
   ```

4. Run `roku-vision doctor` to check the video decoder.
5. Start **Roku Vision** from the application menu, or run `roku-vision open`.

To install a new version, do the same steps with the new file. To remove the program, run
`sudo apt remove roku-vision`.

### Install the `.tar.gz` package

1. Install the libraries of the table above with the package manager of your
   distribution.
2. Download `roku-vision-<version>-linux-x86_64.tar.gz` from the GitHub release page.
3. Extract the file, and open the new folder:

   ```sh
   tar -xzf roku-vision-<version>-linux-x86_64.tar.gz
   cd roku-vision-<version>-linux-x86_64
   ```

4. Run `./roku-vision doctor` to check the video decoder.
5. Run `./roku-vision open` to start the window.

The program can run from any folder. To add the command and the menu entry for all users,
run these commands in the extracted folder:

```sh
sudo install -D -m 755 roku-vision /usr/local/bin/roku-vision
sudo install -D -m 644 roku-vision.desktop /usr/local/share/applications/roku-vision.desktop
sudo install -D -m 644 roku-vision.png /usr/local/share/icons/hicolor/256x256/apps/roku-vision.png
```

### If the program does not work on Linux

| Symptom | Correction |
|---|---|
| `GLIBC_2.39' not found` | The distribution is too old. Use a newer one, or [build from source](#build-and-test) |
| `libasound.so.2: cannot open shared object file` | Install the ALSA library |
| `doctor` reports no video decoder | Install FFmpeg 6, 7, or 8 with H.264 |
| `the key store of the operating system failed` | Start a key store, or use `RCE_TOKEN` or `--token-file` |
| `Failed to configure the TLS verifier` | Install the package `ca-certificates` |
| The window does not open | Install the Vulkan or OpenGL driver of your graphics card |

## Token

Each user gives their own personal access token. The program has no built-in token.

1. Make a personal access token in the **Tokens** tab of the RCE web UI.
2. Store the token in one of two ways:
   - Start the window (`Roku Vision.app`, `roku-vision-window.exe`, or `roku-vision open`).
     Then paste the token in the token screen.
   - Run `roku-vision auth login` in a shell. It reads the token with no echo.
3. Run `roku-vision auth status` to check the user, the organisation, and the expiry date.

The key store of the system keeps the token (macOS Keychain, Windows Credential Manager,
or the Secret Service on Linux). For one command, `RCE_TOKEN` or `--token-file <path>` gives the token. Both
sources come before the key store. No option accepts the token text as an argument.

The program warns 14 days before the token expires. Run `roku-vision auth logout` to
remove the stored token.

Set `ROKU_VISION_CONFIG_DIR`, `ROKU_VISION_STATE_DIR`, or `ROKU_VISION_DATA_DIR` to
change the default config, state, or data folder.

## Device set-up

The control commands, the ECP commands, and the sideload need these settings on the RCE
device. Do these steps one time. Then save a snapshot.

### Developer mode

No API call turns on developer mode. Turn it on from the device screen:

1. Start the device in the window with `roku-vision open <device>`.
2. On the remote panel or the keyboard, press **Home** three times.
3. Press **Up** two times.
4. Press **Right**, **Left**, **Right**, **Left**, **Right**.
5. Wait until the screen for developer settings opens.
6. Accept the agreement.
7. Set a developer password.
8. Let the device restart.

You can also send the same key sequence from the shell:

```sh
roku-vision key press Home Home Home Up Up Right Left Right Left Right
```

The sideload needs this developer password. Give it with `--dev-password-file` or with
`RCE_DEV_PASSWORD`.

### Control by mobile apps

ECP commands need network access on the device.

1. Open **Settings > System > Advanced system settings > Control by mobile apps > Network
   access**.
2. Select **Enabled** or **Permissive**.

Without this option, ECP commands get the exit code 9.

### Power save

The screen of the device can go black after a time with no input. Menu names can be
different on a different firmware.

1. Open **Settings > System > Power**.
2. Turn off **Auto power savings**, if the device shows this option.
3. Open **Settings > Theme > Screensaver > Change wait time**.
4. Select **Disabled**, if the device shows this option.

A key press wakes the device.

### Save the snapshot

Save a snapshot after the set-up so a later start keeps it.

1. Run `roku-vision snapshots create <device> dev-mode`. You can also click the
   **Snapshot** button in the window.
2. Use that snapshot on a later start:

   ```sh
   roku-vision open <device> --snapshot dev-mode
   ```

The default start uses the live snapshot, which is the last state of the device.

### Cost

A device costs money for each minute that it runs. The default maximum run time is 60
minutes. The program stops a device that it started when its device window closes. Run
`roku-vision reap` to list the runs that still run.

## Use with an agent (MCP)

Store your token with `roku-vision auth login` first. Then add this server entry to the
MCP configuration of your agent:

```json
{"mcpServers": {"roku-vision": {"command": "roku-vision", "args": ["mcp"]}}}
```

Account tools call RCE directly in the MCP process. The session tools start a session host
with an idle stop of 15 minutes and close it when the MCP server ends.

Each device minute costs money. Close the session with `session_close` when your work
ends.

No tool accepts the RCE token or the developer password. For sideload, pass
`--dev-password-file <path>` to `roku-vision mcp` or set `RCE_DEV_PASSWORD`.

## Build and test

Cargo reads the pinned Rust toolchain from [rust-toolchain.toml](rust-toolchain.toml).
Run [scripts/gates.sh](scripts/gates.sh) or its fast form from the repository root:

```sh
scripts/gates.sh
scripts/gates.sh --fast
```

The gate script needs `cargo-nextest`, `cargo-deny`, and `cargo-machete`. On Linux, the
video decoder tests need the FFmpeg libraries (`libavcodec` version 60 to 62). On Linux,
the window build also needs `cmake` and `libasound2-dev` because it compiles `libopus`
and links ALSA. On macOS, a build from source also needs `cmake`. Read
[AGENTS.md](AGENTS.md) for the project rules.

## Trademark

Roku is a trademark of Roku, Inc. Roku, Inc. does not make, support, or approve this
program. The program uses only the public RCE API.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed
as above, without any additional terms or conditions.
