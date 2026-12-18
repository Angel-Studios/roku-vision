//! Session actor task: start wait, state follow, ready poll, limits, and close.

use std::future::{Future, pending};
use std::mem;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rce_client::{Device, DeviceId, DeviceStateStream, InstanceClient, RunningDevice};
use rv_decode::{AudioSlot, DecoderThread, UnitSender};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::account::{Account, StopRequest};
use crate::control::Control;
use crate::error::{Error, ErrorKind, Result};
use crate::keys::RemoteKey;
use crate::logs::LogSource;
use crate::session::clock::Clock;
use crate::session::input::{self, InputJob};
use crate::session::logs::{self, LogBuffers, LogReaderConfig};
use crate::session::options::{
    CloseOptions, FirstActions, SessionOptions, SessionTimers, StopChoice,
};
use crate::session::rules::{self, CloseDecision};
use crate::session::video::{self, VideoConfig};
use crate::session::view::{
    ActionKind, ActionView, CloseOutcome, CloseReason, RunProof, SessionEvent, SessionState,
    SessionView, VideoState,
};
use crate::time::format_span;
use crate::views::{DeviceState, Notice, NoticeCode, RunClassView, StartOutcome, TargetView};

pub(crate) type PendingStartFut = Pin<Box<dyn Future<Output = Result<StartOutcome>> + Send>>;

#[derive(Debug, Clone, Copy)]
pub(crate) struct RunClock {
    pub(crate) start: SystemTime,
    pub(crate) max_runtime_secs: i64,
}

pub(crate) enum Command {
    Close {
        options: CloseOptions,
        reply: oneshot::Sender<Result<CloseOutcome>>,
    },
    Activity {
        at: Instant,
    },
}

pub(crate) struct ActorInit {
    pub(crate) account: Arc<Account>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) options: SessionOptions,
    pub(crate) device: Device,
    pub(crate) running_device: Option<RunningDevice>,
    pub(crate) attached: bool,
    pub(crate) class: Option<RunClassView>,
    pub(crate) run_id: Option<i64>,
    pub(crate) max_runtime_secs: Option<i64>,
    pub(crate) start_request_time: Option<SystemTime>,
    pub(crate) run_clock: Option<RunClock>,
    pub(crate) pending_start: Option<PendingStartFut>,
    pub(crate) view: SessionView,
    pub(crate) view_tx: watch::Sender<SessionView>,
    pub(crate) run_clock_tx: watch::Sender<Option<RunClock>>,
    pub(crate) control_tx: watch::Sender<Option<Control>>,
    pub(crate) last_activity_tx: watch::Sender<Option<Instant>>,
    pub(crate) held_keys: Arc<Mutex<Vec<RemoteKey>>>,
    pub(crate) input_tx: mpsc::Sender<InputJob>,
    pub(crate) input_rx: mpsc::Receiver<InputJob>,
    pub(crate) log_buffers: LogBuffers,
    pub(crate) decoder: Option<Arc<Mutex<Option<DecoderThread>>>>,
    pub(crate) unit_sender: Option<UnitSender>,
    pub(crate) audio_slot: Option<AudioSlot>,
    pub(crate) outcome_tx: watch::Sender<Option<CloseOutcome>>,
    pub(crate) events_tx: broadcast::Sender<SessionEvent>,
    pub(crate) commands: mpsc::Receiver<Command>,
}

enum StateSource {
    Socket(Box<DeviceStateStream>),
    Poll {
        next: Instant,
        socket_retry_at: Instant,
        attempt: u32,
    },
}

enum StateEvent {
    Device(Box<Device>),
    SocketClosed,
    PollTick,
}

enum ShutdownWait {
    Shutdown,
    RunChanged,
    TimeLimit,
}

pub(crate) struct Actor {
    account: Arc<Account>,
    clock: Arc<dyn Clock>,
    options: SessionOptions,
    device_id: DeviceId,
    device_name: String,
    latest_device: Device,
    running_device: Option<RunningDevice>,
    attached: bool,
    class: Option<RunClassView>,
    run_id: Option<i64>,
    max_runtime_secs: Option<i64>,
    start_request_time: Option<SystemTime>,
    run_clock: Option<RunClock>,
    pending_start: Option<PendingStartFut>,
    state_source: StateSource,
    start_deadline: Option<Instant>,
    ready_deadline: Option<Instant>,
    ready_next: Option<Instant>,
    idle_deadline: Option<Instant>,
    warning_deadline: Option<Instant>,
    warning_sent: bool,
    control: Option<Control>,
    control_tx: watch::Sender<Option<Control>>,
    last_activity: Option<Instant>,
    last_activity_tx: watch::Sender<Option<Instant>>,
    held_keys: Arc<Mutex<Vec<RemoteKey>>>,
    input_tx: mpsc::Sender<InputJob>,
    input_rx: Option<mpsc::Receiver<InputJob>>,
    input_cancel: Option<CancellationToken>,
    input_task: Option<JoinHandle<()>>,
    log_buffers: LogBuffers,
    logs_cancel: Option<CancellationToken>,
    log_tasks: Vec<JoinHandle<()>>,
    action_rx: Option<mpsc::UnboundedReceiver<ActionView>>,
    actions_cancel: Option<CancellationToken>,
    actions_task: Option<JoinHandle<()>>,
    decoder: Option<Arc<Mutex<Option<DecoderThread>>>>,
    unit_sender: Option<UnitSender>,
    audio_slot: Option<AudioSlot>,
    video_state_rx: Option<mpsc::UnboundedReceiver<VideoState>>,
    video_cancel: Option<CancellationToken>,
    video_task: Option<JoinHandle<()>>,
    view: SessionView,
    view_tx: watch::Sender<SessionView>,
    run_clock_tx: watch::Sender<Option<RunClock>>,
    outcome_tx: watch::Sender<Option<CloseOutcome>>,
    events_tx: broadcast::Sender<SessionEvent>,
    commands: mpsc::Receiver<Command>,
    outcome: Option<CloseOutcome>,
    finished: bool,
}

