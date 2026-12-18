//! Request and response types that are not engine views.

use std::collections::BTreeMap;
use std::fmt;

use rv_engine::{
    DeviceKind, KeysOutcome, ScreenshotView, SessionView, StateName, StillFormat, UsageScope,
    UsageStep,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::instance::InstanceFile;

/// The response body of `GET /v1/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthView {
    /// The health text, always `"ok"`.
    pub status: String,
    /// The process ID of the host.
    pub pid: u32,
    /// The version text of the host.
    pub version: String,
}

/// The stop policy field of [`CloseRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopField {
    /// Apply the default ownership and `keep_running` rules of the session.
    #[default]
    Default,
    /// Leave the device active after the session closes.
    Keep,
    /// Stop the device when the session closes.
    Stop,
}

/// The request body of `POST /v1/session/close`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseRequest {
    /// The stop policy for the close operation.
    #[serde(default)]
    pub stop: StopField,
    /// Permit a stop of a foreign run. Valid only when `stop` is `"stop"`.
    #[serde(default)]
    pub force: bool,
}

/// The remote key action of [`KeysRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeysAction {
    /// Press and release one or more keys in order.
    Press,
    /// Hold one key down.
    Down,
    /// Release one held key.
    Up,
    /// Release each held key in press order.
    Release,
}

/// The request body of `POST /v1/session/keys`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeysRequest {
    /// The key action to perform.
    pub action: KeysAction,
    /// The remote key names for the action.
    #[serde(default)]
    pub keys: Vec<String>,
    /// The delay between key presses in milliseconds. Valid only for `press`.
    #[serde(default)]
    pub delay_ms: u64,
}

/// The response body of `POST /v1/session/keys`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeysResponse {
    /// One outcome for each key operation that ran.
    pub outcomes: Vec<KeysOutcome>,
}

/// The request body of `POST /v1/session/text`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextRequest {
    /// The literal text to send to the device.
    pub text: String,
    /// The delay between key presses in milliseconds.
    #[serde(default)]
    pub delay_ms: u64,
}

impl fmt::Debug for TextRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextRequest")
            .field("text", &"<redacted>")
            .field("delay_ms", &self.delay_ms)
            .finish()
    }
}

/// The request body of `POST /v1/session/launch`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRequest {
    /// The app ID to launch.
    pub app: String,
    /// Optional launch parameters sent in sorted key order.
    #[serde(default)]
    pub params: BTreeMap<String, String>,
}

/// The crop area option of [`StillQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AreaField {
    /// The detected active picture area.
    #[default]
    Active,
    /// The full decoded video frame.
    Full,
}

/// The response form option of [`StillQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StillForm {
    /// Raw encoded image bytes with `image/png` or `image/jpeg`.
    #[default]
    Image,
    /// JSON body with [`ScreenshotView`] and base64-encoded bytes.
    Json,
}

/// The query parameters of `GET /v1/session/screenshot`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StillQuery {
    /// The output image format (`png` or `jpeg`).
    pub format: Option<StillFormat>,
    /// The JPEG quality from 1 to 100. Valid only when `format` is `jpeg`.
    pub quality: Option<u8>,
    /// Optional target output width in pixels.
    pub width: Option<u32>,
    /// The crop area (`active` or `full`).
    pub area: Option<AreaField>,
    /// The response form (`image` or `json`).
    pub form: Option<StillForm>,
}

/// The JSON response body of `GET /v1/session/screenshot?form=json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StillJson {
    /// Metadata for the rendered still image.
    pub still: ScreenshotView,
    /// Standard base64-encoded image bytes.
    pub image_base64: String,
}

/// The wait condition kind of [`WaitRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    /// Wait until the session enters `state`.
    State,
    /// Wait until the session reaches a terminal state.
    End,
    /// Wait until the video stream enters `live`.
    VideoLive,
    /// Wait until luma change stays at or below `threshold` for `quiet_ms`.
    Stable,
}

/// The request body of `POST /v1/session/wait`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaitRequest {
    /// The wait condition kind.
    #[serde(rename = "for")]
    pub kind: WaitKind,
    /// The target state. Valid and required only when `for` is `state`.
    pub state: Option<StateName>,
    /// Required quiet duration in milliseconds. Valid only when `for` is `stable`.
    pub quiet_ms: Option<u64>,
    /// Maximum changed fraction from 0 to 1. Valid only when `for` is `stable`.
    pub threshold: Option<f64>,
    /// Time limit in milliseconds from 1 to 600000 (default 30000).
    pub timeout_ms: Option<u64>,
}

/// The request body of `POST /v1/session/sideload`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SideloadRequest {
    /// The ZIP channel archive encoded with standard base64.
    pub archive_base64: String,
    /// Optional developer password. Overrides the host password when non-empty.
    pub dev_password: Option<String>,
}

impl fmt::Debug for SideloadRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SideloadRequest")
            .field("archive_base64_len", &self.archive_base64.len())
            .field(
                "dev_password",
                &self.dev_password.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// The optional request body of `DELETE /v1/session/sideload`.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SideloadDeleteRequest {
    /// Optional developer password. Overrides the host password when non-empty.
    #[serde(default)]
    pub dev_password: Option<String>,
}

impl fmt::Debug for SideloadDeleteRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SideloadDeleteRequest")
            .field(
                "dev_password",
                &self.dev_password.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// The scope option of [`UsageQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageScopeField {
    /// Usage for the authenticated user.
    #[default]
    User,
    /// Usage for the full organisation.
    Org,
}

