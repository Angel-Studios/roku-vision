# Roku Vision: live checks

A live check runs the program against a real RCE device. No automatic test calls Roku,
so a person runs these checks before a release and after a change to the RCE path. Each
check has a stand-in form that runs with no cost and no network.

CAUTION: Each live run costs money, about USD 0.20 for each hour of device time. Each
script stops the run that it started, also after a failure. Never start a device of a
different program. Put each such device ID in `RV_LIVE_PROTECT_IDS`.

## 1. The test device

Use a test device of your own account (decision D9 in [architecture.md](architecture.md)):

- Turn on developer mode on the device, and set "Control by mobile apps" to Enabled or
  Permissive.
- Make a named snapshot of that state. Use a snapshot with no developer channel. If the
  channel is already installed, the sideload gives `identical`, the channel does not
  start, and the log steps fail.
- The developer password is the installer password of developer mode (user `rokudev`).
  It is not the password of the Roku account.

Keep the token file, the password file, and the work folder outside the repository. No
file in the repository holds a token, a device ID, a device name, or a serial number.

## 2. Variables

Each script reads its input from variables. Each script prints its full list with
`--help`.

```sh
export RV_LIVE_TOKEN_FILE=<path to the token file>
export RV_LIVE_DEV_PASSWORD_FILE=<path to the developer password file>
export RV_LIVE_DEVICE=<ID of the test device>
export RV_LIVE_SNAPSHOT=<name of the developer-mode snapshot>
export RV_LIVE_PROTECT_IDS="<IDs of the other devices of the account>"
export RV_LIVE_MAX_RUNTIME=10m
export RV_LIVE_WORK_DIR="$(mktemp -d)"
```

Before the start, each script reads the device. If the device is not `shutdown`, the
script waits and reads again. It never stops a run that it did not start.

## 3. The checks

| Script | What it checks | Stand-in form |
|---|---|---|
| `scripts/live-check-1.sh` | The account and control commands: start, keys, text, apps, ECP, sideload, logs, stop, and the run proof | `live-check-1-standin.sh` |
| `scripts/live-check-2.sh` | The video and audio receiver on the TURN relay, on UDP and on TLS | `live-check-2-standin.sh` |
| `scripts/live-check-stills.sh` | The decoder and the stills: a still after each key, PNG and JPEG | `live-check-stills-standin.sh` |
| `scripts/live-check-session.sh` | The engine session: the states, the run classes, the stop rules, and the proof | `live-check-session-standin.sh` |
| `scripts/live-check-serve.sh` | The session host (`serve`) and its local API: stills, keys, ECP, sideload, logs, the refusals, and the close | `live-check-serve-standin.sh` |
| `scripts/live-check-mcp.sh` | The MCP server with a scenario client: each tool on a live session, then the close and the proof | `live-check-mcp-standin.sh` |
| `scripts/live-check-window.sh` | The device window (`open <device>`): the frame rate, the keys, the window host API, the audio output, and the mute | `live-check-window-standin.sh` |

Each script prints one line for each step with `PASS`, `FAIL`, `DATA`, or `LIMIT`, and
writes `result.json` in the work folder. The check passes when no step gives `FAIL`. The
stills and the logs stay in the work folder.

Run `live-check-window.sh` in the desktop session of the computer, not in a remote shell.
Listen while the script sends the keys.

### Manual check: two device windows

Do this check on the Mac test host with two test devices
([ADR 0005](adr/0005-window-for-each-device.md)). No script does this check.

1. Run `roku-vision open` with no device.
2. Click **Start** for the first device. Its device window opens.
3. Click **Devices** in the device window. The Devices window comes to the front.
4. Click **Start** for the second device. A second device window opens.
5. Make sure that each window shows its own video and plays its own sound.
6. Make sure that the keys of each window go only to its own device.
7. Minimize the Devices window. Click **Devices** in a device window.
8. Make sure that the Devices window comes back.
9. Click **Show** for the first device. Its window comes to the front.
10. Close the first device window. The Devices window shows its run time and cost.
11. Close the Devices window. A dialog lists the second device and its run.
12. Click **Cancel**. Make sure that the second device window stays open.
13. Close the Devices window again, and click **Close all**.
14. Run `roku-vision reap`. Make sure that no run of the check still runs.

## 4. The agent scenario

After `live-check-mcp.sh` passes, add `roku-vision mcp` to an agent client, and give the
agent this task: "Open a session on the test device from the developer snapshot with
max_runtime_minutes 10. Take a still. Press Down, then Home, with a still each time. Tell
the name of the active app. Close the session with stop." The scenario passes when the
agent completes the task, the close gives `explicit_stop`, and `devices runs` has
`ended_at` for the run.

## 5. Results of version 0.1.0

Each check passed on the test device during the work on 0.1.0, on 2026-12-17 and
2026-12-18. The first run of `live-check-serve.sh` got one transport error on a read. The
read retry rule (rule 6 in architecture section 3.3) now covers that case. On the Mac
test host, the window played the device sound. No check ran on Windows: the hosted CI is
the Windows check (decision D7).