impl Actor {
    pub(crate) async fn run(init: ActorInit) {
        let now = init.clock.now();
        let initial_state = init.view.state.clone();
        let start_deadline = if matches!(initial_state, SessionState::Starting) {
            Some(now + init.options.timers.start_limit)
        } else {
            None
        };
        let (ready_deadline, ready_next) = if matches!(initial_state, SessionState::Booting) {
            (Some(now + init.options.timers.ready_limit), Some(now))
        } else {
            (None, None)
        };

        let device_id = init.device.id;
        let state_source = match init.account.client().device_state(device_id).await {
            Ok(stream) => StateSource::Socket(Box::new(stream)),
            Err(_) => enter_poll(init.clock.as_ref(), &init.options.timers, 1),
        };

        let mut actor = Self {
            account: init.account,
            clock: init.clock,
            options: init.options,
            device_id,
            device_name: init.device.name.clone(),
            latest_device: init.device,
            running_device: init.running_device,
            attached: init.attached,
            class: init.class,
            run_id: init.run_id,
            max_runtime_secs: init.max_runtime_secs,
            start_request_time: init.start_request_time,
            run_clock: init.run_clock,
            pending_start: init.pending_start,
            state_source,
            start_deadline,
            ready_deadline,
            ready_next,
            idle_deadline: None,
            warning_deadline: None,
            warning_sent: false,
            control: None,
            control_tx: init.control_tx,
            last_activity: None,
            last_activity_tx: init.last_activity_tx,
            held_keys: init.held_keys,
            input_tx: init.input_tx,
            input_rx: Some(init.input_rx),
            input_cancel: None,
            input_task: None,
            log_buffers: init.log_buffers,
            logs_cancel: None,
            log_tasks: Vec::new(),
            action_rx: None,
            actions_cancel: None,
            actions_task: None,
            decoder: init.decoder,
            unit_sender: init.unit_sender,
            audio_slot: init.audio_slot,
            video_state_rx: None,
            video_cancel: None,
            video_task: None,
            view: init.view,
            view_tx: init.view_tx,
            run_clock_tx: init.run_clock_tx,
            outcome_tx: init.outcome_tx,
            events_tx: init.events_tx,
            commands: init.commands,
            outcome: None,
            finished: false,
        };

        actor.schedule_warning();
        actor.event_loop().await;
    }

    async fn event_loop(&mut self) {
        while !self.finished {
            let clock = Arc::clone(&self.clock);
            let ready_next = self.ready_next;
            let start_deadline = self.start_deadline;
            let ready_deadline = self.ready_deadline;
            let warning_deadline = self.warning_deadline;
            let idle_deadline = self.idle_deadline;

            tokio::select! {
                biased;
                cmd = self.commands.recv() => {
                    match cmd {
                        Some(Command::Close { options, reply }) => {
                            let result = self.handle_close(options).await;
                            let _ = reply.send(result);
                        }
                        Some(Command::Activity { at }) => {
                            self.record_activity(at);
                        }
                        None => {
                            let _ = self.handle_close(CloseOptions { stop: StopChoice::Default }).await;
                            self.finished = true;
                        }
                    }
                }
                res = poll_pending(&mut self.pending_start), if self.pending_start.is_some() => {
                    self.pending_start = None;
                    if let Err(err) = self.apply_start_result(res) {
                        self.fail(err).await;
                    }
                }
                event = next_state_event(&mut self.state_source, clock.as_ref()) => {
                    match event {
                        StateEvent::Device(device) => self.apply_device(*device).await,
                        StateEvent::SocketClosed => {
                            self.state_source = enter_poll(clock.as_ref(), &self.options.timers, 1);
                        }
                        StateEvent::PollTick => {
                            if let Some(device) = self.handle_poll_tick().await {
                                self.apply_device(device).await;
                            }
                        }
                    }
                }
                () = sleep_opt(clock.as_ref(), ready_next), if ready_next.is_some() => {
                    self.poll_ready().await;
                }
                () = sleep_opt(clock.as_ref(), start_deadline), if start_deadline.is_some() => {
                    self.start_deadline = None;
                    self.fail(Error::new(
                        ErrorKind::TimeLimit,
                        "the device did not reach running in time",
                    ))
                    .await;
                }
                () = sleep_opt(clock.as_ref(), ready_deadline), if ready_deadline.is_some() => {
                    self.ready_deadline = None;
                    self.fail(Error::new(
                        ErrorKind::TimeLimit,
                        "the device did not become ready in time",
                    ))
                    .await;
                }
                () = sleep_opt(clock.as_ref(), warning_deadline), if warning_deadline.is_some() => {
                    self.handle_runtime_warning();
                }
                () = sleep_opt(clock.as_ref(), idle_deadline), if idle_deadline.is_some() => {
                    self.handle_idle_stop().await;
                }
                video_event = recv_unbounded(&mut self.video_state_rx), if self.video_state_rx.is_some() => {
                    match video_event {
                        Some(state) => self.set_video_state(state),
                        None => self.video_state_rx = None,
                    }
                }
                action_event = recv_unbounded(&mut self.action_rx), if self.action_rx.is_some() => {
                    match action_event {
                        Some(action) => self.record_action(action),
                        None => self.action_rx = None,
                    }
                }
            }
        }
    }

