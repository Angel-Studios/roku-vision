//! The `clap` command-line grammar for `roku-vision`.

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::time::Duration;

use clap::{ArgGroup, Args, Parser, Subcommand, ValueEnum};
use clap_complete::Shell;
use rv_engine::control::DEVICE_ENV;
use rv_engine::{
    DeviceKind, DeviceState, RemoteKey, StateName, StillFormat, TurnChoice, UsageStep,
};

use crate::host::args::HostArgs;

#[cfg(feature = "gui")]
use crate::commands::open::OpenArgs;

/// Control Roku Cloud Emulator devices from the shell.
#[derive(Debug, Parser)]
#[command(name = "roku-vision", version, about, propagate_version = true)]
pub(crate) struct Cli {
    /// Global options shared by all subcommands.
    #[command(flatten)]
    pub(crate) global: GlobalArgs,
    /// Subcommand to execute.
    #[command(subcommand)]
    pub(crate) command: Option<Command>,
}

/// Global flags accepted before or after a subcommand.
#[derive(Debug, Args)]
pub(crate) struct GlobalArgs {
    /// Print one JSON value to stdout.
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// Profile name to select.
    #[arg(long, global = true)]
    pub(crate) profile: Option<String>,
    /// Path to a file that holds the personal access token.
    #[arg(long, global = true)]
    pub(crate) token_file: Option<PathBuf>,
}

/// Top-level subcommands.
#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Open the window for a device, or the device list.
    #[cfg(feature = "gui")]
    Open(OpenArgs),
    /// Hold a session for one device and serve the local API (no window).
    Serve(ServeArgs),
    /// Serve the MCP tools on stdio for an agent.
    Mcp(crate::commands::mcp::McpArgs),
    /// List live session hosts for the active profile.
    Instances,
    /// Inspect, wait on, or close a live session host.
    Session {
        /// Session subcommand.
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Manage authentication and stored tokens.
    Auth {
        /// Authentication subcommand.
        #[command(subcommand)]
        command: AuthCommand,
    },
    /// Show the authenticated user, organisation, and trial status.
    Me,
    /// Show billable usage.
    Usage(UsageArgs),
    /// List available firmware versions.
    Firmware {
        /// Firmware subcommand.
        #[command(subcommand)]
        command: FirmwareCommand,
    },
    /// Manage virtual devices.
    Devices {
        /// Device subcommand.
        #[command(subcommand)]
        command: DevicesCommand,
    },
    /// Manage device snapshots.
    Snapshots {
        /// Snapshot subcommand.
        #[command(subcommand)]
        command: SnapshotsCommand,
    },
    /// Send remote key events to a device.
    Key {
        /// Key subcommand.
        #[command(subcommand)]
        command: KeyCommand,
    },
    /// Send literal text characters to a device.
    Text(TextArgs),
    /// List, inspect, and launch apps on a device.
    App {
        /// App subcommand.
        #[command(subcommand)]
        command: AppCommand,
    },
    /// Send raw ECP HTTP requests to a device.
    Ecp {
        /// ECP subcommand.
        #[command(subcommand)]
        command: EcpCommand,
    },
    /// Install or delete the developer channel on a device.
    Sideload {
        /// Sideload subcommand.
        #[command(subcommand)]
        command: SideloadCommand,
    },
    /// Stream device logs.
    Logs {
        /// Log source subcommand.
        #[command(subcommand)]
        command: LogsCommand,
    },
    /// Open a raw TCP console bridge to a device port.
    Console(ConsoleArgs),
    /// Check the video and audio stream of a device.
    Video {
        /// Video subcommand.
        #[command(subcommand)]
        command: VideoCommand,
    },
    /// Capture one still image from a device or a recorded clip.
    Screenshot(ScreenshotArgs),
    /// List and stop active runs of the current user.
    Reap(ReapArgs),
    /// Check the video decoder of this computer.
    Doctor,
    /// Print a shell completion script to stdout.
    Completions {
        /// Target shell name.
        shell: Shell,
    },
    /// Show the version and window feature status.
    Version,
}

/// Arguments for `serve`.
#[derive(Debug, Args)]
pub(crate) struct ServeArgs {
    /// Device ID, device name, or `@PRESET`.
    #[arg(env = DEVICE_ENV)]
    pub(crate) device: Option<String>,
    /// Shared session host options.
    #[command(flatten)]
    pub(crate) host: HostArgs,
}

