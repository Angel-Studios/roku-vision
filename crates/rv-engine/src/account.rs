//! Account options and read operations for `rv-engine`.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rce_client::{
    ClientOptions, Device, DeviceCreate, DeviceId, DeviceStatus, DeviceType, DeviceUpdate,
    Endpoints, FirmwareId, InstanceClient, NewDeviceType, RceClient, RunId, RunningDevice, Secret,
    SnapshotCreate, SnapshotUpdate, StartRequest, UsageInterval, UsageQuery, User, UserId,
    classify_run, select_device, select_firmware, select_snapshot,
};
use rce_media::{IceServerConfig, MediaParams, MediaSecret};
use tokio::sync::OnceCell;
use tokio::time::{Instant, sleep};

use crate::control::{Control, ControlOptions};
use crate::journal::{Journal, JournalEntry};
use crate::media::MediaTarget;
use crate::protect::ProtectList;
use crate::session::RunProof;
use crate::time::{format_span, format_timestamp};
use crate::views::{
    DeletedSnapshot, DeviceKind, DeviceState, DeviceView, FirmwareRef, FirmwareView, MeView,
    Notice, NoticeCode, OrganisationView, ReadyView, RunClassView, RunView, SnapshotRef,
    SnapshotView, StartOutcome, StopOutcome, TargetView, TrialView, UsageBucketView, UsageScope,
    UsageStep, UsageView, UserView, cost_usd, run_status_str,
};
use crate::{Error, ErrorKind, Result};

/// The default maximum run time of a device start (60 minutes).
pub const DEFAULT_MAX_RUNTIME: Duration = Duration::from_secs(60 * 60);

/// The maximum wait time after a device stop request (60 seconds).
pub const STOP_WAIT_LIMIT: Duration = Duration::from_secs(60);

/// The maximum wait time for RCE to return a run ID after a start (90 seconds).
pub const START_RUN_WAIT: Duration = Duration::from_secs(90);

const SECONDS_PER_DAY: u64 = 24 * 60 * 60;
const MIN_USAGE_DAYS: u32 = 1;
const MAX_USAGE_DAYS: u32 = 366;

/// Options that configure account calls against RCE.
#[derive(Debug, Clone)]
pub struct AccountOptions {
    /// The permitted Core API and Instance API origins.
    pub endpoints: Endpoints,
    /// The selected profile name.
    pub profile: String,
    /// The combined protect list of device name patterns.
    pub protect: ProtectList,
    /// The default maximum run time of a device start.
    pub default_max_runtime: Duration,
    /// The path to the owned-run journal file.
    pub journal_path: PathBuf,
    /// The timeout for regular HTTP requests.
    pub request_timeout: Duration,
    /// The delay between poll attempts when no WebSocket is active.
    pub poll_interval: Duration,
    /// The maximum wait time for a run ID when a start answer has no active run.
    pub start_run_wait: Duration,
    /// Optional folder where `rce-client` records API answers.
    pub record_dir: Option<PathBuf>,
}

/// Parameters for [`Account::start_device`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartOptions {
    /// Snapshot name, ID, or `live`. `None` selects `live`.
    pub snapshot: Option<String>,
    /// Firmware ID, display name, or version family.
    pub firmware: Option<String>,
    /// Maximum run time override for this start.
    pub max_runtime: Option<Duration>,
    /// Permit a start from the base snapshot.
    pub allow_base: bool,
    /// Permit a start of a device in the protect list.
    pub allow_protected: bool,
    /// Optional wait limit until the device reaches `running`.
    pub wait: Option<Duration>,
}

/// Parameters for [`Account::stop_device`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StopOptions {
    /// Refuse the stop when the active run ID differs from this value.
    pub expected_run: Option<i64>,
    /// Permit a stop of a foreign run.
    pub force: bool,
    /// Permit a stop of a device in the protect list.
    pub allow_protected: bool,
    /// Wait up to [`STOP_WAIT_LIMIT`] for `shutdown` and read final run cost.
    pub wait: bool,
}

/// Parameters for [`Account::create_device`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDevice {
    /// The name of the new device.
    pub name: String,
    /// The hardware type (`tv` or `stb`).
    pub kind: DeviceKind,
    /// An optional note text.
    pub note: Option<String>,
}

/// Parameters for [`Account::usage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRequest {
    /// User or organisation scope.
    pub scope: UsageScope,
    /// Number of days to query (1 to 366).
    pub days: u32,
    /// Bucket interval step.
    pub step: UsageStep,
    /// The end timestamp of the query window.
    pub now: SystemTime,
}

/// State held between [`Account::send_start`] and [`Account::finish_start`].
#[derive(Debug)]
pub(crate) struct PendingStart {
    device: Device,
    started: Device,
    snapshot: SnapshotRef,
    firmware: FirmwareRef,
    max_runtime_secs: u32,
    notices: Vec<Notice>,
    started_at: Instant,
    run_wait_limit: Duration,
}