    fn apply_start_result(&mut self, result: Result<StartOutcome>) -> Result<()> {
        let outcome = result?;
        let max_secs = i64::from(outcome.max_runtime_secs);
        self.run_id = Some(outcome.run_id);
        self.max_runtime_secs = Some(max_secs);
        self.view.run_id = Some(outcome.run_id);
        self.view.max_runtime_secs = Some(max_secs);
        if let Some(start) = self.start_request_time {
            self.set_run_clock(RunClock {
                start,
                max_runtime_secs: max_secs,
            });
        }
        self.publish_view();
        Ok(())
    }

    async fn apply_device(&mut self, device: Device) {
        self.latest_device = device.clone();
        match DeviceState::from(device.status) {
            DeviceState::Shutdown => {
                self.stop_logs_and_actions().await;
                self.stop_input_task_only().await;
                input::clear_held_keys(&self.held_keys);
                self.stop_video_and_decoder().await;
                if !matches!(self.view.state, SessionState::Stopping) {
                    self.push_notice(
                        NoticeCode::RunEnded,
                        format!("the device '{}' stopped", self.device_name),
                    );
                }
                let proof = match self.run_id {
                    Some(id) => self.read_proof(id).await,
                    None => None,
                };
                self.set_state(SessionState::Stopped {
                    proof: proof.clone(),
                });
                let outcome = self.build_outcome(CloseReason::NotRunning, false, true, proof);
                self.finish(outcome);
            }
            dev_state @ (DeviceState::Pending | DeviceState::Running) => {
                let Some(running) = device.running_device else {
                    return;
                };
                if let Some(expected) = self.run_id
                    && running.id.0 != expected
                {
                    self.stop_logs_and_actions().await;
                    self.stop_input_task_only().await;
                    input::clear_held_keys(&self.held_keys);
                    self.stop_video_and_decoder().await;
                    self.push_notice(
                        NoticeCode::RunChanged,
                        format!(
                            "the device switched from run {expected} to run {}",
                            running.id.0
                        ),
                    );
                    self.set_state(SessionState::Stopped { proof: None });
                    let outcome = self.build_outcome(CloseReason::NotRunning, false, false, None);
                    self.finish(outcome);
                    return;
                }
                self.running_device = Some(running.clone());
                if dev_state == DeviceState::Running {
                    if self.run_id.is_none() {
                        self.run_id = Some(running.id.0);
                        self.view.run_id = Some(running.id.0);
                        if self.max_runtime_secs.is_none() {
                            self.max_runtime_secs = Some(running.max_runtime);
                            self.view.max_runtime_secs = Some(running.max_runtime);
                        }
                        self.publish_view();
                    }
                    if matches!(self.view.state, SessionState::Starting) {
                        let now = self.clock.now();
                        self.start_deadline = None;
                        self.ready_deadline = Some(now + self.options.timers.ready_limit);
                        self.ready_next = Some(now);
                        self.set_state(SessionState::Booting);
                    }
                }
            }
            DeviceState::Other => {}
        }
    }

    async fn poll_ready(&mut self) {
        if !matches!(self.view.state, SessionState::Booting) {
            self.ready_next = None;
            return;
        }
        self.ready_next = Some(self.clock.now() + self.options.timers.ready_poll);
        let Some(running) = self.running_device.as_ref() else {
            return;
        };
        let Ok(instance) = self.account.client().instance(running) else {
            return;
        };
        let ready = matches!(instance.readyz().await, Ok(true))
            && matches!(instance.input_ready().await, Ok(true));
        if ready {
            self.enter_ready(instance);
        }
    }

