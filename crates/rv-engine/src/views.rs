//! Serializable result types for `rv-engine` operations.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use rce_client::{
    Device, DeviceStatus, DeviceType, Firmware, InstallerMessage, NewDeviceType, Organisation,
    PlanStatus, Run, RunClass, RunStatus, RunningDevice, SideloadOutcome, SideloadReport, Snapshot,
    TrialStatus, UsageInterval, User,
};
use serde::{Deserialize, Serialize};

use crate::auth::TokenSource;
use crate::media::TurnChoice;
use crate::still::StillFormat;
use crate::time::parse_timestamp;

/// The billed price in USD for one device minute.
pub const PRICE_PER_DEVICE_MINUTE_USD: f64 = 0.003_333_33;

/// Compute the USD cost of `runtime`, rounded to six decimal places.
pub fn cost_usd(runtime: Duration) -> f64 {
    let raw = runtime.as_secs_f64() / 60.0 * PRICE_PER_DEVICE_MINUTE_USD;
    (raw * 1_000_000.0).round() / 1_000_000.0
}

/// The machine-readable code of a [`Notice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeCode {
    /// The token expires within the warning window.
    TokenExpiresSoon,
    /// The program uses a developer test server URL.
    TestServer,
    /// The journal still holds an active owned run.
    OpenOwnedRun,
    /// A stop request is already active for the device.
    StopInProgress,
    /// The program records RCE API answers to a folder.
    Recording,
    /// The active run approaches its `max_runtime` limit.
    RuntimeWarning,
    /// The idle stop timer fired and closed the session.
    IdleStop,
    /// The wait for `shutdown` after a stop reached its time limit.
    StopWaitTimeLimit,
    /// The device reached `shutdown` before the session sent a stop.
    RunEnded,
    /// The device switched to a different run ID.
    RunChanged,
    /// The runs list had no record for the stopped run after retries.
    NoRunRecord,
    /// `reap` skipped a device that matches a protect pattern.
    ProtectedSkipped,
    /// `reap` found runs and needs user approval before a stop.
    ReapNeedsApproval,
    /// An instance file of a session host that does not answer was removed.
    StaleInstance,
}

/// A non-fatal warning from `rv-engine`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    /// The machine-readable notice code.
    pub code: NoticeCode,
    /// The warning text for the surface.
    pub message: String,
}

/// The hardware type selected by a user command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceKind {
    /// A TV device (`tv`).
    Tv,
    /// A set-top box (`stb`).
    Stb,
}

impl From<DeviceKind> for DeviceType {
    fn from(kind: DeviceKind) -> Self {
        match kind {
            DeviceKind::Tv => Self::Tv,
            DeviceKind::Stb => Self::Stb,
        }
    }
}

impl From<DeviceKind> for NewDeviceType {
    fn from(kind: DeviceKind) -> Self {
        match kind {
            DeviceKind::Tv => Self::Tv,
            DeviceKind::Stb => Self::Stb,
        }
    }
}

/// The lifecycle state of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceState {
    /// The device is off (`shutdown`).
    Shutdown,
    /// The device starts up (`pending`).
    Pending,
    /// The device runs (`running`).
    Running,
    /// Any other or absent device state (`other`).
    Other,
}

impl From<DeviceStatus> for DeviceState {
    fn from(status: DeviceStatus) -> Self {
        match status {
            DeviceStatus::Shutdown => Self::Shutdown,
            DeviceStatus::Pending => Self::Pending,
            DeviceStatus::Running => Self::Running,
            DeviceStatus::Other => Self::Other,
        }
    }
}

impl From<Option<DeviceStatus>> for DeviceState {
    fn from(status: Option<DeviceStatus>) -> Self {
        status.map_or(Self::Other, Self::from)
    }
}

/// Ownership class of a device run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunClassView {
    /// This host recorded the run ID in the journal.
    Owned,
    /// The current user started the run elsewhere.
    User,
    /// Another user started the run.
    Foreign,
}

impl From<RunClass> for RunClassView {
    fn from(class: RunClass) -> Self {
        match class {
            RunClass::Owned => Self::Owned,
            RunClass::User => Self::User,
            RunClass::Foreign => Self::Foreign,
        }
    }
}

/// The public fields of a user profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UserView {
    /// The user UUID.
    pub id: String,
    /// The username.
    pub username: String,
    /// The email address, if present.
    pub email: Option<String>,
    /// The full name, if present.
    pub full_name: Option<String>,
}

impl From<&User> for UserView {
    fn from(user: &User) -> Self {
        Self {
            id: user.id.0.clone(),
            username: user.username.clone(),
            email: user.email.clone(),
            full_name: user.full_name.clone(),
        }
    }
}

