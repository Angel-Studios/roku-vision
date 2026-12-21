//! Session handle, types, clock, rules, log buffer, and stable picture comparison.

mod actor;
pub mod clock;
mod input;
pub(crate) mod logbuf;
mod logs;
pub mod options;
pub(crate) mod rules;
pub(crate) mod stable;
mod video;
pub mod view;

use std::collections::HashMap;
use std::fmt;
use std::future::pending;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rce_client::{Secret, select_device};
use rv_decode::{
    AreaRule, DecodedFrame, DecoderConfig, DecoderInfo, DecoderThread, Frame, Rect,
    detect_active_area,
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::account::Account;
use crate::control::Control;
use crate::error::{Error, ErrorKind, Result};
use crate::keys::RemoteKey;
use crate::logs::LogSource;
use crate::still::{Capture, RenderedStill, StillOptions};
use crate::views::{
    ActiveAppView, AppView, DeviceState, EcpView, KeysOutcome, LaunchOutcome, RunClassView,
    SideloadView, TextOutcome,
};
use actor::{Actor, ActorInit, Command, PendingStartFut, RunClock};
use input::InputJob;
use logbuf::LogBuffer;
use logs::LogBuffers;

pub use clock::{Clock, ManualClock, SystemClock};
pub use options::{
    CloseOptions, DEFAULT_LOG_CAPACITY, DEFAULT_STABLE_QUIET, DEFAULT_STABLE_THRESHOLD,
    FirstActions, LaunchAction, OpenMode, SessionOptions, SessionTimers, SideloadAction, StateName,
    StopChoice, VideoOptions, WaitFor,
};
pub use rv_decode::{AudioSlot, AudioStats, FrameSlot};
pub use view::{
    ActionKind, ActionView, CloseOutcome, CloseReason, LogEntry, LogPage, RunProof, SessionEvent,
    SessionState, SessionView, VideoState, WaitOutcome,
};

const COMMAND_CAPACITY: usize = 32;
const EVENT_CAPACITY: usize = 1024;
const INPUT_CAPACITY: usize = 64;
/// The longest time that a still waits for the first frame after the video becomes live.
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(3);

struct Inner {
    // Later tasks read the account handle from the session.
    #[allow(dead_code)]
    account: Arc<Account>,
    clock: Arc<dyn Clock>,
    commands: mpsc::Sender<Command>,
    input_tx: mpsc::Sender<InputJob>,
    control_rx: watch::Receiver<Option<Control>>,
    last_activity_rx: watch::Receiver<Option<Instant>>,
    held_keys: Arc<Mutex<Vec<RemoteKey>>>,
    log_buffers: LogBuffers,
    video_enabled: bool,
    decoder: Option<Arc<Mutex<Option<DecoderThread>>>>,
    frame_slot: Option<FrameSlot>,
    audio_slot: Option<AudioSlot>,
    decoder_info: Option<DecoderInfo>,
    view_rx: watch::Receiver<SessionView>,
    run_clock_rx: watch::Receiver<Option<RunClock>>,
    outcome_rx: watch::Receiver<Option<CloseOutcome>>,
    events_tx: broadcast::Sender<SessionEvent>,
}

impl fmt::Debug for Inner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Inner")
            .field("view", &*self.view_rx.borrow())
            .finish_non_exhaustive()
    }
}

/// Handle to one device session.
///
/// Clones share the same session actor.
///
/// When the last handle drops with no close, the actor closes with [`StopChoice::Default`].
#[derive(Clone, Debug)]
pub struct Session {
    inner: Arc<Inner>,
}

impl Session {
    /// Select the device, apply the open rules, and start or attach with [`SystemClock`].
    pub async fn open(account: Arc<Account>, options: SessionOptions) -> Result<Self> {
        Self::open_with_clock(account, options, Arc::new(SystemClock)).await
    }

