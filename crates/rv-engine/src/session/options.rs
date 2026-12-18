//! Options, timers, wait conditions, and defaults for a session.

use std::fmt;
use std::time::Duration;

use rce_client::Secret;
use serde::{Deserialize, Serialize};

use crate::account::{STOP_WAIT_LIMIT, StartOptions};
use crate::keys::RemoteKey;
use crate::logs::LogSource;
use crate::media::TurnChoice;

/// Default quiet period for [`WaitFor::Stable`] (1000 ms).
pub const DEFAULT_STABLE_QUIET: Duration = Duration::from_millis(1000);

/// Default luma change threshold for [`WaitFor::Stable`].
///
/// With a minimum luma difference of 48, the coder noise of the home screen stays up to 0.0028.
/// A focus change gives 0.089 on the home screen and 0.015 on the language screen.
pub const DEFAULT_STABLE_THRESHOLD: f64 = 0.008;

/// Default line capacity for each session log buffer.
pub const DEFAULT_LOG_CAPACITY: usize = 10_000;

/// Configuration that opens and controls one device session.
#[derive(Clone)]
pub struct SessionOptions {
    /// Target device ID or name.
    pub device: String,
    /// Open behavior when the device is `shutdown` or active.
    pub mode: OpenMode,
    /// Start parameters; `wait` is ignored by the session.
    pub start: StartOptions,
    /// Permit an attach to a run that another user started.
    pub allow_foreign: bool,
    /// Keep a run that this session started active on default close.
    pub keep_running: bool,
    /// Optional idle period before the session stops automatically.
    pub idle_stop: Option<Duration>,
    /// Video decode and TURN options.
    pub video: VideoOptions,
    /// Actions that run automatically once the session is ready.
    pub first_actions: FirstActions,
    /// Log sources that the session reads.
    pub log_sources: Vec<LogSource>,
    /// Maximum line count stored for each log source.
    pub log_capacity: usize,
    /// Session timers and retry limits.
    pub timers: SessionTimers,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            device: String::new(),
            mode: OpenMode::Auto,
            start: StartOptions::default(),
            allow_foreign: false,
            keep_running: false,
            idle_stop: None,
            video: VideoOptions::default(),
            first_actions: FirstActions::default(),
            log_sources: vec![
                LogSource::Firmware,
                LogSource::Brightscript,
                LogSource::Scenegraph,
                LogSource::Screensaver,
            ],
            log_capacity: DEFAULT_LOG_CAPACITY,
            timers: SessionTimers::default(),
        }
    }
}

impl fmt::Debug for SessionOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionOptions")
            .field("device", &self.device)
            .field("mode", &self.mode)
            .field("start", &self.start)
            .field("allow_foreign", &self.allow_foreign)
            .field("keep_running", &self.keep_running)
            .field("idle_stop", &self.idle_stop)
            .field("video", &self.video)
            .field("first_actions", &self.first_actions)
            .field("log_sources", &self.log_sources)
            .field("log_capacity", &self.log_capacity)
            .field("timers", &self.timers)
            .finish()
    }
}

/// Strategy that selects whether to start a device or attach to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpenMode {
    /// Start the device when it is `shutdown`, and attach when it is active.
    #[default]
    Auto,
    /// Attach to an active device, and refuse when the device is `shutdown`.
    AttachOnly,
}

/// Video options for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoOptions {
    /// Enable the video stream and decoder thread.
    pub enabled: bool,
    /// Requested TURN transport choice.
    pub turn: TurnChoice,
    /// Decode the audio into an `AudioSlot` (`Session::audio`). Only a window host sets
    /// it. It has an effect only when `enabled` is true and the feature `audio` is on.
    pub audio: bool,
}

impl Default for VideoOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            turn: TurnChoice::Auto,
            audio: false,
        }
    }
}

/// Sideload step inside [`FirstActions`].
#[derive(Clone)]
pub struct SideloadAction {
    /// Archive bytes to install.
    pub archive: Vec<u8>,
    /// Developer password of the target device.
    pub password: Secret,
}