/// The public fields and limits of an organisation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OrganisationView {
    /// The numeric organisation ID.
    pub id: i64,
    /// The organisation name.
    pub name: String,
    /// The maximum number of devices.
    pub max_devices: i64,
    /// The maximum number of snapshots.
    pub max_snapshots: i64,
    /// The maximum run time of one device in seconds.
    pub max_project_runtime_secs: i64,
    /// The current device count for each device type.
    pub current_devices: BTreeMap<String, i64>,
}

impl From<&Organisation> for OrganisationView {
    fn from(org: &Organisation) -> Self {
        Self {
            id: org.id,
            name: org.name.clone(),
            max_devices: org.max_devices,
            max_snapshots: org.max_snapshots,
            max_project_runtime_secs: org.max_project_runtime,
            current_devices: org.current_devices.clone(),
        }
    }
}

impl From<&User> for OrganisationView {
    fn from(user: &User) -> Self {
        Self::from(&user.organisation)
    }
}

/// The trial status of an account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrialView {
    /// The plan status (`trial`, `exhausted`, or `other`).
    pub plan_status: String,
    /// The total trial limit in minutes, if present.
    pub mins_limit: Option<i64>,
    /// The used trial time in minutes, if present.
    pub mins_used: Option<i64>,
}

impl From<&TrialStatus> for TrialView {
    fn from(status: &TrialStatus) -> Self {
        let plan_status = match status.plan_status {
            PlanStatus::Trial => "trial",
            PlanStatus::Exhausted => "exhausted",
            PlanStatus::Other => "other",
        };
        Self {
            plan_status: plan_status.to_owned(),
            mins_limit: status.trial.map(|trial| trial.mins_limit),
            mins_used: status.trial.map(|trial| trial.mins_used),
        }
    }
}

/// The result of `me`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MeView {
    /// The authenticated user.
    pub user: UserView,
    /// The organisation of the user.
    pub organisation: OrganisationView,
    /// The trial status, when the trial route returns one.
    pub trial: Option<TrialView>,
}

/// The expiry state of a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExpiryState {
    /// The token expires after the warning window.
    Valid,
    /// The token expires within the warning window.
    Soon,
    /// The token is expired.
    Expired,
    /// The token has no readable `exp` claim.
    Unknown,
}

/// The expiry details of a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TokenExpiryView {
    /// The expiry state.
    pub state: ExpiryState,
    /// The expiry timestamp in RFC 3339 UTC format, if known.
    pub expires_at: Option<String>,
    /// Whole days from now until expiry, rounded down.
    pub days_left: Option<i64>,
}

/// The result of `auth login` or `auth status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuthStatus {
    /// The profile name.
    pub profile: String,
    /// The source that supplied the token.
    pub source: TokenSource,
    /// The authenticated user.
    pub user: UserView,
    /// The organisation of the user.
    pub organisation: OrganisationView,
    /// The expiry details of the token.
    pub token: TokenExpiryView,
}

/// The result of `auth logout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogoutOutcome {
    /// The profile name.
    pub profile: String,
    /// `true` when the store removed a token entry.
    pub removed: bool,
}

/// A firmware version entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirmwareView {
    /// The opaque firmware version ID.
    pub id: String,
    /// The display name, if present.
    pub name: Option<String>,
    /// The device type string.
    pub device_type: String,
}

impl From<&Firmware> for FirmwareView {
    fn from(firmware: &Firmware) -> Self {
        Self {
            id: firmware.firmware_version_id.0.clone(),
            name: firmware.display_name.clone(),
            device_type: device_type_str(firmware.device_type).to_owned(),
        }
    }
}

/// Active run summary on a [`DeviceView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceRunView {
    /// The numeric run ID.
    pub run_id: i64,
    /// The ownership class of the run.
    pub class: RunClassView,
    /// The creator user UUID.
    pub creator_id: String,
    /// The start timestamp, if present.
    pub started_at: Option<String>,
    /// The active timestamp, if present.
    pub running_at: Option<String>,
    /// The maximum run time in seconds.
    pub max_runtime_secs: i64,
    /// The numeric snapshot ID.
    pub snapshot_id: i64,
    /// The snapshot name, if present.
    pub snapshot_name: Option<String>,
    /// The firmware version ID, if present.
    pub firmware_id: Option<String>,
}

impl DeviceRunView {
    pub(crate) fn from_running(running: &RunningDevice, class: RunClassView) -> Self {
        Self {
            run_id: running.id.0,
            class,
            creator_id: running.creator_id.0.clone(),
            started_at: running.started_at.clone(),
            running_at: running.running_at.clone(),
            max_runtime_secs: running.max_runtime,
            snapshot_id: running.snapshot_id.0,
            snapshot_name: running.snapshot_name.clone(),
            firmware_id: running.firmware_version_id.as_ref().map(|id| id.0.clone()),
        }
    }
}