    /// Select the device, apply the open rules, and start or attach with `clock`.
    pub async fn open_with_clock(
        account: Arc<Account>,
        options: SessionOptions,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        let devices = account.client().list_devices().await?;
        let found = select_device(&devices, &options.device)?.clone();

        if !options.start.allow_protected
            && let Some(pattern) = account.options().protect.matching(&found.name)
        {
            return Err(Error::new(
                ErrorKind::Refused,
                format!(
                    "the device '{}' matches the protect pattern '{pattern}'; pass --allow-protected",
                    found.name
                ),
            ));
        }

        let dev_state = DeviceState::from(found.status);
        let (
            attached,
            class,
            run_id,
            max_runtime_secs,
            start_request_time,
            run_clock,
            running_device,
            initial_state,
            notices,
            pending_start,
        ) = match dev_state {
            DeviceState::Shutdown => match options.mode {
                OpenMode::AttachOnly => {
                    return Err(Error::new(
                        ErrorKind::NotFound,
                        format!("the device '{}' does not run", found.name),
                    ));
                }
                OpenMode::Auto => {
                    let request_time = clock.system_now();
                    let mut start_options = options.start.clone();
                    start_options.wait = None;
                    let pending = account.send_start(&options.device, &start_options).await?;
                    let notices = pending.notices().to_vec();
                    let max_secs = i64::from(pending.max_runtime_secs());
                    let account_for_finish = Arc::clone(&account);
                    let fut: PendingStartFut =
                        Box::pin(async move { account_for_finish.finish_start(pending).await });
                    (
                        false,
                        Some(RunClassView::Owned),
                        None,
                        Some(max_secs),
                        Some(request_time),
                        None,
                        None,
                        SessionState::Starting,
                        notices,
                        Some(fut),
                    )
                }
            },
            DeviceState::Pending | DeviceState::Running => {
                let Some(running) = found.running_device.clone() else {
                    return Err(Error::new(
                        ErrorKind::Busy,
                        format!(
                            "the device '{}' is pending with no run; try again later",
                            found.name
                        ),
                    ));
                };
                let user = account.user().await?;
                let class = account.class_of(&running.creator_id, running.id, user)?;
                if class == RunClassView::Foreign && !options.allow_foreign {
                    return Err(Error::new(
                        ErrorKind::Refused,
                        format!(
                            "run {} belongs to another user; pass --allow-foreign",
                            running.id.0
                        ),
                    ));
                }
                let run_start =
                    rules::attach_run_start(running.started_at.as_deref(), clock.system_now());
                let state = if dev_state == DeviceState::Pending {
                    SessionState::Starting
                } else {
                    SessionState::Booting
                };
                let max_secs = running.max_runtime;
                (
                    true,
                    Some(class),
                    Some(running.id.0),
                    Some(max_secs),
                    None,
                    Some(RunClock {
                        start: run_start,
                        max_runtime_secs: max_secs,
                    }),
                    Some(running),
                    state,
                    Vec::new(),
                    None,
                )
            }
            DeviceState::Other => {
                return Err(Error::new(
                    ErrorKind::Unavailable,
                    format!("the device '{}' is in an unknown state", found.name),
                ));
            }
        };

        let (runtime_secs, remaining_secs, cost_usd) = match run_clock {
            Some(rc) => {
                let times = rules::run_times(rc.start, clock.system_now(), rc.max_runtime_secs);
                (
                    Some(times.runtime_secs),
                    Some(times.remaining_secs),
                    Some(times.cost_usd),
                )
            }
            None => (None, None, None),
        };

        let video_enabled = options.video.enabled;
        let (decoder, frame_slot, unit_sender, decoder_info, initial_video) = if video_enabled {
            match DecoderThread::spawn(DecoderConfig::default()) {
                Ok(thread) => {
                    let slot = thread.frames();
                    let sender = thread.sender();
                    let info = thread.info().clone();
                    (
                        Some(Arc::new(Mutex::new(Some(thread)))),
                        Some(slot),
                        Some(sender),
                        Some(info),
                        VideoState::Off,
                    )
                }
                Err(err) => {
                    let mapped = Error::from(err);
                    (
                        None,
                        None,
                        None,
                        None,
                        VideoState::Failed {
                            message: mapped.message().to_owned(),
                        },
                    )
                }
            }
        } else {
            (None, None, None, None, VideoState::Off)
        };
        let audio_slot = if cfg!(feature = "audio")
            && video_enabled
            && options.video.audio
            && unit_sender.is_some()
        {
            Some(AudioSlot::new())
        } else {
            None
        };

        let view = SessionView {
            device_id: found.id.0,
            device_name: found.name.clone(),
            run_id,
            class,
            attached,
            keep_running: options.keep_running,
            state: initial_state,
            video: initial_video,
            max_runtime_secs,
            runtime_secs,
            remaining_secs,
            cost_usd,
            idle_stop_secs: options.idle_stop.map(|d| d.as_secs()),
            idle_secs: 0,
            held_keys: Vec::new(),
            first_actions: Vec::new(),
            notices,
        };

        let (cmd_tx, cmd_rx) = mpsc::channel(COMMAND_CAPACITY);
        let (input_tx, input_rx) = mpsc::channel(INPUT_CAPACITY);
        let (control_tx, control_rx) = watch::channel(None);
        let (last_activity_tx, last_activity_rx) = watch::channel(None);
        let held_keys = Arc::new(Mutex::new(Vec::new()));
        let mut buffer_map = HashMap::new();
        for &source in &options.log_sources {
            buffer_map.insert(source, LogBuffer::new(options.log_capacity));
        }
        let log_buffers = Arc::new(Mutex::new(buffer_map));
        let (view_tx, view_rx) = watch::channel(view.clone());
        let (run_clock_tx, run_clock_rx) = watch::channel(run_clock);
        let (outcome_tx, outcome_rx) = watch::channel(None);
        let (events_tx, _) = broadcast::channel(EVENT_CAPACITY);

        let init = ActorInit {
            account: Arc::clone(&account),
            clock: Arc::clone(&clock),
            options,
            device: found,
            running_device,
            attached,
            class,
            run_id,
            max_runtime_secs,
            start_request_time,
            run_clock,
            pending_start,
            view,
            view_tx,
            run_clock_tx,
            control_tx,
            last_activity_tx,
            held_keys: Arc::clone(&held_keys),
            input_tx: input_tx.clone(),
            input_rx,
            log_buffers: Arc::clone(&log_buffers),
            decoder: decoder.clone(),
            unit_sender,
            audio_slot: audio_slot.clone(),
            outcome_tx,
            events_tx: events_tx.clone(),
            commands: cmd_rx,
        };

        tokio::spawn(Actor::run(init));

        Ok(Self {
            inner: Arc::new(Inner {
                account,
                clock,
                commands: cmd_tx,
                input_tx,
                control_rx,
                last_activity_rx,
                held_keys,
                log_buffers,
                video_enabled,
                decoder,
                frame_slot,
                audio_slot,
                decoder_info,
                view_rx,
                run_clock_rx,
                outcome_rx,
                events_tx,
            }),
        })
    }

