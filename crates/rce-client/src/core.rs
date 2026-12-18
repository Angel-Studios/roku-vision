//! The Core API client and its options.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use url::Url;

use crate::error::Api;
use crate::instance::InstanceClient;
use crate::transport::Transport;
use crate::ws::{self, DeviceStateStream};
use crate::{
    Device, DeviceCreate, DeviceId, DeviceType, DeviceUpdate, Endpoints, Error, ErrorKind,
    Firmware, OrgUsage, Result, Run, RunningDevice, Secret, Snapshot, SnapshotCreate, SnapshotId,
    SnapshotUpdate, StartRequest, TrialStatus, Usage, UsageQuery, User,
};

/// Configuration options for [`RceClient`].
#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// Allowed API origins.
    pub endpoints: Endpoints,
    /// Timeout for regular HTTP requests.
    pub timeout: Duration,
    /// Timeout for developer package uploads.
    pub upload_timeout: Duration,
    /// Delay before a single retry of a read request.
    pub retry_delay: Duration,
    /// Optional folder for recorded API answers.
    pub record_dir: Option<PathBuf>,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            endpoints: Endpoints::production(),
            timeout: Duration::from_secs(15),
            upload_timeout: Duration::from_secs(120),
            retry_delay: Duration::from_millis(500),
            record_dir: None,
        }
    }
}

/// Client for the RCE Core API.
#[derive(Clone)]
pub struct RceClient {
    transport: Arc<Transport>,
}

impl fmt::Debug for RceClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RceClient")
            .field("core", &self.transport.endpoints().core().as_str())
            .finish()
    }
}

impl RceClient {
    /// Create a new client with the given API token and options.
    ///
    /// Returns [`ErrorKind::Auth`] when the token is empty.
    pub fn new(token: Secret, options: ClientOptions) -> Result<Self> {
        if token.expose().trim().is_empty() {
            return Err(Error::new(ErrorKind::Auth, "The API token is empty."));
        }
        let transport = Transport::new(
            token,
            options.endpoints,
            options.timeout,
            options.upload_timeout,
            options.retry_delay,
            options.record_dir,
        )?;
        Ok(Self {
            transport: Arc::new(transport),
        })
    }

    /// Return the configured API endpoints.
    pub fn endpoints(&self) -> &Endpoints {
        self.transport.endpoints()
    }

    /// Create an [`InstanceClient`] for an active device run.
    ///
    /// Uses [`Endpoints::instance_base`] and returns [`ErrorKind::UntrustedHost`] for a foreign host.
    pub fn instance(&self, running: &RunningDevice) -> Result<InstanceClient> {
        let base = self
            .endpoints()
            .instance_base(running.instance_api_url.as_deref(), &running.instance_uuid)?;
        Ok(InstanceClient::new(Arc::clone(&self.transport), base))
    }

    /// Read the authenticated user profile (`GET /api/v1/user/me`).
    pub async fn user_me(&self) -> Result<User> {
        let url = self.core_url("/api/v1/user/me")?;
        self.transport.get_json(Api::Core, url).await
    }

    /// Read the account trial status (`GET /api/v1/usage/trial-status`).
    pub async fn trial_status(&self) -> Result<TrialStatus> {
        let url = self.core_url("/api/v1/usage/trial-status")?;
        self.transport.get_json(Api::Core, url).await
    }

    /// List all devices in the account (`GET /api/v1/devices?items=0`).
    pub async fn list_devices(&self) -> Result<Vec<Device>> {
        let mut url = self.core_url("/api/v1/devices")?;
        url.query_pairs_mut().append_pair("items", "0");
        self.transport.get_json(Api::Core, url).await
    }

    /// Create a new device (`POST /api/v1/devices`).
    pub async fn create_device(&self, request: &DeviceCreate) -> Result<Device> {
        let url = self.core_url("/api/v1/devices")?;
        self.transport.post_json(Api::Core, url, request).await
    }

    /// Read one device by identifier (`GET /api/v1/devices/{id}`).
    pub async fn device(&self, id: DeviceId) -> Result<Device> {
        let url = self.core_url(&format!("/api/v1/devices/{id}"))?;
        self.transport.get_json(Api::Core, url).await
    }

    /// Update a device by identifier (`PATCH /api/v1/devices/{id}`).
    pub async fn update_device(&self, id: DeviceId, request: &DeviceUpdate) -> Result<Device> {
        let url = self.core_url(&format!("/api/v1/devices/{id}"))?;
        self.transport.patch_json(Api::Core, url, request).await
    }

    /// Start a device (`POST /api/v1/devices/{id}/start`).
    ///
    /// The client gives the operation only; the engine applies the session rules (docs/architecture.md section 3.3).
    /// This request gets no second try on failure or timeout.
    pub async fn start_device(&self, id: DeviceId, request: &StartRequest) -> Result<Device> {
        let url = self.core_url(&format!("/api/v1/devices/{id}/start"))?;
        self.transport.post_json(Api::Core, url, request).await
    }

    /// Stop a device (`POST /api/v1/devices/{id}/stop`).
    ///
    /// The client gives the operation only; the engine applies the session rules (docs/architecture.md section 3.3).
    /// This request gets no second try on failure or timeout.
    pub async fn stop_device(&self, id: DeviceId) -> Result<Device> {
        let url = self.core_url(&format!("/api/v1/devices/{id}/stop"))?;
        self.transport.post_empty_json(Api::Core, url).await
    }