/// A virtual device without any secret fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceView {
    /// The numeric device ID.
    pub id: i64,
    /// The device name.
    pub name: String,
    /// The device type string.
    pub device_type: String,
    /// The current lifecycle state.
    pub status: DeviceState,
    /// The firmware display name, if present.
    pub firmware: Option<String>,
    /// The firmware version ID, if present.
    pub firmware_id: Option<String>,
    /// The last snapshot ID, if present.
    pub last_snapshot_id: Option<i64>,
    /// The last snapshot name, if present.
    pub last_snapshot_name: Option<String>,
    /// The optional note text.
    pub note: Option<String>,
    /// The serial number, if present.
    pub serial_number: Option<String>,
    /// The active run details, when a run is present.
    pub run: Option<DeviceRunView>,
}

impl DeviceView {
    pub(crate) fn from_device(device: &Device, run_class: Option<RunClassView>) -> Self {
        let run = device
            .running_device
            .as_ref()
            .zip(run_class)
            .map(|(running, class)| DeviceRunView::from_running(running, class));
        Self {
            id: device.id.0,
            name: device.name.clone(),
            device_type: device_type_str(device.device_type).to_owned(),
            status: DeviceState::from(device.status),
            firmware: device.firmware_version_display_name.clone(),
            firmware_id: device.firmware_version_id.as_ref().map(|id| id.0.clone()),
            last_snapshot_id: device.last_snapshot_id.map(|id| id.0),
            last_snapshot_name: device.last_snapshot_name.clone(),
            note: device.note.clone(),
            serial_number: device.serial_number.clone(),
            run,
        }
    }
}

/// One entry in device run history.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunView {
    /// The numeric run ID.
    pub run_id: i64,
    /// The run status string.
    pub status: String,
    /// The ownership class of the run.
    pub class: RunClassView,
    /// The creator user UUID.
    pub creator_id: String,
    /// The creator username.
    pub creator_username: String,
    /// The start timestamp, if present.
    pub started_at: Option<String>,
    /// The active timestamp, if present.
    pub running_at: Option<String>,
    /// The end timestamp, if present.
    pub ended_at: Option<String>,
    /// The elapsed run time in seconds.
    pub runtime_secs: i64,
    /// The maximum run time in seconds.
    pub max_runtime_secs: i64,
    /// The numeric snapshot ID.
    pub snapshot_id: i64,
    /// The snapshot name, if present.
    pub snapshot_name: Option<String>,
    /// The firmware display name, if present.
    pub firmware: Option<String>,
    /// The computed cost in USD.
    pub cost_usd: f64,
}

impl RunView {
    pub(crate) fn from_run(run: &Run, class: RunClassView) -> Self {
        let runtime_secs_u64 = u64::try_from(run.runtime).unwrap_or(0);
        Self {
            run_id: run.instance_id.0,
            status: run_status_str(run.status).to_owned(),
            class,
            creator_id: run.creator_id.0.clone(),
            creator_username: run.creator_username.clone(),
            started_at: run.started_at.clone(),
            running_at: run.running_at.clone(),
            ended_at: run.ended_at.clone(),
            runtime_secs: run.runtime,
            max_runtime_secs: run.max_runtime,
            snapshot_id: run.snapshot_id.0,
            snapshot_name: run.snapshot_name.clone(),
            firmware: run.firmware_version_display_name.clone(),
            cost_usd: cost_usd(Duration::from_secs(runtime_secs_u64)),
        }
    }

    /// Build a [`RunView`] for an active run when the runs list hides it.
    pub(crate) fn from_running(
        device: &Device,
        running: &RunningDevice,
        class: RunClassView,
        creator_username: String,
        now: SystemTime,
    ) -> Self {
        let status = if DeviceState::from(device.status) == DeviceState::Running {
            "running"
        } else {
            "pending"
        };
        let elapsed_secs = running
            .started_at
            .as_deref()
            .and_then(parse_timestamp)
            .and_then(|started| now.duration_since(started).ok())
            .map_or(0, |elapsed| elapsed.as_secs());
        let runtime_secs = i64::try_from(elapsed_secs).unwrap_or(i64::MAX);
        Self {
            run_id: running.id.0,
            status: status.to_owned(),
            class,
            creator_id: running.creator_id.0.clone(),
            creator_username,
            started_at: running.started_at.clone(),
            running_at: running.running_at.clone(),
            ended_at: None,
            runtime_secs,
            max_runtime_secs: running.max_runtime,
            snapshot_id: running.snapshot_id.0,
            snapshot_name: running.snapshot_name.clone(),
            firmware: device.firmware_version_display_name.clone(),
            cost_usd: cost_usd(Duration::from_secs(elapsed_secs)),
        }
    }
}