    /// Return a snapshot of the current session state, run times, and notices.
    pub fn status(&self) -> SessionView {
        let mut view = self.inner.view_rx.borrow().clone();
        view.held_keys = input::held_key_names(&self.inner.held_keys);
        if !view.state.is_end() {
            if let Some(rc) = *self.inner.run_clock_rx.borrow() {
                let times =
                    rules::run_times(rc.start, self.inner.clock.system_now(), rc.max_runtime_secs);
                view.runtime_secs = Some(times.runtime_secs);
                view.remaining_secs = Some(times.remaining_secs);
                view.cost_usd = Some(times.cost_usd);
            }
            if let Some(last) = *self.inner.last_activity_rx.borrow() {
                view.idle_secs = self
                    .inner
                    .clock
                    .now()
                    .saturating_duration_since(last)
                    .as_secs();
            }
        }
        view
    }

    /// Subscribe to session lifecycle, notice, and close events.
    pub fn subscribe(&self) -> broadcast::Receiver<SessionEvent> {
        self.inner.events_tx.subscribe()
    }

    /// Wait until `what` holds, or until `limit` passes on the session clock.
    pub async fn wait(&self, what: WaitFor, limit: Option<Duration>) -> Result<WaitOutcome> {
        let start = self.inner.clock.now();
        let deadline = limit.map(|duration| start + duration);
        match what {
            WaitFor::State(target) => {
                self.wait_for_state(what, Some(target), start, deadline)
                    .await
            }
            WaitFor::End => self.wait_for_state(what, None, start, deadline).await,
            WaitFor::VideoLive => self.wait_for_video_live(what, start, deadline).await,
            WaitFor::Stable { quiet, threshold } => {
                self.wait_for_stable(what, quiet, threshold, start, deadline)
                    .await
            }
        }
    }