impl From<UsageScopeField> for UsageScope {
    fn from(value: UsageScopeField) -> Self {
        match value {
            UsageScopeField::User => Self::User,
            UsageScopeField::Org => Self::Organisation,
        }
    }
}

/// The bucket interval option of [`UsageQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageIntervalField {
    /// One hour.
    Hour,
    /// One day.
    #[default]
    Day,
    /// One week.
    Week,
    /// One month.
    Month,
}

impl From<UsageIntervalField> for UsageStep {
    fn from(value: UsageIntervalField) -> Self {
        match value {
            UsageIntervalField::Hour => Self::Hour,
            UsageIntervalField::Day => Self::Day,
            UsageIntervalField::Week => Self::Week,
            UsageIntervalField::Month => Self::Month,
        }
    }
}

/// The hardware device type field for firmware and device creation requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceTypeField {
    /// A TV device.
    Tv,
    /// A set-top box.
    Stb,
}

impl From<DeviceTypeField> for DeviceKind {
    fn from(value: DeviceTypeField) -> Self {
        match value {
            DeviceTypeField::Tv => Self::Tv,
            DeviceTypeField::Stb => Self::Stb,
        }
    }
}

/// The query parameters of `GET /v1/usage`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageQuery {
    /// Query scope (`user` or `org`, default `user`).
    pub scope: Option<UsageScopeField>,
    /// Number of days from 1 to 366 (default 30).
    pub days: Option<u32>,
    /// Bucket interval (`hour`, `day`, `week`, or `month`, default `day`).
    pub interval: Option<UsageIntervalField>,
}

/// The query parameters of `GET /v1/firmware`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FirmwareQuery {
    /// Optional device type filter (`tv` or `stb`).
    #[serde(rename = "type")]
    pub kind: Option<DeviceTypeField>,
}

/// The request body of `POST /v1/devices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewDeviceRequest {
    /// The name of the new device.
    pub name: String,
    /// The hardware type (`tv` or `stb`).
    #[serde(rename = "type")]
    pub kind: DeviceTypeField,
    /// An optional device note.
    pub note: Option<String>,
}

/// The request body of `PATCH /v1/devices/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevicePatch {
    /// Optional new device name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional note update. Absent leaves the note unchanged; `null` clears it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_present_option"
    )]
    pub note: Option<Option<String>>,
}

fn deserialize_present_option<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// The request body of `POST /v1/devices/{id}/start`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartRequest {
    /// Snapshot name, ID, or `live`. Absent selects `live`.
    pub snapshot: Option<String>,
    /// Firmware ID, display name, or version family.
    pub firmware: Option<String>,
    /// Optional maximum run time override in whole seconds.
    pub max_runtime_secs: Option<u64>,
    /// Permit a start from the base snapshot.
    #[serde(default)]
    pub allow_base: bool,
    /// Permit a start of a device in the protect list.
    #[serde(default)]
    pub allow_protected: bool,
    /// Optional wait limit in whole seconds. Zero or absent skips the wait.
    pub wait_secs: Option<u64>,
}

/// The request body of `POST /v1/devices/{id}/stop`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopRequest {
    /// Refuse the stop when the active run ID differs from this value.
    pub run_id: Option<i64>,
    /// Permit a stop of a foreign run.
    #[serde(default)]
    pub force: bool,
    /// Permit a stop of a device in the protect list.
    #[serde(default)]
    pub allow_protected: bool,
    /// Wait for `shutdown` and read the final run cost.
    #[serde(default)]
    pub wait: bool,
}

/// The query parameters of `GET /v1/devices/{id}/runs`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunsQuery {
    /// Optional maximum number of run records to return.
    pub limit: Option<usize>,
}

/// The request body of `POST /v1/devices/{id}/snapshots`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSnapshotRequest {
    /// The name of the new snapshot.
    pub name: String,
    /// An optional snapshot note.
    pub note: Option<String>,
}

/// The request body of `PATCH /v1/devices/{id}/snapshots/{snapshot}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotPatch {
    /// The new snapshot name.
    pub name: String,
}

/// Public summary of one live session host, with no bearer token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceView {
    /// The numeric device ID.
    pub device_id: i64,
    /// The device name.
    pub device_name: String,
    /// The process ID of the host.
    pub pid: u32,
    /// The profile name of the host.
    pub profile: String,
    /// The base loopback URL of the host API.
    pub api_url: String,
    /// The RFC 3339 start timestamp of the host.
    pub started_at: String,
    /// `false` for `serve`, `true` for a host with a window.
    pub window: bool,
    /// The current session state name, when known.
    pub state: Option<String>,
    /// The active run ID, when known.
    pub run_id: Option<i64>,
}

impl InstanceView {
    /// Build an [`InstanceView`] from an [`InstanceFile`] and an optional [`SessionView`].
    pub fn from_file(file: &InstanceFile, session: Option<&SessionView>) -> Self {
        Self {
            device_id: file.device_id,
            device_name: file.device_name.clone(),
            pid: file.pid,
            profile: file.profile.clone(),
            api_url: file.api_url.clone(),
            started_at: file.started_at.clone(),
            window: file.window,
            state: session.map(|view| view.state.name().as_str().to_owned()),
            run_id: session.and_then(|view| view.run_id),
        }
    }
}
