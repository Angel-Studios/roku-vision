//! The session engine: the account operations, the session actor, the session rules,
//! the timers, the key queue, and the log buffers.
#![forbid(unsafe_code)]

pub mod account;
pub mod auth;
pub mod config;
pub mod control;
pub mod doctor;
mod ecp;
mod error;
pub mod frame;
pub mod journal;
pub mod keys;
pub mod logs;
pub mod media;
pub mod paths;
pub mod protect;
pub mod reap;
pub mod session;
pub mod still;
pub mod time;
pub mod token_store;
pub mod views;

pub use account::{Account, AccountOptions, NewDevice, StartOptions, StopOptions, UsageRequest};
pub use config::{Config, ConfigInputs};
pub use control::{
    Control, ControlOptions, DEV_PASSWORD_ENV, DEVICE_ENV, DevPasswordInputs, MAX_ARCHIVE_BYTES,
    MAX_TEXT_CHARS, check_archive, read_archive, resolve_dev_password,
};
pub use doctor::doctor;
pub use error::{Error, ErrorKind, Result};
pub use journal::{Journal, JournalEntry};
pub use keys::{KNOWN_KEYS, RemoteKey, parse_key, text_keys};
pub use logs::{ConsoleStream, LineSplitter, LogSource, LogStream, MAX_LINE_BYTES};
pub use media::{MAX_PROBE, MIN_PROBE, MediaTarget, PROBE_CONNECT_LIMIT, ProbeOptions, TurnChoice};
pub use paths::Paths;
pub use protect::ProtectList;
pub use rce_client::{Endpoints, Secret};
pub use reap::{ReapItem, ReapView};
pub use rv_decode::{AudioSlot, AudioStats, FrameSlot};
pub use session::{
    ActionKind, ActionView, Clock, CloseOptions, CloseOutcome, CloseReason, DEFAULT_LOG_CAPACITY,
    DEFAULT_STABLE_QUIET, DEFAULT_STABLE_THRESHOLD, FirstActions, LaunchAction, LogEntry, LogPage,
    ManualClock, OpenMode, RunProof, Session, SessionEvent, SessionOptions, SessionState,
    SessionTimers, SessionView, SideloadAction, StateName, StopChoice, SystemClock, VideoOptions,
    VideoState, WaitFor, WaitOutcome,
};
pub use still::{
    CAPTURE_CONNECT_LIMIT, Capture, CaptureOptions, DEFAULT_JPEG_QUALITY, MAX_STILL_DELAY,
    MIN_STILL_WIDTH, RenderedStill, StillArea, StillFormat, StillOptions, capture_from_clip,
    default_still_name, format_for_path,
};
pub use token_store::{FileStore, KeyringStore, MemoryStore, TokenStore};
pub use tokio_util::sync::CancellationToken;
pub use views::{
    ActiveAppView, AppView, AreaView, AudioProbeView, AuthStatus, CheckStatus, CheckView,
    ClipProbeView, ColorView, DecodeStatsView, DecoderView, DeletedSnapshot, DeviceKind,
    DeviceRunView, DeviceState, DeviceView, DoctorView, EcpView, ExpiryState, FirmwareRef,
    FirmwareView, FrameView, ImageView, InstallerMessageView, IntervalView, KeyAction, KeysOutcome,
    LaunchOutcome, LogLine, LogoutOutcome, MeView, Notice, NoticeCode, OrganisationView, ProbeView,
    ReadyView, RectView, RunClassView, RunView, ScreenshotView, SideloadResult, SideloadView,
    SnapshotRef, SnapshotView, StartOutcome, StillTimesView, StopOutcome, TargetView, TextOutcome,
    TokenExpiryView, TrialView, UsageBucketView, UsageScope, UsageStep, UsageView, UserView,
    VideoProbeView,
};

/// Install the `ring` crypto provider of `rustls` as the process default.
///
/// A second call does nothing.
pub fn install_crypto_provider() {
    #[allow(deprecated)] // The design uses `ring` and not `aws-lc-rs` or OpenSSL.
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[cfg(test)]
mod tests {
    use super::install_crypto_provider;

    #[test]
    fn install_crypto_provider_twice_does_not_panic() {
        install_crypto_provider();
        install_crypto_provider();
    }
}