impl PendingStart {
    pub(crate) fn notices(&self) -> &[Notice] {
        &self.notices
    }

    pub(crate) fn max_runtime_secs(&self) -> u32 {
        self.max_runtime_secs
    }
}

/// Parameters for [`Account::send_stop`].
#[derive(Debug, Clone)]
pub(crate) struct StopRequest {
    pub(crate) device: Device,
    pub(crate) expected_run: Option<i64>,
    pub(crate) force: bool,
    pub(crate) allow_protected: bool,
}

/// Account-level operations against RCE with a cached user profile and journal.
#[derive(Debug)]
pub struct Account {
    client: RceClient,
    token: Secret,
    options: AccountOptions,
    journal: Journal,
    cached_user: OnceCell<User>,
}

impl Account {
    /// Create an `Account` client with no network request.
    pub fn new(token: Secret, options: AccountOptions) -> Result<Self> {
        let client = client(token.clone(), &options)?;
        let journal = Journal::new(options.journal_path.clone());
        Ok(Self {
            client,
            token,
            options,
            journal,
            cached_user: OnceCell::new(),
        })
    }

    /// Read the authenticated user, organisation, and optional trial status.
    pub async fn me(&self) -> Result<MeView> {
        let user = self.user().await?;
        let trial = match self.client.trial_status().await {
            Ok(status) => Some(TrialView::from(&status)),
            Err(err) if err.kind() == rce_client::ErrorKind::NotFound => None,
            Err(err) => return Err(err.into()),
        };
        Ok(MeView {
            user: UserView::from(user),
            organisation: OrganisationView::from(user),
            trial,
        })
    }