    /// Send remote key presses in order through the session input queue.
    pub async fn press(&self, keys: &[RemoteKey], delay: Duration) -> Result<KeysOutcome> {
        self.require_ready()?;
        if keys.is_empty() {
            return Err(Error::new(ErrorKind::Usage, "give at least one key"));
        }
        let keys = keys.to_vec();
        self.send_input(|reply| InputJob::Press { keys, delay, reply })
            .await
    }

    /// Send one key down event through the session input queue.
    pub async fn key_down(&self, key: &RemoteKey) -> Result<KeysOutcome> {
        let key = key.clone();
        self.send_input(|reply| InputJob::Down { key, reply }).await
    }

    /// Send one key up event through the session input queue.
    pub async fn key_up(&self, key: &RemoteKey) -> Result<KeysOutcome> {
        let key = key.clone();
        self.send_input(|reply| InputJob::Up { key, reply }).await
    }

    /// Send `key_up` for each held key in the order of the key downs.
    pub async fn release_keys(&self) -> Result<Vec<KeysOutcome>> {
        self.send_input(|reply| InputJob::Release { reply }).await
    }

    /// Send each character of `text` as a literal key press through the session input queue.
    pub async fn text(&self, text: &str, delay: Duration) -> Result<TextOutcome> {
        let text = text.to_owned();
        self.send_input(|reply| InputJob::Text { text, delay, reply })
            .await
    }

    /// Launch an app by ID through the session input queue.
    pub async fn launch(&self, app: &str, params: &[(String, String)]) -> Result<LaunchOutcome> {
        let app = app.to_owned();
        let params = params.to_vec();
        self.send_input(|reply| InputJob::Launch { app, params, reply })
            .await
    }

    /// Send an ECP `POST` request through the session input queue.
    pub async fn ecp_post(&self, path: &str, body: Option<Vec<u8>>) -> Result<EcpView> {
        let path = path.to_owned();
        self.send_input(|reply| InputJob::EcpPost { path, body, reply })
            .await
    }

    /// Install a developer channel archive through the session input queue.
    pub async fn sideload_install(
        &self,
        archive: Vec<u8>,
        password: &Secret,
    ) -> Result<SideloadView> {
        let password = password.clone();
        self.send_input(|reply| InputJob::SideloadInstall {
            archive,
            password,
            reply,
        })
        .await
    }

    /// Delete the installed developer channel through the session input queue.
    pub async fn sideload_delete(&self, password: &Secret) -> Result<SideloadView> {
        let password = password.clone();
        self.send_input(|reply| InputJob::SideloadDelete { password, reply })
            .await
    }

    /// Read the installed app list from `query/apps` with no queue wait.
    pub async fn apps(&self) -> Result<Vec<AppView>> {
        let control = self.ready_control()?;
        control.apps().await
    }

    /// Read the active app from `query/active-app` with no queue wait.
    pub async fn active_app(&self) -> Result<ActiveAppView> {
        let control = self.ready_control()?;
        control.active_app().await
    }

    /// Send an ECP `GET` request with no queue wait.
    pub async fn ecp_get(&self, path: &str) -> Result<EcpView> {
        let control = self.ready_control()?;
        control.ecp_get(path).await
    }

    /// Return a clone of the newest-frame slot, or `None` when no decoder exists.
    pub fn frames(&self) -> Option<FrameSlot> {
        self.inner.frame_slot.clone()
    }

    /// Return a clone of the audio slot, or `None` when the session does not decode audio.
    pub fn audio(&self) -> Option<AudioSlot> {
        self.inner.audio_slot.clone()
    }

