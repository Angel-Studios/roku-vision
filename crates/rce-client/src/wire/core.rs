//! Wire types for the RCE Core API.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::Secret;

/// The numeric identifier of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DeviceId(pub i64);

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The numeric identifier of a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SnapshotId(pub i64);

impl fmt::Display for SnapshotId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The numeric identifier of a device run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RunId(pub i64);

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The identifier of a firmware version.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FirmwareId(pub String);

impl fmt::Display for FirmwareId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The UUID identifier of a user.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UserId(pub String);

impl UserId {
    /// Compare two user identifiers with ASCII letter case ignored.
    pub fn same_user(&self, other: &UserId) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }
}

impl fmt::Display for UserId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The hardware type of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceType {
    /// A TV device (`tv`).
    Tv,
    /// A set-top box (`stb`).
    Stb,
    /// A Streambar device (`streambar`).
    Streambar,
    /// Any device type that this client does not know.
    #[serde(other)]
    Other,
}

/// The hardware type in a device create request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NewDeviceType {
    /// A TV device (`tv`).
    Tv,
    /// A set-top box (`stb`).
    Stb,
}

/// The lifecycle state of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeviceStatus {
    /// The device is off (`shutdown`).
    Shutdown,
    /// The device starts up (`pending`).
    Pending,
    /// The device runs (`running`).
    Running,
    /// Any device state that this client does not know.
    #[serde(other)]
    Other,
}

/// The lifecycle state of a device run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    /// The server created the run (`created`).
    Created,
    /// The run waits to start (`pending`).
    Pending,
    /// The run is active (`running`).
    Running,
    /// The run stopped with success (`completed`).
    Completed,
    /// The run failed (`failed`).
    Failed,
    /// The run stopped with a crash (`crashed`).
    Crashed,
    /// The server reported `unknown`.
    Unknown,
    /// Any run state that this client does not know.
    #[serde(other)]
    Other,
}

/// An ICE server entry for WebRTC connections.
#[derive(Debug, Clone, Deserialize)]
pub struct IceServer {
    /// The STUN or TURN server URLs.
    #[serde(default)]
    pub urls: Vec<String>,
    /// The optional TURN user name.
    #[serde(default)]
    pub username: Option<Secret>,
    /// The optional TURN credential.
    #[serde(default)]
    pub credential: Option<Secret>,
}

/// Details of an active device instance (wire `DeviceInstanceInfo`).
#[derive(Debug, Clone, Deserialize)]
pub struct RunningDevice {
    /// The identifier of this run.
    pub id: RunId,
    /// The UUID of the instance.
    pub instance_uuid: String,
    /// The user who started the instance.
    pub creator_id: UserId,
    /// The creation timestamp.
    pub created_at: String,
    /// The optional firmware version identifier.
    #[serde(default)]
    pub firmware_version_id: Option<FirmwareId>,
    /// The optional Instance API base URL.
    #[serde(default)]
    pub instance_api_url: Option<String>,
    /// The optional ICE server list for Janus.
    #[serde(default)]
    pub janus_ice_servers: Option<Vec<IceServer>>,
    /// The optional Janus session identifier.
    #[serde(default)]
    pub janus_id: Option<i64>,
    /// The optional Janus room pin.
    #[serde(default)]
    pub janus_pin: Option<Secret>,
    /// The optional Janus API token.
    #[serde(default)]
    pub janus_token: Option<Secret>,
    /// The optional Janus WebSocket URL.
    #[serde(default)]
    pub janus_websocket_url: Option<String>,
    /// The maximum runtime in seconds.
    pub max_runtime: i64,
    /// The optional timestamp when the instance became active.
    #[serde(default)]
    pub running_at: Option<String>,
    /// The snapshot identifier of this run.
    pub snapshot_id: SnapshotId,
    /// The optional snapshot name.
    #[serde(default)]
    pub snapshot_name: Option<String>,
    /// The optional start timestamp.
    #[serde(default)]
    pub started_at: Option<String>,
}