/// A device snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotView {
    /// The numeric snapshot ID.
    pub id: i64,
    /// The snapshot name, if present.
    pub name: Option<String>,
    /// `true` for the base snapshot.
    pub base: bool,
    /// `true` for the live snapshot.
    pub live: bool,
    /// `true` when the snapshot is ready, if reported.
    pub ready: Option<bool>,
    /// The creation timestamp.
    pub created_at: String,
    /// The optional note text.
    pub note: Option<String>,
    /// The parent snapshot ID, if present.
    pub parent_id: Option<i64>,
    /// The firmware display name, if present.
    pub firmware: Option<String>,
    /// The firmware version ID, if present.
    pub firmware_id: Option<String>,
}

impl From<&Snapshot> for SnapshotView {
    fn from(snapshot: &Snapshot) -> Self {
        Self {
            id: snapshot.id.0,
            name: snapshot.name.clone(),
            base: snapshot.base,
            live: snapshot.live,
            ready: snapshot.ready,
            created_at: snapshot.created_at.clone(),
            note: snapshot.note.clone(),
            parent_id: snapshot.parent_id.map(|id| id.0),
            firmware: snapshot.firmware_version_display_name.clone(),
            firmware_id: snapshot.firmware_version_id.as_ref().map(|id| id.0.clone()),
        }
    }
}

/// Short reference to a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SnapshotRef {
    /// The numeric snapshot ID.
    pub id: i64,
    /// The snapshot name, if present.
    pub name: Option<String>,
}

/// Short reference to a firmware version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirmwareRef {
    /// The firmware version ID.
    pub id: String,
    /// The firmware display name, if present.
    pub name: Option<String>,
}

/// The result of a snapshot delete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeletedSnapshot {
    /// The numeric device ID.
    pub device_id: i64,
    /// The deleted snapshot reference.
    pub snapshot: SnapshotRef,
}

/// Scope of a usage query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageScope {
    /// Usage for the authenticated user.
    User,
    /// Usage for the full organisation.
    Organisation,
}

/// Bucket step of a usage query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageStep {
    /// One hour (`1h`).
    Hour,
    /// One day (`24h`).
    Day,
    /// One week (`1w`).
    Week,
    /// One month (`1mo`).
    Month,
}

impl From<UsageStep> for UsageInterval {
    fn from(step: UsageStep) -> Self {
        match step {
            UsageStep::Hour => Self::Hour,
            UsageStep::Day => Self::Day,
            UsageStep::Week => Self::Week,
            UsageStep::Month => Self::Month,
        }
    }
}

/// One bucket in a [`UsageView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsageBucketView {
    /// The bucket start timestamp.
    pub start: String,
    /// The bucket stop timestamp.
    pub stop: String,
    /// Billable minutes in the bucket.
    pub minutes: i64,
    /// The user email for per-user organisation buckets.
    pub user_email: Option<String>,
}

/// The result of a usage query.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UsageView {
    /// The requested usage scope.
    pub scope: UsageScope,
    /// The query start timestamp.
    pub start: String,
    /// The query end timestamp.
    pub end: String,
    /// The interval text from RCE.
    pub interval: String,
    /// The sum of minutes in the total buckets.
    pub total_minutes: i64,
    /// The computed cost in USD for `total_minutes`.
    pub cost_usd: f64,
    /// Total buckets, followed by per-user buckets for organisation scope.
    pub buckets: Vec<UsageBucketView>,
}

/// The result of a device start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartOutcome {
    /// The device view after the start.
    pub device: DeviceView,
    /// The numeric run ID.
    pub run_id: i64,
    /// The snapshot that started the device.
    pub snapshot: SnapshotRef,
    /// The firmware that started the device.
    pub firmware: FirmwareRef,
    /// The requested maximum run time in seconds.
    pub max_runtime_secs: u32,
    /// `true` when the call waited for `running`.
    pub waited: bool,
    /// Notices collected during the start.
    pub notices: Vec<Notice>,
}