    /// Wait for the first decoded frame when the video is live and the slot has no frame.
    ///
    /// A host decoder can give its first frame after the video becomes live. VideoToolbox
    /// on macOS does that. The wait ends after [`FIRST_FRAME_WAIT`].
    async fn first_frame(&self, slot: &FrameSlot) -> Result<Arc<DecodedFrame>> {
        let no_frame = || Error::new(ErrorKind::Unavailable, "no video frame yet");
        if !matches!(self.inner.view_rx.borrow().video, VideoState::Live { .. }) {
            return Err(no_frame());
        }
        let mut rx = slot.clone();
        let waited = tokio::time::timeout(FIRST_FRAME_WAIT, rx.wait_for(Option::is_some)).await;
        match waited {
            Ok(Ok(newest)) => newest.clone().ok_or_else(no_frame),
            _ => Err(no_frame()),
        }
    }

    /// Render the newest decoded video frame with `options`.
    pub async fn still(&self, options: StillOptions) -> Result<RenderedStill> {
        let control = self.ready_control()?;
        let (Some(slot), Some(info)) = (&self.inner.frame_slot, &self.inner.decoder_info) else {
            return Err(Error::new(
                ErrorKind::Unavailable,
                "the session has no video",
            ));
        };
        if !self.inner.video_enabled {
            return Err(Error::new(
                ErrorKind::Unavailable,
                "the session has no video",
            ));
        }
        let newest = slot.borrow().clone();
        let frame = match newest {
            Some(frame) => frame,
            None => self.first_frame(slot).await?,
        };
        let transport = match &self.inner.view_rx.borrow().video {
            VideoState::Live { transport } => Some(transport.clone()),
            _ => None,
        };
        let decode_stats = self
            .inner
            .decoder
            .as_ref()
            .and_then(|holder| {
                holder
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .as_ref()
                    .map(DecoderThread::stats)
            })
            .unwrap_or_default();
        let capture = Capture::from_frame(
            frame,
            control.target().clone(),
            transport,
            info.clone(),
            decode_stats,
        );
        tokio::task::spawn_blocking(move || capture.render(&options))
            .await
            .map_err(|err| Error::new(ErrorKind::Failed, format!("The still task failed: {err}")))?
    }