/// Subcommands under `session`.
#[derive(Debug, Subcommand)]
pub(crate) enum SessionCommand {
    /// Show the current status of a live session host.
    Status {
        /// Device ID or name when more than one host runs.
        #[arg(long, env = DEVICE_ENV)]
        device: Option<String>,
    },
    /// Wait for a session state, end, live video, or a stable picture.
    Wait(SessionWaitArgs),
    /// Close a live session host.
    Close {
        /// Stop the device when the session closes.
        #[arg(long, conflicts_with = "keep")]
        stop: bool,
        /// Permit a stop of a foreign run. Requires `--stop`.
        #[arg(long, requires = "stop")]
        force: bool,
        /// Leave the device active after the session closes.
        #[arg(long, conflicts_with = "stop")]
        keep: bool,
        /// Device ID or name when more than one host runs.
        #[arg(long, env = DEVICE_ENV)]
        device: Option<String>,
    },
}

/// Arguments for `session wait`.
#[derive(Debug, Args)]
#[command(group(ArgGroup::new("wait_for").required(true).multiple(false)))]
pub(crate) struct SessionWaitArgs {
    /// Wait until the session enters this state name.
    #[arg(long, group = "wait_for", value_name = "NAME", value_parser = parse_state_name)]
    pub(crate) state: Option<StateName>,
    /// Wait until the session reaches a terminal state.
    #[arg(long, group = "wait_for")]
    pub(crate) end: bool,
    /// Wait until the video stream enters `live`.
    #[arg(long, group = "wait_for")]
    pub(crate) video_live: bool,
    /// Wait until the picture stays stable.
    #[arg(long, group = "wait_for")]
    pub(crate) stable: bool,
    /// Required quiet duration for `--stable` (default `1000ms`).
    #[arg(long, value_name = "DELAY", requires = "stable", value_parser = parse_delay_arg)]
    pub(crate) quiet: Option<Duration>,
    /// Maximum changed luma fraction for `--stable` (default `0.008`).
    #[arg(long, value_name = "F", requires = "stable")]
    pub(crate) threshold: Option<f64>,
    /// Maximum wait duration, at most `10m` (default `30s`).
    #[arg(long, value_name = "TIME", default_value = "30s", value_parser = parse_duration)]
    pub(crate) timeout: Duration,
    /// Device ID or name when more than one host runs.
    #[arg(long, env = DEVICE_ENV)]
    pub(crate) device: Option<String>,
}

/// Subcommands under `auth`.
#[derive(Debug, Subcommand)]
pub(crate) enum AuthCommand {
    /// Read a token, verify it against RCE, and store it.
    Login,
    /// Remove the stored token for the active profile.
    Logout,
    /// Verify the resolved token and show its source and expiry.
    Status,
}

/// Arguments for `usage`.
#[derive(Debug, Args)]
pub(crate) struct UsageArgs {
    /// Show usage for the full organisation instead of the user.
    #[arg(long)]
    pub(crate) org: bool,
    /// Number of days to query (1 to 366).
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=366))]
    pub(crate) days: u32,
    /// Bucket interval step.
    #[arg(long, value_enum, default_value_t = IntervalArg::Day)]
    pub(crate) interval: IntervalArg,
}

/// Subcommands under `firmware`.
#[derive(Debug, Subcommand)]
pub(crate) enum FirmwareCommand {
    /// List firmware versions.
    List {
        /// Filter by device type.
        #[arg(long = "type", value_enum)]
        kind: Option<KindArg>,
    },
}

/// Subcommands under `devices`.
#[derive(Debug, Subcommand)]
pub(crate) enum DevicesCommand {
    /// List all devices.
    List,
    /// Show one device.
    Show {
        /// Device ID or name.
        device: String,
    },
    /// Create a new device.
    Create(DeviceCreateArgs),
    /// Rename a device.
    Rename {
        /// Device ID or name.
        device: String,
        /// New device name.
        name: String,
    },
    /// Set or clear the note on a device.
    Note(DeviceNoteArgs),
    /// Start a device.
    Start(DeviceStartArgs),
    /// Stop a device.
    Stop(DeviceStopArgs),
    /// Wait for a device to reach a status.
    Wait(DeviceWaitArgs),
    /// List past runs of a device.
    Runs {
        /// Device ID or name.
        device: String,
        /// Keep only the newest N runs.
        #[arg(long)]
        limit: Option<usize>,
    },
}