    fn enter_ready(&mut self, instance: InstanceClient) {
        if let (Some(run_id), Some(class)) = (self.run_id, self.class) {
            let target = TargetView {
                device_id: self.device_id.0,
                device_name: self.device_name.clone(),
                run_id,
                class,
            };
            let control = Control::new(instance, target.clone());
            self.control = Some(control.clone());
            self.control_tx.send_replace(Some(control.clone()));
            if let Some(rx) = self.input_rx.take() {
                let cancel = CancellationToken::new();
                let handle = tokio::spawn(input::run(
                    rx,
                    control.clone(),
                    Arc::clone(&self.held_keys),
                    cancel.clone(),
                ));
                self.input_cancel = Some(cancel);
                self.input_task = Some(handle);
            }
            let sources: Vec<LogSource> = {
                let guard = self
                    .log_buffers
                    .lock()
                    .unwrap_or_else(|err| err.into_inner());
                guard.keys().copied().collect()
            };
            let (first_open_tx, first_open_rx) = watch::channel(0_usize);
            if !sources.is_empty() {
                let cancel = CancellationToken::new();
                for source in &sources {
                    let config = LogReaderConfig {
                        source: *source,
                        control: control.clone(),
                        clock: Arc::clone(&self.clock),
                        timers: self.options.timers,
                        buffers: Arc::clone(&self.log_buffers),
                        events_tx: self.events_tx.clone(),
                        cancel: cancel.clone(),
                        first_open_tx: first_open_tx.clone(),
                    };
                    self.log_tasks.push(tokio::spawn(logs::run(config)));
                }
                self.logs_cancel = Some(cancel);
            }
            let first_actions = mem::take(&mut self.options.first_actions);
            if has_first_actions(&first_actions) {
                let (action_tx, action_rx) = mpsc::unbounded_channel();
                let cancel = CancellationToken::new();
                let input_tx = self.input_tx.clone();
                let expected_logs = sources.len();
                self.action_rx = Some(action_rx);
                self.actions_cancel = Some(cancel.clone());
                self.actions_task = Some(tokio::spawn(run_first_actions(
                    first_actions,
                    input_tx,
                    action_tx,
                    cancel,
                    expected_logs,
                    first_open_rx,
                )));
            }
            if let Some(sender) = self.unit_sender.take() {
                let (state_tx, state_rx) = mpsc::unbounded_channel();
                let cancel = CancellationToken::new();
                let config = VideoConfig {
                    account: Arc::clone(&self.account),
                    clock: Arc::clone(&self.clock),
                    device_id: self.device_id,
                    run_id,
                    target,
                    turn: self.options.video.turn,
                    sender,
                    audio: self.audio_slot.take(),
                    timers: self.options.timers,
                    cancel: cancel.clone(),
                    state_tx,
                };
                self.video_state_rx = Some(state_rx);
                self.video_cancel = Some(cancel);
                self.video_task = Some(tokio::spawn(video::run(config)));
            }
        }
        let now = self.clock.now();
        self.last_activity = Some(now);
        self.last_activity_tx.send_replace(Some(now));
        self.idle_deadline = self.options.idle_stop.map(|limit| now + limit);
        self.ready_next = None;
        self.ready_deadline = None;
        self.set_state(SessionState::Ready);
    }

    fn record_activity(&mut self, at: Instant) {
        if !matches!(self.view.state, SessionState::Ready) {
            return;
        }
        let latest = self.last_activity.map_or(at, |prev| prev.max(at));
        self.last_activity = Some(latest);
        self.last_activity_tx.send_replace(Some(latest));
        self.idle_deadline = self.options.idle_stop.map(|limit| latest + limit);
    }

    async fn handle_idle_stop(&mut self) {
        self.idle_deadline = None;
        let Some(limit) = self.options.idle_stop else {
            return;
        };
        if !matches!(self.view.state, SessionState::Ready) {
            return;
        }
        let span = format_span(limit);
        self.push_notice(
            NoticeCode::IdleStop,
            format!("the session had no input for {span}"),
        );
        let _ = self
            .handle_close_with_reason(
                CloseOptions {
                    stop: StopChoice::Default,
                },
                Some(CloseReason::IdleStop),
            )
            .await;
    }

    fn schedule_warning(&mut self) {
        if self.warning_sent || self.view.state.is_end() {
            return;
        }
        let Some(rc) = self.run_clock else {
            return;
        };
        let warn_at = rules::warning_time(
            rc.start,
            rc.max_runtime_secs,
            self.options.timers.warning_lead,
        );
        let now = self.clock.now();
        let deadline = match warn_at.duration_since(self.clock.system_now()) {
            Ok(wait) => now + wait,
            Err(_) => now,
        };
        self.warning_deadline = Some(deadline);
    }