    /// Read buffered log lines for `source` with a cursor above `after`.
    ///
    /// This call works in each session state, also after close, and sends no activity.
    pub fn logs(&self, source: LogSource, after: Option<u64>, limit: usize) -> Result<LogPage> {
        let guard = self
            .inner
            .log_buffers
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(buffer) = guard.get(&source) else {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("the session does not read the {} log", source.as_str()),
            ));
        };
        let (lines, next_cursor, dropped) = buffer.page(after, limit);
        Ok(LogPage {
            source,
            lines,
            next_cursor,
            dropped,
            connected: buffer.connected(),
        })
    }

    /// Return `true` when `self` and `other` are handles of the same session.
    pub fn same_as(&self, other: &Session) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Close the session with `options`.
    ///
    /// A second call returns a clone of the first outcome.
    pub async fn close(&self, options: CloseOptions) -> Result<CloseOutcome> {
        if let Some(outcome) = self.inner.outcome_rx.borrow().clone() {
            return Ok(outcome);
        }

        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .inner
            .commands
            .send(Command::Close {
                options,
                reply: reply_tx,
            })
            .await
            .is_ok()
            && let Ok(result) = reply_rx.await
        {
            return result;
        }

        let mut outcome_rx = self.inner.outcome_rx.clone();
        loop {
            if let Some(outcome) = outcome_rx.borrow_and_update().clone() {
                return Ok(outcome);
            }
            if outcome_rx.changed().await.is_err() {
                return Err(Error::new(ErrorKind::Unavailable, "the session ended"));
            }
        }
    }

    fn require_ready(&self) -> Result<()> {
        let state = self.inner.view_rx.borrow().state.clone();
        if matches!(state, SessionState::Ready) {
            Ok(())
        } else if state.is_end() {
            Err(Error::new(
                ErrorKind::Unavailable,
                format!("the session ended (state: {})", state.name().as_str()),
            ))
        } else {
            Err(Error::new(
                ErrorKind::Unavailable,
                format!(
                    "the session is not ready (state: {})",
                    state.name().as_str()
                ),
            ))
        }
    }

    fn ended_error(&self) -> Error {
        let state = self.inner.view_rx.borrow().state.clone();
        Error::new(
            ErrorKind::Unavailable,
            format!("the session ended (state: {})", state.name().as_str()),
        )
    }

    fn record_activity(&self) {
        let at = self.inner.clock.now();
        let _ = self.inner.commands.try_send(Command::Activity { at });
    }

    fn ready_control(&self) -> Result<Control> {
        self.require_ready()?;
        self.record_activity();
        self.inner
            .control_rx
            .borrow()
            .clone()
            .ok_or_else(|| self.ended_error())
    }

    async fn send_input<T>(
        &self,
        build: impl FnOnce(oneshot::Sender<Result<T>>) -> InputJob,
    ) -> Result<T> {
        self.require_ready()?;
        self.record_activity();
        let (reply_tx, reply_rx) = oneshot::channel();
        if self.inner.input_tx.send(build(reply_tx)).await.is_err() {
            return Err(self.ended_error());
        }
        match reply_rx.await {
            Ok(result) => result,
            Err(_) => Err(self.ended_error()),
        }
    }

    async fn wait_for_state(
        &self,
        what: WaitFor,
        target: Option<StateName>,
        start: Instant,
        deadline: Option<Instant>,
    ) -> Result<WaitOutcome> {
        let clock = self.inner.clock.as_ref();
        let mut rx = self.inner.view_rx.clone();
        loop {
            let view = rx.borrow_and_update().clone();
            let matched = match target {
                Some(name) => view.state.name() == name,
                None => view.state.is_end(),
            };
            if matched {
                return Ok(WaitOutcome {
                    condition: what.describe(),
                    waited_ms: elapsed_ms(clock, start),
                    state: view.state,
                    video: view.video,
                    frame_sequence: None,
                    changed_fraction: None,
                });
            }
            if view.state.is_end() {
                return Err(ended_state_error(&view.state));
            }
            wait_view_or_deadline(&mut rx, clock, deadline, &what).await?;
        }
    }

    async fn wait_for_video_live(
        &self,
        what: WaitFor,
        start: Instant,
        deadline: Option<Instant>,
    ) -> Result<WaitOutcome> {
        let clock = self.inner.clock.as_ref();
        let mut rx = self.inner.view_rx.clone();
        loop {
            let view = rx.borrow_and_update().clone();
            if matches!(view.video, VideoState::Live { .. }) {
                return Ok(WaitOutcome {
                    condition: what.describe(),
                    waited_ms: elapsed_ms(clock, start),
                    state: view.state,
                    video: view.video,
                    frame_sequence: None,
                    changed_fraction: None,
                });
            }
            if let Some(err) = self.video_wait_abort(&view) {
                return Err(err);
            }
            wait_view_or_deadline(&mut rx, clock, deadline, &what).await?;
        }
    }

    async fn wait_for_stable(
        &self,
        what: WaitFor,
        quiet: Duration,
        threshold: f64,
        start: Instant,
        deadline: Option<Instant>,
    ) -> Result<WaitOutcome> {
        let Some(mut slot) = self.inner.frame_slot.clone() else {
            return Err(Error::new(
                ErrorKind::Unavailable,
                "the session has no video",
            ));
        };
        if !self.inner.video_enabled {
            return Err(Error::new(
                ErrorKind::Unavailable,
                "the session has no video",
            ));
        }

        let clock = self.inner.clock.as_ref();
        let mut view_rx = self.inner.view_rx.clone();

        let (mut reference, mut t0) = loop {
            let view = view_rx.borrow_and_update().clone();
            if let Some(err) = self.video_wait_abort(&view) {
                return Err(err);
            }
            if let Some(frame) = slot.borrow_and_update().clone() {
                break (frame, clock.now());
            }
            tokio::select! {
                biased;
                changed = view_rx.changed() => {
                    if changed.is_err() {
                        return Err(self.ended_error());
                    }
                }
                changed = slot.changed() => {
                    if changed.is_err() {
                        return Err(Error::new(ErrorKind::Unavailable, "the session has no video"));
                    }
                }
                () = sleep_deadline(clock, deadline), if deadline.is_some() => {
                    return Err(time_limit_error(&what));
                }
            }
        };

        let mut area = reference_area(&reference.frame);
        let mut last_fraction = 0.0_f64;
        loop {
            let quiet_at = t0 + quiet;
            if clock.now() >= quiet_at {
                let view = view_rx.borrow().clone();
                return Ok(WaitOutcome {
                    condition: what.describe(),
                    waited_ms: elapsed_ms(clock, start),
                    state: view.state,
                    video: view.video,
                    frame_sequence: Some(reference.sequence),
                    changed_fraction: Some(last_fraction),
                });
            }
            tokio::select! {
                biased;
                changed = view_rx.changed() => {
                    if changed.is_err() {
                        return Err(self.ended_error());
                    }
                    let view = view_rx.borrow().clone();
                    if let Some(err) = self.video_wait_abort(&view) {
                        return Err(err);
                    }
                }
                changed = slot.changed() => {
                    if changed.is_err() {
                        return Err(Error::new(ErrorKind::Unavailable, "the session has no video"));
                    }
                    if let Some(frame) = slot.borrow_and_update().clone() {
                        let fraction =
                            stable::luma_changed_fraction(&reference.frame, &frame.frame, area);
                        last_fraction = fraction;
                        if fraction > threshold {
                            reference = frame;
                            area = reference_area(&reference.frame);
                            t0 = clock.now();
                        }
                    }
                }
                () = clock.sleep_until(quiet_at) => {
                    let view = view_rx.borrow().clone();
                    return Ok(WaitOutcome {
                        condition: what.describe(),
                        waited_ms: elapsed_ms(clock, start),
                        state: view.state,
                        video: view.video,
                        frame_sequence: Some(reference.sequence),
                        changed_fraction: Some(last_fraction),
                    });
                }
                () = sleep_deadline(clock, deadline), if deadline.is_some() => {
                    return Err(time_limit_error(&what));
                }
            }
        }
    }

    fn video_wait_abort(&self, view: &SessionView) -> Option<Error> {
        match &view.video {
            VideoState::Failed { message } => Some(Error::new(
                ErrorKind::Unavailable,
                format!("the session has no video: {message}"),
            )),
            VideoState::Off if !self.inner.video_enabled => Some(Error::new(
                ErrorKind::Unavailable,
                "the session has no video",
            )),
            _ if view.state.is_end() => Some(ended_state_error(&view.state)),
            _ => None,
        }
    }
}