/// Arguments for `devices create`.
#[derive(Debug, Args)]
pub(crate) struct DeviceCreateArgs {
    /// Name of the new device.
    pub(crate) name: String,
    /// Hardware type.
    #[arg(long = "type", value_enum)]
    pub(crate) kind: KindArg,
    /// Optional note text.
    #[arg(long)]
    pub(crate) note: Option<String>,
}

/// Arguments for `devices note`.
#[derive(Debug, Args)]
pub(crate) struct DeviceNoteArgs {
    /// Device ID or name.
    pub(crate) device: String,
    /// New note text.
    #[arg(conflicts_with = "clear", required_unless_present = "clear")]
    pub(crate) text: Option<String>,
    /// Clear the note.
    #[arg(long, conflicts_with = "text")]
    pub(crate) clear: bool,
}

/// Arguments for `devices start`.
#[derive(Debug, Args)]
pub(crate) struct DeviceStartArgs {
    /// Device ID or name.
    pub(crate) device: String,
    /// Snapshot name, ID, or `live`.
    #[arg(long)]
    pub(crate) snapshot: Option<String>,
    /// Permit a start from the base snapshot.
    #[arg(long)]
    pub(crate) allow_base: bool,
    /// Firmware ID, display name, or version family.
    #[arg(long)]
    pub(crate) firmware: Option<String>,
    /// Maximum run time (for example `30m` or `2h`).
    #[arg(long, value_parser = parse_duration)]
    pub(crate) max_runtime: Option<Duration>,
    /// Permit a start of a protected device.
    #[arg(long)]
    pub(crate) allow_protected: bool,
    /// Wait until the device reaches `running`.
    #[arg(long)]
    pub(crate) wait: bool,
    /// Wait timeout (for example `5m`).
    #[arg(long, default_value = "5m", value_parser = parse_duration)]
    pub(crate) timeout: Duration,
}

/// Arguments for `devices stop`.
#[derive(Debug, Args)]
pub(crate) struct DeviceStopArgs {
    /// Device ID or name.
    pub(crate) device: String,
    /// Expected active run ID.
    #[arg(long)]
    pub(crate) run: Option<i64>,
    /// Permit a stop of a foreign run.
    #[arg(long)]
    pub(crate) force: bool,
    /// Permit a stop of a protected device.
    #[arg(long)]
    pub(crate) allow_protected: bool,
    /// Wait until the device reaches `shutdown`.
    #[arg(long)]
    pub(crate) wait: bool,
}

/// Arguments for `devices wait`.
#[derive(Debug, Args)]
pub(crate) struct DeviceWaitArgs {
    /// Device ID or name.
    pub(crate) device: String,
    /// Target device status.
    #[arg(long, value_enum, default_value_t = StateArg::Running)]
    pub(crate) status: StateArg,
    /// Wait until the device runs and reports ready.
    #[arg(long, conflicts_with = "status")]
    pub(crate) ready: bool,
    /// Wait timeout (for example `5m`).
    #[arg(long, default_value = "5m", value_parser = parse_duration)]
    pub(crate) timeout: Duration,
}

/// Subcommands under `snapshots`.
#[derive(Debug, Subcommand)]
pub(crate) enum SnapshotsCommand {
    /// List snapshots of a device.
    List {
        /// Device ID or name.
        device: String,
    },
    /// Create a named snapshot.
    Create {
        /// Device ID or name.
        device: String,
        /// Snapshot name.
        name: String,
        /// Optional note text.
        #[arg(long)]
        note: Option<String>,
    },
    /// Rename a snapshot.
    Rename {
        /// Device ID or name.
        device: String,
        /// Snapshot name, ID, or `live`.
        snapshot: String,
        /// New snapshot name.
        name: String,
    },
    /// Delete a snapshot.
    Delete {
        /// Device ID or name.
        device: String,
        /// Snapshot name or ID.
        snapshot: String,
    },
    /// Wait until a snapshot is ready.
    Wait {
        /// Device ID or name.
        device: String,
        /// Snapshot name, ID, or `live`.
        snapshot: String,
        /// Wait timeout (for example `10m`).
        #[arg(long, default_value = "10m", value_parser = parse_duration)]
        timeout: Duration,
    },
}

