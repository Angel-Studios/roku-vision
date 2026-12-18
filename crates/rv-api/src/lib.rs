//! The local HTTP API server, its typed client, and the instance files.
#![forbid(unsafe_code)]

mod client;
mod discover;
mod error;
mod guard;
mod instance;
mod listen;
mod routes;
mod server;
mod sse;
mod token;
mod types;

pub use client::ApiClient;
pub use discover::{HEALTH_LIMIT, LiveInstance, find_host, live_instances};
pub use error::{ErrorBody, ErrorEnvelope, status_for};
pub use instance::{INSTANCE_FILE_VERSION, InstanceDir, InstanceFile, InstanceGuard};
pub use listen::{ApiListener, DEFAULT_LISTEN, parse_listen};
pub use server::{ApiServer, ROUTES, RequestLog, ServerOptions};
pub use sse::{ApiEvent, EventStream};
pub use token::ApiToken;
pub use types::{
    AreaField, CloseRequest, DevicePatch, DeviceTypeField, FirmwareQuery, HealthView, InstanceView,
    KeysAction, KeysRequest, KeysResponse, LaunchRequest, NewDeviceRequest, NewSnapshotRequest,
    RunsQuery, SideloadDeleteRequest, SideloadRequest, SnapshotPatch, StartRequest, StillForm,
    StillJson, StillQuery, StopField, StopRequest, TextRequest, UsageIntervalField, UsageQuery,
    UsageScopeField, WaitKind, WaitRequest,
};