    fn handle_runtime_warning(&mut self) {
        self.warning_deadline = None;
        if self.warning_sent || self.view.state.is_end() {
            return;
        }
        self.warning_sent = true;
        let (mins, span) = match self.run_clock {
            Some(rc) => {
                let times =
                    rules::run_times(rc.start, self.clock.system_now(), rc.max_runtime_secs);
                let max_u64 = u64::try_from(rc.max_runtime_secs).unwrap_or(0);
                (
                    times.remaining_secs / 60,
                    format_span(Duration::from_secs(max_u64)),
                )
            }
            None => (0, String::from("0s")),
        };
        self.push_notice(
            NoticeCode::RuntimeWarning,
            format!(
                "the run stops in {mins} minutes (max_runtime {span}); RCE has no route that adds time"
            ),
        );
    }

    async fn stop_input_task_only(&mut self) {
        if let Some(cancel) = self.input_cancel.take() {
            cancel.cancel();
        }
        if let Some(handle) = self.input_task.take() {
            let _ = handle.await;
        }
        if let Some(mut rx) = self.input_rx.take() {
            rx.close();
            while rx.try_recv().is_ok() {}
        }
        self.control_tx.send_replace(None);
    }

    async fn stop_input_and_release(&mut self) {
        self.stop_input_task_only().await;
        if let Some(control) = self.control.take() {
            input::release_all(&control, &self.held_keys).await;
        } else {
            input::clear_held_keys(&self.held_keys);
        }
    }