impl fmt::Debug for SideloadAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SideloadAction")
            .field("archive_bytes", &self.archive.len())
            .field("password", &"<redacted>")
            .finish()
    }
}

/// App launch step inside [`FirstActions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchAction {
    /// Application ID or `dev`.
    pub app: String,
    /// Optional query parameters for the launch.
    pub params: Vec<(String, String)>,
}

struct RedactedText(usize);

impl fmt::Debug for RedactedText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} characters", self.0)
    }
}

/// Ordered actions that run once a session enters `Ready`.
#[derive(Clone, Default)]
pub struct FirstActions {
    /// Optional channel archive to install.
    pub sideload: Option<SideloadAction>,
    /// Optional channel to launch.
    pub launch: Option<LaunchAction>,
    /// Remote keys to press in order.
    pub press: Vec<RemoteKey>,
    /// Delay between remote key presses.
    pub press_delay: Duration,
    /// Optional text to send as literal key presses.
    pub text: Option<String>,
}

impl fmt::Debug for FirstActions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self
            .text
            .as_deref()
            .map(|value| RedactedText(value.chars().count()));
        f.debug_struct("FirstActions")
            .field("sideload", &self.sideload)
            .field("launch", &self.launch)
            .field("press", &self.press)
            .field("press_delay", &self.press_delay)
            .field("text", &text)
            .finish()
    }
}

/// Time limits and retry delays for a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTimers {
    /// Time limit from start or attach until the device is `running`.
    pub start_limit: Duration,
    /// Time limit from `running` until the session is `Ready`.
    pub ready_limit: Duration,
    /// Poll interval for `readyz` and `input/ready`.
    pub ready_poll: Duration,
    /// Poll interval when the state WebSocket is not connected.
    pub state_poll: Duration,
    /// Initial delay for each retry loop.
    pub retry_first: Duration,
    /// Maximum delay for each retry loop.
    pub retry_max: Duration,
    /// Maximum wait for `shutdown` after a stop request.
    pub stop_wait: Duration,
    /// Lead time before `max_runtime` when the runtime warning fires.
    pub warning_lead: Duration,
    /// Delay before the second run record read after `shutdown`.
    pub proof_retry: Duration,
}

impl Default for SessionTimers {
    fn default() -> Self {
        Self {
            start_limit: Duration::from_secs(180),
            ready_limit: Duration::from_secs(180),
            ready_poll: Duration::from_secs(1),
            state_poll: Duration::from_secs(2),
            retry_first: Duration::from_secs(1),
            retry_max: Duration::from_secs(30),
            stop_wait: STOP_WAIT_LIMIT,
            warning_lead: Duration::from_secs(5 * 60),
            proof_retry: Duration::from_secs(2),
        }
    }
}

/// Options that control how a session closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CloseOptions {
    /// Stop policy applied when the session closes.
    pub stop: StopChoice,
}

/// Stop policy requested on session close.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StopChoice {
    /// Apply the default ownership and `keep_running` rules.
    #[default]
    Default,
    /// Leave the device active.
    Keep,
    /// Stop the device; set `force` to permit a stop of a foreign run.
    Stop {
        /// Permit a stop when the run belongs to another user.
        force: bool,
    },
}

/// Condition accepted by a session wait operation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WaitFor {
    /// Wait until the session enters the named state.
    State(StateName),
    /// Wait until the session reaches `Stopped`, `Closed`, or `Failed`.
    End,
    /// Wait until the video state becomes `Live`.
    VideoLive,
    /// Wait until luma change stays at or below `threshold` for `quiet`.
    Stable {
        /// Required quiet duration with no change above `threshold`.
        quiet: Duration,
        /// Maximum changed fraction considered stable.
        threshold: f64,
    },
}