/// A virtual Roku device (wire `DeviceOut`).
#[derive(Debug, Clone, Deserialize)]
pub struct Device {
    /// The device identifier.
    pub id: DeviceId,
    /// The device name.
    pub name: String,
    /// The hardware type of the device.
    pub device_type: DeviceType,
    /// The creation timestamp.
    pub created_at: String,
    /// The optional device state.
    #[serde(default)]
    pub status: Option<DeviceStatus>,
    /// The optional account name.
    #[serde(default)]
    pub account_name: Option<String>,
    /// The optional firmware display name.
    #[serde(default)]
    pub firmware_version_display_name: Option<String>,
    /// The optional firmware version identifier.
    #[serde(default)]
    pub firmware_version_id: Option<FirmwareId>,
    /// The optional identifier of the last snapshot.
    #[serde(default)]
    pub last_snapshot_id: Option<SnapshotId>,
    /// The optional name of the last snapshot.
    #[serde(default)]
    pub last_snapshot_name: Option<String>,
    /// The optional note text.
    #[serde(default)]
    pub note: Option<String>,
    /// The optional custom properties map.
    #[serde(default)]
    pub properties: Option<Map<String, Value>>,
    /// The optional active instance details.
    #[serde(default)]
    pub running_device: Option<RunningDevice>,
    /// The optional serial number.
    #[serde(default)]
    pub serial_number: Option<String>,
    /// The identifiers of snapshots on this device.
    #[serde(default)]
    pub snapshots: Vec<SnapshotId>,
}

/// A record in device run history (wire `DeviceHistoryOut`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Run {
    /// The run identifier.
    pub instance_id: RunId,
    /// The creation timestamp.
    pub created_at: String,
    /// The user who started the run.
    pub creator_id: UserId,
    /// The user name of the creator.
    pub creator_username: String,
    /// The optional end timestamp.
    #[serde(default)]
    pub ended_at: Option<String>,
    /// The optional firmware display name.
    #[serde(default)]
    pub firmware_version_display_name: Option<String>,
    /// The optional firmware version identifier.
    #[serde(default)]
    pub firmware_version_id: Option<FirmwareId>,
    /// The maximum runtime in seconds.
    pub max_runtime: i64,
    /// The optional timestamp when the run became active.
    #[serde(default)]
    pub running_at: Option<String>,
    /// The elapsed runtime in seconds.
    pub runtime: i64,
    /// The snapshot identifier of this run.
    pub snapshot_id: SnapshotId,
    /// The optional snapshot name.
    #[serde(default)]
    pub snapshot_name: Option<String>,
    /// The optional start timestamp.
    #[serde(default)]
    pub started_at: Option<String>,
    /// The state of the run.
    pub status: RunStatus,
}

/// A device snapshot (wire `SnapshotOut`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Snapshot {
    /// The snapshot identifier.
    pub id: SnapshotId,
    /// True when this snapshot is the base snapshot.
    pub base: bool,
    /// True when this snapshot is the live snapshot.
    pub live: bool,
    /// The creation timestamp.
    pub created_at: String,
    /// The optional snapshot name.
    #[serde(default)]
    pub name: Option<String>,
    /// The optional note text.
    #[serde(default)]
    pub note: Option<String>,
    /// The optional parent snapshot identifier.
    #[serde(default)]
    pub parent_id: Option<SnapshotId>,
    /// The optional custom properties map.
    #[serde(default)]
    pub properties: Option<Map<String, Value>>,
    /// The optional readiness flag.
    #[serde(default)]
    pub ready: Option<bool>,
    /// The optional start timestamp.
    #[serde(default)]
    pub started_at: Option<String>,
    /// The identifiers of child snapshots.
    #[serde(default)]
    pub children: Vec<SnapshotId>,
    /// The optional firmware display name.
    #[serde(default)]
    pub firmware_version_display_name: Option<String>,
    /// The optional firmware version identifier.
    #[serde(default)]
    pub firmware_version_id: Option<FirmwareId>,
}

/// A firmware version entry (wire `FirmwareVersionOut`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Firmware {
    /// The firmware version identifier.
    pub firmware_version_id: FirmwareId,
    /// The optional firmware display name.
    #[serde(default)]
    pub display_name: Option<String>,
    /// The device type for this firmware.
    pub device_type: DeviceType,
}

/// An organisation record (wire `UserOrganisationOut`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Organisation {
    /// The numeric organisation identifier.
    pub id: i64,
    /// The identity provider identifier.
    pub idp_id: String,
    /// The organisation name.
    pub name: String,
    /// The maximum number of devices.
    pub max_devices: i64,
    /// The maximum number of snapshots.
    pub max_snapshots: i64,
    /// The maximum project runtime in seconds.
    pub max_project_runtime: i64,
    /// The current device count for each device type.
    #[serde(default)]
    pub current_devices: BTreeMap<String, i64>,
}

/// The authenticated user profile (wire `UserOut`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct User {
    /// The user identifier.
    pub id: UserId,
    /// The user name.
    pub username: String,
    /// The optional e-mail address.
    #[serde(default)]
    pub email: Option<String>,
    /// The optional full name.
    #[serde(default)]
    pub full_name: Option<String>,
    /// The organisation of the user.
    pub organisation: Organisation,
}