/// The result of a device stop.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StopOutcome {
    /// The numeric device ID.
    pub device_id: i64,
    /// The device name.
    pub device_name: String,
    /// The numeric run ID, if a run was active.
    pub run_id: Option<i64>,
    /// The ownership class of the stopped run, if present.
    pub class: Option<RunClassView>,
    /// `true` when the engine sent `POST /stop`.
    pub stop_sent: bool,
    /// The device state after the stop or wait.
    pub status: Option<DeviceState>,
    /// The final run time in seconds, if waited.
    pub runtime_secs: Option<i64>,
    /// The computed cost in USD, if waited.
    pub cost_usd: Option<f64>,
    /// Notices collected during the stop.
    pub notices: Vec<Notice>,
}

/// The selected target device and active run for a control operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetView {
    /// The numeric device ID.
    pub device_id: i64,
    /// The device name.
    pub device_name: String,
    /// The numeric run ID.
    pub run_id: i64,
    /// The ownership class of the run.
    pub class: RunClassView,
}

/// The readiness result of a wait for a device instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadyView {
    /// The numeric device ID.
    pub device_id: i64,
    /// The device name.
    pub device_name: String,
    /// The numeric run ID.
    pub run_id: i64,
    /// The ownership class of the run.
    pub class: RunClassView,
    /// `true` when the instance and its input are ready.
    pub ready: bool,
}

/// The remote key action sent to a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyAction {
    /// A key press and release (`press`).
    Press,
    /// A key press down (`down`).
    Down,
    /// A key release (`up`).
    Up,
}

/// The result of a remote key operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeysOutcome {
    /// The numeric device ID.
    pub device_id: i64,
    /// The numeric run ID.
    pub run_id: i64,
    /// The remote key action sent to the device.
    pub action: KeyAction,
    /// The `Display` text of each key in send order.
    pub keys: Vec<String>,
    /// The delay between two keys in milliseconds.
    pub delay_ms: u64,
}

/// The result of a text input operation.
///
/// This view never holds the text itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextOutcome {
    /// The numeric device ID.
    pub device_id: i64,
    /// The numeric run ID.
    pub run_id: i64,
    /// The number of characters sent to the device.
    pub characters: usize,
    /// The delay between two keys in milliseconds.
    pub delay_ms: u64,
}

/// An app entry from an ECP XML answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppView {
    /// The app ID, when present.
    pub id: Option<String>,
    /// The trimmed app name.
    pub name: String,
    /// The app `type` attribute, when present.
    pub kind: Option<String>,
    /// The app `version` attribute, when present.
    pub version: Option<String>,
}

/// The active app and optional screensaver from `query/active-app`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveAppView {
    /// The numeric device ID.
    pub device_id: i64,
    /// The active app, when present.
    pub app: Option<AppView>,
    /// The active screensaver, when present.
    pub screensaver: Option<AppView>,
}

/// The result of an ECP app launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchOutcome {
    /// The numeric device ID.
    pub device_id: i64,
    /// The numeric run ID.
    pub run_id: i64,
    /// The launched app ID.
    pub app_id: String,
    /// The launch parameters in sorted key order.
    pub params: BTreeMap<String, String>,
    /// The HTTP status code returned by the device.
    pub status: u16,
}

/// The result of an ECP HTTP request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcpView {
    /// The numeric device ID.
    pub device_id: i64,
    /// The HTTP method (`GET` or `POST`).
    pub method: String,
    /// The ECP path with no leading `/`.
    pub path: String,
    /// The HTTP status code returned by the device.
    pub status: u16,
    /// The `Content-Type` header value, when present.
    pub content_type: Option<String>,
    /// The answer body as UTF-8 text with replacement characters.
    pub body: String,
}

/// The final outcome of a sideload operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SideloadResult {
    /// The device installed the new developer app (`installed`).
    Installed,
    /// The archive matched the installed app (`identical`).
    Identical,
    /// The device deleted the developer app (`deleted`).
    Deleted,
}

impl From<SideloadOutcome> for SideloadResult {
    fn from(outcome: SideloadOutcome) -> Self {
        match outcome {
            SideloadOutcome::Installed => Self::Installed,
            SideloadOutcome::Identical => Self::Identical,
            SideloadOutcome::Deleted => Self::Deleted,
        }
    }
}

/// One message parsed from the developer installer HTML reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallerMessageView {
    /// The message type, for example `success`, `info`, or `error`.
    pub kind: String,
    /// The message text from the installer.
    pub text: String,
}

impl From<InstallerMessage> for InstallerMessageView {
    fn from(message: InstallerMessage) -> Self {
        Self {
            kind: message.kind,
            text: message.text,
        }
    }
}

/// The result of a sideload install or delete operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideloadView {
    /// The numeric device ID.
    pub device_id: i64,
    /// The numeric run ID.
    pub run_id: i64,
    /// The final sideload outcome.
    pub outcome: SideloadResult,
    /// The installer route that served the operation.
    pub route: String,
    /// The messages parsed from the installer reply.
    pub messages: Vec<InstallerMessageView>,
}