impl WaitFor {
    /// Return the human-readable description of this wait condition.
    pub fn describe(&self) -> String {
        match self {
            Self::State(name) => format!("state {}", name.as_str()),
            Self::End => String::from("end"),
            Self::VideoLive => String::from("video live"),
            Self::Stable { .. } => String::from("stable picture"),
        }
    }
}

/// Name of a session lifecycle state without its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateName {
    /// Start request sent, or device is `pending`.
    Starting,
    /// Device is `running`, not yet ready for input.
    Booting,
    /// Device accepts input.
    Ready,
    /// Stop request in progress.
    Stopping,
    /// Device reached `shutdown`.
    Stopped,
    /// Session ended while the device stayed active.
    Closed,
    /// Session ended with an error.
    Failed,
}

impl StateName {
    /// Return the snake_case name of this state.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Booting => "booting",
            Self::Ready => "ready",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Closed => "closed",
            Self::Failed => "failed",
        }
    }

    /// Return the [`StateName`] for a snake_case name, or `None` when `text` is unknown.
    pub fn from_name(text: &str) -> Option<Self> {
        match text {
            "starting" => Some(Self::Starting),
            "booting" => Some(Self::Booting),
            "ready" => Some(Self::Ready),
            "stopping" => Some(Self::Stopping),
            "stopped" => Some(Self::Stopped),
            "closed" => Some(Self::Closed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rce_client::Secret;

    use super::{
        DEFAULT_LOG_CAPACITY, FirstActions, SessionOptions, SessionTimers, SideloadAction,
        StateName, VideoOptions, WaitFor,
    };
    use crate::account::STOP_WAIT_LIMIT;

    #[test]
    fn debug_redacts_password_archive_and_text() {
        let secret_password = "super-secret-dev-pass";
        let secret_text = "private-pin-1234";
        let options = SessionOptions {
            first_actions: FirstActions {
                sideload: Some(SideloadAction {
                    archive: vec![0x50, 0x4b, 0x03, 0x04, 0xaa],
                    password: Secret::new(secret_password),
                }),
                text: Some(String::from(secret_text)),
                ..FirstActions::default()
            },
            ..SessionOptions::default()
        };

        let rendered = format!("{options:?}");
        assert!(!rendered.contains(secret_password), "output: {rendered}");
        assert!(!rendered.contains(secret_text), "output: {rendered}");
        assert!(rendered.contains("archive_bytes: 5"), "output: {rendered}");
        assert!(rendered.contains("<redacted>"), "output: {rendered}");
        assert!(
            rendered.contains("Some(16 characters)"),
            "output: {rendered}"
        );
    }

    #[test]
    fn defaults_and_descriptions_match_design() {
        let options = SessionOptions::default();
        assert!(options.device.is_empty());
        assert_eq!(options.log_sources.len(), 4);
        assert_eq!(options.log_capacity, DEFAULT_LOG_CAPACITY);
        assert!(options.video.enabled);
        assert!(!options.video.audio);
        assert_eq!(options.timers.stop_wait, STOP_WAIT_LIMIT);
        assert_eq!(
            options.timers,
            SessionTimers {
                start_limit: Duration::from_secs(180),
                ready_limit: Duration::from_secs(180),
                ready_poll: Duration::from_secs(1),
                state_poll: Duration::from_secs(2),
                retry_first: Duration::from_secs(1),
                retry_max: Duration::from_secs(30),
                stop_wait: Duration::from_secs(60),
                warning_lead: Duration::from_secs(300),
                proof_retry: Duration::from_secs(2),
            }
        );

        assert_eq!(WaitFor::State(StateName::Ready).describe(), "state ready");
        assert_eq!(WaitFor::End.describe(), "end");
        assert_eq!(WaitFor::VideoLive.describe(), "video live");
        assert_eq!(
            WaitFor::Stable {
                quiet: Duration::from_secs(1),
                threshold: 0.002,
            }
            .describe(),
            "stable picture"
        );
    }

    #[test]
    fn video_options_default_audio_is_false() {
        assert!(!VideoOptions::default().audio);
    }
}