/// The plan state of an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlanStatus {
    /// The account is on a trial (`trial`).
    Trial,
    /// The trial quota is spent (`exhausted`).
    Exhausted,
    /// Any plan state that this client does not know.
    #[serde(other)]
    Other,
}

/// The trial minute counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct TrialMinutes {
    /// The total trial limit in minutes.
    pub mins_limit: i64,
    /// The used trial time in minutes.
    pub mins_used: i64,
}

/// The trial status answer from the Core API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct TrialStatus {
    /// The current plan state.
    pub plan_status: PlanStatus,
    /// The optional trial minute details.
    #[serde(default)]
    pub trial: Option<TrialMinutes>,
}

/// The bucket size for a usage query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum UsageInterval {
    /// One hour (`1h`).
    #[serde(rename = "1h")]
    Hour,
    /// One day (`24h`).
    #[serde(rename = "24h")]
    Day,
    /// One week (`1w`).
    #[serde(rename = "1w")]
    Week,
    /// One month (`1mo`).
    #[serde(rename = "1mo")]
    Month,
}

impl UsageInterval {
    /// Return the wire text for this usage interval.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::Day => "24h",
            Self::Week => "1w",
            Self::Month => "1mo",
        }
    }
}

/// Query parameters for a usage request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UsageQuery {
    /// The start timestamp in ISO 8601 format with a time zone.
    pub start: String,
    /// The end timestamp in ISO 8601 format with a time zone.
    pub end: String,
    /// The requested bucket interval.
    pub interval: UsageInterval,
}

/// One time bucket in a usage answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UsageBucket {
    /// The bucket start timestamp.
    pub start: String,
    /// The bucket stop timestamp.
    pub stop: String,
    /// The usage value in the bucket.
    pub value: i64,
}

/// A user usage answer (wire `UsageQueryOut`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Usage {
    /// The query start timestamp.
    pub start: String,
    /// The query end timestamp.
    pub end: String,
    /// The bucket interval text.
    pub interval: String,
    /// The e-mail address of the user.
    pub user_email: String,
    /// The usage buckets.
    #[serde(default)]
    pub buckets: Vec<UsageBucket>,
}

/// One per-user time bucket in an organisation usage answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UserUsageBucket {
    /// The bucket start timestamp.
    pub start: String,
    /// The bucket stop timestamp.
    pub stop: String,
    /// The e-mail address of the user.
    pub user_email: String,
    /// The usage value in the bucket.
    pub value: i64,
}

/// An organisation usage answer (wire `OrgUsageQueryOut`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OrgUsage {
    /// The query start timestamp.
    pub start: String,
    /// The query end timestamp.
    pub end: String,
    /// The bucket interval text.
    pub interval: String,
    /// The contact e-mail address of the organisation.
    pub org_email: String,
    /// The aggregate usage buckets.
    #[serde(default)]
    pub buckets: Vec<UsageBucket>,
    /// The per-user usage buckets.
    #[serde(default)]
    pub user_buckets: Vec<UserUsageBucket>,
}

/// A WebSocket message with an updated device state.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceStateMessage {
    /// The updated device snapshot.
    pub device: Device,
    /// The monotonic state version number.
    pub state_version: i64,
}

/// The request body to create a device.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeviceCreate {
    /// The device name.
    pub name: String,
    /// The device hardware type.
    pub device_type: NewDeviceType,
    /// The optional note text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The optional custom properties map.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<Map<String, Value>>,
}

/// The request body to update a device.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DeviceUpdate {
    /// The optional new device name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The optional note change. `Some(None)` sends `null` to clear the note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<Option<String>>,
    /// The optional custom properties map.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<Map<String, Value>>,
}

/// The request body to start a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartRequest {
    /// The snapshot identifier to boot.
    pub snapshot_id: SnapshotId,
    /// The firmware version identifier to boot.
    pub firmware_version_id: FirmwareId,
    /// The maximum runtime in seconds.
    pub max_runtime: u32,
}

/// The request body to create a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SnapshotCreate {
    /// The snapshot name.
    pub name: String,
    /// The optional note text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The optional parent snapshot identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<SnapshotId>,
    /// The optional custom properties map.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<Map<String, Value>>,
}

/// The request body to update a snapshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SnapshotUpdate {
    /// The optional new snapshot name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The optional note change. `Some(None)` sends `null` to clear the note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<Option<String>>,
    /// The optional custom properties map.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub properties: Option<Map<String, Value>>,
}