impl SideloadView {
    pub(crate) fn from_report(device_id: i64, run_id: i64, report: SideloadReport) -> Self {
        Self {
            device_id,
            run_id,
            outcome: SideloadResult::from(report.outcome),
            route: report.route,
            messages: report
                .messages
                .into_iter()
                .map(InstallerMessageView::from)
                .collect(),
        }
    }
}

/// One decoded line from a device log stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// The log source name, or `console` for a console port stream.
    pub source: String,
    /// The TCP port number, when the source is a port bridge.
    pub port: Option<u16>,
    /// The decoded line text with no line end.
    pub text: String,
    /// The monotonic cursor of the line when it comes from a session host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
}

fn device_type_str(kind: DeviceType) -> &'static str {
    match kind {
        DeviceType::Tv => "tv",
        DeviceType::Stb => "stb",
        DeviceType::Streambar => "streambar",
        DeviceType::Other => "other",
    }
}

pub(crate) fn run_status_str(status: RunStatus) -> &'static str {
    match status {
        RunStatus::Created => "created",
        RunStatus::Pending => "pending",
        RunStatus::Running => "running",
        RunStatus::Completed => "completed",
        RunStatus::Failed => "failed",
        RunStatus::Crashed => "crashed",
        RunStatus::Unknown => "unknown",
        RunStatus::Other => "other",
    }
}

/// Minimum, median, and maximum summary for keyframe intervals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IntervalView {
    /// Minimum interval value.
    pub min: u64,
    /// Median interval value.
    pub median: u64,
    /// Maximum interval value.
    pub max: u64,
}

/// Video statistics reported by a media probe.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VideoProbeView {
    /// Total H.264 RTP packets delivered to the assembler.
    pub packets: u64,
    /// Total H.264 RTP payload bytes received.
    pub bytes: u64,
    /// Total complete access units delivered.
    pub units: u64,
    /// Total keyframe access units delivered.
    pub keyframes: u64,
    /// Total keyframes that contain both SPS and PPS.
    pub keyframes_with_parameter_sets: u64,
    /// Average frame rate computed over the RTP timestamp span.
    pub frames_per_second: f64,
    /// Keyframe interval summary in access units.
    pub keyframe_interval_units: Option<IntervalView>,
    /// Keyframe interval summary in milliseconds of RTP time.
    pub keyframe_interval_ms: Option<IntervalView>,
    /// Cropped video width from the first parsed SPS.
    pub width: Option<u32>,
    /// Cropped video height from the first parsed SPS.
    pub height: Option<u32>,
    /// H.264 `profile_idc` from the first parsed SPS.
    pub profile_idc: Option<u8>,
    /// H.264 `level_idc` from the first parsed SPS.
    pub level_idc: Option<u8>,
    /// Total video NACK packets sent.
    pub nacks_sent: u64,
    /// Total absent RTP packets recovered by NACK.
    pub recovered_packets: u64,
    /// Total absent RTP packets skipped after a hold timeout.
    pub lost_packets: u64,
    /// Total damaged access units dropped.
    pub dropped_units: u64,
    /// Total late RTP packets dropped.
    pub late_packets: u64,
    /// Total delivered access units marked `after_loss`.
    pub units_after_loss: u64,
}

/// Audio statistics reported by a media probe.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AudioProbeView {
    /// Total Opus audio packets delivered.
    pub packets: u64,
    /// Total Opus RTP payload bytes received.
    pub bytes: u64,
    /// Total absent audio sequence numbers counted.
    pub lost_packets: u64,
    /// Average audio packet rate over the probe duration.
    pub packets_per_second: f64,
}

/// Clip file summary reported when a probe wrote a `.rvclip` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClipProbeView {
    /// Output path of the written clip file.
    pub path: String,
    /// Number of RTP records written to the clip file.
    pub records: u64,
}

/// Result returned by [`crate::MediaTarget::probe`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProbeView {
    /// Numeric device ID.
    pub device_id: i64,
    /// Numeric run ID.
    pub run_id: i64,
    /// Active TURN transport (`"udp"` or `"tls"`).
    pub transport: String,
    /// Requested TURN transport choice.
    pub requested: TurnChoice,
    /// Fallback reason when `Auto` switched from UDP to TLS.
    pub fallback: Option<String>,
    /// `true` when the probe ran for the full requested duration.
    pub complete: bool,
    /// Elapsed time in milliseconds from the first keyframe to the end.
    pub duration_ms: u64,
    /// Elapsed time in milliseconds from the start to the first packet.
    pub first_packet_ms: Option<u64>,
    /// Elapsed time in milliseconds from the start to the first keyframe.
    pub first_keyframe_ms: Option<u64>,
    /// Video statistics.
    pub video: VideoProbeView,
    /// Audio statistics.
    pub audio: AudioProbeView,
    /// Clip file summary, when requested.
    pub clip: Option<ClipProbeView>,
}