    async fn stop_video_and_decoder(&mut self) {
        if let Some(cancel) = self.video_cancel.take() {
            cancel.cancel();
        }
        if let Some(handle) = self.video_task.take() {
            let _ = handle.await;
        }
        self.video_state_rx = None;
        self.unit_sender = None;
        self.audio_slot = None;
        let thread = self
            .decoder
            .as_ref()
            .and_then(|slot| slot.lock().unwrap_or_else(|err| err.into_inner()).take());
        if let Some(thread) = thread {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = thread.close();
            })
            .await;
        }
    }

    async fn stop_logs_and_actions(&mut self) {
        if let Some(cancel) = self.actions_cancel.take() {
            cancel.cancel();
        }
        if let Some(handle) = self.actions_task.take() {
            let _ = handle.await;
        }
        self.action_rx = None;
        if let Some(cancel) = self.logs_cancel.take() {
            cancel.cancel();
        }
        for handle in self.log_tasks.drain(..) {
            let _ = handle.await;
        }
    }

    async fn handle_poll_tick(&mut self) -> Option<Device> {
        let now = self.clock.now();
        let (next, socket_retry_at, attempt) = match self.state_source {
            StateSource::Poll {
                next,
                socket_retry_at,
                attempt,
            } => (next, socket_retry_at, attempt),
            StateSource::Socket(_) => return None,
        };

        if now >= socket_retry_at {
            match self.account.client().device_state(self.device_id).await {
                Ok(stream) => {
                    self.state_source = StateSource::Socket(Box::new(stream));
                    return None;
                }
                Err(_) => {
                    let next_attempt = attempt.saturating_add(1);
                    let delay = rules::retry_delay(
                        next_attempt,
                        self.options.timers.retry_first,
                        self.options.timers.retry_max,
                    );
                    self.state_source = StateSource::Poll {
                        next,
                        socket_retry_at: now + delay,
                        attempt: next_attempt,
                    };
                }
            }
        }

        if now >= next {
            if let StateSource::Poll {
                next: ref mut slot, ..
            } = self.state_source
            {
                *slot = now + self.options.timers.state_poll;
            }
            return self.account.device_by_id(self.device_id).await.ok();
        }

        None
    }

    async fn handle_close(&mut self, options: CloseOptions) -> Result<CloseOutcome> {
        self.handle_close_with_reason(options, None).await
    }

    async fn handle_close_with_reason(
        &mut self,
        options: CloseOptions,
        reason_override: Option<CloseReason>,
    ) -> Result<CloseOutcome> {
        if let Some(outcome) = self.outcome.clone() {
            return Ok(outcome);
        }

        let mut start_failed = false;
        if let Some(fut) = self.pending_start.take() {
            let res = fut.await;
            if let Err(err) = self.apply_start_result(res) {
                self.set_state(SessionState::failed(&err));
                start_failed = true;
            }
        }

        if start_failed && (self.run_id.is_none() || self.options.keep_running) {
            self.stop_logs_and_actions().await;
            self.stop_video_and_decoder().await;
            let outcome = self.build_outcome(CloseReason::Failed, false, false, None);
            self.finish(outcome.clone());
            return Ok(outcome);
        }

        let decision = rules::close_decision(
            options.stop,
            !self.attached,
            self.options.keep_running,
            self.class,
            self.run_id,
            &self.view.state,
        )?;

        match decision {
            CloseDecision::Leave(reason) => {
                self.stop_logs_and_actions().await;
                self.stop_input_and_release().await;
                self.stop_video_and_decoder().await;
                if !matches!(
                    self.view.state,
                    SessionState::Stopped { .. } | SessionState::Failed { .. }
                ) {
                    self.set_state(SessionState::Closed);
                }
                let (shutdown, proof) = match &self.view.state {
                    SessionState::Stopped { proof } => (true, proof.clone()),
                    _ => (false, None),
                };
                let effective_reason = reason_override.unwrap_or(reason);
                let outcome = self.build_outcome(effective_reason, false, shutdown, proof);
                self.finish(outcome.clone());
                Ok(outcome)
            }
            CloseDecision::Stop { force, reason } => {
                let effective_reason = if start_failed {
                    CloseReason::Failed
                } else {
                    reason_override.unwrap_or(reason)
                };
                self.execute_stop(force, effective_reason, start_failed)
                    .await
            }
        }
    }

    async fn execute_stop(
        &mut self,
        force: bool,
        reason: CloseReason,
        keep_failed_state: bool,
    ) -> Result<CloseOutcome> {
        let device = match self.account.device_by_id(self.device_id).await {
            Ok(device) => {
                self.latest_device = device.clone();
                device
            }
            Err(err) => {
                if keep_failed_state {
                    self.stop_logs_and_actions().await;
                    self.stop_video_and_decoder().await;
                    let outcome = self.build_outcome(reason, false, false, None);
                    self.finish(outcome.clone());
                    return Ok(outcome);
                }
                return Err(err);
            }
        };

        self.stop_logs_and_actions().await;
        if let (Some(expected), Some(running)) = (self.run_id, device.running_device.as_ref())
            && running.id.0 == expected
        {
            self.stop_input_and_release().await;
        } else {
            self.stop_input_task_only().await;
            input::clear_held_keys(&self.held_keys);
        }
        self.stop_video_and_decoder().await;

        let stop_result = self
            .account
            .send_stop(StopRequest {
                device,
                expected_run: self.run_id,
                force,
                allow_protected: self.options.start.allow_protected,
            })
            .await;

        let stop_outcome = match stop_result {
            Ok(outcome) => outcome,
            Err(err) if err.kind() == ErrorKind::Busy => {
                self.push_notice(NoticeCode::RunChanged, err.message().to_owned());
                if !keep_failed_state {
                    self.set_state(SessionState::Stopped { proof: None });
                }
                let outcome = self.build_outcome(CloseReason::NotRunning, false, false, None);
                self.finish(outcome);
                return Err(err);
            }
            Err(err) => {
                if keep_failed_state {
                    let outcome = self.build_outcome(reason, false, false, None);
                    self.finish(outcome.clone());
                    return Ok(outcome);
                }
                return Err(err);
            }
        };

        for notice in stop_outcome.notices {
            self.push_notice(notice.code, notice.message);
        }

        let already_shutdown = stop_outcome.status == Some(DeviceState::Shutdown)
            || DeviceState::from(self.latest_device.status) == DeviceState::Shutdown;

        if !keep_failed_state && !already_shutdown {
            self.set_state(SessionState::Stopping);
        }

        let wait_result = if already_shutdown {
            ShutdownWait::Shutdown
        } else {
            let deadline = self.clock.now() + self.options.timers.stop_wait;
            self.wait_for_shutdown(deadline).await
        };

        match wait_result {
            ShutdownWait::Shutdown => {
                let proof = match self.run_id {
                    Some(id) => self.read_proof(id).await,
                    None => None,
                };
                if !keep_failed_state {
                    self.set_state(SessionState::Stopped {
                        proof: proof.clone(),
                    });
                }
                let outcome = self.build_outcome(reason, stop_outcome.stop_sent, true, proof);
                self.finish(outcome.clone());
                Ok(outcome)
            }
            ShutdownWait::RunChanged => {
                if !keep_failed_state {
                    self.set_state(SessionState::Stopped { proof: None });
                }
                let outcome = self.build_outcome(reason, stop_outcome.stop_sent, false, None);
                self.finish(outcome.clone());
                Ok(outcome)
            }
            ShutdownWait::TimeLimit => {
                let secs = self.options.timers.stop_wait.as_secs();
                self.push_notice(
                    NoticeCode::StopWaitTimeLimit,
                    format!(
                        "the device '{}' did not reach shutdown in {secs} s",
                        self.device_name
                    ),
                );
                if !keep_failed_state {
                    self.set_state(SessionState::failed(&Error::new(
                        ErrorKind::TimeLimit,
                        "the wait for shutdown reached its time limit",
                    )));
                }
                let outcome = self.build_outcome(reason, stop_outcome.stop_sent, false, None);
                self.finish(outcome.clone());
                Ok(outcome)
            }
        }
    }

    async fn wait_for_shutdown(&mut self, deadline: Instant) -> ShutdownWait {
        let clock = Arc::clone(&self.clock);
        loop {
            if DeviceState::from(self.latest_device.status) == DeviceState::Shutdown {
                return ShutdownWait::Shutdown;
            }
            if clock.now() >= deadline {
                return ShutdownWait::TimeLimit;
            }
            tokio::select! {
                biased;
                event = next_state_event(&mut self.state_source, clock.as_ref()) => {
                    match event {
                        StateEvent::Device(device) => {
                            if self.check_shutdown_device(*device) {
                                return ShutdownWait::Shutdown;
                            }
                            if self.run_changed_in_latest() {
                                return ShutdownWait::RunChanged;
                            }
                        }
                        StateEvent::SocketClosed => {
                            self.state_source = enter_poll(clock.as_ref(), &self.options.timers, 1);
                        }
                        StateEvent::PollTick => {
                            if let Some(device) = self.handle_poll_tick().await {
                                if self.check_shutdown_device(device) {
                                    return ShutdownWait::Shutdown;
                                }
                                if self.run_changed_in_latest() {
                                    return ShutdownWait::RunChanged;
                                }
                            }
                        }
                    }
                }
                () = clock.sleep_until(deadline) => {
                    return ShutdownWait::TimeLimit;
                }
            }
        }
    }

    fn check_shutdown_device(&mut self, device: Device) -> bool {
        self.latest_device = device;
        DeviceState::from(self.latest_device.status) == DeviceState::Shutdown
    }

    fn run_changed_in_latest(&mut self) -> bool {
        if let (Some(expected), Some(running)) =
            (self.run_id, self.latest_device.running_device.as_ref())
            && running.id.0 != expected
        {
            self.push_notice(
                NoticeCode::RunChanged,
                format!(
                    "the device switched from run {expected} to run {}",
                    running.id.0
                ),
            );
            return true;
        }
        false
    }

    async fn read_proof(&mut self, run_id: i64) -> Option<RunProof> {
        if let Ok(Some(proof)) = self.account.run_proof(self.device_id, run_id).await {
            return Some(proof);
        }
        let retry_at = self.clock.now() + self.options.timers.proof_retry;
        self.clock.sleep_until(retry_at).await;
        if let Ok(Some(proof)) = self.account.run_proof(self.device_id, run_id).await {
            return Some(proof);
        }
        self.push_notice(
            NoticeCode::NoRunRecord,
            format!("no completed run record found for run {run_id}"),
        );
        None
    }

    async fn fail(&mut self, err: Error) {
        self.set_state(SessionState::failed(&err));
        if !self.attached && !self.options.keep_running && self.run_id.is_some() {
            let _ = self.execute_stop(false, CloseReason::Failed, true).await;
        } else {
            self.stop_logs_and_actions().await;
            self.stop_input_task_only().await;
            input::clear_held_keys(&self.held_keys);
            self.stop_video_and_decoder().await;
            let outcome = self.build_outcome(CloseReason::Failed, false, false, None);
            self.finish(outcome);
        }
        self.finished = true;
    }

    fn set_run_clock(&mut self, clock: RunClock) {
        self.run_clock = Some(clock);
        self.run_clock_tx.send_replace(Some(clock));
        self.schedule_warning();
    }

    fn set_state(&mut self, next: SessionState) {
        if self.view.state == next {
            return;
        }
        if next.is_end() {
            if let Some(rc) = self.run_clock {
                let times =
                    rules::run_times(rc.start, self.clock.system_now(), rc.max_runtime_secs);
                self.view.runtime_secs = Some(times.runtime_secs);
                self.view.remaining_secs = Some(times.remaining_secs);
                self.view.cost_usd = Some(times.cost_usd);
            }
            if let Some(last) = self.last_activity {
                self.view.idle_secs = self.clock.now().saturating_duration_since(last).as_secs();
            }
            self.idle_deadline = None;
            self.warning_deadline = None;
            self.control_tx.send_replace(None);
        }
        self.view.state = next.clone();
        self.publish_view();
        let _ = self.events_tx.send(SessionEvent::State { state: next });
    }

    fn set_video_state(&mut self, next: VideoState) {
        if self.view.state.is_end() || self.view.video == next {
            return;
        }
        self.view.video = next.clone();
        self.publish_view();
        let _ = self.events_tx.send(SessionEvent::Video { video: next });
    }

    fn record_action(&mut self, action: ActionView) {
        if self.view.state.is_end() {
            return;
        }
        self.view.first_actions.push(action.clone());
        self.publish_view();
        let _ = self.events_tx.send(SessionEvent::Action { action });
    }

    fn push_notice(&mut self, code: NoticeCode, message: String) {
        let notice = Notice { code, message };
        self.view.notices.push(notice.clone());
        self.publish_view();
        let _ = self.events_tx.send(SessionEvent::Notice { notice });
    }

    fn publish_view(&self) {
        self.view_tx.send_replace(self.view.clone());
    }

    fn build_outcome(
        &self,
        reason: CloseReason,
        stop_sent: bool,
        shutdown: bool,
        proof: Option<RunProof>,
    ) -> CloseOutcome {
        CloseOutcome {
            device_id: self.device_id.0,
            run_id: self.run_id,
            class: self.class,
            reason,
            stop_sent,
            shutdown,
            proof,
            notices: self.view.notices.clone(),
        }
    }

    fn finish(&mut self, outcome: CloseOutcome) {
        self.outcome = Some(outcome.clone());
        self.outcome_tx.send_replace(Some(outcome.clone()));
        let _ = self.events_tx.send(SessionEvent::Closed { outcome });
        self.finished = true;
    }
}

