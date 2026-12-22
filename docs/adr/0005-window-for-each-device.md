# ADR 0005: One window for each device, and a Devices window that stays open

**Status:** Proposed
**Date:** 2026-12-21

## Context

Version 0.1.0 shows one window in each process. The window starts with the device list.
When the user opens a device, the same window shows that device. The device list comes
back only after the session ends.

Section 3.2 of [the architecture](../architecture.md) tells that two devices need two
hosts. Thus a second device needs a second `roku-vision open` command in a shell. Later
item 8 of section 9 asks for one window with more than one device. This record does not
change that item.

The owner wants two functions:

1. Two or more RCE devices at the same time, each device in its own window.
2. A Devices window that the user can always get to. The user can then start one more
   device at any time.

The owner selected these answers on 2026-12-21:

- One process holds all windows. The other option was one process for each device
  window.
- When device windows are open, a close of the Devices window asks first. Then it closes
  all windows.
- `roku-vision open <device>` also opens the Devices window.

## Terms

| Term | Definition |
|---|---|
| Process | One run of the program `roku-vision`, with one process ID |
| Devices window | The window with the token screen and the device list |
| Device window | A window that shows one session |

## Decision

1. One process holds the Devices window and each device window. Each device window is
   a native window. `egui` shows it as an immediate viewport.
2. The Devices window is the root viewport. It is open while the process runs.
   `roku-vision open` with no device shows only the Devices window.
   `roku-vision open <device>` shows the Devices window and the device window in front.
3. The process has a maximum of one device window for each device. An open of a device
   that has a window brings that window to the front.
4. Each device window holds its own session, video, sound, keys, dialogs, and messages.
   The keys and the dropped files go to the device of the window with the focus.
5. Each device window has a **Devices** button. The button brings the Devices window to
   the front, also when the Devices window is minimized.
6. A close of a device window closes its session with the stop rules of section 3.9.
   The window goes away at once. The session closes in the background. The Devices
   window then shows the run time and the cost.
7. When no device window is open, a close of the Devices window ends the process, as in
   0.1.0. When device windows are open, a dialog lists the devices and the runs that
   stop. The user confirms, and then all windows close and the process ends.
8. The engine journal permits two sessions in one process (section "The journal").

The other option was one process for each device window. The Devices window then starts
`roku-vision open <device>` for each device. The owner did not select it, for three
reasons:

1. macOS shows one Dock icon for each process.
2. A device window cannot show the Devices window without messages between processes.
3. Each process reads the token again, and the key store can ask for a password again.

## Design

### The windows

The root viewport draws the Devices window. In the same frame, it calls
`show_viewport_immediate` one time for each device window. The ID of each viewport comes
from the device ID. `eframe` 0.38 runs a child viewport also when the root window is
minimized or hidden. It then sleeps 10 ms after each root frame. This sleep permits 30
video frames each second.

`egui_kittest` puts each child viewport into the root as an embedded window. Thus one
test harness can show the Devices window and two device windows.

### The state

`RvApp` keeps the account, the token screen, the device list, the dialogs of the device
list, and a list of device windows. The dialogs of the device list are "new device",
"start", and "approval".

A new type `DeviceWindow` keeps the state of one session. In 0.1.0, `RvApp` kept this
state:

- The session, the stats, and the message line.
- The video texture and the frame feeder.
- The sound output and its control.
- The input worker and the key translator.
- The side of the remote panel, and the last side that showed the panel.
- The dialogs "sideload", "snapshot", and "stop".

### The messages

Each controller result for a session holds the device ID. `RvApp` gives the result to
the device window of that device. A session can open after the user closes its window.
Then `RvApp` closes that session at once with the stop rules of section 3.9.

### Open and close

- **Start** or **Attach** in the device list makes a device window in the state
  "opens". Then the controller opens the session.
- A device window that closes sends its session to the controller. The controller closes
  the session and sends the close result to the Devices window.
- A signal closes each session that is open, as `open` does in 0.1.0 for one session.
- Each controller result holds a window tag: the device ID and the ID of the open. Only
  the window with that tag gets the result. Thus the result of an old open of a device
  does not go to a new window of the same device.
- An open can end after the exit. Thus the controller keeps a record of each session that
  an open made. At exit and after a signal, `open` waits for each open in progress, for a
  maximum of 120 seconds. Then it closes each session of the record that it did not close.
  A second signal stops the wait.
- At exit and after a signal, `open` closes each known session at once. It waits for the
  opens at the same time. Only one path closes the sessions: the path that starts the
  close first. If the signal path starts first, the main thread waits for it.

### The local API

`WindowHosts` already starts one local API task and writes one instance file for each
session. Each task ends when its session ends. Thus this change does not change the local
API. A device with a host in a different process still opens in a window with no local
API, as in 0.1.0.

### The journal

`Journal::record` and `Journal::remove` read the file, change the list, and write the
file again. They use no lock. The name of the temporary file holds only the process ID.
Thus two sessions in one process can lose an entry, or can write the same temporary file.

`Journal` gets a lock for the process around each read and write. The temporary file name
also gets a counter. The race between two processes stays as in 0.1.0.

### The command line

`open <device>` gives these options to the first device window: `--window`,
`--position`, `--always-on-top`, `--script`, `--stats`, and the first actions
(`--sideload`, `--launch`, `--press`, `--type`). With no device, `--window`,
`--position`, and `--always-on-top` apply to the Devices window, as in 0.1.0.

`--remote` and `--mute` apply to each device window.

### The JSON output

`open --json` keeps the field `close`. It holds the close result of the first device
window. The `live-check-window.sh` script reads this field. A new field `closes` holds the
close result of each device window, in the sequence of the close.

## Tasks

Each task has one concern and one commit. Each task passes `scripts/gates.sh --fast`
before the next task starts. Task 10 passes all five gates.

| No. | Task | Crates |
|---|---|---|
| 1 | Add this record with the status `Proposed` | docs |
| 2 | Make the journal safe for two sessions in one process | `rv-engine` |
| 3 | Move the state of one session from `RvApp` into `DeviceWindow`, with no change of behavior | `rv-gui` |
| 4 | Put the device ID in each controller result for a session, with no change of behavior | `rv-gui` |
| 5 | Show each device window in its own viewport, and add the **Devices** button | `rv-gui` |
| 6 | Close a session when its device window closes, and show the result in the Devices window | `rv-gui` |
| 7 | Ask before a close of the Devices window when device windows are open | `rv-gui` |
| 8 | Return each session from `rv_gui::run`. Close each session at exit and after a signal. Add `closes` to the JSON output | `rv-gui`, `roku-vision` |
| 9 | Open the Devices window and the device window for `open <device>`, and apply the options of section "The command line" | `rv-gui`, `roku-vision` |
| 10 | Update the architecture (sections 3.2 and 9), the README, and the live checks. Set this record to `Accepted` after the owner review | docs |

After task 7, the owner does a manual check on the Mac with two devices. The check looks
at the video and the sound in each window, the Devices window when it is minimized, and the
close dialog. No automatic test calls Roku. The tests use the stand-ins of `rv-testkit`.

## Consequences

- One process can hold more than one session. A crash of the process closes all windows.
  The journal tells the user about each owned run at the next start, and `reap` lists it.
- Each root frame also draws each device window. Many device windows give more load on
  the GPU. `--stats` shows the frame time. Deferred viewports are a later item if the load
  is too high.
- Each device window plays its own sound. Two windows with the sound on play both sounds.