/// Round `ms` to three decimal places.
pub(crate) fn round_ms_3(ms: f64) -> f64 {
    (ms * 1000.0).round() / 1000.0
}

/// Result view for a rendered still image.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenshotView {
    /// Capture source: `"live"` or `"clip"`.
    pub source: String,
    /// Target device ID for a live capture.
    pub device_id: Option<i64>,
    /// Target run ID for a live capture.
    pub run_id: Option<i64>,
    /// Output file path, or `None` for stdout or before save.
    pub path: Option<String>,
    /// Encoded image format.
    pub format: StillFormat,
    /// Encoded image size in bytes.
    pub bytes: u64,
    /// Encoded output image summary.
    pub image: ImageView,
    /// Source decoded frame summary.
    pub frame: FrameView,
    /// Detected active picture area.
    pub active_area: AreaView,
    /// Crop rectangle converted from the frame.
    pub crop: RectView,
    /// Color matrix and sample range.
    pub color: ColorView,
    /// Decoder metadata.
    pub decoder: DecoderView,
    /// Decode pipeline statistics.
    pub decode: DecodeStatsView,
    /// Capture and encode times.
    pub times: StillTimesView,
    /// Selected TURN transport (`"udp"` or `"tls"`) for a live capture.
    pub transport: Option<String>,
}

/// Encoded output image dimensions and RGBA MD5.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageView {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Lowercase MD5 of the packed RGBA bytes before encode.
    pub rgba_md5: String,
}

/// Source decoded frame summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameView {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Extended RTP timestamp in 90 kHz ticks.
    pub timestamp_90khz: u64,
    /// Whether the unit was a keyframe.
    pub keyframe: bool,
    /// Output frame sequence number.
    pub sequence: u64,
    /// Lowercase MD5 of the packed I420 planes.
    pub yuv_md5: String,
}

/// Serializable pixel rectangle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RectView {
    /// Left edge in pixels.
    pub x: u32,
    /// Top edge in pixels.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl From<rv_decode::Rect> for RectView {
    fn from(rect: rv_decode::Rect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        }
    }
}

/// Serializable active picture area with its rule name.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AreaView {
    /// Left edge in pixels.
    pub x: u32,
    /// Top edge in pixels.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Rule name (`"full"`, `"ui_1280x720"`, or `"blank"`).
    pub rule: String,
}

impl From<rv_decode::ActiveArea> for AreaView {
    fn from(area: rv_decode::ActiveArea) -> Self {
        Self {
            x: area.rect.x,
            y: area.rect.y,
            width: area.rect.width,
            height: area.rect.height,
            rule: area.rule.as_str().to_owned(),
        }
    }
}

/// Serializable color matrix and sample range.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColorView {
    /// Matrix name (`"bt709"` or `"bt601"`).
    pub matrix: String,
    /// Range name (`"limited"` or `"full"`).
    pub range: String,
}

impl From<rv_decode::ColorSpec> for ColorView {
    fn from(color: rv_decode::ColorSpec) -> Self {
        let matrix = match color.matrix {
            rv_decode::Matrix::Bt601 => "bt601",
            rv_decode::Matrix::Bt709 => "bt709",
        };
        let range = match color.range {
            rv_decode::Range::Limited => "limited",
            rv_decode::Range::Full => "full",
        };
        Self {
            matrix: matrix.to_owned(),
            range: range.to_owned(),
        }
    }
}

/// Serializable video decoder info.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecoderView {
    /// Backend lowercase name.
    pub backend: String,
    /// Decoder display name.
    pub name: String,
    /// Optional decoder version string.
    pub version: Option<String>,
    /// Whether hardware acceleration is active, when known.
    pub hardware: Option<bool>,
}

impl From<&rv_decode::DecoderInfo> for DecoderView {
    fn from(info: &rv_decode::DecoderInfo) -> Self {
        Self {
            backend: info.backend.as_str().to_owned(),
            name: info.name.clone(),
            version: info.version.clone(),
            hardware: info.hardware,
        }
    }
}

/// Serializable decode pipeline counters.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecodeStatsView {
    /// Units received by the pipeline.
    pub units: u64,
    /// Decoded frames produced.
    pub frames: u64,
    /// Units skipped before decode.
    pub skipped: u64,
    /// Units dropped at the thread queue.
    pub dropped: u64,
    /// Decode or flush errors.
    pub errors: u64,
    /// Backend resets performed.
    pub resets: u64,
}