/// Target device options shared by control commands.
#[derive(Debug, Args)]
pub(crate) struct TargetArgs {
    /// Device ID or name.
    #[arg(long, env = DEVICE_ENV)]
    pub(crate) device: Option<String>,
    /// Permit a control command on a foreign run.
    #[arg(long)]
    pub(crate) allow_foreign: bool,
    /// Permit a control command on a protected device.
    #[arg(long)]
    pub(crate) allow_protected: bool,
    /// Call the device directly, also when a host runs.
    #[arg(long)]
    pub(crate) no_host: bool,
}

/// Subcommands under `key`.
#[derive(Debug, Subcommand)]
pub(crate) enum KeyCommand {
    /// Send one or more key presses in order.
    Press {
        /// One or more key names, single characters, or `Lit_` forms.
        #[arg(required = true, value_parser = parse_remote_key)]
        keys: Vec<RemoteKey>,
        /// Delay between two keys (for example `0ms`, `300ms`, or `2s`).
        #[arg(long, default_value = "0ms", value_parser = parse_delay_arg)]
        delay: Duration,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Send one key down event.
    Down {
        /// Key name, single character, or `Lit_` form.
        #[arg(value_parser = parse_remote_key)]
        key: RemoteKey,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Send one key up event.
    Up {
        /// Key name, single character, or `Lit_` form.
        #[arg(value_parser = parse_remote_key)]
        key: RemoteKey,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
}

/// Arguments for `text`.
#[derive(Debug, Args)]
pub(crate) struct TextArgs {
    /// Literal text to send.
    #[arg(conflicts_with = "stdin", required_unless_present = "stdin")]
    pub(crate) text: Option<String>,
    /// Read literal text from stdin and strip one line end.
    #[arg(long, conflicts_with = "text")]
    pub(crate) stdin: bool,
    /// Delay between two keys (for example `0ms`, `300ms`, or `2s`).
    #[arg(long, default_value = "0ms", value_parser = parse_delay_arg)]
    pub(crate) delay: Duration,
    /// Target device options.
    #[command(flatten)]
    pub(crate) target: TargetArgs,
}

/// Subcommands under `app`.
#[derive(Debug, Subcommand)]
pub(crate) enum AppCommand {
    /// List installed apps on the device.
    List {
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Show the active app and screensaver.
    Active {
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Launch an app by ID with optional parameters.
    Launch {
        /// App ID to launch.
        app: String,
        /// Launch parameter in `KEY=VALUE` form.
        #[arg(long = "param", value_name = "KEY=VALUE", value_parser = parse_param)]
        params: Vec<(String, String)>,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
}

/// Subcommands under `ecp`.
#[derive(Debug, Subcommand)]
pub(crate) enum EcpCommand {
    /// Send an ECP GET request.
    Get {
        /// ECP path on port 8060.
        path: String,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Send an ECP POST request.
    Post {
        /// ECP path on port 8060.
        path: String,
        /// Optional file whose bytes form the request body.
        #[arg(long)]
        body_file: Option<PathBuf>,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
}

/// Subcommands under `sideload`.
#[derive(Debug, Subcommand)]
pub(crate) enum SideloadCommand {
    /// Install a developer channel ZIP archive.
    Install {
        /// Path to the ZIP archive.
        zip: PathBuf,
        /// Path to a file that holds the developer password.
        #[arg(long)]
        dev_password_file: Option<PathBuf>,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Delete the installed developer channel.
    Delete {
        /// Path to a file that holds the developer password.
        #[arg(long)]
        dev_password_file: Option<PathBuf>,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
}

/// Stream stop options shared by `logs` and `console`.
#[derive(Debug, Args)]
pub(crate) struct StreamArgs {
    /// Stop the stream after this duration (for example `15s` or `2m`).
    #[arg(long, value_parser = parse_duration)]
    pub(crate) duration: Option<Duration>,
    /// Stop the stream after this many lines (1 or more).
    #[arg(long)]
    pub(crate) lines: Option<NonZeroUsize>,
}

/// Subcommands under `logs`.
#[derive(Debug, Subcommand)]
pub(crate) enum LogsCommand {
    /// Stream firmware logs.
    Firmware {
        /// Include earlier firmware log lines from the start.
        #[arg(long)]
        from_start: bool,
        /// Return lines after this cursor (requires a session host).
        #[arg(long, value_name = "CURSOR")]
        after: Option<u64>,
        /// Stream stop options.
        #[command(flatten)]
        stream: StreamArgs,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Stream BrightScript debug console logs (port 8085).
    Brightscript {
        /// Return lines after this cursor (requires a session host).
        #[arg(long, value_name = "CURSOR")]
        after: Option<u64>,
        /// Stream stop options.
        #[command(flatten)]
        stream: StreamArgs,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Stream SceneGraph console logs (port 8080).
    Scenegraph {
        /// Return lines after this cursor (requires a session host).
        #[arg(long, value_name = "CURSOR")]
        after: Option<u64>,
        /// Stream stop options.
        #[command(flatten)]
        stream: StreamArgs,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Stream screensaver console logs (port 8087).
    Screensaver {
        /// Return lines after this cursor (requires a session host).
        #[arg(long, value_name = "CURSOR")]
        after: Option<u64>,
        /// Stream stop options.
        #[command(flatten)]
        stream: StreamArgs,
        /// Target device options.
        #[command(flatten)]
        target: TargetArgs,
    },
}

/// Arguments for `console`.
#[derive(Debug, Args)]
pub(crate) struct ConsoleArgs {
    /// TCP port on the device.
    pub(crate) port: u16,
    /// Send text followed by `\r\n` after the connect (repeatable).
    #[arg(long = "send", value_name = "TEXT")]
    pub(crate) send: Vec<String>,
    /// Read lines from stdin and send each line with `\r\n`.
    #[arg(long)]
    pub(crate) stdin: bool,
    /// Stream stop options.
    #[command(flatten)]
    pub(crate) stream: StreamArgs,
    /// Target device options.
    #[command(flatten)]
    pub(crate) target: TargetArgs,
}

/// Subcommands under `video`.
#[derive(Debug, Subcommand)]
pub(crate) enum VideoCommand {
    /// Receive video and audio for a duration and report stream statistics.
    Probe(VideoProbeArgs),
}

/// Arguments for `video probe`.
#[derive(Debug, Args)]
pub(crate) struct VideoProbeArgs {
    /// Probe duration after the first keyframe (for example `10s` or `1m`).
    #[arg(long, value_name = "TIME", default_value = "10s", value_parser = parse_duration)]
    pub(crate) duration: Duration,
    /// TURN transport selection rule.
    #[arg(long, value_enum, default_value_t = TurnArg::Auto)]
    pub(crate) turn: TurnArg,
    /// Write raw RTP packets to a new `.rvclip` file.
    #[arg(long, value_name = "PATH")]
    pub(crate) clip: Option<PathBuf>,
    /// Target device options.
    #[command(flatten)]
    pub(crate) target: TargetArgs,
}

/// Arguments for `screenshot`.
#[derive(Debug, Args)]
pub(crate) struct ScreenshotArgs {
    /// Output file path (`-` writes image bytes to stdout).
    #[arg(short = 'o', long = "output", value_name = "PATH")]
    pub(crate) output: Option<PathBuf>,
    /// Output image format (inferred from the file extension when omitted).
    #[arg(long, value_enum)]
    pub(crate) format: Option<FormatArg>,
    /// JPEG quality from 1 to 100 (JPEG only).
    #[arg(long, value_name = "1-100", value_parser = clap::value_parser!(u8).range(1..=100))]
    pub(crate) quality: Option<u8>,
    /// Scale the image to this width in pixels.
    #[arg(long, value_name = "N")]
    pub(crate) width: Option<u32>,
    /// Save the full 1920 x 1080 frame instead of the active area.
    #[arg(long)]
    pub(crate) full_frame: bool,
    /// Wait time after the first decoded frame (for example `0s` or `2s`, at most `30s`).
    #[arg(long, value_name = "TIME", default_value = "0s", value_parser = parse_zero_or_span)]
    pub(crate) delay: Duration,
    /// TURN transport selection rule.
    #[arg(long, value_enum, default_value_t = TurnArg::Auto)]
    pub(crate) turn: TurnArg,
    /// Render a still from a recorded `.rvclip` file with no device or token.
    #[arg(
        long,
        value_name = "CLIP",
        conflicts_with_all = ["device", "allow_foreign", "allow_protected", "delay", "turn"]
    )]
    pub(crate) clip: Option<PathBuf>,
    /// Position in the clip (requires `--clip`, for example `0s` or `3s`).
    #[arg(
        long,
        value_name = "TIME",
        default_value = "0s",
        requires = "clip",
        value_parser = parse_zero_or_span
    )]
    pub(crate) at: Duration,
    /// Target device options.
    #[command(flatten)]
    pub(crate) target: TargetArgs,
}

/// Arguments for `reap`.
#[derive(Debug, Args)]
pub(crate) struct ReapArgs {
    /// Stop each listed run with no prompt.
    #[arg(long)]
    pub(crate) yes: bool,
    /// Permit a stop of a protected device.
    #[arg(long)]
    pub(crate) allow_protected: bool,
}

/// Still image format argument.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum FormatArg {
    /// PNG format.
    Png,
    /// JPEG format.
    Jpeg,
}

impl From<FormatArg> for StillFormat {
    fn from(value: FormatArg) -> Self {
        match value {
            FormatArg::Png => Self::Png,
            FormatArg::Jpeg => Self::Jpeg,
        }
    }
}

/// TURN transport argument.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum TurnArg {
    /// Try UDP first, then fall back to TLS.
    Auto,
    /// Use UDP only.
    Udp,
    /// Use TLS only.
    Tls,
}

impl From<TurnArg> for TurnChoice {
    fn from(value: TurnArg) -> Self {
        match value {
            TurnArg::Auto => Self::Auto,
            TurnArg::Udp => Self::Udp,
            TurnArg::Tls => Self::Tls,
        }
    }
}

/// Device type argument.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum KindArg {
    /// TV device.
    Tv,
    /// Set-top box.
    Stb,
}

impl From<KindArg> for DeviceKind {
    fn from(value: KindArg) -> Self {
        match value {
            KindArg::Tv => Self::Tv,
            KindArg::Stb => Self::Stb,
        }
    }
}

/// Device status argument.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum StateArg {
    /// Active device.
    Running,
    /// Device in startup.
    Pending,
    /// Device is off.
    Shutdown,
}

impl From<StateArg> for DeviceState {
    fn from(value: StateArg) -> Self {
        match value {
            StateArg::Running => Self::Running,
            StateArg::Pending => Self::Pending,
            StateArg::Shutdown => Self::Shutdown,
        }
    }
}

/// Usage interval argument.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum IntervalArg {
    /// One hour.
    Hour,
    /// One day.
    Day,
    /// One week.
    Week,
    /// One month.
    Month,
}

impl From<IntervalArg> for UsageStep {
    fn from(value: IntervalArg) -> Self {
        match value {
            IntervalArg::Hour => Self::Hour,
            IntervalArg::Day => Self::Day,
            IntervalArg::Week => Self::Week,
            IntervalArg::Month => Self::Month,
        }
    }
}

pub(crate) fn parse_duration(raw: &str) -> Result<Duration, String> {
    rv_engine::time::parse_span(raw).map_err(|err| err.to_string())
}

fn parse_zero_or_span(raw: &str) -> Result<Duration, String> {
    if matches!(raw, "0s" | "0m" | "0h") {
        return Ok(Duration::ZERO);
    }
    parse_duration(raw)
}

pub(crate) fn parse_remote_key(raw: &str) -> Result<RemoteKey, String> {
    rv_engine::keys::parse_key(raw).map_err(|err| err.to_string())
}

pub(crate) fn parse_delay_arg(raw: &str) -> Result<Duration, String> {
    rv_engine::time::parse_delay(raw).map_err(|err| err.to_string())
}

pub(crate) fn parse_param(raw: &str) -> Result<(String, String), String> {
    let Some((key, value)) = raw.split_once('=') else {
        return Err(format!("the parameter '{raw}' must be in KEY=VALUE form"));
    };
    Ok((key.to_owned(), value.to_owned()))
}

fn parse_state_name(raw: &str) -> Result<StateName, String> {
    StateName::from_name(raw).ok_or_else(|| format!("unknown session state '{raw}'"))
}