fn reference_area(frame: &Frame) -> Rect {
    let detected = detect_active_area(frame);
    match detected.rule {
        AreaRule::Blank => Rect {
            x: 0,
            y: 0,
            width: frame.width,
            height: frame.height,
        },
        AreaRule::Full | AreaRule::Ui1280x720 => detected.rect,
    }
}

fn elapsed_ms(clock: &dyn Clock, start: Instant) -> u64 {
    u64::try_from(clock.now().saturating_duration_since(start).as_millis()).unwrap_or(u64::MAX)
}

fn ended_state_error(state: &SessionState) -> Error {
    let message = match state {
        SessionState::Failed { message, .. } => format!(
            "the session ended (state: {}): {message}",
            state.name().as_str()
        ),
        other => format!("the session ended (state: {})", other.name().as_str()),
    };
    Error::new(ErrorKind::Unavailable, message)
}

fn time_limit_error(what: &WaitFor) -> Error {
    Error::new(
        ErrorKind::TimeLimit,
        format!("the wait for {} reached its time limit", what.describe()),
    )
}

async fn sleep_deadline(clock: &dyn Clock, deadline: Option<Instant>) {
    match deadline {
        Some(at) => clock.sleep_until(at).await,
        None => pending().await,
    }
}

async fn wait_view_or_deadline(
    rx: &mut watch::Receiver<SessionView>,
    clock: &dyn Clock,
    deadline: Option<Instant>,
    what: &WaitFor,
) -> Result<()> {
    tokio::select! {
        changed = rx.changed() => {
            if changed.is_err() {
                let state = rx.borrow().state.clone();
                return Err(ended_state_error(&state));
            }
            Ok(())
        }
        () = sleep_deadline(clock, deadline), if deadline.is_some() => {
            Err(time_limit_error(what))
        }
    }
}