    /// List device runs, newest first (`GET /api/v1/devices/{id}/runs`).
    pub async fn runs(&self, id: DeviceId) -> Result<Vec<Run>> {
        let url = self.core_url(&format!("/api/v1/devices/{id}/runs"))?;
        self.transport.get_json(Api::Core, url).await
    }

    /// Open the state WebSocket of a device (`GET /api/v1/devices/{id}/ws`).
    ///
    /// The server sends the current state right away. This operation does not retry.
    pub async fn device_state(&self, id: DeviceId) -> Result<DeviceStateStream> {
        let url = self.core_url(&format!("/api/v1/devices/{id}/ws"))?;
        let stream = ws::connect(&self.transport, Api::Core, url.clone()).await?;
        Ok(DeviceStateStream::new(
            stream,
            self.transport.recorder_arc(),
            url,
        ))
    }

    /// List all snapshots of a device (`GET /api/v1/devices/{id}/snapshots?items=0`).
    pub async fn list_snapshots(&self, id: DeviceId) -> Result<Vec<Snapshot>> {
        let mut url = self.core_url(&format!("/api/v1/devices/{id}/snapshots"))?;
        url.query_pairs_mut().append_pair("items", "0");
        self.transport.get_json(Api::Core, url).await
    }

    /// Read one snapshot of a device (`GET /api/v1/devices/{id}/snapshots/{sid}`).
    pub async fn snapshot(&self, id: DeviceId, snapshot: SnapshotId) -> Result<Snapshot> {
        let url = self.core_url(&format!("/api/v1/devices/{id}/snapshots/{snapshot}"))?;
        self.transport.get_json(Api::Core, url).await
    }

    /// Create a named snapshot (`POST /api/v1/devices/{id}/snapshots`).
    pub async fn create_snapshot(
        &self,
        id: DeviceId,
        request: &SnapshotCreate,
    ) -> Result<Snapshot> {
        let url = self.core_url(&format!("/api/v1/devices/{id}/snapshots"))?;
        self.transport.post_json(Api::Core, url, request).await
    }

    /// Update a snapshot (`PATCH /api/v1/devices/{id}/snapshots/{sid}`).
    pub async fn update_snapshot(
        &self,
        id: DeviceId,
        snapshot: SnapshotId,
        request: &SnapshotUpdate,
    ) -> Result<Snapshot> {
        let url = self.core_url(&format!("/api/v1/devices/{id}/snapshots/{snapshot}"))?;
        self.transport.patch_json(Api::Core, url, request).await
    }

    /// Delete a snapshot (`DELETE /api/v1/devices/{id}/snapshots/{sid}`).
    pub async fn delete_snapshot(&self, id: DeviceId, snapshot: SnapshotId) -> Result<()> {
        let url = self.core_url(&format!("/api/v1/devices/{id}/snapshots/{snapshot}"))?;
        self.transport.delete(Api::Core, url).await
    }

    /// List firmware versions (`GET /api/v1/firmwareVersions?items=0`).
    ///
    /// Returns [`ErrorKind::Invalid`] when `device_type` is `Some(DeviceType::Other)`.
    pub async fn firmware_versions(
        &self,
        device_type: Option<DeviceType>,
    ) -> Result<Vec<Firmware>> {
        let filter = match device_type {
            None => None,
            Some(DeviceType::Tv) => Some("tv"),
            Some(DeviceType::Stb) => Some("stb"),
            Some(DeviceType::Streambar) => Some("streambar"),
            Some(DeviceType::Other) => {
                return Err(Error::new(
                    ErrorKind::Invalid,
                    "The device type filter is not valid.",
                ));
            }
        };
        let mut url = self.core_url("/api/v1/firmwareVersions")?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("items", "0");
            if let Some(dt) = filter {
                pairs.append_pair("device_type", dt);
            }
        }
        self.transport.get_json(Api::Core, url).await
    }

    /// Read user usage buckets (`GET /api/v1/usage/user`).
    pub async fn usage_user(&self, query: &UsageQuery) -> Result<Usage> {
        let url = self.usage_url("/api/v1/usage/user", query)?;
        self.transport.get_json(Api::Core, url).await
    }

    /// Read organisation usage buckets (`GET /api/v1/usage/owner`).
    pub async fn usage_owner(&self, query: &UsageQuery) -> Result<OrgUsage> {
        let url = self.usage_url("/api/v1/usage/owner", query)?;
        self.transport.get_json(Api::Core, url).await
    }

    fn core_url(&self, path: &str) -> Result<Url> {
        self.endpoints().core().join(path).map_err(|err| {
            Error::new(ErrorKind::Protocol, format!("Invalid Core API path: {err}"))
                .with_source(err)
        })
    }

    fn usage_url(&self, path: &str, query: &UsageQuery) -> Result<Url> {
        let mut url = self.core_url(path)?;
        url.query_pairs_mut()
            .append_pair("start", &query.start)
            .append_pair("end", &query.end)
            .append_pair("interval", query.interval.as_str());
        Ok(url)
    }
}
