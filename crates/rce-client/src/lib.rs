//! The client for the RCE Core API and the RCE Instance API: HTTP, WebSocket,
//! wire types, the error map, the selection rules, digest authentication, and `Secret`.
//!
//! [`RceClient`] gives the Core API operations. [`RceClient::instance`] gives an
//! [`InstanceClient`] for a device that runs. The client applies no session rule: only the
//! engine starts or stops a device, and the engine decides when to do it.
//!
//! The client sends the token only to the two origins of its [`Endpoints`]. The production
//! origins are `https://api.rce.roku.com` and `https://device.rce.roku.com`.
//! [`Endpoints::test_server`] is for a test server only.
//!
//! Each failure is an [`Error`]. [`ErrorKind::exit_code`] gives the exit code of the shell.
#![forbid(unsafe_code)]

mod core;
mod digest;
mod endpoints;
mod error;
mod instance;
mod keys;
mod record;
mod secret;
mod select;
mod sideload;
mod token;
mod transport;
mod wire;
mod ws;

pub use core::{ClientOptions, RceClient};
pub use endpoints::Endpoints;
pub use error::{Error, ErrorKind, Result};
pub use instance::{EcpResponse, InstanceClient};
pub use keys::Key;
pub use secret::Secret;
pub use select::{RunClass, classify_run, select_device, select_firmware, select_snapshot};
pub use sideload::{InstallerMessage, SideloadOutcome, SideloadReport, SideloadRoutes};
pub use token::{EXPIRY_WARNING, TokenExpiry, check_expiry, token_expiry};
pub use wire::{
    Device, DeviceCreate, DeviceId, DeviceStateMessage, DeviceStatus, DeviceType, DeviceUpdate,
    Firmware, FirmwareId, IceServer, InputReady, NewDeviceType, OrgUsage, Organisation, PlanStatus,
    Run, RunId, RunStatus, RunningDevice, Snapshot, SnapshotCreate, SnapshotId, SnapshotUpdate,
    StartRequest, TrialMinutes, TrialStatus, Usage, UsageBucket, UsageInterval, UsageQuery, User,
    UserId, UserUsageBucket,
};
pub use ws::{ConsolePort, DeviceStateStream, PortStream};