fn enter_poll(clock: &dyn Clock, timers: &SessionTimers, attempt: u32) -> StateSource {
    let now = clock.now();
    let delay = rules::retry_delay(attempt, timers.retry_first, timers.retry_max);
    StateSource::Poll {
        next: now + timers.state_poll,
        socket_retry_at: now + delay,
        attempt,
    }
}

async fn poll_pending(slot: &mut Option<PendingStartFut>) -> Result<StartOutcome> {
    match slot.as_mut() {
        Some(fut) => fut.await,
        None => pending().await,
    }
}

async fn next_state_event(source: &mut StateSource, clock: &dyn Clock) -> StateEvent {
    match source {
        StateSource::Socket(stream) => match stream.next().await {
            Some(Ok(msg)) => StateEvent::Device(Box::new(msg.device)),
            Some(Err(_)) | None => StateEvent::SocketClosed,
        },
        StateSource::Poll {
            next,
            socket_retry_at,
            ..
        } => {
            clock.sleep_until((*next).min(*socket_retry_at)).await;
            StateEvent::PollTick
        }
    }
}

async fn sleep_opt(clock: &dyn Clock, deadline: Option<Instant>) {
    match deadline {
        Some(at) => clock.sleep_until(at).await,
        None => pending().await,
    }
}