    /// Read billable usage for a user or an organisation.
    pub async fn usage(&self, request: UsageRequest) -> Result<UsageView> {
        if !(MIN_USAGE_DAYS..=MAX_USAGE_DAYS).contains(&request.days) {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("days must be between {MIN_USAGE_DAYS} and {MAX_USAGE_DAYS}"),
            ));
        }

        let span = Duration::from_secs(u64::from(request.days) * SECONDS_PER_DAY);
        let start_time = request.now.checked_sub(span).unwrap_or(UNIX_EPOCH);
        let query = UsageQuery {
            start: format_timestamp(start_time),
            end: format_timestamp(request.now),
            interval: UsageInterval::from(request.step),
        };

        let (start, end, interval, total_minutes, buckets) = match request.scope {
            UsageScope::User => {
                let data = self.client.usage_user(&query).await?;
                let total_minutes = data.buckets.iter().map(|bucket| bucket.value).sum();
                let buckets = data
                    .buckets
                    .into_iter()
                    .map(|bucket| UsageBucketView {
                        start: bucket.start,
                        stop: bucket.stop,
                        minutes: bucket.value,
                        user_email: None,
                    })
                    .collect();
                (data.start, data.end, data.interval, total_minutes, buckets)
            }
            UsageScope::Organisation => {
                let data = self.client.usage_owner(&query).await?;
                let total_minutes = data.buckets.iter().map(|bucket| bucket.value).sum();
                let mut buckets: Vec<UsageBucketView> = data
                    .buckets
                    .into_iter()
                    .map(|bucket| UsageBucketView {
                        start: bucket.start,
                        stop: bucket.stop,
                        minutes: bucket.value,
                        user_email: None,
                    })
                    .collect();
                buckets.extend(data.user_buckets.into_iter().map(|bucket| UsageBucketView {
                    start: bucket.start,
                    stop: bucket.stop,
                    minutes: bucket.value,
                    user_email: Some(bucket.user_email),
                }));
                (data.start, data.end, data.interval, total_minutes, buckets)
            }
        };

        let total_secs = u64::try_from(total_minutes).unwrap_or(0).saturating_mul(60);
        Ok(UsageView {
            scope: request.scope,
            start,
            end,
            interval,
            total_minutes,
            cost_usd: cost_usd(Duration::from_secs(total_secs)),
            buckets,
        })
    }

    /// List firmware versions, with an optional device type filter.
    pub async fn firmware(&self, kind: Option<DeviceKind>) -> Result<Vec<FirmwareView>> {
        let items = self
            .client
            .firmware_versions(kind.map(DeviceType::from))
            .await?;
        Ok(items.iter().map(FirmwareView::from).collect())
    }

    /// List all devices in the account with their run class when active.
    pub async fn devices(&self) -> Result<Vec<DeviceView>> {
        let devices = self.client.list_devices().await?;
        let user = self.user().await?;
        devices
            .iter()
            .map(|device| self.device_view(device, user))
            .collect()
    }

    /// Read one device by numeric ID or exact name.
    pub async fn device(&self, device: &str) -> Result<DeviceView> {
        let found = self.select(device).await?;
        let user = self.user().await?;
        self.device_view(&found, user)
    }

    /// Create a new virtual device.
    pub async fn create_device(&self, request: NewDevice) -> Result<DeviceView> {
        require_non_empty_name("device", &request.name)?;
        let created = self
            .client
            .create_device(&DeviceCreate {
                name: request.name,
                device_type: NewDeviceType::from(request.kind),
                note: request.note,
                properties: None,
            })
            .await?;
        let user = self.user().await?;
        self.device_view(&created, user)
    }

    /// Rename a device.
    pub async fn rename_device(&self, device: &str, name: &str) -> Result<DeviceView> {
        require_non_empty_name("device", name)?;
        let found = self.select(device).await?;
        let updated = self
            .client
            .update_device(
                found.id,
                &DeviceUpdate {
                    name: Some(name.to_owned()),
                    ..DeviceUpdate::default()
                },
            )
            .await?;
        let user = self.user().await?;
        self.device_view(&updated, user)
    }

    /// Set or clear the note on a device.
    ///
    /// Pass `None` to clear the note.
    pub async fn set_device_note(&self, device: &str, note: Option<&str>) -> Result<DeviceView> {
        let found = self.select(device).await?;
        let updated = self
            .client
            .update_device(
                found.id,
                &DeviceUpdate {
                    note: Some(note.map(str::to_owned)),
                    ..DeviceUpdate::default()
                },
            )
            .await?;
        let user = self.user().await?;
        self.device_view(&updated, user)
    }

    /// List the runs of a device, newest first, with an optional `limit`.
    pub async fn runs(&self, device: &str, limit: Option<usize>) -> Result<Vec<RunView>> {
        let found = self.select(device).await?;
        let user = self.user().await?;
        let runs = self.client.runs(found.id).await?;
        let mut views =
            Vec::with_capacity(runs.len() + usize::from(found.running_device.is_some()));
        if let Some(running) = found.running_device.as_ref()
            && !runs.iter().any(|run| run.instance_id == running.id)
        {
            let class = self.class_of(&running.creator_id, running.id, user)?;
            let creator_username = if running.creator_id == user.id {
                user.username.clone()
            } else {
                String::new()
            };
            views.push(RunView::from_running(
                &found,
                running,
                class,
                creator_username,
                SystemTime::now(),
            ));
        }
        for run in &runs {
            let class = self.class_of(&run.creator_id, run.instance_id, user)?;
            views.push(RunView::from_run(run, class));
        }
        if let Some(count) = limit {
            views.truncate(count);
        }
        Ok(views)
    }

    /// List all snapshots of a device.
    pub async fn snapshots(&self, device: &str) -> Result<Vec<SnapshotView>> {
        let found = self.select(device).await?;
        let snapshots = self.client.list_snapshots(found.id).await?;
        Ok(snapshots.iter().map(SnapshotView::from).collect())
    }

    /// Wait until a device reaches `target`, for `limit` at most.
    pub async fn wait_device(
        &self,
        device: &str,
        target: DeviceState,
        limit: Duration,
    ) -> Result<DeviceView> {
        let _ = target_status(target)?;
        let found = self.select(device).await?;
        let updated = self.wait_for_state(found.id, target, limit).await?;
        let user = self.user().await?;
        self.device_view(&updated, user)
    }

    /// Select a device, apply the control safety rules, and return a [`Control`] handle.
    pub async fn control(&self, device: Option<&str>, options: ControlOptions) -> Result<Control> {
        let (_running, instance, target) = self.resolve_target(device, options).await?;
        Ok(Control::new(instance, target))
    }

    /// Select a device, apply the control safety rules, and build a [`MediaTarget`].
    pub async fn media(
        &self,
        device: Option<&str>,
        options: ControlOptions,
    ) -> Result<MediaTarget> {
        let (running, instance, target) = self.resolve_target(device, options).await?;
        self.build_media_target(&running, &instance, target)
    }

    pub(crate) async fn media_for(
        &self,
        device_id: DeviceId,
        run_id: i64,
        target: TargetView,
    ) -> Result<MediaTarget> {
        let device = self.device_by_id(device_id).await?;
        let Some(running) = device.running_device else {
            return Err(Error::new(ErrorKind::Busy, "the run of the session ended"));
        };
        if running.id.0 != run_id {
            return Err(Error::new(ErrorKind::Busy, "the run of the session ended"));
        }
        let instance = self.client.instance(&running)?;
        self.build_media_target(&running, &instance, target)
    }

    fn build_media_target(
        &self,
        running: &RunningDevice,
        instance: &InstanceClient,
        target: TargetView,
    ) -> Result<MediaTarget> {
        let janus_url = instance.janus_url();
        if let Some(reported) = running.janus_websocket_url.as_deref()
            && reported != janus_url.as_str()
        {
            return Err(Error::new(
                ErrorKind::Failed,
                "The Janus URL of the run is not the instance URL.",
            ));
        }

        let no_video = || Error::new(ErrorKind::Unavailable, "The run has no video data yet.");
        let api_secret = running.janus_token.as_ref().ok_or_else(no_video)?;
        let raw_id = running.janus_id.ok_or_else(no_video)?;
        let mountpoint = u64::try_from(raw_id).map_err(|_| no_video())?;
        let ice = running
            .janus_ice_servers
            .as_ref()
            .filter(|list| !list.is_empty())
            .ok_or_else(no_video)?;

        let ice_servers = ice
            .iter()
            .map(|server| IceServerConfig {
                urls: server.urls.clone(),
                username: server
                    .username
                    .as_ref()
                    .map(|value| MediaSecret::new(value.expose())),
                credential: server
                    .credential
                    .as_ref()
                    .map(|value| MediaSecret::new(value.expose())),
            })
            .collect();

        let params = MediaParams {
            janus_url: janus_url.into(),
            bearer: MediaSecret::new(self.token.expose()),
            api_secret: MediaSecret::new(api_secret.expose()),
            mountpoint,
            pin: running
                .janus_pin
                .as_ref()
                .map(|value| MediaSecret::new(value.expose())),
            ice_servers,
        };

        Ok(MediaTarget::new(
            target,
            params,
            self.options.record_dir.clone(),
        ))
    }

    async fn resolve_target(
        &self,
        device: Option<&str>,
        options: ControlOptions,
    ) -> Result<(RunningDevice, InstanceClient, TargetView)> {
        let devices = self.client.list_devices().await?;
        let found = match device {
            Some(query) => select_device(&devices, query)?,
            None => {
                let mut candidates = Vec::new();
                for item in &devices {
                    if DeviceState::from(item.status) != DeviceState::Running {
                        continue;
                    }
                    let Some(running) = item.running_device.as_ref() else {
                        continue;
                    };
                    let user = self.user().await?;
                    let class = self.class_of(&running.creator_id, running.id, user)?;
                    if matches!(class, RunClassView::Owned | RunClassView::User) {
                        candidates.push(item);
                    }
                }
                match candidates.as_slice() {
                    [] => {
                        return Err(Error::new(
                            ErrorKind::NotFound,
                            "no device of this user runs; give a target with --device",
                        ));
                    }
                    [only] => *only,
                    many => {
                        let names = many
                            .iter()
                            .map(|item| item.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Err(Error::new(
                            ErrorKind::Ambiguous,
                            format!(
                                "two or more devices of this user run ({names}); give a target with --device"
                            ),
                        ));
                    }
                }
            }
        };

        if !options.allow_protected
            && let Some(pattern) = self.options.protect.matching(&found.name)
        {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "the device '{}' matches the protect pattern '{pattern}'; pass --allow-protected",
                    found.name
                ),
            ));
        }

        if DeviceState::from(found.status) == DeviceState::Pending {
            return Err(Error::new(
                ErrorKind::Unavailable,
                format!(
                    "the device '{}' is pending; run `roku-vision devices wait {} --ready`",
                    found.name, found.name
                ),
            ));
        }

        let Some(running) = found.running_device.as_ref() else {
            return Err(Error::new(
                ErrorKind::NotFound,
                format!(
                    "the device '{}' does not run; run `roku-vision devices start`",
                    found.name
                ),
            ));
        };

        let user = self.user().await?;
        let class = self.class_of(&running.creator_id, running.id, user)?;
        if class == RunClassView::Foreign && !options.allow_foreign {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "run {} belongs to another user; pass --allow-foreign",
                    running.id.0
                ),
            ));
        }

        let instance = self.client.instance(running)?;
        let target = TargetView {
            device_id: found.id.0,
            device_name: found.name.clone(),
            run_id: running.id.0,
            class,
        };
        Ok((running.clone(), instance, target))
    }

    /// Wait until a device reaches `running` and both `readyz` and `input/ready` report `true`.
    ///
    /// One deadline (`limit`) applies to all steps. This method only reads, so it applies no
    /// protect rule and no foreign rule.
    pub async fn wait_ready(&self, device: &str, limit: Duration) -> Result<ReadyView> {
        let deadline = Instant::now() + limit;
        let found = self.select(device).await?;
        if DeviceState::from(found.status) != DeviceState::Running {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::new(
                    ErrorKind::TimeLimit,
                    "the wait for the device to be ready reached its time limit",
                ));
            }
            let _ = self
                .wait_for_state(found.id, DeviceState::Running, remaining)
                .await?;
        }

        let current = self.client.device(found.id).await?;
        let Some(running) = current.running_device.as_ref() else {
            return Err(Error::new(
                ErrorKind::NotFound,
                format!(
                    "the device '{}' does not run; run `roku-vision devices start`",
                    current.name
                ),
            ));
        };
        let instance = self.client.instance(running)?;
        let user = self.user().await?;
        let class = self.class_of(&running.creator_id, running.id, user)?;

        loop {
            if instance.readyz().await? && instance.input_ready().await? {
                return Ok(ReadyView {
                    device_id: current.id.0,
                    device_name: current.name,
                    run_id: running.id.0,
                    class,
                    ready: true,
                });
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::new(
                    ErrorKind::TimeLimit,
                    "the wait for the device to be ready reached its time limit",
                ));
            }
            sleep(self.options.poll_interval.min(deadline - now)).await;
        }
    }

    /// Start a device after the start safety checks and record the run in the journal.
    pub async fn start_device(&self, device: &str, options: StartOptions) -> Result<StartOutcome> {
        let pending = self.send_start(device, &options).await?;
        let wait_deadline = options.wait.map(|limit| pending.started_at + limit);
        let mut outcome = self.finish_start(pending).await?;
        if let Some(deadline) = wait_deadline {
            if outcome.device.status != DeviceState::Running {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(Error::new(
                        ErrorKind::TimeLimit,
                        "the wait for the device status reached its time limit",
                    ));
                }
                let final_device = self
                    .wait_for_state(DeviceId(outcome.device.id), DeviceState::Running, remaining)
                    .await?;
                let user = self.user().await?;
                outcome.device = self.device_view(&final_device, user)?;
            }
            outcome.waited = true;
        }
        Ok(outcome)
    }

    /// Run the first start steps: checks, journal notices, and `POST /start`.
    pub(crate) async fn send_start(
        &self,
        device: &str,
        options: &StartOptions,
    ) -> Result<PendingStart> {
        let devices = self.client.list_devices().await?;
        let found = select_device(&devices, device)?.clone();

        if !options.allow_protected
            && let Some(pattern) = self.options.protect.matching(&found.name)
        {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "the device '{}' matches the protect pattern '{pattern}'; pass --allow-protected",
                    found.name
                ),
            ));
        }

        let state = DeviceState::from(found.status);
        if matches!(state, DeviceState::Running | DeviceState::Pending) {
            let message = match &found.running_device {
                Some(running) => format!(
                    "the device '{}' already runs (run ID {})",
                    found.name, running.id.0
                ),
                None => format!("the device '{}' is already active", found.name),
            };
            return Err(Error::new(ErrorKind::Busy, message));
        }

        let snapshots = self.client.list_snapshots(found.id).await?;
        let snapshot_query = options.snapshot.as_deref().unwrap_or("live");
        let snapshot = select_snapshot(&snapshots, snapshot_query)?.clone();

        if snapshot.base && !options.allow_base {
            return Err(Error::new(
                ErrorKind::Refused,
                "the base snapshot needs --allow-base",
            ));
        }

        let firmware = if let Some(query) = options.firmware.as_deref() {
            let filter = match found.device_type {
                DeviceType::Other => None,
                known => Some(known),
            };
            let list = self.client.firmware_versions(filter).await?;
            let selected = select_firmware(&list, query, filter)?;
            FirmwareRef {
                id: selected.firmware_version_id.0.clone(),
                name: selected.display_name.clone(),
            }
        } else if let Some(id) = snapshot.firmware_version_id.clone() {
            FirmwareRef {
                id: id.0,
                name: snapshot.firmware_version_display_name.clone(),
            }
        } else if let Some(id) = found.firmware_version_id.clone() {
            FirmwareRef {
                id: id.0,
                name: found.firmware_version_display_name.clone(),
            }
        } else {
            return Err(Error::new(
                ErrorKind::NotFound,
                "no firmware is set on the snapshot or the device; pass --firmware",
            ));
        };

        let requested = options
            .max_runtime
            .unwrap_or(self.options.default_max_runtime);
        let requested_secs = requested.as_secs();
        if requested_secs == 0 {
            return Err(Error::new(
                ErrorKind::Usage,
                "max_runtime must be at least 1s",
            ));
        }
        let max_runtime_secs = u32::try_from(requested_secs).map_err(|_| {
            Error::new(
                ErrorKind::Usage,
                format!(
                    "max_runtime {} is above the maximum supported value",
                    format_span(requested)
                ),
            )
        })?;

        let user = self.user().await?;
        let account_limit = user.organisation.max_project_runtime;
        if account_limit > 0 && i64::from(max_runtime_secs) > account_limit {
            let limit_duration = Duration::from_secs(u64::try_from(account_limit).unwrap_or(0));
            return Err(Error::new(
                ErrorKind::AccountLimit,
                format!(
                    "max_runtime {} is above the account limit of {}",
                    format_span(Duration::from_secs(u64::from(max_runtime_secs))),
                    format_span(limit_duration),
                ),
            ));
        }

        let mut notices = Vec::new();
        for entry in self.journal.entries()? {
            if entry.profile != self.options.profile {
                continue;
            }
            let still_running = devices.iter().any(|item| {
                item.id.0 == entry.device_id
                    && matches!(
                        DeviceState::from(item.status),
                        DeviceState::Pending | DeviceState::Running
                    )
                    && item
                        .running_device
                        .as_ref()
                        .is_some_and(|running| running.id.0 == entry.run_id)
            });
            if still_running {
                notices.push(Notice {
                    code: NoticeCode::OpenOwnedRun,
                    message: format!(
                        "device '{}' (ID {}) still runs owned run {} (started at {})",
                        entry.device_name, entry.device_id, entry.run_id, entry.started_at
                    ),
                });
            } else {
                let _ = self.journal.remove(&entry.profile, entry.run_id)?;
            }
        }

        let started_at = Instant::now();
        let started = self
            .client
            .start_device(
                found.id,
                &StartRequest {
                    snapshot_id: snapshot.id,
                    firmware_version_id: FirmwareId(firmware.id.clone()),
                    max_runtime: max_runtime_secs,
                },
            )
            .await?;

        let run_wait_limit = match options.wait {
            Some(limit) => self.options.start_run_wait.min(limit),
            None => self.options.start_run_wait,
        };

        Ok(PendingStart {
            device: found,
            started,
            snapshot: SnapshotRef {
                id: snapshot.id.0,
                name: snapshot.name,
            },
            firmware,
            max_runtime_secs,
            notices,
            started_at,
            run_wait_limit,
        })
    }

    /// Run the last start steps: wait for the run ID and write the journal record.
    pub(crate) async fn finish_start(&self, pending: PendingStart) -> Result<StartOutcome> {
        let run_wait_limit = pending.run_wait_limit;
        let run_deadline = pending.started_at + run_wait_limit;

        let (latest, run_id) = match &pending.started.running_device {
            Some(running) => (pending.started.clone(), running.id.0),
            None => {
                let mut reads = 0u64;
                loop {
                    let refreshed = self.client.device(pending.device.id).await?;
                    reads += 1;
                    if let Some(running) = refreshed.running_device.as_ref() {
                        break (refreshed.clone(), running.id.0);
                    }
                    if DeviceState::from(refreshed.status) == DeviceState::Shutdown && reads >= 2 {
                        return Err(Error::new(
                            ErrorKind::Failed,
                            format!(
                                "the device '{}' returned to shutdown with no run ID",
                                pending.device.name
                            ),
                        ));
                    }
                    let now = Instant::now();
                    if now >= run_deadline {
                        let secs = run_wait_limit.as_secs();
                        return Err(Error::new(
                            ErrorKind::Failed,
                            format!(
                                "RCE accepted the start, but gave no run ID in {secs} s; read the device with roku-vision devices show {} and stop the run if it runs",
                                pending.device.name
                            ),
                        ));
                    }
                    sleep(self.options.poll_interval.min(run_deadline - now)).await;
                }
            }
        };

        self.journal.record(JournalEntry {
            profile: self.options.profile.clone(),
            device_id: pending.device.id.0,
            device_name: pending.device.name,
            run_id,
            started_at: format_timestamp(SystemTime::now()),
            max_runtime_secs: pending.max_runtime_secs,
        })?;

        let user = self.user().await?;
        let device_view = self.device_view(&latest, user)?;

        Ok(StartOutcome {
            device: device_view,
            run_id,
            snapshot: pending.snapshot,
            firmware: pending.firmware,
            max_runtime_secs: pending.max_runtime_secs,
            waited: false,
            notices: pending.notices,
        })
    }

    /// Stop a device after the stop safety checks and remove the run from the journal.
    pub async fn stop_device(&self, device: &str, options: StopOptions) -> Result<StopOutcome> {
        let found = self.select(device).await?;
        let device_id = found.id;
        let mut outcome = self
            .send_stop(StopRequest {
                device: found,
                expected_run: options.expected_run,
                force: options.force,
                allow_protected: options.allow_protected,
            })
            .await?;

        if options.wait
            && let Some(run_id) = outcome.run_id
        {
            let final_device = self
                .wait_for_state(device_id, DeviceState::Shutdown, STOP_WAIT_LIMIT)
                .await?;
            outcome.status = Some(DeviceState::from(final_device.status));
            let runs = self.client.runs(device_id).await?;
            if let Some(record) = runs.iter().find(|run| run.instance_id.0 == run_id) {
                let secs = u64::try_from(record.runtime).unwrap_or(0);
                outcome.runtime_secs = Some(record.runtime);
                outcome.cost_usd = Some(cost_usd(Duration::from_secs(secs)));
            }
        }

        Ok(outcome)
    }

    /// Run the stop steps with no wait.
    pub(crate) async fn send_stop(&self, request: StopRequest) -> Result<StopOutcome> {
        let found = request.device;

        if !request.allow_protected
            && let Some(pattern) = self.options.protect.matching(&found.name)
        {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "the device '{}' matches the protect pattern '{pattern}'; pass --allow-protected",
                    found.name
                ),
            ));
        }

        let Some(running) = found.running_device.clone() else {
            return Ok(StopOutcome {
                device_id: found.id.0,
                device_name: found.name,
                run_id: None,
                class: None,
                stop_sent: false,
                status: Some(DeviceState::from(found.status)),
                runtime_secs: None,
                cost_usd: None,
                notices: Vec::new(),
            });
        };
        let run_id = running.id.0;

        if let Some(expected) = request.expected_run
            && expected != run_id
        {
            return Err(Error::new(
                ErrorKind::Busy,
                format!("the active run ID is {run_id}, not the expected run ID {expected}"),
            ));
        }

        let user = self.user().await?;
        let class = self.class_of(&running.creator_id, running.id, user)?;
        if class == RunClassView::Foreign && !request.force {
            return Err(Error::new(
                ErrorKind::Refused,
                format!("run {run_id} belongs to another user; pass --force to stop it"),
            ));
        }

        let mut notices = Vec::new();
        let (stop_sent, status) = match self.client.stop_device(found.id).await {
            Ok(stopped) => (true, Some(DeviceState::from(stopped.status))),
            Err(err)
                if err.kind() == rce_client::ErrorKind::Busy
                    && err.api_code() == Some("stop_in_progress") =>
            {
                notices.push(Notice {
                    code: NoticeCode::StopInProgress,
                    message: format!("a stop request is already active for '{}'", found.name),
                });
                (false, Some(DeviceState::from(found.status)))
            }
            Err(err) => return Err(err.into()),
        };

        let _ = self.journal.remove(&self.options.profile, run_id)?;

        Ok(StopOutcome {
            device_id: found.id.0,
            device_name: found.name,
            run_id: Some(run_id),
            class: Some(class),
            stop_sent,
            status,
            runtime_secs: None,
            cost_usd: None,
            notices,
        })
    }

    /// Create a named snapshot for a device.
    pub async fn create_snapshot(
        &self,
        device: &str,
        name: &str,
        note: Option<&str>,
    ) -> Result<SnapshotView> {
        require_non_empty_name("snapshot", name)?;
        let found = self.select(device).await?;
        let created = self
            .client
            .create_snapshot(
                found.id,
                &SnapshotCreate {
                    name: name.to_owned(),
                    note: note.map(str::to_owned),
                    parent_id: None,
                    properties: None,
                },
            )
            .await?;
        Ok(SnapshotView::from(&created))
    }

    /// Rename a snapshot of a device.
    pub async fn rename_snapshot(
        &self,
        device: &str,
        snapshot: &str,
        name: &str,
    ) -> Result<SnapshotView> {
        require_non_empty_name("snapshot", name)?;
        let found = self.select(device).await?;
        let snapshots = self.client.list_snapshots(found.id).await?;
        let target = select_snapshot(&snapshots, snapshot)?;
        let updated = self
            .client
            .update_snapshot(
                found.id,
                target.id,
                &SnapshotUpdate {
                    name: Some(name.to_owned()),
                    ..SnapshotUpdate::default()
                },
            )
            .await?;
        Ok(SnapshotView::from(&updated))
    }

    /// Delete a snapshot of a device.
    pub async fn delete_snapshot(&self, device: &str, snapshot: &str) -> Result<DeletedSnapshot> {
        let found = self.select(device).await?;
        let snapshots = self.client.list_snapshots(found.id).await?;
        let target = select_snapshot(&snapshots, snapshot)?.clone();
        self.client.delete_snapshot(found.id, target.id).await?;
        Ok(DeletedSnapshot {
            device_id: found.id.0,
            snapshot: SnapshotRef {
                id: target.id.0,
                name: target.name,
            },
        })
    }

    /// Poll a snapshot until its `ready` flag is not `false`, for `limit` at most.
    pub async fn wait_snapshot(
        &self,
        device: &str,
        snapshot: &str,
        limit: Duration,
    ) -> Result<SnapshotView> {
        let found = self.select(device).await?;
        let snapshots = self.client.list_snapshots(found.id).await?;
        let snapshot_id = select_snapshot(&snapshots, snapshot)?.id;
        let deadline = Instant::now() + limit;
        loop {
            let current = self.client.snapshot(found.id, snapshot_id).await?;
            if current.ready != Some(false) {
                return Ok(SnapshotView::from(&current));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::new(
                    ErrorKind::TimeLimit,
                    "the wait for the snapshot reached its time limit",
                ));
            }
            sleep(self.options.poll_interval.min(deadline - now)).await;
        }
    }

    async fn wait_for_state(
        &self,
        id: DeviceId,
        target: DeviceState,
        limit: Duration,
    ) -> Result<Device> {
        let status = target_status(target)?;
        match self.client.device_state(id).await {
            Ok(mut stream) => {
                let outcome = stream.wait_for(status, limit).await;
                let _ = stream.close().await;
                outcome.map_err(Error::from)
            }
            Err(err)
                if matches!(
                    err.kind(),
                    rce_client::ErrorKind::Unavailable | rce_client::ErrorKind::Protocol
                ) =>
            {
                let deadline = Instant::now() + limit;
                loop {
                    let device = self.client.device(id).await?;
                    if device.status == Some(status) {
                        return Ok(device);
                    }
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(Error::new(
                            ErrorKind::TimeLimit,
                            "the wait for the device status reached its time limit",
                        ));
                    }
                    sleep(self.options.poll_interval.min(deadline - now)).await;
                }
            }
            Err(err) => Err(err.into()),
        }
    }

    pub(crate) fn client(&self) -> &RceClient {
        &self.client
    }

    pub(crate) fn options(&self) -> &AccountOptions {
        &self.options
    }

    pub(crate) fn journal(&self) -> &Journal {
        &self.journal
    }

    pub(crate) async fn device_by_id(&self, id: DeviceId) -> Result<Device> {
        self.client.device(id).await.map_err(Error::from)
    }

    /// Read the run record of `run_id` and make the proof.
    pub(crate) async fn run_proof(
        &self,
        device_id: DeviceId,
        run_id: i64,
    ) -> Result<Option<RunProof>> {
        let runs = self.client.runs(device_id).await?;
        let Some(record) = runs.into_iter().find(|run| run.instance_id.0 == run_id) else {
            return Ok(None);
        };
        if record.ended_at.is_none() {
            return Ok(None);
        }
        let runtime_u64 = u64::try_from(record.runtime).unwrap_or(0);
        Ok(Some(RunProof {
            run_id,
            status: run_status_str(record.status).to_owned(),
            ended_at: record.ended_at,
            runtime_secs: record.runtime,
            cost_usd: cost_usd(Duration::from_secs(runtime_u64)),
        }))
    }

    pub(crate) async fn user(&self) -> Result<&User> {
        self.cached_user
            .get_or_try_init(|| async { self.client.user_me().await.map_err(Error::from) })
            .await
    }

    async fn select(&self, device: &str) -> Result<Device> {
        let devices = self.client.list_devices().await?;
        Ok(select_device(&devices, device)?.clone())
    }

    pub(crate) fn class_of(
        &self,
        creator_id: &UserId,
        run_id: RunId,
        user: &User,
    ) -> Result<RunClassView> {
        let owned = self.journal.contains(&self.options.profile, run_id.0)?;
        Ok(RunClassView::from(classify_run(
            creator_id, &user.id, owned,
        )))
    }

    fn device_view(&self, device: &Device, user: &User) -> Result<DeviceView> {
        let class = match &device.running_device {
            Some(running) => Some(self.class_of(&running.creator_id, running.id, user)?),
            None => None,
        };
        Ok(DeviceView::from_device(device, class))
    }
}

pub(crate) fn client(token: Secret, options: &AccountOptions) -> Result<RceClient> {
    let client_options = ClientOptions {
        endpoints: options.endpoints.clone(),
        timeout: options.request_timeout,
        record_dir: options.record_dir.clone(),
        ..ClientOptions::default()
    };
    Ok(RceClient::new(token, client_options)?)
}

fn require_non_empty_name(kind: &str, name: &str) -> Result<()> {
    if name.trim().is_empty() {
        Err(Error::new(
            ErrorKind::Usage,
            format!("the {kind} name must not be empty"),
        ))
    } else {
        Ok(())
    }
}

fn target_status(target: DeviceState) -> Result<DeviceStatus> {
    match target {
        DeviceState::Shutdown => Ok(DeviceStatus::Shutdown),
        DeviceState::Pending => Ok(DeviceStatus::Pending),
        DeviceState::Running => Ok(DeviceStatus::Running),
        DeviceState::Other => Err(Error::new(
            ErrorKind::Usage,
            "the target device state must be shutdown, pending, or running",
        )),
    }
}