impl From<&rv_decode::DecoderStats> for DecodeStatsView {
    fn from(stats: &rv_decode::DecoderStats) -> Self {
        Self {
            units: stats.units_in,
            frames: stats.frames_out,
            skipped: stats.units_skipped,
            dropped: stats.units_dropped,
            errors: stats.errors,
            resets: stats.resets,
        }
    }
}

/// Capture, decode, convert, and encode times for a still.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StillTimesView {
    /// Time in ms from media run start to the first packet (live only).
    pub first_packet_ms: Option<u64>,
    /// Time in ms from media run start to the first keyframe (live only).
    pub first_keyframe_ms: Option<u64>,
    /// Time in ms from capture start to the first decoded frame (live only).
    pub first_frame_ms: Option<u64>,
    /// Total capture time in ms, including close.
    pub capture_ms: u64,
    /// Mean backend decode call time in ms, rounded to 3 decimals.
    pub decode_ms_mean: f64,
    /// Maximum backend decode call time in ms, rounded to 3 decimals.
    pub decode_ms_max: f64,
    /// Color convert and scale time in ms, rounded to 3 decimals.
    pub convert_ms: f64,
    /// Image encode time in ms, rounded to 3 decimals.
    pub encode_ms: f64,
}

/// Status of one [`CheckView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    /// The check passed.
    Ok,
    /// The check passed with a warning.
    Warn,
    /// The check failed.
    Fail,
}

/// One diagnostic check from [`crate::doctor::doctor`].
#[derive(Debug, Clone, Serialize)]
pub struct CheckView {
    /// Check name, for example `"decoder"`.
    pub name: String,
    /// Check status.
    pub status: CheckStatus,
    /// Short detail text.
    pub detail: String,
    /// Optional fix text when the check failed.
    pub fix: Option<String>,
    /// Optional decoder info for the `"decoder"` check.
    pub decoder: Option<DecoderView>,
}

/// Overall output of [`crate::doctor::doctor`].
#[derive(Debug, Clone, Serialize)]
pub struct DoctorView {
    /// `true` when no check has status [`CheckStatus::Fail`].
    pub ok: bool,
    /// Individual check results.
    pub checks: Vec<CheckView>,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::Value;

    use super::{DeviceRunView, DeviceState, DeviceView, RunClassView, cost_usd};

    #[test]
    fn cost_usd_rounds_to_six_decimals() {
        assert_eq!(cost_usd(Duration::from_secs(0)), 0.0);
        assert_eq!(cost_usd(Duration::from_secs(60)), 0.003333);
        assert_eq!(cost_usd(Duration::from_secs(125)), 0.006944);
        assert_eq!(cost_usd(Duration::from_secs(3_600)), 0.2);
    }

    #[test]
    fn device_view_and_run_class_json_names_match_design() {
        let view = DeviceView {
            id: 101,
            name: String::from("box-1"),
            device_type: String::from("stb"),
            status: DeviceState::Running,
            firmware: Some(String::from("v16.1.4")),
            firmware_id: Some(String::from("fw-3")),
            last_snapshot_id: Some(1002),
            last_snapshot_name: Some(String::from("Live")),
            note: None,
            serial_number: Some(String::from("SN-1")),
            run: Some(DeviceRunView {
                run_id: 5001,
                class: RunClassView::Foreign,
                creator_id: String::from("u-1"),
                started_at: Some(String::from("2026-01-01T00:00:01Z")),
                running_at: None,
                max_runtime_secs: 3_600,
                snapshot_id: 1002,
                snapshot_name: Some(String::from("Live")),
                firmware_id: Some(String::from("fw-3")),
            }),
        };

        let value: Value = serde_json::to_value(&view).expect("serialize device");
        assert_eq!(value["id"], 101);
        assert_eq!(value["device_type"], "stb");
        assert_eq!(value["status"], "running");
        assert_eq!(value["last_snapshot_id"], 1002);
        assert_eq!(value["serial_number"], "SN-1");
        assert_eq!(value["run"]["run_id"], 5001);
        assert_eq!(value["run"]["class"], "foreign");
        assert_eq!(value["run"]["max_runtime_secs"], 3_600);

        assert_eq!(
            serde_json::to_string(&RunClassView::Owned).unwrap(),
            "\"owned\""
        );
        assert_eq!(
            serde_json::to_string(&RunClassView::User).unwrap(),
            "\"user\""
        );
        assert_eq!(
            serde_json::to_string(&RunClassView::Foreign).unwrap(),
            "\"foreign\""
        );
    }
}