async fn recv_unbounded<T>(slot: &mut Option<mpsc::UnboundedReceiver<T>>) -> Option<T> {
    match slot.as_mut() {
        Some(rx) => rx.recv().await,
        None => pending().await,
    }
}

fn has_first_actions(actions: &FirstActions) -> bool {
    actions.sideload.is_some()
        || actions.launch.is_some()
        || !actions.press.is_empty()
        || actions.text.is_some()
}

async fn run_first_actions(
    actions: FirstActions,
    input_tx: mpsc::Sender<InputJob>,
    action_tx: mpsc::UnboundedSender<ActionView>,
    cancel: CancellationToken,
    expected_logs: usize,
    mut first_open_rx: watch::Receiver<usize>,
) {
    if expected_logs > 0 {
        let wait_logs = async {
            while *first_open_rx.borrow_and_update() < expected_logs {
                if first_open_rx.changed().await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            _ = tokio::time::timeout(Duration::from_secs(2), wait_logs) => {}
        }
    }

    if let Some(sideload) = actions.sideload
        && !dispatch_action(
            &input_tx,
            &action_tx,
            &cancel,
            ActionKind::Sideload,
            |reply| InputJob::SideloadInstall {
                archive: sideload.archive,
                password: sideload.password,
                reply,
            },
        )
        .await
    {
        return;
    }

    if let Some(launch) = actions.launch
        && !dispatch_action(
            &input_tx,
            &action_tx,
            &cancel,
            ActionKind::Launch,
            |reply| InputJob::Launch {
                app: launch.app,
                params: launch.params,
                reply,
            },
        )
        .await
    {
        return;
    }

    if !actions.press.is_empty()
        && !dispatch_action(&input_tx, &action_tx, &cancel, ActionKind::Press, |reply| {
            InputJob::Press {
                keys: actions.press,
                delay: actions.press_delay,
                reply,
            }
        })
        .await
    {
        return;
    }

    if let Some(text) = actions.text {
        let _ = dispatch_action(&input_tx, &action_tx, &cancel, ActionKind::Type, |reply| {
            InputJob::Text {
                text,
                delay: actions.press_delay,
                reply,
            }
        })
        .await;
    }
}

async fn dispatch_action<T>(
    input_tx: &mpsc::Sender<InputJob>,
    action_tx: &mpsc::UnboundedSender<ActionView>,
    cancel: &CancellationToken,
    kind: ActionKind,
    build: impl FnOnce(oneshot::Sender<Result<T>>) -> InputJob,
) -> bool {
    if cancel.is_cancelled() {
        return false;
    }
    let (reply_tx, reply_rx) = oneshot::channel();
    let send_ok = tokio::select! {
        biased;
        () = cancel.cancelled() => return false,
        res = input_tx.send(build(reply_tx)) => res.is_ok(),
    };
    if !send_ok {
        return false;
    }
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => return false,
        res = reply_rx => match res {
            Ok(inner) => inner,
            Err(_) => return false,
        },
    };
    match result {
        Ok(_) => {
            let _ = action_tx.send(ActionView {
                action: kind,
                ok: true,
                message: None,
            });
            true
        }
        Err(err) => {
            let _ = action_tx.send(ActionView {
                action: kind,
                ok: false,
                message: Some(err.message().to_owned()),
            });
            false
        }
    }
}
