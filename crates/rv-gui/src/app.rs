//! `eframe::App` implementation for the Roku Vision window.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use rv_engine::frame::{Rect as FrameRect, RgbaImage, encode_png};
use rv_engine::{
    Account, AccountOptions, AudioSlot, CancellationToken, DeviceState, DeviceView, FirstActions,
    NewDevice, OpenMode, Secret, Session, SessionOptions, SessionState, SessionView,
    SideloadResult, SideloadView, StartOptions, StateName, TokenStore,
};

use crate::audio::{AudioControl, AudioOutput, OutputState, sound_row};
use crate::controller::{
    Controller, FrameSink, InputHandle, UiMsg, spawn_frame_feeder, spawn_input_worker,
};
use crate::icons::{self, Icon};
use crate::keymap::{InputCommand, InputTranslator, KeyMap};
use crate::layout::{
    PanelSide, STATUS_HEIGHT, active_area_uv, fit_aspect, inspector_width, is_compact_width,
};
use crate::panel::{ButtonTracker, PanelAction, RemoteButton};
use crate::screens::{
    RowAction, Screen, StartChoices, StartForm, approval_question, device_rows, device_summary,
    first_screen, needs_approval, new_device_request, screen_after_login, start_form,
    start_options, token_step_lines, token_text,
};
use crate::script::{ScriptAction, ScriptInputs, ScriptReport, ScriptRunner};
use crate::stats::{
    AdapterView, AudioStatsView, BufferStatsView, WindowStats, WindowStatsView, stats_line,
};
use crate::status::{
    DeviceFacts, HELP_TEXT, close_text, format_clock, format_cost, runtime_warning, state_label,
    status_line, video_area_text, video_label, video_shows_spinner,
};
use crate::theme;
use crate::video::VideoTexture;
use crate::{GuiInputs, GuiOutcome, SessionHook, WindowOptions};

pub(crate) const BASE_TITLE: &str = "Roku Vision";
const MESSAGE_LIFETIME: Duration = Duration::from_secs(10);
const REPAINT_INTERVAL: Duration = Duration::from_millis(500);
const STATS_PUBLISH_INTERVAL: Duration = Duration::from_secs(1);
const NO_DEV_PASSWORD_MESSAGE: &str =
    "no developer password; pass --dev-password-file or set RCE_DEV_PASSWORD";
const TOKEN_CARD_MAX_WIDTH: f32 = 460.0;
const TOKEN_INPUT_ID: &str = "rv-token-input";
const TOKEN_SUBTITLE: &str = "Connect your RCE account to open cloud devices.";
const TOKEN_INPUT_HINT: &str = "Paste your personal access token";
const TOKEN_STORE_HELPER: &str =
    "Roku Vision saves the token in the key store of your operating system.";
const DEVICES_ROW_HEIGHT: f32 = 44.0;
const DEVICES_ACTION_WIDTH: f32 = 74.0;
const DEVICES_ACTION_WIDTH_COMPACT: f32 = 68.0;
const MODAL_WIDTH_COMPACT: f32 = 400.0;
const MODAL_WIDTH_STANDARD: f32 = 420.0;
const MODAL_WIDTH_WIDE: f32 = 440.0;
const MODAL_LABEL_WIDTH: f32 = 96.0;
const NEW_DEVICE_INPUT_ID: &str = "rv-new-device-name-input";
const START_RUNTIME_INPUT_ID: &str = "rv-start-runtime-input";
const SIDELOAD_INPUT_ID: &str = "rv-sideload-path-input";
const SNAPSHOT_INPUT_ID: &str = "rv-snapshot-name-input";
const NO_DEV_PASSWORD_NOTICE: &str = "No developer password is set. Pass --dev-password-file or set RCE_DEV_PASSWORD before a sideload.";
const SIDELOAD_HELPER: &str = "Enter a .zip file path. You can also drop a .zip file on the video.";

/// Shared output slot filled by [`RvApp`] and read by [`crate::run`].
#[derive(Default)]
pub(crate) struct OutcomeSlot {
    pub(crate) session: Option<Session>,
    pub(crate) stats: WindowStatsView,
    pub(crate) script: Option<ScriptReport>,
}

impl OutcomeSlot {
    pub(crate) fn take(&mut self) -> GuiOutcome {
        GuiOutcome {
            session: self.session.take(),
            stats: std::mem::take(&mut self.stats),
            script: self.script.take(),
        }
    }
}

struct TimedMessage {
    text: String,
    shown_at: Instant,
    is_error: bool,
}

enum Dialog {
    NewDevice {
        name: String,
        kind: String,
        error: Option<String>,
        busy: bool,
        needs_focus: bool,
    },
    Start {
        device: DeviceView,
        choices: Option<StartChoices>,
        form: StartForm,
        error: Option<String>,
    },
    Approval {
        device: DeviceView,
        options: Box<SessionOptions>,
        from_initial_open: bool,
    },
    Sideload {
        path: String,
        error: Option<String>,
        needs_focus: bool,
    },
    Snapshot {
        device_id: i64,
        name: String,
        error: Option<String>,
        needs_focus: bool,
    },
    StopConfirm {
        run_id: Option<i64>,
    },
}

enum DeviceClick {
    Start(DeviceView),
    Attach(DeviceView),
    AttachWithApproval(DeviceView),
}

enum DialogEvent {
    Close { to_devices: bool },
    Open(Box<SessionOptions>),
    CreateDevice(NewDevice),
    SideloadInstall(PathBuf),
    SideloadRemove,
    Snapshot { device_id: i64, name: String },
    StopSession,
}

/// Main `eframe` application for the Roku Vision window.
pub(crate) struct RvApp {
    runtime: tokio::runtime::Handle,
    account_options: AccountOptions,
    token_store: Arc<dyn TokenStore>,
    has_account: bool,
    pending_open: Option<SessionOptions>,
    defaults: SessionOptions,
    dev_password: Option<Secret>,
    still_dir: PathBuf,
    on_session: Option<SessionHook>,
    cancel: CancellationToken,
    controller: Controller,
    rx: Receiver<UiMsg>,
    outcome: Arc<Mutex<OutcomeSlot>>,
    last_stats_publish: Option<Instant>,
    screen: Screen,
    panel_side: PanelSide,
    /// The side where the remote panel comes back after the user shows it again.
    shown_side: PanelSide,
    stats_interval: Option<Duration>,
    last_stats_log: Option<Instant>,
    stats: WindowStats,
    frames_presented: u64,
    adapter_read: bool,
    first_frame_logged: bool,
    last_state_name: Option<StateName>,
    last_video_label: Option<String>,
    last_run_id: Option<i64>,
    last_audio_state: Option<&'static str>,
    last_audio_muted: Option<bool>,
    last_title: String,
    video: VideoTexture,
    video_active_area: Option<FrameRect>,
    has_frame: bool,
    session: Option<Session>,
    facts: Option<DeviceFacts>,
    input: Option<InputHandle>,
    frame_sink: Option<Arc<FrameSink>>,
    feeder_cancel: Option<CancellationToken>,
    audio_control: Arc<AudioControl>,
    audio_output: Option<AudioOutput>,
    audio_slot: Option<AudioSlot>,
    last_audio: AudioStatsView,
    translator: InputTranslator,
    tracker: ButtonTracker,
    was_end_state: bool,
    close_summary: Option<String>,
    dismissed_warning: Option<String>,
    message: Option<TimedMessage>,
    token_input: String,
    token_visible: bool,
    token_error: Option<String>,
    token_busy: bool,
    devices: Vec<DeviceView>,
    devices_loaded: bool,
    devices_loading: bool,
    devices_error: Option<String>,
    dialog: Option<Dialog>,
    script: Option<ScriptRunner>,
    script_failure_logged: bool,
    script_events: Vec<egui::Event>,
    script_focus: Option<bool>,
    script_button: Option<RemoteButton>,
    script_file_done: Option<Result<(), String>>,
}

impl RvApp {
    /// Build a new window application from the creation context and caller options.
    pub(crate) fn new(
        cc: &eframe::CreationContext<'_>,
        inputs: GuiInputs,
        window: WindowOptions,
        outcome: Arc<Mutex<OutcomeSlot>>,
    ) -> Self {
        Self::build(&cc.egui_ctx, inputs, window, outcome)
    }

    fn build(
        ctx: &egui::Context,
        inputs: GuiInputs,
        window: WindowOptions,
        outcome: Arc<Mutex<OutcomeSlot>>,
    ) -> Self {
        crate::fonts::install(ctx);
        theme::install(ctx);

        let repaint_ctx = ctx.clone();
        let notify = Arc::new(move || repaint_ctx.request_repaint());

        let (account, token_error) = match inputs.token {
            Some(token) => match Account::new(token, inputs.account_options.clone()) {
                Ok(account) => (Some(Arc::new(account)), None),
                Err(err) => (None, Some(err.message().to_owned())),
            },
            None => (None, None),
        };
        let has_account = account.is_some();
        let screen = first_screen(has_account, inputs.open.is_some());
        let (controller, rx) = Controller::new(inputs.runtime.clone(), account, notify);
        let token_store: Arc<dyn TokenStore> = Arc::from(inputs.token_store);
        let script = window.script.map(ScriptRunner::new);
        let audio_control = Arc::new(AudioControl::new(window.mute));

        Self {
            runtime: inputs.runtime,
            account_options: inputs.account_options,
            token_store,
            has_account,
            pending_open: inputs.open,
            defaults: inputs.defaults,
            dev_password: inputs.dev_password,
            still_dir: inputs.still_dir,
            on_session: inputs.on_session,
            cancel: inputs.cancel,
            controller,
            rx,
            outcome,
            last_stats_publish: None,
            screen,
            panel_side: window.remote,
            shown_side: PanelSide::default(),
            stats_interval: window.stats_interval,
            last_stats_log: None,
            stats: WindowStats::default(),
            frames_presented: 0,
            adapter_read: false,
            first_frame_logged: false,
            last_state_name: None,
            last_video_label: None,
            last_run_id: None,
            last_audio_state: None,
            last_audio_muted: None,
            last_title: String::from(BASE_TITLE),
            video: VideoTexture::default(),
            video_active_area: None,
            has_frame: false,
            session: None,
            facts: None,
            input: None,
            frame_sink: None,
            feeder_cancel: None,
            audio_control,
            audio_output: None,
            audio_slot: None,
            last_audio: AudioStatsView::default(),
            translator: InputTranslator::new(KeyMap::default()),
            tracker: ButtonTracker::default(),
            was_end_state: false,
            close_summary: None,
            dismissed_warning: None,
            message: None,
            token_input: String::new(),
            token_visible: false,
            token_error,
            token_busy: false,
            devices: Vec::new(),
            devices_loaded: false,
            devices_loading: false,
            devices_error: None,
            dialog: None,
            script,
            script_failure_logged: false,
            script_events: Vec::new(),
            script_focus: None,
            script_button: None,
            script_file_done: None,
        }
    }

    fn record_adapter(&mut self, frame: &eframe::Frame) {
        if self.adapter_read {
            return;
        }
        if let Some(state) = frame.wgpu_render_state() {
            let info = state.adapter.get_info();
            let adapter = AdapterView {
                backend: format!("{:?}", info.backend),
                name: info.name,
            };
            if self.stats_interval.is_some() {
                eprintln!("window: adapter {} {}", adapter.backend, adapter.name);
            }
            self.stats.set_adapter(adapter);
            self.adapter_read = true;
        }
    }

    fn drain_messages(&mut self, now: Instant) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                UiMsg::LoggedIn(result) => {
                    self.token_input.clear();
                    self.token_visible = false;
                    self.token_busy = false;
                    match result {
                        Ok(account) => {
                            self.controller.set_account(account);
                            self.has_account = true;
                            self.token_error = None;
                            self.screen = screen_after_login(self.pending_open.is_some());
                        }
                        Err(err) => {
                            self.token_error = Some(err.message().to_owned());
                        }
                    }
                }
                UiMsg::Devices(result) => {
                    self.devices_loading = false;
                    self.devices_loaded = true;
                    match result {
                        Ok(devices) => {
                            self.devices = devices;
                            self.devices_error = None;
                        }
                        Err(err) => {
                            self.devices_error = Some(err.message().to_owned());
                        }
                    }
                }
                UiMsg::DeviceCreated(result) => match result {
                    Ok(device) => {
                        if matches!(self.dialog, Some(Dialog::NewDevice { .. })) {
                            self.dialog = None;
                        }
                        self.set_message(format!("Created device '{}'.", device.name), false, now);
                        self.devices_loading = true;
                        self.controller.load_devices();
                    }
                    Err(err) => {
                        if let Some(Dialog::NewDevice {
                            error,
                            busy,
                            needs_focus,
                            ..
                        }) = &mut self.dialog
                        {
                            *busy = false;
                            *error = Some(err.message().to_owned());
                            *needs_focus = true;
                        } else {
                            self.set_message(err.message().to_owned(), true, now);
                        }
                    }
                },
                UiMsg::StartChoices { device_id, result } => {
                    if let Some(Dialog::Start {
                        device,
                        choices,
                        error,
                        ..
                    }) = &mut self.dialog
                        && device.id == device_id
                    {
                        match result {
                            Ok(loaded) => {
                                *choices = Some(loaded);
                                *error = None;
                            }
                            Err(err) => {
                                *error = Some(err.message().to_owned());
                            }
                        }
                    }
                }
                UiMsg::DeviceForOpen { options, result } => match result {
                    Ok(device) => {
                        if needs_approval(&device, options.allow_foreign) {
                            self.dialog = Some(Dialog::Approval {
                                device,
                                options: Box::new(options),
                                from_initial_open: true,
                            });
                        } else {
                            self.begin_open(options);
                        }
                    }
                    Err(err) => {
                        self.set_message(err.message().to_owned(), true, now);
                        if self.script.is_none() {
                            self.screen = Screen::Devices;
                        }
                    }
                },
                UiMsg::Opened { result, facts } => match result {
                    Ok(session) => self.attach_session(session, facts, now),
                    Err(err) => {
                        self.set_message(err.message().to_owned(), true, now);
                        if self.session.is_none() && self.script.is_none() {
                            self.screen = Screen::Devices;
                        }
                    }
                },
                UiMsg::StillSaved(result) => match result {
                    Ok(path) => {
                        self.set_message(format!("Saved still to {}.", path.display()), false, now);
                    }
                    Err(err) => self.set_message(err.message().to_owned(), true, now),
                },
                UiMsg::Sideload(result) => match result {
                    Ok(view) => self.set_message(sideload_message(&view), false, now),
                    Err(err) => self.set_message(err.message().to_owned(), true, now),
                },
                UiMsg::SnapshotSaved(result) => match result {
                    Ok(view) => {
                        let label = view
                            .name
                            .as_deref()
                            .filter(|name| !name.is_empty())
                            .map_or_else(
                                || format!("snapshot {}", view.id),
                                |name| format!("snapshot '{name}'"),
                            );
                        self.set_message(format!("Saved {label}."), false, now);
                    }
                    Err(err) => self.set_message(err.message().to_owned(), true, now),
                },
                UiMsg::Closed(result) => match result {
                    Ok(outcome) => {
                        let text = close_text(&outcome);
                        self.close_summary = Some(text.clone());
                        self.set_message(text, false, now);
                    }
                    Err(err) => self.set_message(err.message().to_owned(), true, now),
                },
                UiMsg::ScriptFile(result) => {
                    self.script_file_done = Some(result);
                }
            }
        }
    }

    fn start_pending_work(&mut self) {
        if !self.has_account {
            return;
        }
        if let Some(options) = self.pending_open.take() {
            self.screen = Screen::Viewer;
            self.controller.read_device_for_open(options);
        }
        if self.screen == Screen::Devices && !self.devices_loaded && !self.devices_loading {
            self.devices_loading = true;
            self.controller.load_devices();
        }
    }

    fn begin_open(&mut self, options: SessionOptions) {
        self.stop_feeder();
        self.has_frame = false;
        self.video_active_area = None;
        self.close_summary = None;
        self.dismissed_warning = None;
        self.screen = Screen::Viewer;
        self.controller.open(options);
    }

    fn attach_session(&mut self, session: Session, facts: Option<DeviceFacts>, now: Instant) {
        self.stop_feeder();
        if let (Some(hook), Some(account)) = (self.on_session.as_ref(), self.controller.account()) {
            hook(&session, &account);
        }
        let input = spawn_input_worker(&self.runtime, session.clone(), self.controller.notify());
        let sink = Arc::new(FrameSink::new());
        let feeder_cancel = CancellationToken::new();
        if let Some(slot) = session.frames() {
            spawn_frame_feeder(
                &self.runtime,
                slot,
                Arc::clone(&sink),
                self.controller.notify(),
                feeder_cancel.clone(),
            );
        }
        self.last_audio = AudioStatsView::default();
        if let Some(slot) = session.audio() {
            let output = AudioOutput::start(slot.clone(), Arc::clone(&self.audio_control));
            self.audio_output = Some(output);
            self.audio_slot = Some(slot);
        }
        self.session = Some(session);
        self.facts = facts;
        self.input = Some(input);
        self.frame_sink = Some(sink);
        self.feeder_cancel = Some(feeder_cancel);
        self.has_frame = false;
        self.video_active_area = None;
        self.first_frame_logged = false;
        self.last_stats_log = None;
        self.last_state_name = None;
        self.last_video_label = None;
        self.last_run_id = None;
        self.last_audio_state = None;
        self.last_audio_muted = None;
        self.was_end_state = false;
        self.close_summary = None;
        self.dismissed_warning = None;
        self.translator.reset();
        self.tracker.reset();
        self.stats.session_opened(now);
        self.screen = Screen::Viewer;
    }

    fn audio_view(&self) -> AudioStatsView {
        let muted = self.audio_control.muted();
        let volume = self.audio_control.volume();
        match &self.audio_output {
            Some(output) => AudioStatsView {
                output: output.state(),
                muted,
                volume,
                buffer: self
                    .audio_slot
                    .as_ref()
                    .map(|slot| BufferStatsView::from(slot.stats()))
                    .unwrap_or_default(),
                out: output.stats(),
            },
            None => AudioStatsView {
                muted,
                volume,
                ..self.last_audio.clone()
            },
        }
    }

    fn stop_feeder(&mut self) {
        if self.audio_output.is_some() || self.audio_slot.is_some() {
            self.last_audio = self.audio_view();
            self.audio_output = None;
            self.audio_slot = None;
        }
        if let Some(token) = self.feeder_cancel.take() {
            token.cancel();
        }
        self.frame_sink = None;
    }

    fn poll_script(&mut self, ctx: &egui::Context, now: Instant, view: Option<&SessionView>) {
        let Some(runner) = self.script.as_mut() else {
            return;
        };
        let input_pending = self.input.as_ref().map_or(0, InputHandle::pending);
        let file_done = self.script_file_done.take();
        let inputs = ScriptInputs {
            now,
            view,
            frames_presented: self.frames_presented,
            input_pending,
            file_done,
        };
        let actions = runner.poll(&inputs);
        let report = runner.report();
        if !self.script_failure_logged
            && let (Some(line), Some(message)) = (report.failed_line, report.message.as_deref())
        {
            eprintln!("script: failed at line {line}: {message}");
            self.script_failure_logged = true;
        }

        let mut request_repaint = false;
        for action in actions {
            match action {
                ScriptAction::Events(events) => {
                    self.script_events.extend(events);
                    request_repaint = true;
                }
                ScriptAction::FocusFlag(flag) => {
                    self.script_focus = Some(flag);
                    request_repaint = true;
                }
                ScriptAction::ButtonDown(button) => {
                    self.script_button = Some(button);
                    request_repaint = true;
                }
                ScriptAction::ButtonUp => {
                    self.script_button = None;
                    request_repaint = true;
                }
                ScriptAction::SaveStill(path) => {
                    if let Some(session) = self.session.clone() {
                        self.controller.still_to(session, path);
                    } else {
                        self.script_file_done = Some(Err(String::from("no open session")));
                        request_repaint = true;
                    }
                }
                ScriptAction::WindowShot(path) => {
                    let tx = self.controller.sender();
                    let notify = self.controller.notify();
                    ctx.request_screenshot(move |image| {
                        let rgba = color_image_to_rgba(&image);
                        let result = encode_png(&rgba, &[])
                            .map_err(|err| format!("cannot encode screenshot: {err}"))
                            .and_then(|bytes| {
                                fs::write(&path, &bytes).map_err(|err| {
                                    format!("cannot write {}: {err}", path.display())
                                })
                            });
                        let _ = tx.send(UiMsg::ScriptFile(result));
                        notify();
                    });
                }
                ScriptAction::Mark(name) => {
                    eprintln!("script: mark {name}");
                }
                ScriptAction::Sound(on) => {
                    self.audio_control.set_muted(!on);
                    request_repaint = true;
                }
                ScriptAction::Volume(percent) => {
                    self.audio_control.set_volume(percent);
                    request_repaint = true;
                }
                ScriptAction::Close => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
        if request_repaint {
            ctx.request_repaint();
        }
    }

    fn upload_pending_frame(&mut self, frame: &eframe::Frame, now: Instant) {
        let Some(sink) = self.frame_sink.as_ref() else {
            return;
        };
        let dropped = sink.take_dropped();
        for _ in 0..dropped {
            self.stats.frame_dropped();
        }
        let Some(pending) = sink.take() else {
            return;
        };
        let Some(render_state) = frame.wgpu_render_state() else {
            return;
        };
        let upload = self.video.upload(render_state, &pending.rgba);
        self.video_active_area = Some(pending.active_area);
        self.stats.frame_presented(now, pending.convert, upload);
        self.frames_presented += 1;
        let was_empty = !self.has_frame;
        self.has_frame = true;
        if was_empty && !self.first_frame_logged {
            if self.stats_interval.is_some()
                && let Some(ms) = self.stats.view().first_frame_ms
            {
                eprintln!("window: first frame after {ms} ms");
            }
            self.first_frame_logged = true;
        }
    }

    fn log_stats_and_events(&mut self, now: Instant, view: Option<&SessionView>) {
        let Some(interval) = self.stats_interval else {
            return;
        };
        if let Some(view) = view {
            let state_name = view.state.name();
            if self.last_state_name != Some(state_name) {
                eprintln!("window: state {}", state_name.as_str());
                self.last_state_name = Some(state_name);
            }
            let vlabel = video_label(&view.video);
            if self.last_video_label.as_deref() != Some(vlabel.as_str()) {
                eprintln!("window: {vlabel}");
                self.last_video_label = Some(vlabel);
            }
            if let Some(run_id) = view.run_id
                && self.last_run_id != Some(run_id)
            {
                let origin = if view.attached { "attached" } else { "started" };
                eprintln!("window: run {run_id} ({origin})");
                self.last_run_id = Some(run_id);
            }
            let audio_state = self
                .audio_output
                .as_ref()
                .map_or(OutputState::Off, AudioOutput::state);
            let audio_name = audio_state.name();
            if self.last_audio_state != Some(audio_name) {
                eprintln!("window: audio {audio_name}");
                if let OutputState::Playing { device, .. } = &audio_state {
                    eprintln!("window: audio device {device}");
                }
                self.last_audio_state = Some(audio_name);
            }
            let muted = self.audio_control.muted();
            if self.last_audio_muted != Some(muted) {
                let label = if muted { "off" } else { "on" };
                eprintln!("window: sound {label}");
                self.last_audio_muted = Some(muted);
            }
        }
        if self.has_frame
            && self
                .last_stats_log
                .is_none_or(|last| now.saturating_duration_since(last) >= interval)
        {
            let mut stats = self.stats.view();
            stats.audio = self.audio_view();
            eprintln!("{}", stats_line(&stats));
            self.last_stats_log = Some(now);
        }
    }

    fn expire_message(&mut self, now: Instant) {
        if let Some(message) = &self.message
            && now.saturating_duration_since(message.shown_at) >= MESSAGE_LIFETIME
        {
            self.message = None;
        }
    }

    fn set_message(&mut self, text: String, is_error: bool, now: Instant) {
        self.message = Some(TimedMessage {
            text,
            shown_at: now,
            is_error,
        });
    }

    fn draw_token_screen(&mut self, ui: &mut egui::Ui) {
        let output = draw_token_screen_panel(
            ui,
            &mut self.token_input,
            &mut self.token_visible,
            self.token_error.as_deref(),
            self.token_busy,
        );
        if output.edited {
            self.token_error = None;
        }
        if output.submit && !self.token_busy {
            let raw = std::mem::take(&mut self.token_input);
            match token_text(&raw) {
                Ok(secret) => {
                    self.token_visible = false;
                    self.token_busy = true;
                    self.token_error = None;
                    self.controller.login(
                        secret,
                        Arc::clone(&self.token_store),
                        self.account_options.clone(),
                    );
                }
                Err(err) => {
                    self.token_error = Some(err);
                    ui.ctx()
                        .memory_mut(|m| m.request_focus(egui::Id::unique(TOKEN_INPUT_ID)));
                }
            }
        }
    }

    fn draw_devices_screen(&mut self, ui: &mut egui::Ui) {
        let message = self
            .message
            .as_ref()
            .map(|msg| (msg.text.as_str(), msg.is_error));
        let output = draw_devices_screen_panel(
            ui,
            &self.devices,
            self.devices_loaded,
            self.devices_loading,
            self.devices_error.as_deref(),
            message,
        );

        if output.refresh {
            self.devices_error = None;
            self.devices_loading = true;
            self.controller.load_devices();
        }
        if output.open_new {
            self.dialog = Some(Dialog::NewDevice {
                name: String::new(),
                kind: String::from("stb"),
                error: None,
                busy: false,
                needs_focus: true,
            });
        }
        if let Some(action) = output.click {
            match action {
                DeviceClick::Start(device) => {
                    self.controller.load_start_choices(&device);
                    self.dialog = Some(Dialog::Start {
                        device,
                        choices: None,
                        form: start_form(self.account_options.default_max_runtime),
                        error: None,
                    });
                }
                DeviceClick::Attach(device) => {
                    let options = build_session_options(
                        &self.defaults,
                        device.id.to_string(),
                        OpenMode::AttachOnly,
                        self.defaults.start.clone(),
                        false,
                    );
                    self.begin_open(options);
                }
                DeviceClick::AttachWithApproval(device) => {
                    let options = build_session_options(
                        &self.defaults,
                        device.id.to_string(),
                        OpenMode::AttachOnly,
                        self.defaults.start.clone(),
                        false,
                    );
                    self.dialog = Some(Dialog::Approval {
                        device,
                        options: Box::new(options),
                        from_initial_open: false,
                    });
                }
            }
        }
    }

    fn draw_viewer_screen(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        view: Option<&SessionView>,
        now: Instant,
    ) -> ViewerButtons {
        let viewport_width = ui.max_rect().width();
        let compact = is_compact_width(viewport_width);
        let is_end = view.is_some_and(|item| item.state.is_end());
        let go_devices = self.draw_viewer_status_bar(ui, view, viewport_width, is_end);
        let mut buttons = ViewerButtons::default();
        let mut panel_action: Option<PanelAction> = None;

        if self.panel_side != PanelSide::Hidden {
            let (remote_buttons, act) =
                self.draw_viewer_inspector(ui, view, viewport_width, is_end);
            buttons = remote_buttons;
            panel_action = act;
        }

        let mut dropped_zip: Option<PathBuf> = None;
        let mut bad_drop = false;

        let palette = theme::palette_for(ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(palette.video_backdrop))
            .show(ui, |ui| {
                let rect = ui.available_rect_before_wrap();
                let _ = ui.allocate_rect(rect, egui::Sense::hover());

                if let Some(view) = view {
                    if let Some(area_text) = video_area_text(view, self.has_frame) {
                        let extra = if is_end {
                            self.close_summary.as_deref()
                        } else {
                            None
                        };
                        draw_video_placeholder_card(
                            ui,
                            rect,
                            compact,
                            video_shows_spinner(view, self.has_frame),
                            &area_text.title,
                            &area_text.detail,
                            extra,
                            Some(HELP_TEXT),
                        );
                    } else if let Some(texture_id) = self.video.id() {
                        let frame_size = self.video.size();
                        let (uv, [display_w, display_h]) = match self.video_active_area {
                            Some(active) => active_area_uv(frame_size, active),
                            None => (
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                frame_size,
                            ),
                        };
                        let stage_pad = if compact {
                            theme::SPACE_2
                        } else {
                            theme::SPACE_3
                        };
                        let shrunk = rect.shrink(stage_pad);
                        let stage = if shrunk.is_positive() { shrunk } else { rect };
                        let target = fit_aspect(stage, display_w, display_h);
                        egui::Image::new((texture_id, target.size()))
                            .uv(uv)
                            .paint_at(ui, target);
                        ui.painter().rect_stroke(
                            target,
                            egui::CornerRadius::ZERO,
                            egui::Stroke::new(1.0, palette.video_bezel),
                            egui::StrokeKind::Outside,
                        );
                    }
                } else {
                    draw_video_placeholder_card(
                        ui,
                        rect,
                        compact,
                        true,
                        "The session opens.",
                        "",
                        None,
                        None,
                    );
                }

                // Overlay HUD banners draw above the viewport with no layout shift.
                self.draw_viewer_hud_overlays(ui, rect, compact, view);

                if view.is_some() && !is_end && self.dialog.is_none() {
                    let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
                    if hovering {
                        draw_drop_overlay(ui, rect, compact);
                    }
                    let (has_drop, zip_path) = ctx.input(|i| {
                        let has_drop = !i.raw.dropped_files.is_empty();
                        let zip_path =
                            first_zip_path(i.raw.dropped_files.iter().map(|file| file.path()));
                        (has_drop, zip_path)
                    });
                    if has_drop {
                        match zip_path {
                            Some(path) => dropped_zip = Some(path),
                            None => bad_drop = true,
                        }
                    }
                }
            });

        if go_devices {
            self.stop_feeder();
            self.has_frame = false;
            self.video_active_area = None;
            self.devices_loaded = false;
            self.screen = Screen::Devices;
        }
        if let Some(action) = panel_action
            && let Some(view) = view
        {
            match action {
                PanelAction::Sideload => {
                    self.dialog = Some(Dialog::Sideload {
                        path: String::new(),
                        error: None,
                        needs_focus: true,
                    });
                }
                PanelAction::Snapshot => {
                    self.dialog = Some(Dialog::Snapshot {
                        device_id: view.device_id,
                        name: String::new(),
                        error: None,
                        needs_focus: true,
                    });
                }
                PanelAction::Still => {
                    if let Some(session) = self.session.clone() {
                        self.controller.still(session, self.still_dir.clone());
                    }
                }
                PanelAction::Stop => {
                    self.dialog = Some(Dialog::StopConfirm {
                        run_id: view.run_id,
                    });
                }
            }
        }
        if let Some(path) = dropped_zip {
            self.start_sideload_install(path, now);
        } else if bad_drop {
            self.set_message(String::from("drop a .zip file to sideload"), true, now);
        }

        buttons
    }

    fn draw_viewer_status_bar(
        &mut self,
        ui: &mut egui::Ui,
        view: Option<&SessionView>,
        viewport_width: f32,
        is_end: bool,
    ) -> bool {
        let output = draw_viewer_status_bar_panel(
            ui,
            &mut self.panel_side,
            &mut self.shown_side,
            view,
            self.facts.as_ref(),
            viewport_width,
            is_end,
        );
        output.go_devices
    }

    fn draw_viewer_hud_overlays(
        &mut self,
        ui: &mut egui::Ui,
        viewport_rect: egui::Rect,
        compact: bool,
        view: Option<&SessionView>,
    ) {
        let warning_text = view.and_then(runtime_warning);
        if let Some(warning) = warning_text.as_deref()
            && self
                .dismissed_warning
                .as_deref()
                .is_some_and(|old| old != warning)
        {
            self.dismissed_warning = None;
        }
        let show_warning = warning_text
            .as_deref()
            .filter(|_| self.dismissed_warning.is_none());
        let toast = self
            .message
            .as_ref()
            .map(|msg| (msg.text.as_str(), msg.is_error));

        let output = draw_viewer_hud_overlays_in(ui, viewport_rect, compact, show_warning, toast);
        if output.dismiss_warning
            && let Some(warning) = show_warning
        {
            self.dismissed_warning = Some(warning.to_owned());
        }
    }

    fn draw_viewer_inspector(
        &mut self,
        ui: &mut egui::Ui,
        view: Option<&SessionView>,
        viewport_width: f32,
        is_end: bool,
    ) -> (ViewerButtons, Option<PanelAction>) {
        let audio_state = self
            .audio_output
            .as_ref()
            .map_or(OutputState::Off, AudioOutput::state);
        let output = draw_viewer_inspector_panel(
            ui,
            self.panel_side,
            view,
            viewport_width,
            is_end,
            &audio_state,
            &self.audio_control,
        );
        (
            ViewerButtons {
                pointer: output.pointer_button,
                activated: output.activated_button,
            },
            output.panel_action,
        )
    }

    fn start_sideload_install(&mut self, path: PathBuf, now: Instant) {
        let Some(password) = self.dev_password.clone() else {
            self.set_message(String::from(NO_DEV_PASSWORD_MESSAGE), true, now);
            return;
        };
        if let Some(session) = self.session.clone() {
            self.controller.sideload_install(session, path, password);
        }
    }

    fn draw_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let output = draw_dialog_modal(ctx, dialog, &self.defaults, self.dev_password.is_some());

        if let Some(event) = output.event {
            match event {
                DialogEvent::Close { to_devices } => {
                    self.dialog = None;
                    if to_devices {
                        self.screen = Screen::Devices;
                    }
                }
                DialogEvent::Open(options) => {
                    self.dialog = None;
                    self.begin_open(*options);
                }
                DialogEvent::CreateDevice(request) => {
                    if let Some(Dialog::NewDevice { error, busy, .. }) = &mut self.dialog {
                        *error = None;
                        *busy = true;
                    }
                    self.controller.create_device(request);
                }
                DialogEvent::SideloadInstall(path) => {
                    self.dialog = None;
                    if let (Some(session), Some(password)) =
                        (self.session.clone(), self.dev_password.clone())
                    {
                        self.controller.sideload_install(session, path, password);
                    }
                }
                DialogEvent::SideloadRemove => {
                    self.dialog = None;
                    if let (Some(session), Some(password)) =
                        (self.session.clone(), self.dev_password.clone())
                    {
                        self.controller.sideload_delete(session, password);
                    }
                }
                DialogEvent::Snapshot { device_id, name } => {
                    self.dialog = None;
                    self.controller.snapshot(device_id, name);
                }
                DialogEvent::StopSession => {
                    self.dialog = None;
                    if let Some(session) = self.session.clone() {
                        self.controller.stop(session);
                    }
                }
            }
        }
    }

    fn release_viewer_input_for_dialog(&mut self, view: Option<&SessionView>, now: Instant) {
        if self.screen != Screen::Viewer {
            return;
        }
        let is_end = view.is_some_and(|item| item.state.is_end());
        if is_end {
            if !self.was_end_state {
                self.translator.reset();
                self.tracker.reset();
                self.was_end_state = true;
            }
        } else if view.is_some() {
            self.was_end_state = false;
            let mut commands = self.translator.translate(&[], false);
            commands.extend(self.tracker.update(None));
            if let Some(input) = self.input.as_ref() {
                for command in commands {
                    input.send(command);
                }
            }
        }

        if let Some(errors) = self.input.as_ref().map(InputHandle::take_errors) {
            for err in errors {
                self.set_message(err, true, now);
            }
        }
    }

    fn process_viewer_input(
        &mut self,
        ctx: &egui::Context,
        view: Option<&SessionView>,
        buttons: ViewerButtons,
        now: Instant,
    ) {
        if self.screen != Screen::Viewer {
            return;
        }
        let is_end = view.is_some_and(|item| item.state.is_end());
        if is_end {
            if !self.was_end_state {
                self.translator.reset();
                self.tracker.reset();
                self.was_end_state = true;
            }
        } else if view.is_some() {
            self.was_end_state = false;
            let keyboard_free = self.dialog.is_none() && !ctx.egui_wants_keyboard_input();
            let events = ctx.input(|i| i.events.clone());
            let mut commands = self.translator.translate(&events, keyboard_free);
            let active_button = self.script_button.or(buttons.pointer);
            let tracker_commands = self.tracker.update(active_button);
            let tracker_handled = active_button.is_some() || !tracker_commands.is_empty();
            commands.extend(tracker_commands);
            if !tracker_handled && let Some(button) = buttons.activated {
                commands.push(InputCommand::Press(button.key()));
            }
            if let Some(input) = self.input.as_ref() {
                for command in commands {
                    input.send(command);
                }
            }
        }

        if let Some(errors) = self.input.as_ref().map(InputHandle::take_errors) {
            for err in errors {
                self.set_message(err, true, now);
            }
        }
    }

    fn draw_ui_and_handle_input(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        view: Option<&SessionView>,
        now: Instant,
    ) {
        let buttons = match self.screen {
            Screen::Token => {
                self.draw_token_screen(ui);
                ViewerButtons::default()
            }
            Screen::Devices => {
                self.draw_devices_screen(ui);
                ViewerButtons::default()
            }
            Screen::Viewer => self.draw_viewer_screen(ui, ctx, view, now),
        };
        let dialog_was_open = self.dialog.is_some();
        self.draw_dialog(ctx);

        if viewer_input_allowed(dialog_was_open, self.dialog.is_some()) {
            self.process_viewer_input(ctx, view, buttons, now);
        } else {
            self.release_viewer_input_for_dialog(view, now);
        }
    }

    fn update_title(&mut self, ctx: &egui::Context, view: Option<&SessionView>) {
        let device_name = if self.screen == Screen::Viewer {
            self.facts
                .as_ref()
                .map(|facts| facts.name.as_str())
                .filter(|name| !name.is_empty())
                .or_else(|| view.map(|item| item.device_name.as_str()))
        } else {
            None
        };
        let title = window_title(device_name);
        if self.last_title != title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }

    fn publish_outcome(&mut self, now: Instant, include_stats: bool) {
        let update_stats = include_stats
            || self
                .last_stats_publish
                .is_none_or(|last| now.saturating_duration_since(last) >= STATS_PUBLISH_INTERVAL);
        let mut guard = self.outcome.lock().unwrap_or_else(|err| err.into_inner());
        guard.session = self.session.clone();
        guard.script = self.script.as_ref().map(ScriptRunner::report);
        if update_stats {
            let mut stats = self.stats.view();
            stats.audio = self.audio_view();
            guard.stats = stats;
            self.last_stats_publish = Some(now);
        }
    }
}

impl eframe::App for RvApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if !self.script_events.is_empty() {
            raw_input.events.append(&mut self.script_events);
        }
        if let Some(focused) = self.script_focus.take() {
            raw_input.focused = focused;
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let now = Instant::now();

        if self.cancel.is_cancelled() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        self.record_adapter(frame);
        self.drain_messages(now);
        self.start_pending_work();

        let view = self.session.as_ref().map(Session::status);

        self.poll_script(&ctx, now, view.as_ref());
        self.upload_pending_frame(frame, now);
        self.log_stats_and_events(now, view.as_ref());
        self.expire_message(now);

        self.draw_ui_and_handle_input(ui, &ctx, view.as_ref(), now);
        self.update_title(&ctx, view.as_ref());
        self.publish_outcome(now, false);

        ctx.request_repaint_after(REPAINT_INTERVAL);
    }

    fn on_exit(&mut self) {
        self.stop_feeder();
        self.publish_outcome(Instant::now(), true);
    }
}

fn viewer_input_allowed(dialog_was_open: bool, dialog_is_open: bool) -> bool {
    !dialog_was_open && !dialog_is_open
}

struct DialogDrawOutput {
    event: Option<DialogEvent>,
    #[cfg(test)]
    modal_rect: egui::Rect,
    #[cfg(test)]
    snapshot_combo_rect: Option<egui::Rect>,
    #[cfg(test)]
    firmware_combo_rect: Option<egui::Rect>,
    #[cfg(test)]
    runtime_input_rect: Option<egui::Rect>,
    #[cfg(test)]
    primary_rect: Option<egui::Rect>,
    #[cfg(test)]
    cancel_rect: Option<egui::Rect>,
    #[cfg(test)]
    remove_rect: Option<egui::Rect>,
    #[cfg(test)]
    input_id: Option<egui::Id>,
    #[cfg(test)]
    secondary_field_rect: Option<egui::Rect>,
    #[cfg(test)]
    primary_field_rect: Option<egui::Rect>,
}

fn modal_inner_width(ctx: &egui::Context, target_outer_width: f32) -> f32 {
    let viewport_w = ctx.content_rect().width();
    let max_outer = if viewport_w.is_finite() && viewport_w > 0.0 {
        (viewport_w - theme::SPACE_6 * 2.0).max(260.0)
    } else {
        target_outer_width
    };
    let outer = target_outer_width.min(max_outer);
    (outer - theme::SPACE_5 * 2.0).max(200.0)
}

fn modal_max_body_height(ctx: &egui::Context, header_h: f32) -> f32 {
    let viewport_h = ctx.content_rect().height();
    if viewport_h.is_finite() && viewport_h > 0.0 {
        // Leave room for the outer margin, the inner margin, the header, and the footer.
        let fixed_h =
            theme::SPACE_4 * 2.0 + theme::SPACE_5 * 2.0 + theme::SPACE_5 + theme::CONTROL_HEIGHT;
        (viewport_h - fixed_h - header_h).max(80.0)
    } else {
        480.0
    }
}

fn modal_form_columns(inner_w: f32) -> (f32, f32) {
    let label_w = MODAL_LABEL_WIDTH.min((inner_w * 0.32).max(72.0));
    let field_w = (inner_w - label_w - theme::SPACE_3).max(120.0);
    (label_w, field_w)
}

fn text_input_submitted(ui: &egui::Ui, had_focus: bool, input_id: egui::Id) -> bool {
    had_focus
        && !ui.memory(|m| m.has_focus(input_id))
        && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.any())
}

fn show_dialog_modal<R>(
    ctx: &egui::Context,
    id_salt: &str,
    title: &str,
    target_outer_width: f32,
    content: impl FnOnce(&mut egui::Ui, f32, f32) -> R,
) -> egui::ModalResponse<(R, egui::Rect)> {
    let palette = theme::palette_for(ctx);
    let inner_w = modal_inner_width(ctx, target_outer_width);
    egui::Modal::new(egui::Id::unique(id_salt))
        .frame(theme::modal_frame(ctx))
        .backdrop_color(palette.modal_backdrop)
        .show(ctx, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 0.0;

            let header_top = ui.cursor().min.y;
            ui.add(
                egui::Label::new(
                    egui::RichText::new(title)
                        .text_style(theme::subheading_style())
                        .color(palette.text_primary),
                )
                .wrap(),
            );
            ui.add_space(theme::SPACE_3);
            theme::hairline_separator(ui);
            ui.add_space(theme::SPACE_4);
            let header_h = (ui.cursor().min.y - header_top).max(0.0);

            let max_body_h = modal_max_body_height(ctx, header_h);
            let inner = content(ui, inner_w, max_body_h);
            let outer_rect = ui.min_rect().expand(theme::SPACE_5);
            (inner, outer_rect)
        })
}

fn draw_modal_body<R>(
    ui: &mut egui::Ui,
    id_salt: &str,
    inner_w: f32,
    max_body_h: f32,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::ScrollArea::vertical()
        .id_salt((id_salt, "body-scroll"))
        .auto_shrink([false, true])
        .max_height(max_body_h)
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 0.0;
            body(ui)
        })
        .inner
}

fn draw_form_row<R>(
    ui: &mut egui::Ui,
    inner_w: f32,
    label: &str,
    control: impl FnOnce(&mut egui::Ui, f32, egui::Id) -> R,
) -> R {
    let palette = theme::palette_for(ui.ctx());
    let (label_w, field_w) = modal_form_columns(inner_w);
    ui.allocate_ui_with_layout(
        egui::vec2(inner_w, theme::CONTROL_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_min_height(theme::CONTROL_HEIGHT);
            ui.spacing_mut().item_spacing.x = 0.0;
            let label_id = ui
                .allocate_ui_with_layout(
                    egui::vec2(label_w, theme::CONTROL_HEIGHT),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(label_w);
                        ui.set_max_width(label_w);
                        ui.set_min_height(theme::CONTROL_HEIGHT);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(label)
                                    .font(theme::medium_font(13.0))
                                    .color(palette.text_secondary),
                            )
                            .truncate(),
                        )
                        .id
                    },
                )
                .inner;
            ui.add_space(theme::SPACE_3);
            ui.allocate_ui_with_layout(
                egui::vec2(field_w, theme::CONTROL_HEIGHT),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_width(field_w);
                    ui.set_max_width(field_w);
                    ui.set_min_height(theme::CONTROL_HEIGHT);
                    ui.spacing_mut().interact_size.y = theme::CONTROL_HEIGHT;
                    control(ui, field_w, label_id)
                },
            )
            .inner
        },
    )
    .inner
}

fn paint_combo_chevron(
    ui: &egui::Ui,
    rect: egui::Rect,
    visuals: &egui::style::WidgetVisuals,
    is_open: bool,
) {
    let icon = if is_open { Icon::Up } else { Icon::Down };
    let icon_rect = egui::Rect::from_center_size(rect.center(), egui::Vec2::splat(12.0));
    icons::paint_icon(ui.painter(), icon_rect, icon, visuals.fg_stroke.color);
}

fn draw_modal_footer(
    ui: &mut egui::Ui,
    inner_w: f32,
    buttons: impl FnOnce(&mut egui::Ui) -> (Option<egui::Response>, egui::Response),
) -> (Option<egui::Response>, egui::Response) {
    ui.add_space(theme::SPACE_5);
    ui.allocate_ui_with_layout(
        egui::vec2(inner_w, theme::CONTROL_HEIGHT),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_min_height(theme::CONTROL_HEIGHT);
            ui.spacing_mut().item_spacing.x = theme::SPACE_2;
            buttons(ui)
        },
    )
    .inner
}

fn draw_dialog_modal(
    ctx: &egui::Context,
    dialog: &mut Dialog,
    defaults: &SessionOptions,
    has_dev_password: bool,
) -> DialogDrawOutput {
    let mut event: Option<DialogEvent> = None;
    let default_start = defaults.start.clone();
    let palette = theme::palette_for(ctx);

    #[cfg(test)]
    let mut snapshot_combo_rect = None;
    #[cfg(test)]
    let mut firmware_combo_rect = None;
    #[cfg(test)]
    let mut runtime_input_rect = None;
    #[cfg(test)]
    let mut primary_rect = None;
    #[cfg(test)]
    let mut cancel_rect = None;
    #[cfg(test)]
    let mut remove_rect = None;
    #[cfg(test)]
    let mut input_id_out = None;
    #[cfg(test)]
    let mut primary_field_rect = None;
    #[cfg(test)]
    let mut secondary_field_rect = None;

    let modal_rect = match dialog {
        Dialog::NewDevice {
            name,
            kind,
            error,
            busy,
            needs_focus,
        } => {
            let input_id = egui::Id::unique(NEW_DEVICE_INPUT_ID);
            #[cfg(test)]
            {
                input_id_out = Some(input_id);
            }
            let modal = show_dialog_modal(
                ctx,
                "rv-new-device-dialog",
                "New device",
                MODAL_WIDTH_STANDARD,
                |ui, inner_w, max_body_h| {
                    let submit_enter =
                        draw_modal_body(ui, "rv-new-device-dialog", inner_w, max_body_h, |ui| {
                            let submit_enter = ui
                                .add_enabled_ui(!*busy, |ui| {
                                    let had_focus = ui.memory(|m| m.has_focus(input_id));
                                    let name_resp = draw_form_row(
                                        ui,
                                        inner_w,
                                        "Name",
                                        |ui, field_w, label_id| {
                                            let resp = theme::text_input(
                                                ui,
                                                input_id,
                                                name,
                                                "Device name",
                                                field_w,
                                            )
                                            .labelled_by(label_id);
                                            #[cfg(test)]
                                            {
                                                primary_field_rect =
                                                    Some(egui::Rect::from_min_size(
                                                        egui::pos2(
                                                            resp.rect.min.x - theme::SPACE_3,
                                                            resp.rect.min.y,
                                                        ),
                                                        egui::vec2(field_w, theme::CONTROL_HEIGHT),
                                                    ));
                                            }
                                            resp
                                        },
                                    );
                                    if name_resp.changed() {
                                        *error = None;
                                    }
                                    let submitted = text_input_submitted(ui, had_focus, input_id);
                                    if !*busy && *needs_focus && !ui.is_sizing_pass() {
                                        *needs_focus = false;
                                        name_resp.request_focus();
                                        ui.ctx().request_repaint();
                                    }
                                    ui.add_space(theme::SPACE_3);
                                    let type_clicked =
                                        draw_form_row(ui, inner_w, "Type", |ui, field_w, _| {
                                            ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                                            let half = ((field_w - theme::SPACE_2) * 0.5).max(48.0);
                                            let size = egui::vec2(half, theme::CONTROL_HEIGHT);
                                            let stb = theme::segmented_option(
                                                ui,
                                                "stb",
                                                kind == "stb",
                                                size,
                                            );
                                            let tv = theme::segmented_option(
                                                ui,
                                                "tv",
                                                kind == "tv",
                                                size,
                                            );
                                            #[cfg(test)]
                                            {
                                                secondary_field_rect =
                                                    Some(stb.rect.union(tv.rect));
                                            }
                                            let mut clicked = false;
                                            if stb.clicked() {
                                                *kind = String::from("stb");
                                                *error = None;
                                                clicked = true;
                                            }
                                            if tv.clicked() {
                                                *kind = String::from("tv");
                                                *error = None;
                                                clicked = true;
                                            }
                                            clicked
                                        });
                                    submitted && !type_clicked
                                })
                                .inner;

                            if let Some(text) = error.as_deref() {
                                ui.add_space(theme::SPACE_3);
                                theme::alert_banner(ui, theme::StatusTone::Danger, text);
                            }
                            submit_enter
                        });

                    let create_size = egui::vec2(88.0, theme::CONTROL_HEIGHT);
                    let (create_btn, cancel_btn) = draw_modal_footer(ui, inner_w, |ui| {
                        let create = ui
                            .add_enabled_ui(!*busy, |ui| {
                                if *busy {
                                    theme::busy_icon_button(
                                        ui,
                                        theme::ButtonKind::Primary,
                                        "Create",
                                        "Create",
                                        create_size,
                                        14.0,
                                        true,
                                        |_, _, _| {},
                                    )
                                } else {
                                    theme::primary_button_sized(ui, "Create", create_size)
                                }
                            })
                            .inner;
                        let cancel = ui
                            .add_enabled_ui(!*busy, |ui| theme::secondary_button(ui, "Cancel"))
                            .inner;
                        (Some(create), cancel)
                    });

                    let create_clicked = create_btn.as_ref().is_some_and(egui::Response::clicked);
                    #[cfg(test)]
                    {
                        primary_rect = create_btn.map(|resp| resp.rect);
                        cancel_rect = Some(cancel_btn.rect);
                    }
                    if !*busy && cancel_btn.clicked() {
                        event = Some(DialogEvent::Close { to_devices: false });
                    } else if !*busy && (create_clicked || submit_enter) {
                        match new_device_request(name, kind) {
                            Ok(request) => {
                                event = Some(DialogEvent::CreateDevice(request));
                            }
                            Err(msg) => {
                                *error = Some(msg);
                                ui.memory_mut(|m| m.request_focus(input_id));
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                },
            );
            if event.is_none() && !*busy && !modal.any_popup_open && modal.should_close() {
                event = Some(DialogEvent::Close { to_devices: false });
            }
            modal.inner.1
        }
        Dialog::Start {
            device,
            choices,
            form,
            error,
        } => {
            let runtime_id = egui::Id::unique(START_RUNTIME_INPUT_ID);
            #[cfg(test)]
            {
                input_id_out = Some(runtime_id);
            }
            let title = format!("Start {}", device.name);
            let modal = show_dialog_modal(
                ctx,
                "rv-start-dialog",
                &title,
                MODAL_WIDTH_WIDE,
                |ui, inner_w, max_body_h| match choices.as_ref() {
                    None => {
                        draw_modal_body(ui, "rv-start-dialog", inner_w, max_body_h, |ui| {
                            if let Some(text) = error.as_deref() {
                                theme::alert_banner(ui, theme::StatusTone::Danger, text);
                            } else {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                                    ui.add(
                                        egui::Spinner::new().size(16.0).color(palette.accent_text),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(
                                                "Wait for the snapshots and firmware.",
                                            )
                                            .font(egui::FontId::new(
                                                theme::FONT_SIZE_BODY,
                                                egui::FontFamily::Proportional,
                                            ))
                                            .color(palette.text_secondary),
                                        )
                                        .wrap(),
                                    );
                                });
                            }
                        });
                        let (_, cancel_btn) = draw_modal_footer(ui, inner_w, |ui| {
                            (None, theme::secondary_button(ui, "Cancel"))
                        });
                        #[cfg(test)]
                        {
                            cancel_rect = Some(cancel_btn.rect);
                        }
                        if cancel_btn.clicked() {
                            event = Some(DialogEvent::Close { to_devices: false });
                        }
                    }
                    Some(loaded) => {
                        let submit_enter =
                            draw_modal_body(ui, "rv-start-dialog", inner_w, max_body_h, |ui| {
                                if form.snapshot >= loaded.snapshots.len() {
                                    form.snapshot = 0;
                                }
                                if form.firmware >= loaded.firmware.len() {
                                    form.firmware = 0;
                                }
                                let selected_snapshot = loaded
                                    .snapshots
                                    .get(form.snapshot)
                                    .map_or("", |item| item.label.as_str());
                                let _snap_resp = draw_form_row(
                                    ui,
                                    inner_w,
                                    "Snapshot",
                                    |ui, field_w, label_id| {
                                        egui::ComboBox::from_id_salt("rv-start-snapshot")
                                            .width(field_w)
                                            .truncate()
                                            .selected_text(selected_snapshot)
                                            .icon(paint_combo_chevron)
                                            .show_ui(ui, |ui| {
                                                for (index, item) in
                                                    loaded.snapshots.iter().enumerate()
                                                {
                                                    ui.selectable_value(
                                                        &mut form.snapshot,
                                                        index,
                                                        &item.label,
                                                    );
                                                }
                                            })
                                            .response
                                            .labelled_by(label_id)
                                    },
                                );
                                #[cfg(test)]
                                {
                                    snapshot_combo_rect = Some(_snap_resp.rect);
                                }

                                ui.add_space(theme::SPACE_3);

                                let selected_firmware = loaded
                                    .firmware
                                    .get(form.firmware)
                                    .map_or("", |item| item.label.as_str());
                                let _fw_resp = draw_form_row(
                                    ui,
                                    inner_w,
                                    "Firmware",
                                    |ui, field_w, label_id| {
                                        egui::ComboBox::from_id_salt("rv-start-firmware")
                                            .width(field_w)
                                            .truncate()
                                            .selected_text(selected_firmware)
                                            .icon(paint_combo_chevron)
                                            .show_ui(ui, |ui| {
                                                for (index, item) in
                                                    loaded.firmware.iter().enumerate()
                                                {
                                                    ui.selectable_value(
                                                        &mut form.firmware,
                                                        index,
                                                        &item.label,
                                                    );
                                                }
                                            })
                                            .response
                                            .labelled_by(label_id)
                                    },
                                );
                                #[cfg(test)]
                                {
                                    firmware_combo_rect = Some(_fw_resp.rect);
                                }

                                ui.add_space(theme::SPACE_3);

                                let had_focus = ui.memory(|m| m.has_focus(runtime_id));
                                let runtime_resp = draw_form_row(
                                    ui,
                                    inner_w,
                                    "Max runtime",
                                    |ui, field_w, label_id| {
                                        let resp = theme::text_input(
                                            ui,
                                            runtime_id,
                                            &mut form.max_runtime,
                                            "1h",
                                            field_w,
                                        )
                                        .labelled_by(label_id);
                                        #[cfg(test)]
                                        {
                                            runtime_input_rect = Some(egui::Rect::from_min_size(
                                                egui::pos2(
                                                    resp.rect.min.x - theme::SPACE_3,
                                                    resp.rect.min.y,
                                                ),
                                                egui::vec2(field_w, theme::CONTROL_HEIGHT),
                                            ));
                                        }
                                        resp
                                    },
                                );
                                if runtime_resp.changed() {
                                    *error = None;
                                }
                                let submit_enter = text_input_submitted(ui, had_focus, runtime_id);

                                if let Some(text) = error.as_deref() {
                                    ui.add_space(theme::SPACE_3);
                                    theme::alert_banner(ui, theme::StatusTone::Danger, text);
                                }
                                submit_enter
                            });

                        let (start_btn, cancel_btn) = draw_modal_footer(ui, inner_w, |ui| {
                            let start = theme::primary_button(ui, "Start");
                            let cancel = theme::secondary_button(ui, "Cancel");
                            (Some(start), cancel)
                        });
                        let start_clicked = start_btn.as_ref().is_some_and(egui::Response::clicked);
                        #[cfg(test)]
                        {
                            primary_rect = start_btn.map(|resp| resp.rect);
                            cancel_rect = Some(cancel_btn.rect);
                        }
                        if cancel_btn.clicked() {
                            event = Some(DialogEvent::Close { to_devices: false });
                        } else if start_clicked || submit_enter {
                            match start_options(form, loaded, &default_start) {
                                Ok(start) => {
                                    let options = build_session_options(
                                        defaults,
                                        device.id.to_string(),
                                        OpenMode::Auto,
                                        start,
                                        false,
                                    );
                                    event = Some(DialogEvent::Open(Box::new(options)));
                                }
                                Err(msg) => {
                                    *error = Some(msg);
                                    ui.memory_mut(|m| m.request_focus(runtime_id));
                                    ui.ctx().request_repaint();
                                }
                            }
                        }
                    }
                },
            );
            if event.is_none() && !modal.any_popup_open && modal.should_close() {
                event = Some(DialogEvent::Close { to_devices: false });
            }
            modal.inner.1
        }
        Dialog::Approval {
            device,
            options,
            from_initial_open,
        } => {
            let modal = show_dialog_modal(
                ctx,
                "rv-approval-dialog",
                "Attach to run",
                MODAL_WIDTH_COMPACT,
                |ui, inner_w, max_body_h| {
                    draw_modal_body(ui, "rv-approval-dialog", inner_w, max_body_h, |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(approval_question(device))
                                    .font(egui::FontId::new(
                                        theme::FONT_SIZE_BODY,
                                        egui::FontFamily::Proportional,
                                    ))
                                    .color(palette.text_primary),
                            )
                            .wrap(),
                        );
                    });
                    let (attach_btn, cancel_btn) = draw_modal_footer(ui, inner_w, |ui| {
                        let attach = theme::primary_button(ui, "Attach");
                        let cancel = theme::secondary_button(ui, "Cancel");
                        (Some(attach), cancel)
                    });
                    let attach_clicked = attach_btn.as_ref().is_some_and(egui::Response::clicked);
                    #[cfg(test)]
                    {
                        primary_rect = attach_btn.map(|resp| resp.rect);
                        cancel_rect = Some(cancel_btn.rect);
                    }
                    if cancel_btn.clicked() {
                        event = Some(DialogEvent::Close {
                            to_devices: *from_initial_open,
                        });
                    } else if attach_clicked {
                        let mut approved = options.as_ref().clone();
                        approved.allow_foreign = true;
                        event = Some(DialogEvent::Open(Box::new(approved)));
                    }
                },
            );
            if event.is_none() && !modal.any_popup_open && modal.should_close() {
                event = Some(DialogEvent::Close {
                    to_devices: *from_initial_open,
                });
            }
            modal.inner.1
        }
        Dialog::Sideload {
            path,
            error,
            needs_focus,
        } => {
            let input_id = egui::Id::unique(SIDELOAD_INPUT_ID);
            #[cfg(test)]
            {
                input_id_out = Some(input_id);
            }
            let modal = show_dialog_modal(
                ctx,
                "rv-sideload-dialog",
                "Sideload",
                MODAL_WIDTH_WIDE,
                |ui, inner_w, max_body_h| {
                    let submit_enter =
                        draw_modal_body(ui, "rv-sideload-dialog", inner_w, max_body_h, |ui| {
                            if !has_dev_password {
                                theme::alert_banner(
                                    ui,
                                    theme::StatusTone::Warning,
                                    NO_DEV_PASSWORD_NOTICE,
                                );
                                ui.add_space(theme::SPACE_3);
                            }
                            let had_focus = ui.memory(|m| m.has_focus(input_id));
                            let path_resp = draw_form_row(
                                ui,
                                inner_w,
                                "Archive path",
                                |ui, field_w, label_id| {
                                    let resp = theme::text_input(
                                        ui,
                                        input_id,
                                        path,
                                        "/path/to/channel.zip",
                                        field_w,
                                    )
                                    .labelled_by(label_id);
                                    #[cfg(test)]
                                    {
                                        primary_field_rect = Some(egui::Rect::from_min_size(
                                            egui::pos2(
                                                resp.rect.min.x - theme::SPACE_3,
                                                resp.rect.min.y,
                                            ),
                                            egui::vec2(field_w, theme::CONTROL_HEIGHT),
                                        ));
                                    }
                                    resp
                                },
                            );
                            if path_resp.changed() {
                                *error = None;
                            }
                            let submit_enter =
                                has_dev_password && text_input_submitted(ui, had_focus, input_id);
                            if *needs_focus && !ui.is_sizing_pass() {
                                *needs_focus = false;
                                path_resp.request_focus();
                                ui.ctx().request_repaint();
                            }

                            ui.add_space(theme::SPACE_2);
                            let (label_w, field_w) = modal_form_columns(inner_w);
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 0.0;
                                ui.add_space(label_w + theme::SPACE_3);
                                let helper_resp = ui
                                    .allocate_ui_with_layout(
                                        egui::vec2(field_w, 16.0),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            ui.set_width(field_w);
                                            ui.set_max_width(field_w);
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(SIDELOAD_HELPER)
                                                        .font(egui::FontId::new(
                                                            11.5,
                                                            egui::FontFamily::Proportional,
                                                        ))
                                                        .color(palette.text_muted),
                                                )
                                                .wrap(),
                                            )
                                        },
                                    )
                                    .response;
                                #[cfg(test)]
                                {
                                    secondary_field_rect = Some(helper_resp.rect);
                                }
                                #[cfg(not(test))]
                                let _ = helper_resp;
                            });

                            if let Some(text) = error.as_deref() {
                                ui.add_space(theme::SPACE_3);
                                theme::alert_banner(ui, theme::StatusTone::Danger, text);
                            }
                            submit_enter
                        });

                    ui.add_space(theme::SPACE_5);
                    let (install_btn, cancel_btn, remove_btn) = ui
                        .allocate_ui_with_layout(
                            egui::vec2(inner_w, theme::CONTROL_HEIGHT),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.set_width(inner_w);
                                ui.set_max_width(inner_w);
                                ui.set_min_height(theme::CONTROL_HEIGHT);
                                ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                                let install = ui
                                    .add_enabled_ui(has_dev_password, |ui| {
                                        theme::primary_button(ui, "Install")
                                    })
                                    .inner
                                    .on_disabled_hover_text(NO_DEV_PASSWORD_NOTICE);
                                let cancel = theme::secondary_button(ui, "Cancel");
                                let left_w = ui.available_width().max(0.0);
                                let remove = ui
                                    .allocate_ui_with_layout(
                                        egui::vec2(left_w, theme::CONTROL_HEIGHT),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.set_width(left_w);
                                            ui.set_min_height(theme::CONTROL_HEIGHT);
                                            ui.add_enabled_ui(has_dev_password, |ui| {
                                                theme::danger_button(ui, "Remove")
                                            })
                                            .inner
                                            .on_disabled_hover_text(NO_DEV_PASSWORD_NOTICE)
                                        },
                                    )
                                    .inner;
                                (install, cancel, remove)
                            },
                        )
                        .inner;
                    #[cfg(test)]
                    {
                        primary_rect = Some(install_btn.rect);
                        cancel_rect = Some(cancel_btn.rect);
                        remove_rect = Some(remove_btn.rect);
                    }

                    if cancel_btn.clicked() {
                        event = Some(DialogEvent::Close { to_devices: false });
                    } else if remove_btn.clicked() {
                        if !has_dev_password {
                            *error = Some(String::from(NO_DEV_PASSWORD_MESSAGE));
                        } else {
                            event = Some(DialogEvent::SideloadRemove);
                        }
                    } else if install_btn.clicked() || submit_enter {
                        let trimmed = path.trim();
                        if trimmed.is_empty() {
                            *error = Some(String::from("Enter a .zip file path first."));
                            ui.memory_mut(|m| m.request_focus(input_id));
                            ui.ctx().request_repaint();
                        } else if !has_dev_password {
                            *error = Some(String::from(NO_DEV_PASSWORD_MESSAGE));
                        } else {
                            event = Some(DialogEvent::SideloadInstall(PathBuf::from(trimmed)));
                        }
                    }
                },
            );
            if event.is_none() && !modal.any_popup_open && modal.should_close() {
                event = Some(DialogEvent::Close { to_devices: false });
            }
            modal.inner.1
        }
        Dialog::Snapshot {
            device_id,
            name,
            error,
            needs_focus,
        } => {
            let input_id = egui::Id::unique(SNAPSHOT_INPUT_ID);
            #[cfg(test)]
            {
                input_id_out = Some(input_id);
            }
            let modal = show_dialog_modal(
                ctx,
                "rv-snapshot-dialog",
                "Snapshot",
                MODAL_WIDTH_STANDARD,
                |ui, inner_w, max_body_h| {
                    let submit_enter =
                        draw_modal_body(ui, "rv-snapshot-dialog", inner_w, max_body_h, |ui| {
                            let had_focus = ui.memory(|m| m.has_focus(input_id));
                            let name_resp =
                                draw_form_row(ui, inner_w, "Name", |ui, field_w, label_id| {
                                    theme::text_input(ui, input_id, name, "Snapshot name", field_w)
                                        .labelled_by(label_id)
                                });
                            if name_resp.changed() {
                                *error = None;
                            }
                            let submit_enter = text_input_submitted(ui, had_focus, input_id);
                            if *needs_focus && !ui.is_sizing_pass() {
                                *needs_focus = false;
                                name_resp.request_focus();
                                ui.ctx().request_repaint();
                            }

                            if let Some(text) = error.as_deref() {
                                ui.add_space(theme::SPACE_3);
                                theme::alert_banner(ui, theme::StatusTone::Danger, text);
                            }
                            submit_enter
                        });
                    let (save_btn, cancel_btn) = draw_modal_footer(ui, inner_w, |ui| {
                        let save = theme::primary_button(ui, "Save");
                        let cancel = theme::secondary_button(ui, "Cancel");
                        (Some(save), cancel)
                    });
                    let save_clicked = save_btn.as_ref().is_some_and(egui::Response::clicked);
                    #[cfg(test)]
                    {
                        primary_rect = save_btn.map(|resp| resp.rect);
                        cancel_rect = Some(cancel_btn.rect);
                    }
                    if cancel_btn.clicked() {
                        event = Some(DialogEvent::Close { to_devices: false });
                    } else if save_clicked || submit_enter {
                        let trimmed = name.trim();
                        if trimmed.is_empty() {
                            *error = Some(String::from("Enter a snapshot name first."));
                            ui.memory_mut(|m| m.request_focus(input_id));
                            ui.ctx().request_repaint();
                        } else {
                            event = Some(DialogEvent::Snapshot {
                                device_id: *device_id,
                                name: trimmed.to_owned(),
                            });
                        }
                    }
                },
            );
            if event.is_none() && !modal.any_popup_open && modal.should_close() {
                event = Some(DialogEvent::Close { to_devices: false });
            }
            modal.inner.1
        }
        Dialog::StopConfirm { run_id } => {
            let modal = show_dialog_modal(
                ctx,
                "rv-stop-dialog",
                "Stop device",
                MODAL_WIDTH_COMPACT,
                |ui, inner_w, max_body_h| {
                    draw_modal_body(ui, "rv-stop-dialog", inner_w, max_body_h, |ui| {
                        let question = match run_id {
                            Some(id) => {
                                format!("Stop the device? Run {id} ends, and the cost stops.")
                            }
                            None => {
                                String::from("Stop the device? The run ends, and the cost stops.")
                            }
                        };
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(question)
                                    .font(egui::FontId::new(
                                        theme::FONT_SIZE_BODY,
                                        egui::FontFamily::Proportional,
                                    ))
                                    .color(palette.text_primary),
                            )
                            .wrap(),
                        );
                    });
                    let (stop_btn, cancel_btn) = draw_modal_footer(ui, inner_w, |ui| {
                        let stop = theme::danger_button(ui, "Stop");
                        let cancel = theme::secondary_button(ui, "Cancel");
                        (Some(stop), cancel)
                    });
                    let stop_clicked = stop_btn.as_ref().is_some_and(egui::Response::clicked);
                    #[cfg(test)]
                    {
                        primary_rect = stop_btn.map(|resp| resp.rect);
                        cancel_rect = Some(cancel_btn.rect);
                    }
                    if cancel_btn.clicked() {
                        event = Some(DialogEvent::Close { to_devices: false });
                    } else if stop_clicked {
                        event = Some(DialogEvent::StopSession);
                    }
                },
            );
            if event.is_none() && !modal.any_popup_open && modal.should_close() {
                event = Some(DialogEvent::Close { to_devices: false });
            }
            modal.inner.1
        }
    };

    #[cfg(not(test))]
    let _ = modal_rect;

    DialogDrawOutput {
        event,
        #[cfg(test)]
        modal_rect,
        #[cfg(test)]
        snapshot_combo_rect,
        #[cfg(test)]
        firmware_combo_rect,
        #[cfg(test)]
        runtime_input_rect,
        #[cfg(test)]
        primary_rect,
        #[cfg(test)]
        cancel_rect,
        #[cfg(test)]
        remove_rect,
        #[cfg(test)]
        input_id: input_id_out,
        #[cfg(test)]
        secondary_field_rect,
        #[cfg(test)]
        primary_field_rect,
    }
}

fn device_state_tone(state: DeviceState) -> theme::StatusTone {
    match state {
        DeviceState::Running => theme::StatusTone::Success,
        DeviceState::Pending => theme::StatusTone::Warning,
        DeviceState::Shutdown | DeviceState::Other => theme::StatusTone::Neutral,
    }
}

struct TokenScreenOutput {
    submit: bool,
    edited: bool,
    #[cfg(test)]
    card_rect: egui::Rect,
    #[cfg(test)]
    theme_rect: egui::Rect,
    #[cfg(test)]
    submit_rect: egui::Rect,
    #[cfg(test)]
    eye_rect: egui::Rect,
}

fn draw_token_screen_panel(
    ui: &mut egui::Ui,
    token_input: &mut String,
    token_visible: &mut bool,
    token_error: Option<&str>,
    token_busy: bool,
) -> TokenScreenOutput {
    let mut submit = false;
    let mut edited = false;
    #[cfg(test)]
    let mut card_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut theme_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut submit_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut eye_rect = egui::Rect::NOTHING;

    let palette = theme::palette_for(ui.ctx());
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(palette.app_bg))
        .show(ui, |ui| {
            let viewport_rect = ui.available_rect_before_wrap();
            let compact = is_compact_width(viewport_rect.width());
            let outer_pad = if compact {
                theme::SPACE_4
            } else {
                theme::SPACE_5
            };

            egui::ScrollArea::vertical()
                .id_salt("rv-token-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add_space(outer_pad);

                    egui::Frame::NONE
                        .inner_margin(egui::Margin::symmetric(outer_pad as i8, 0))
                        .show(ui, |ui| {
                            let row_w = ui.available_width().max(0.0);
                            ui.allocate_ui_with_layout(
                                egui::vec2(row_w, theme::COMPACT_CONTROL_HEIGHT),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let _theme_btn = theme::theme_toggle_icon_button(ui);
                                    #[cfg(test)]
                                    {
                                        theme_rect = _theme_btn.rect;
                                    }
                                },
                            );
                        });

                    let card_h_id = egui::Id::unique("rv-token-card-height");
                    let prev_card_h: f32 = ui
                        .ctx()
                        .data(|data| data.get_temp(card_h_id))
                        .unwrap_or(420.0);
                    let top_used = outer_pad + theme::COMPACT_CONTROL_HEIGHT;
                    let top_gap = ((viewport_rect.height() - prev_card_h) * 0.5 - top_used)
                        .max(theme::SPACE_3);
                    ui.add_space(top_gap);

                    let avail_w = ui.available_width();
                    let max_card_w = (avail_w - outer_pad * 2.0).max(0.0);
                    let card_w = max_card_w.min(TOKEN_CARD_MAX_WIDTH);
                    let side_gap = ((avail_w - card_w) * 0.5).max(0.0);

                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space(side_gap);

                        let card_resp = theme::surface_card(ui.ctx())
                            .inner_margin(egui::Margin::same(theme::SPACE_6 as i8))
                            .show(ui, |ui| {
                                let inner_w = (card_w - theme::SPACE_6 * 2.0 - 2.0).max(160.0);
                                ui.vertical(|ui| {
                                    ui.set_width(inner_w);
                                    ui.spacing_mut().item_spacing.y = 0.0;

                                    // Header: monitor-play emblem with title and one subtitle line.
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        let (emblem_rect, _) = ui.allocate_exact_size(
                                            egui::Vec2::splat(40.0),
                                            egui::Sense::hover(),
                                        );
                                        icons::paint_app_emblem(ui.painter(), emblem_rect, palette);
                                        ui.add_space(theme::SPACE_3);
                                        let head_w = (inner_w - 40.0 - theme::SPACE_3).max(80.0);
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(head_w, 40.0),
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                ui.label(
                                                    egui::RichText::new(BASE_TITLE)
                                                        .font(theme::semibold_font(
                                                            theme::FONT_SIZE_HEADING,
                                                        ))
                                                        .color(palette.text_primary),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(TOKEN_SUBTITLE)
                                                            .font(egui::FontId::new(
                                                                13.0,
                                                                egui::FontFamily::Proportional,
                                                            ))
                                                            .color(palette.text_secondary),
                                                    )
                                                    .wrap(),
                                                );
                                            },
                                        );
                                    });

                                    ui.add_space(theme::SPACE_5);

                                    // Numbered token instructions from TOKEN_STEPS.
                                    let steps = token_step_lines();
                                    let step_text_w = (inner_w - 22.0 - theme::SPACE_3).max(80.0);
                                    for (index, (number, text)) in steps.into_iter().enumerate() {
                                        if index > 0 {
                                            ui.add_space(theme::SPACE_3);
                                        }
                                        ui.horizontal_top(|ui| {
                                            ui.spacing_mut().item_spacing.x = 0.0;
                                            theme::step_badge(ui, number);
                                            ui.add_space(theme::SPACE_3);
                                            ui.allocate_ui_with_layout(
                                                egui::vec2(step_text_w, 22.0),
                                                egui::Layout::top_down(egui::Align::Min),
                                                |ui| {
                                                    ui.add_space(2.0);
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(text)
                                                                .font(egui::FontId::new(
                                                                    13.0,
                                                                    egui::FontFamily::Proportional,
                                                                ))
                                                                .color(palette.text_primary),
                                                        )
                                                        .wrap(),
                                                    );
                                                },
                                            );
                                        });
                                    }

                                    ui.add_space(theme::SPACE_5);
                                    theme::hairline_separator(ui);
                                    ui.add_space(theme::SPACE_5);

                                    let token_label = ui.label(
                                        egui::RichText::new("Personal access token")
                                            .font(theme::medium_font(13.0))
                                            .color(palette.text_primary),
                                    );
                                    ui.add_space(theme::SPACE_2);

                                    let input_id = egui::Id::unique(TOKEN_INPUT_ID);
                                    let init_focus_id = egui::Id::unique("rv-token-init-focus");
                                    let did_init_focus = ui
                                        .ctx()
                                        .data(|data| data.get_temp::<bool>(init_focus_id))
                                        .unwrap_or(false);
                                    if !did_init_focus && !token_busy {
                                        ui.ctx().data_mut(|data| {
                                            data.insert_temp(init_focus_id, true);
                                        });
                                        ui.memory_mut(|m| m.request_focus(input_id));
                                    }

                                    let field = ui
                                        .add_enabled_ui(!token_busy, |ui| {
                                            theme::secret_input(
                                                ui,
                                                input_id,
                                                token_input,
                                                token_visible,
                                                TOKEN_INPUT_HINT,
                                                inner_w,
                                            )
                                        })
                                        .inner;
                                    let token_field = field.input.labelled_by(token_label.id);
                                    edited = token_field.changed();
                                    #[cfg(test)]
                                    {
                                        eye_rect = field.toggle.rect;
                                    }
                                    let enter_pressed = !token_busy
                                        && token_field.lost_focus()
                                        && ui.input(|i| {
                                            i.key_pressed(egui::Key::Enter) && !i.modifiers.any()
                                        });

                                    ui.add_space(theme::SPACE_2);
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(TOKEN_STORE_HELPER)
                                                .font(egui::FontId::new(
                                                    11.5,
                                                    egui::FontFamily::Proportional,
                                                ))
                                                .color(palette.text_muted),
                                        )
                                        .wrap(),
                                    );

                                    if let Some(error) = token_error {
                                        ui.add_space(theme::SPACE_3);
                                        theme::alert_banner(ui, theme::StatusTone::Danger, error);
                                    }

                                    ui.add_space(theme::SPACE_4);
                                    let check_btn = ui
                                        .add_enabled_ui(!token_busy, |ui| {
                                            if token_busy {
                                                theme::busy_icon_button(
                                                    ui,
                                                    theme::ButtonKind::Primary,
                                                    "Check and save",
                                                    "Check and save",
                                                    egui::vec2(inner_w, 36.0),
                                                    15.0,
                                                    true,
                                                    |_, _, _| {},
                                                )
                                            } else {
                                                theme::primary_button_sized(
                                                    ui,
                                                    "Check and save",
                                                    egui::vec2(inner_w, 36.0),
                                                )
                                            }
                                        })
                                        .inner;
                                    #[cfg(test)]
                                    {
                                        submit_rect = check_btn.rect;
                                    }
                                    if !token_busy && (check_btn.clicked() || enter_pressed) {
                                        submit = true;
                                    }
                                });
                            });

                        let measured_h = card_resp.response.rect.height();
                        if (measured_h - prev_card_h).abs() > 1.0 {
                            ui.ctx()
                                .data_mut(|data| data.insert_temp(card_h_id, measured_h));
                            ui.ctx().request_repaint();
                        }
                        #[cfg(test)]
                        {
                            card_rect = card_resp.response.rect;
                        }
                    });

                    ui.add_space(outer_pad);
                });
        });

    TokenScreenOutput {
        submit,
        edited,
        #[cfg(test)]
        card_rect,
        #[cfg(test)]
        theme_rect,
        #[cfg(test)]
        submit_rect,
        #[cfg(test)]
        eye_rect,
    }
}

struct DevicesScreenOutput {
    click: Option<DeviceClick>,
    refresh: bool,
    open_new: bool,
    #[cfg(test)]
    header_left_max_x: f32,
    #[cfg(test)]
    header_right_min_x: f32,
    #[cfg(test)]
    table_rect: Option<egui::Rect>,
    #[cfg(test)]
    col_rects: Vec<egui::Rect>,
    #[cfg(test)]
    refresh_rect: egui::Rect,
    #[cfg(test)]
    new_device_rect: egui::Rect,
    #[cfg(test)]
    empty_new_device_rect: Option<egui::Rect>,
    #[cfg(test)]
    error_retry_rect: Option<egui::Rect>,
    #[cfg(test)]
    action_rects: Vec<egui::Rect>,
}

fn devices_column_widths(table_inner_width: f32, cell_pad_x: i8, compact: bool) -> [f32; 6] {
    let total_margin_x = f32::from(cell_pad_x) * 2.0 * 6.0;
    let mins: [f32; 6] = if compact {
        [
            108.0,
            40.0,
            82.0,
            104.0,
            138.0,
            DEVICES_ACTION_WIDTH_COMPACT,
        ]
    } else {
        [118.0, 40.0, 82.0, 106.0, 140.0, DEVICES_ACTION_WIDTH]
    };
    let min_sum: f32 = mins.iter().sum();
    let content_w = (table_inner_width - total_margin_x).max(min_sum);
    let extra = (content_w - min_sum).max(0.0);
    const WEIGHTS: [f32; 6] = [0.28, 0.06, 0.14, 0.18, 0.28, 0.06];
    [
        mins[0] + extra * WEIGHTS[0],
        mins[1] + extra * WEIGHTS[1],
        mins[2] + extra * WEIGHTS[2],
        mins[3] + extra * WEIGHTS[3],
        mins[4] + extra * WEIGHTS[4],
        mins[5] + extra * WEIGHTS[5],
    ]
}

fn draw_truncated_cell_label(
    ui: &mut egui::Ui,
    col_w: f32,
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
) {
    let full_w = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color)
        .size()
        .x;
    ui.allocate_ui_with_layout(
        egui::vec2(col_w, theme::COMPACT_CONTROL_HEIGHT),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(col_w);
            ui.set_max_width(col_w);
            let resp = ui.add(
                egui::Label::new(egui::RichText::new(text).font(font).color(color)).truncate(),
            );
            if full_w > col_w + 0.5 {
                resp.on_hover_text(text);
            }
        },
    );
}

fn measure_mono_dot_pill_width(ui: &egui::Ui, text: &str) -> f32 {
    let p = theme::palette_for(ui.ctx());
    let text_w = ui
        .painter()
        .layout_no_wrap(
            text.to_owned(),
            theme::mono_medium_font(theme::FONT_SIZE_SMALL),
            p.text_secondary,
        )
        .size()
        .x;
    theme::SPACE_2 * 2.0 + 12.0 + text_w
}

fn draw_devices_screen_panel(
    ui: &mut egui::Ui,
    devices: &[DeviceView],
    devices_loaded: bool,
    devices_loading: bool,
    devices_error: Option<&str>,
    message: Option<(&str, bool)>,
) -> DevicesScreenOutput {
    let mut click: Option<DeviceClick> = None;
    let mut refresh = false;
    let mut open_new = false;
    #[cfg(test)]
    let mut header_left_max_x = 0.0_f32;
    #[cfg(test)]
    let mut header_right_min_x = f32::INFINITY;
    #[cfg(test)]
    let mut table_rect = None;
    #[cfg(test)]
    let mut col_rects = Vec::new();
    #[cfg(test)]
    let mut refresh_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut new_device_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut empty_new_device_rect = None;
    #[cfg(test)]
    let mut error_retry_rect = None;
    #[cfg(test)]
    let mut action_rects = Vec::new();

    let palette = theme::palette_for(ui.ctx());
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(palette.app_bg))
        .show(ui, |ui| {
            let viewport_w = ui.available_width();
            let compact = is_compact_width(viewport_w);
            let outer_pad = if compact {
                theme::SPACE_3
            } else {
                theme::SPACE_6
            };

            egui::Frame::NONE
                .inner_margin(egui::Margin::same(outer_pad as i8))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;

                    // Single-row header with emblem, title, live counts, and right-aligned actions.
                    let header_w = ui.available_width().max(0.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(header_w, 36.0),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_2;

                            let new_btn = theme::icon_button(
                                ui,
                                theme::ButtonKind::Primary,
                                "New device",
                                "New device",
                                egui::vec2(0.0, theme::CONTROL_HEIGHT),
                                13.0,
                                |painter, rect, color| {
                                    icons::paint_icon(painter, rect, Icon::Plus, color);
                                },
                            );
                            #[cfg(test)]
                            {
                                new_device_rect = new_btn.rect;
                            }
                            if new_btn.clicked() {
                                open_new = true;
                            }

                            let refresh_btn = ui
                                .add_enabled_ui(!devices_loading, |ui| {
                                    theme::busy_icon_button(
                                        ui,
                                        theme::ButtonKind::Secondary,
                                        "Refresh",
                                        "Refresh",
                                        egui::vec2(0.0, theme::CONTROL_HEIGHT),
                                        14.0,
                                        devices_loading,
                                        |painter, rect, color| {
                                            icons::paint_icon(painter, rect, Icon::Refresh, color);
                                        },
                                    )
                                })
                                .inner;
                            #[cfg(test)]
                            {
                                refresh_rect = refresh_btn.rect;
                            }
                            if refresh_btn.clicked() {
                                refresh = true;
                            }

                            let _theme_btn =
                                theme::theme_toggle_button_sized(ui, theme::CONTROL_HEIGHT);
                            #[cfg(test)]
                            {
                                header_right_min_x = _theme_btn.rect.min.x;
                            }

                            let left_rect = ui.available_rect_before_wrap();
                            let left_w = left_rect.width().max(0.0);
                            let _left_end = ui
                                .allocate_ui_with_layout(
                                    egui::vec2(left_w, 36.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                                        ui.spacing_mut().item_spacing.x = theme::SPACE_2;

                                        let (emblem_rect, _) = ui.allocate_exact_size(
                                            egui::Vec2::splat(32.0),
                                            egui::Sense::hover(),
                                        );
                                        icons::paint_app_emblem(ui.painter(), emblem_rect, palette);
                                        let mut max_x = emblem_rect.max.x;

                                        ui.add_space(theme::SPACE_1);
                                        let title = ui.label(
                                            egui::RichText::new("Devices")
                                                .font(theme::semibold_font(
                                                    theme::FONT_SIZE_HEADING,
                                                ))
                                                .color(palette.text_primary),
                                        );
                                        max_x = max_x.max(title.rect.max.x);

                                        let summary = device_summary(devices);
                                        let show_count = !devices.is_empty()
                                            || (devices_loaded && devices_error.is_none());
                                        if show_count {
                                            let count_text = summary.total.to_string();
                                            let count_pill = theme::mono_status_pill(
                                                ui,
                                                theme::StatusTone::Neutral,
                                                &count_text,
                                                false,
                                            );
                                            max_x = max_x.max(count_pill.rect.max.x);
                                        }

                                        if !devices.is_empty() {
                                            let mut pills: Vec<(theme::StatusTone, String)> =
                                                Vec::with_capacity(4);
                                            if summary.running > 0 {
                                                pills.push((
                                                    theme::StatusTone::Success,
                                                    format!("{} running", summary.running),
                                                ));
                                            }
                                            if summary.pending > 0 {
                                                pills.push((
                                                    theme::StatusTone::Warning,
                                                    format!("{} pending", summary.pending),
                                                ));
                                            }
                                            if summary.shutdown > 0 {
                                                pills.push((
                                                    theme::StatusTone::Neutral,
                                                    format!("{} shutdown", summary.shutdown),
                                                ));
                                            }
                                            if summary.other > 0 {
                                                pills.push((
                                                    theme::StatusTone::Neutral,
                                                    format!("{} other", summary.other),
                                                ));
                                            }

                                            if let Some((_, first_text)) = pills.first() {
                                                let divider_need = 1.0 + theme::SPACE_2 * 2.0;
                                                let first_w =
                                                    measure_mono_dot_pill_width(ui, first_text);
                                                if ui.available_width() >= divider_need + first_w {
                                                    let sep = theme::vertical_hairline(ui, 18.0);
                                                    max_x = max_x.max(sep.rect.max.x);
                                                    for (tone, text) in &pills {
                                                        let need =
                                                            measure_mono_dot_pill_width(ui, text);
                                                        if ui.available_width() < need {
                                                            break;
                                                        }
                                                        let pill = theme::mono_status_pill(
                                                            ui, *tone, text, true,
                                                        );
                                                        max_x = max_x.max(pill.rect.max.x);
                                                    }
                                                }
                                            }
                                        }

                                        max_x
                                    },
                                )
                                .inner;
                            #[cfg(test)]
                            {
                                header_left_max_x = _left_end;
                            }
                        },
                    );

                    ui.add_space(if compact {
                        theme::SPACE_4
                    } else {
                        theme::SPACE_5
                    });

                    if let Some(error) = devices_error {
                        theme::alert_banner(ui, theme::StatusTone::Danger, error);
                        ui.add_space(theme::SPACE_3);
                    }
                    if let Some((text, is_error)) = message {
                        let tone = if is_error {
                            theme::StatusTone::Danger
                        } else {
                            theme::StatusTone::Success
                        };
                        theme::alert_banner(ui, tone, text);
                        ui.add_space(theme::SPACE_3);
                    }

                    if devices_loading && devices.is_empty() {
                        let body_h = ui.available_height().max(80.0);
                        egui::ScrollArea::vertical()
                            .id_salt("rv-devices-loading-scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let top = ((body_h - 60.0) * 0.5).max(theme::SPACE_4);
                                ui.add_space(top);
                                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                                    ui.add(
                                        egui::Spinner::new()
                                            .size(24.0)
                                            .color(palette.accent_text),
                                    );
                                    ui.add_space(theme::SPACE_3);
                                    ui.label(
                                        egui::RichText::new("Wait for the device list.")
                                            .font(egui::FontId::new(
                                                theme::FONT_SIZE_BODY,
                                                egui::FontFamily::Proportional,
                                            ))
                                            .color(palette.text_secondary),
                                    );
                                });
                            });
                        return;
                    }

                    if devices.is_empty() {
                        let body_h = ui.available_height().max(120.0);
                        let is_load_error = devices_error.is_some();
                        egui::ScrollArea::vertical()
                            .id_salt("rv-devices-empty-scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let top = ((body_h - 196.0) * 0.5).max(theme::SPACE_4);
                                ui.add_space(top);
                                ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    let (graphic_rect, _) = ui.allocate_exact_size(
                                        egui::vec2(64.0, 64.0),
                                        egui::Sense::hover(),
                                    );
                                    icons::paint_empty_devices_graphic(
                                        ui.painter(),
                                        graphic_rect,
                                        palette,
                                    );
                                    ui.add_space(theme::SPACE_4);
                                    let (heading, copy) = if is_load_error {
                                        (
                                            "Device list unavailable",
                                            "Check your network and your token. Click Refresh.",
                                        )
                                    } else {
                                        (
                                            "No cloud devices",
                                            "Create a cloud device to start a session.",
                                        )
                                    };
                                    ui.label(
                                        egui::RichText::new(heading)
                                            .text_style(theme::subheading_style())
                                            .color(palette.text_primary),
                                    );
                                    ui.add_space(theme::SPACE_2);
                                    let copy_w = ui.available_width().min(360.0);
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(copy_w, 20.0),
                                        egui::Layout::top_down(egui::Align::Center),
                                        |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(copy)
                                                        .font(egui::FontId::new(
                                                            theme::FONT_SIZE_BODY,
                                                            egui::FontFamily::Proportional,
                                                        ))
                                                        .color(palette.text_secondary),
                                                )
                                                .wrap(),
                                            );
                                        },
                                    );
                                    ui.add_space(theme::SPACE_5);
                                    if is_load_error {
                                        let retry = theme::icon_button(
                                            ui,
                                            theme::ButtonKind::Secondary,
                                            "Refresh",
                                            "Refresh",
                                            egui::vec2(0.0, theme::CONTROL_HEIGHT),
                                            14.0,
                                            |painter, rect, color| {
                                                icons::paint_icon(
                                                    painter,
                                                    rect,
                                                    Icon::Refresh,
                                                    color,
                                                );
                                            },
                                        );
                                        #[cfg(test)]
                                        {
                                            error_retry_rect = Some(retry.rect);
                                        }
                                        if retry.clicked() {
                                            refresh = true;
                                        }
                                    } else {
                                        let cta = theme::icon_button(
                                            ui,
                                            theme::ButtonKind::Primary,
                                            "New device",
                                            "New device",
                                            egui::vec2(0.0, theme::CONTROL_HEIGHT),
                                            13.0,
                                            |painter, rect, color| {
                                                icons::paint_icon(painter, rect, Icon::Plus, color);
                                            },
                                        );
                                        #[cfg(test)]
                                        {
                                            empty_new_device_rect = Some(cta.rect);
                                        }
                                        if cta.clicked() {
                                            open_new = true;
                                        }
                                    }
                                    ui.add_space(theme::SPACE_4);
                                });
                            });
                        return;
                    }

                    let rows = device_rows(devices);
                    let avail_h = ui.available_height().max(88.0);
                    let card_resp = theme::surface_card(ui.ctx())
                        .inner_margin(egui::Margin::same(1))
                        .show(ui, |ui| {
                            let scroll_max_h = (avail_h - 2.0).max(88.0);
                            let cell_pad_x = if compact { 6_i8 } else { 16_i8 };
                            let action_w = if compact {
                                DEVICES_ACTION_WIDTH_COMPACT
                            } else {
                                DEVICES_ACTION_WIDTH
                            };
                            egui::ScrollArea::both()
                                .id_salt("rv-devices-scroll")
                                .auto_shrink([false, true])
                                .max_height(scroll_max_h)
                                .show(ui, |ui| {
                                    let inner_w = ui.available_width().max(0.0);
                                    let cols = devices_column_widths(inner_w, cell_pad_x, compact);
                                    let header_bg_idx = ui.painter().add(egui::Shape::Noop);
                                    let mut row_tops: Vec<f32> = Vec::with_capacity(rows.len() + 2);

                                    let grid_resp = egui::Grid::new("rv-devices-grid")
                                        .num_columns(6)
                                        .min_col_width(0.0)
                                        .spacing(egui::Vec2::ZERO)
                                        .cell_margin(egui::Margin::symmetric(cell_pad_x, 0))
                                        .edge_margin(egui::Vec2b::new(true, false))
                                        .min_row_height(DEVICES_ROW_HEIGHT)
                                        .show(ui, |ui| {
                                            row_tops.push(ui.cursor().top());
                                            for (col_idx, title) in
                                                ["NAME", "TYPE", "STATUS", "FIRMWARE", "RUN"]
                                                    .into_iter()
                                                    .enumerate()
                                            {
                                                let _r = ui.allocate_ui_with_layout(
                                                    egui::vec2(cols[col_idx], 24.0),
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.set_min_width(cols[col_idx]);
                                                        ui.label(
                                                            egui::RichText::new(title)
                                                                .font(theme::medium_font(
                                                                    theme::FONT_SIZE_SMALL,
                                                                ))
                                                                .color(palette.text_muted),
                                                        );
                                                    },
                                                );
                                                #[cfg(test)]
                                                {
                                                    col_rects.push(_r.response.rect);
                                                }
                                            }
                                            let _act_hdr = ui.allocate_ui_with_layout(
                                                egui::vec2(cols[5], 24.0),
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(cols[5]);
                                                    ui.label(
                                                        egui::RichText::new("ACTION")
                                                            .font(theme::medium_font(
                                                                theme::FONT_SIZE_SMALL,
                                                            ))
                                                            .color(palette.text_muted),
                                                    );
                                                },
                                            );
                                            #[cfg(test)]
                                            {
                                                col_rects.push(_act_hdr.response.rect);
                                            }
                                            ui.end_row();

                                            for (device, row) in devices.iter().zip(&rows) {
                                                row_tops.push(ui.cursor().top());

                                                draw_truncated_cell_label(
                                                    ui,
                                                    cols[0],
                                                    &row.name,
                                                    theme::semibold_font(theme::FONT_SIZE_BODY),
                                                    palette.text_primary,
                                                );

                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(
                                                        cols[1],
                                                        theme::COMPACT_CONTROL_HEIGHT,
                                                    ),
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.set_min_width(cols[1]);
                                                        theme::chip_badge(
                                                            ui,
                                                            &row.device_type,
                                                            false,
                                                        );
                                                    },
                                                );

                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(
                                                        cols[2],
                                                        theme::COMPACT_CONTROL_HEIGHT,
                                                    ),
                                                    egui::Layout::left_to_right(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.set_min_width(cols[2]);
                                                        theme::status_pill(
                                                            ui,
                                                            device_state_tone(device.status),
                                                            &row.status,
                                                            true,
                                                        );
                                                    },
                                                );

                                                let fw_color = if row.firmware == "-" {
                                                    palette.text_muted
                                                } else {
                                                    palette.text_primary
                                                };
                                                draw_truncated_cell_label(
                                                    ui,
                                                    cols[3],
                                                    &row.firmware,
                                                    egui::FontId::new(
                                                        theme::FONT_SIZE_MONOSPACE,
                                                        egui::FontFamily::Monospace,
                                                    ),
                                                    fw_color,
                                                );

                                                if row.action == RowAction::AttachWithApproval {
                                                    ui.allocate_ui_with_layout(
                                                        egui::vec2(
                                                            cols[4],
                                                            theme::COMPACT_CONTROL_HEIGHT,
                                                        ),
                                                        egui::Layout::left_to_right(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            ui.set_min_width(cols[4]);
                                                            theme::status_pill(
                                                                ui,
                                                                theme::StatusTone::Warning,
                                                                &row.run,
                                                                false,
                                                            );
                                                        },
                                                    );
                                                } else {
                                                    let run_color = if row.run == "-" {
                                                        palette.text_muted
                                                    } else {
                                                        palette.text_secondary
                                                    };
                                                    draw_truncated_cell_label(
                                                        ui,
                                                        cols[4],
                                                        &row.run,
                                                        egui::FontId::new(
                                                            theme::FONT_SIZE_BODY,
                                                            egui::FontFamily::Proportional,
                                                        ),
                                                        run_color,
                                                    );
                                                }

                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(
                                                        cols[5],
                                                        theme::COMPACT_CONTROL_HEIGHT,
                                                    ),
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.set_min_width(cols[5]);
                                                        match row.action {
                                                        RowAction::Start => {
                                                            let btn = theme::primary_button_sized(
                                                                ui,
                                                                "Start",
                                                                egui::vec2(
                                                                    action_w,
                                                                    theme::COMPACT_CONTROL_HEIGHT,
                                                                ),
                                                            );
                                                            #[cfg(test)]
                                                            {
                                                                action_rects.push(btn.rect);
                                                            }
                                                            if btn.clicked() {
                                                                click = Some(DeviceClick::Start(
                                                                    device.clone(),
                                                                ));
                                                            }
                                                        }
                                                        RowAction::Attach => {
                                                            let btn =
                                                                theme::outline_accent_button_sized(
                                                                    ui,
                                                                    "Attach",
                                                                    egui::vec2(
                                                                        action_w,
                                                                        theme::COMPACT_CONTROL_HEIGHT,
                                                                    ),
                                                                );
                                                            #[cfg(test)]
                                                            {
                                                                action_rects.push(btn.rect);
                                                            }
                                                            if btn.clicked() {
                                                                click = Some(DeviceClick::Attach(
                                                                    device.clone(),
                                                                ));
                                                            }
                                                        }
                                                        RowAction::AttachWithApproval => {
                                                            let btn =
                                                                theme::outline_accent_button_sized(
                                                                    ui,
                                                                    "Attach",
                                                                    egui::vec2(
                                                                        action_w,
                                                                        theme::COMPACT_CONTROL_HEIGHT,
                                                                    ),
                                                                );
                                                            #[cfg(test)]
                                                            {
                                                                action_rects.push(btn.rect);
                                                            }
                                                            if btn.clicked() {
                                                                click = Some(
                                                                    DeviceClick::AttachWithApproval(
                                                                        device.clone(),
                                                                    ),
                                                                );
                                                            }
                                                        }
                                                        RowAction::None => {
                                                            let _lbl = ui.label(
                                                                egui::RichText::new("-")
                                                                    .font(egui::FontId::new(
                                                                        theme::FONT_SIZE_BODY,
                                                                        egui::FontFamily::Proportional,
                                                                    ))
                                                                    .color(palette.text_muted),
                                                            );
                                                            #[cfg(test)]
                                                            {
                                                                action_rects.push(_lbl.rect);
                                                            }
                                                        }
                                                    }},
                                                );
                                                ui.end_row();
                                            }
                                            row_tops.push(ui.cursor().top());
                                        });

                                    let grid_rect = grid_resp.response.rect;
                                    if row_tops.len() >= 2 && ui.is_visible() {
                                        let clip = ui.clip_rect();
                                        let x_min = grid_rect.min.x;
                                        let x_max = grid_rect.max.x.max(x_min + inner_w);
                                        let vis_x_min = x_min.max(clip.min.x);
                                        let vis_x_max = x_max.min(clip.max.x);
                                        let header_rect = egui::Rect::from_min_max(
                                            egui::pos2(vis_x_min, row_tops[0]),
                                            egui::pos2(vis_x_max.max(vis_x_min), row_tops[1]),
                                        );
                                        let top_r = theme::RADIUS_CARD.saturating_sub(1);
                                        ui.painter().set(
                                            header_bg_idx,
                                            egui::Shape::rect_filled(
                                                header_rect,
                                                egui::CornerRadius {
                                                    nw: top_r,
                                                    ne: top_r,
                                                    sw: 0,
                                                    se: 0,
                                                },
                                                palette.panel_bg,
                                            ),
                                        );
                                        let painter = ui.painter();
                                        for (idx, &y) in
                                            row_tops[1..row_tops.len() - 1].iter().enumerate()
                                        {
                                            let line_y = painter.round_to_pixel_center(y);
                                            let color = if idx == 0 {
                                                palette.hairline_solid
                                            } else {
                                                palette.hairline
                                            };
                                            painter.hline(
                                                x_min..=x_max,
                                                line_y,
                                                egui::Stroke::new(1.0, color),
                                            );
                                        }
                                    }
                                });
                        });
                    #[cfg(test)]
                    {
                        table_rect = Some(card_resp.response.rect);
                    }
                    let _ = card_resp;
                });
        });

    DevicesScreenOutput {
        click,
        refresh,
        open_new,
        #[cfg(test)]
        header_left_max_x,
        #[cfg(test)]
        header_right_min_x,
        #[cfg(test)]
        table_rect,
        #[cfg(test)]
        col_rects,
        #[cfg(test)]
        refresh_rect,
        #[cfg(test)]
        new_device_rect,
        #[cfg(test)]
        empty_new_device_rect,
        #[cfg(test)]
        error_retry_rect,
        #[cfg(test)]
        action_rects,
    }
}

fn session_state_tone(state: &SessionState) -> theme::StatusTone {
    match state {
        SessionState::Ready => theme::StatusTone::Success,
        SessionState::Starting | SessionState::Booting | SessionState::Stopping => {
            theme::StatusTone::Warning
        }
        SessionState::Failed { .. } => theme::StatusTone::Danger,
        SessionState::Stopped { .. } | SessionState::Closed => theme::StatusTone::Neutral,
    }
}

struct StatusBarOutput {
    go_devices: bool,
    #[cfg(test)]
    clock_rect: egui::Rect,
    #[cfg(test)]
    cost_rect: egui::Rect,
    #[cfg(test)]
    left_max_x: f32,
    #[cfg(test)]
    devices_rect: egui::Rect,
    #[cfg(test)]
    panel_toggle_rect: egui::Rect,
}

/// Return the tooltip and the accessible name of the remote panel toggle.
fn panel_toggle_label(side: PanelSide) -> &'static str {
    if side.is_shown() {
        "Hide the remote panel"
    } else {
        "Show the remote panel"
    }
}

fn draw_viewer_status_bar_panel(
    ui: &mut egui::Ui,
    panel_side: &mut PanelSide,
    shown_side: &mut PanelSide,
    view: Option<&SessionView>,
    facts: Option<&DeviceFacts>,
    viewport_width: f32,
    is_end: bool,
) -> StatusBarOutput {
    let mut go_devices = false;
    #[cfg(test)]
    let mut clock_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut cost_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut left_max_x = 0.0_f32;
    #[cfg(test)]
    let mut devices_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut panel_toggle_rect = egui::Rect::NOTHING;
    if panel_side.is_shown() {
        *shown_side = *panel_side;
    }

    let compact = is_compact_width(viewport_width);
    let pad_x = if compact {
        theme::SPACE_2
    } else {
        theme::SPACE_3
    };
    let item_gap = if compact { 6.0 } else { theme::SPACE_2 };
    let palette = theme::palette_for(ui.ctx());
    let can_leave = is_end || view.is_none();

    egui::Panel::bottom("rv-status-bar")
        .resizable(false)
        .show_separator_line(false)
        .exact_size(STATUS_HEIGHT)
        .frame(egui::Frame::NONE.fill(palette.panel_bg))
        .show(ui, |ui| {
            let panel_rect = ui.max_rect();
            let top_y = ui.painter().round_to_pixel_center(panel_rect.min.y + 0.5);
            ui.painter().hline(
                panel_rect.x_range(),
                top_y,
                egui::Stroke::new(1.0, palette.hairline),
            );

            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(pad_x as i8, 0))
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = item_gap;
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = item_gap;

                            ui.add_enabled_ui(can_leave, |ui| {
                                let devices_btn = theme::secondary_button_sized(
                                    ui,
                                    "Devices",
                                    egui::vec2(0.0, theme::COMPACT_CONTROL_HEIGHT),
                                )
                                .on_disabled_hover_text(
                                    "Stop the device first to go back to Devices.",
                                );
                                #[cfg(test)]
                                {
                                    devices_rect = devices_btn.rect;
                                }
                                if devices_btn.clicked() {
                                    go_devices = true;
                                }
                            });

                            let toggle_label = panel_toggle_label(*panel_side);
                            let toggle_icon = match shown_side {
                                PanelSide::Left => Icon::PanelLeft,
                                PanelSide::Right | PanelSide::Hidden => Icon::PanelRight,
                            };
                            let toggle_btn = theme::icon_button(
                                ui,
                                theme::ButtonKind::Secondary,
                                "",
                                toggle_label,
                                egui::vec2(
                                    theme::COMPACT_CONTROL_HEIGHT,
                                    theme::COMPACT_CONTROL_HEIGHT,
                                ),
                                14.0,
                                |painter, rect, color| {
                                    icons::paint_icon(painter, rect, toggle_icon, color);
                                },
                            )
                            .on_hover_text(toggle_label);
                            #[cfg(test)]
                            {
                                panel_toggle_rect = toggle_btn.rect;
                            }
                            if toggle_btn.clicked() {
                                *panel_side = panel_side.toggled(*shown_side);
                            }

                            let remote_label = format!("Remote: {}", panel_side.as_str());
                            if theme::secondary_button_sized(
                                ui,
                                &remote_label,
                                egui::vec2(0.0, theme::COMPACT_CONTROL_HEIGHT),
                            )
                            .clicked()
                            {
                                *panel_side = panel_side.next();
                            }

                            theme::theme_toggle_icon_button(ui);

                            if let Some(view) = view {
                                let clock_text = match (
                                    view.runtime_secs,
                                    view.max_runtime_secs
                                        .and_then(|secs| u64::try_from(secs).ok()),
                                ) {
                                    (Some(runtime), Some(max_runtime)) => Some(format!(
                                        "{} / {}",
                                        format_clock(runtime),
                                        format_clock(max_runtime)
                                    )),
                                    _ => None,
                                };
                                let cost_text = view.cost_usd.map(format_cost);

                                if clock_text.is_some() || cost_text.is_some() {
                                    theme::vertical_hairline(ui, 18.0);
                                }
                                if let Some(cost) = cost_text {
                                    let _cost_resp = theme::mono_status_pill(
                                        ui,
                                        theme::StatusTone::Accent,
                                        &cost,
                                        false,
                                    );
                                    #[cfg(test)]
                                    {
                                        cost_rect = _cost_resp.rect;
                                    }
                                }
                                if let Some(clock) = clock_text {
                                    let _clock_resp = ui.label(
                                        egui::RichText::new(clock)
                                            .font(egui::FontId::new(
                                                theme::FONT_SIZE_MONOSPACE,
                                                egui::FontFamily::Monospace,
                                            ))
                                            .color(palette.text_secondary),
                                    );
                                    #[cfg(test)]
                                    {
                                        clock_rect = _clock_resp.rect;
                                    }
                                }
                            }

                            let left_rect = ui.available_rect_before_wrap();
                            let left_size =
                                egui::vec2(left_rect.width().max(0.0), left_rect.height().max(0.0));
                            let _left_end = ui
                                .allocate_ui_with_layout(
                                    left_size,
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                                        ui.spacing_mut().item_spacing.x = item_gap;
                                        draw_status_left_group(ui, view, facts, compact, item_gap)
                                    },
                                )
                                .inner;
                            #[cfg(test)]
                            {
                                left_max_x = _left_end;
                            }
                        });
                    });
                });
        });

    StatusBarOutput {
        go_devices,
        #[cfg(test)]
        clock_rect,
        #[cfg(test)]
        cost_rect,
        #[cfg(test)]
        left_max_x,
        #[cfg(test)]
        devices_rect,
        #[cfg(test)]
        panel_toggle_rect,
    }
}

struct HudOverlayOutput {
    dismiss_warning: bool,
    #[cfg(test)]
    warning_rect: Option<egui::Rect>,
    #[cfg(test)]
    warning_text_rect: Option<egui::Rect>,
    #[cfg(test)]
    hide_rect: Option<egui::Rect>,
    #[cfg(test)]
    toast_rect: Option<egui::Rect>,
}

fn draw_viewer_hud_overlays_in(
    ui: &mut egui::Ui,
    viewport_rect: egui::Rect,
    compact: bool,
    show_warning: Option<&str>,
    toast: Option<(&str, bool)>,
) -> HudOverlayOutput {
    let mut output = HudOverlayOutput {
        dismiss_warning: false,
        #[cfg(test)]
        warning_rect: None,
        #[cfg(test)]
        warning_text_rect: None,
        #[cfg(test)]
        hide_rect: None,
        #[cfg(test)]
        toast_rect: None,
    };

    if show_warning.is_none() && toast.is_none() {
        return output;
    }

    let margin = if compact {
        theme::SPACE_2
    } else {
        theme::SPACE_3
    };
    let max_banner_w = (viewport_rect.width() - margin * 2.0).clamp(0.0, 560.0);
    if max_banner_w < 120.0 || viewport_rect.height() < 48.0 {
        return output;
    }

    let palette = theme::palette_for(ui.ctx());
    let pad_x = theme::SPACE_3;
    let pad_y = theme::SPACE_2;
    let mut warning_bottom = viewport_rect.min.y;

    if let Some(warning) = show_warning {
        let max_inner_w = (max_banner_w - pad_x * 2.0).max(0.0);
        let hide_h = 24.0;
        let hide_w = 56.0_f32
            .min((max_inner_w - theme::SPACE_2) * 0.45)
            .max(48.0)
            .min(max_inner_w);
        let gap = if max_inner_w > hide_w + theme::SPACE_3 {
            theme::SPACE_3
        } else {
            theme::SPACE_2
        };
        let max_text_w = (max_inner_w - hide_w - gap).max(16.0);
        let text_galley = ui.painter().layout(
            warning.to_owned(),
            theme::medium_font(12.5),
            palette.hud_warning_fg,
            max_text_w,
        );
        let text_w = text_galley.size().x.min(max_text_w);
        let text_h = text_galley.size().y;
        let row_h = text_h.max(hide_h);
        let banner_w = (text_w + gap + hide_w + pad_x * 2.0).min(max_banner_w);
        let banner_h = row_h + pad_y * 2.0;
        let warn_rect = egui::Rect::from_min_size(
            egui::pos2(
                viewport_rect.center().x - banner_w * 0.5,
                viewport_rect.min.y + margin,
            ),
            egui::vec2(banner_w, banner_h),
        );
        warning_bottom = warn_rect.max.y;

        let clip = viewport_rect.intersect(ui.clip_rect());
        let painter = ui.painter().with_clip_rect(clip);
        painter.rect(
            warn_rect,
            egui::CornerRadius::same(theme::RADIUS_CARD),
            palette.hud_warning_bg,
            egui::Stroke::NONE,
            egui::StrokeKind::Inside,
        );
        let text_rect = egui::Rect::from_min_size(
            egui::pos2(warn_rect.min.x + pad_x, warn_rect.center().y - text_h * 0.5),
            egui::vec2(text_w, text_h),
        );
        painter.galley(text_rect.min, text_galley, palette.hud_warning_fg);
        ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
            ui.set_clip_rect(clip);
            let resp = ui.allocate_rect(text_rect, egui::Sense::hover());
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), warning)
            });
        });

        let hide_slot = egui::Rect::from_min_size(
            egui::pos2(
                warn_rect.max.x - pad_x - hide_w,
                warn_rect.center().y - hide_h * 0.5,
            ),
            egui::vec2(hide_w, hide_h),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(hide_slot), |ui| {
            ui.set_clip_rect(clip);
            let btn = theme::hud_warning_dismiss_button(ui, "Hide", egui::vec2(hide_w, hide_h));
            if btn.clicked() {
                output.dismiss_warning = true;
            }
            #[cfg(test)]
            {
                output.hide_rect = Some(btn.rect);
            }
        });

        #[cfg(test)]
        {
            output.warning_rect = Some(warn_rect);
            output.warning_text_rect = Some(text_rect);
        }
    }

    if let Some((text, is_error)) = toast {
        let (fill, border, text_color) = if is_error {
            (palette.danger_bg, palette.danger_border, palette.danger_fg)
        } else {
            (
                palette.card_bg,
                palette.hairline_solid,
                palette.text_primary,
            )
        };
        let max_inner_w = (max_banner_w - pad_x * 2.0).max(40.0);
        let toast_galley = ui.painter().layout(
            text.to_owned(),
            theme::medium_font(12.5),
            text_color,
            max_inner_w,
        );
        let text_w = toast_galley.size().x.min(max_inner_w);
        let text_h = toast_galley.size().y;
        let toast_w = (text_w + pad_x * 2.0).min(max_banner_w);
        let toast_h = text_h + pad_y * 2.0;
        let min_top = if show_warning.is_some() {
            warning_bottom + theme::SPACE_2
        } else {
            viewport_rect.min.y + margin
        };
        let desired_top = (viewport_rect.max.y - margin - toast_h).max(min_top);
        let toast_rect = egui::Rect::from_min_size(
            egui::pos2(viewport_rect.center().x - toast_w * 0.5, desired_top),
            egui::vec2(toast_w, toast_h),
        );
        let clip = viewport_rect.intersect(ui.clip_rect());
        let painter = ui.painter().with_clip_rect(clip);
        painter.rect(
            toast_rect,
            egui::CornerRadius::same(theme::RADIUS_CARD),
            fill,
            egui::Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let text_pos = egui::pos2(
            toast_rect.min.x + pad_x,
            toast_rect.center().y - text_h * 0.5,
        );
        painter.galley(text_pos, toast_galley, text_color);
        let toast_text_rect = egui::Rect::from_min_size(text_pos, egui::vec2(text_w, text_h));
        ui.scope_builder(egui::UiBuilder::new().max_rect(toast_text_rect), |ui| {
            ui.set_clip_rect(clip);
            let resp = ui.allocate_rect(toast_text_rect, egui::Sense::hover());
            resp.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text)
            });
        });

        #[cfg(test)]
        {
            output.toast_rect = Some(toast_rect);
        }
    }

    output
}

fn draw_status_left_group(
    ui: &mut egui::Ui,
    view: Option<&SessionView>,
    facts: Option<&DeviceFacts>,
    compact: bool,
    item_gap: f32,
) -> f32 {
    let palette = theme::palette_for(ui.ctx());
    let avail = ui.available_width().max(0.0);
    if avail < 10.0 {
        return ui.cursor().min.x;
    }

    let Some(view) = view else {
        let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 16.0), egui::Sense::hover());
        icons::paint_status_dot(
            ui.painter(),
            dot_rect.center(),
            3.5,
            theme::StatusTone::Warning.foreground(palette),
        );
        let rem = ui.available_width().max(0.0);
        let mut last_x = dot_rect.max.x;
        if rem >= 24.0 {
            let label = ui
                .allocate_ui_with_layout(
                    egui::vec2(rem, 20.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new("The session opens.")
                                    .font(theme::medium_font(13.0))
                                    .color(palette.text_primary),
                            )
                            .truncate(),
                        )
                    },
                )
                .inner;
            last_x = last_x.max(label.rect.max.x);
        }
        return last_x;
    };

    let full_status = status_line(view, facts);
    let tone = session_state_tone(&view.state);

    let (dot_rect, dot_response) =
        ui.allocate_exact_size(egui::vec2(10.0, 16.0), egui::Sense::hover());
    icons::paint_status_dot(
        ui.painter(),
        dot_rect.center(),
        3.5,
        tone.foreground(palette),
    );
    dot_response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, full_status.as_str()));
    dot_response.on_hover_text(&full_status);
    let mut last_x = dot_rect.max.x;

    let rem = ui.available_width().max(0.0);
    let device_name = facts
        .map(|item| item.name.as_str())
        .filter(|text| !text.is_empty())
        .unwrap_or(view.device_name.as_str());
    let type_chip = (!compact)
        .then(|| {
            facts
                .map(|item| item.device_type.as_str())
                .filter(|text| !text.is_empty())
                .map(str::to_uppercase)
        })
        .flatten();
    let firmware_chip = (!compact)
        .then(|| {
            facts
                .and_then(|item| item.firmware.as_deref())
                .filter(|text| !text.is_empty())
        })
        .flatten();
    let state_text = state_label(&view.state);

    let state_w = ui
        .painter()
        .layout_no_wrap(
            state_text.to_owned(),
            theme::medium_font(theme::FONT_SIZE_SMALL),
            palette.text_primary,
        )
        .size()
        .x
        + theme::SPACE_2 * 2.0;
    let type_w = type_chip.as_deref().map_or(0.0, |text| {
        ui.painter()
            .layout_no_wrap(
                text.to_owned(),
                theme::medium_font(theme::FONT_SIZE_SMALL),
                palette.text_secondary,
            )
            .size()
            .x
            + 12.0
    });
    let fw_w = firmware_chip.map_or(0.0, |text| {
        ui.painter()
            .layout_no_wrap(
                text.to_owned(),
                egui::FontId::new(theme::FONT_SIZE_SMALL, egui::FontFamily::Monospace),
                palette.text_secondary,
            )
            .size()
            .x
            + 12.0
    });
    let name_font = theme::semibold_font(13.0);
    let natural_name_w = if device_name.is_empty() {
        0.0
    } else {
        ui.painter()
            .layout_no_wrap(
                device_name.to_owned(),
                name_font.clone(),
                palette.text_primary,
            )
            .size()
            .x
    };

    let show_state = rem >= state_w;
    let mut fixed_w = if show_state { state_w } else { 0.0 };
    let min_name_w = natural_name_w.min(56.0);
    let min_name_need = if min_name_w > 0.0 {
        min_name_w + if show_state { item_gap } else { 0.0 }
    } else {
        0.0
    };

    let show_type = type_w > 0.0 && fixed_w + item_gap + type_w + min_name_need <= rem;
    if show_type {
        fixed_w += type_w + item_gap;
    }
    let show_fw = fw_w > 0.0 && fixed_w + item_gap + fw_w + min_name_need <= rem;
    if show_fw {
        fixed_w += fw_w + item_gap;
    }

    let video_text = (!compact).then(|| video_label(&view.video));
    let video_font = egui::FontId::new(12.5, egui::FontFamily::Proportional);
    let video_nat_w = video_text.as_deref().map_or(0.0, |text| {
        ui.painter()
            .layout_no_wrap(text.to_owned(), video_font.clone(), palette.text_secondary)
            .size()
            .x
    });
    let desired_video_w = video_nat_w.min(130.0);
    let video_reserve =
        if desired_video_w > 0.0 && fixed_w + item_gap + desired_video_w + min_name_need <= rem {
            desired_video_w + item_gap
        } else {
            0.0
        };

    let name_gap = if show_state || show_type || show_fw {
        item_gap
    } else {
        0.0
    };
    let max_name_w = (rem - fixed_w - video_reserve - name_gap).max(0.0);
    if !device_name.is_empty() && max_name_w >= 24.0 {
        let name_rich = egui::RichText::new(device_name)
            .font(name_font)
            .color(palette.text_primary);
        let resp = if natural_name_w <= max_name_w {
            ui.label(name_rich).on_hover_text(&full_status)
        } else {
            ui.allocate_ui_with_layout(
                egui::vec2(max_name_w, 20.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.add(egui::Label::new(name_rich).truncate())
                        .on_hover_text(&full_status)
                },
            )
            .inner
        };
        last_x = last_x.max(resp.rect.max.x);
    }

    if show_type && let Some(kind) = type_chip.as_deref() {
        last_x = last_x.max(theme::chip_badge(ui, kind, false).rect.max.x);
    }
    if show_fw && let Some(fw) = firmware_chip {
        last_x = last_x.max(theme::chip_badge(ui, fw, true).rect.max.x);
    }
    if show_state {
        let pill = theme::status_pill(ui, tone, state_text, false).on_hover_text(&full_status);
        last_x = last_x.max(pill.rect.max.x);
    }

    if let Some(text) = video_text {
        let video_avail = ui.available_width().max(0.0);
        if video_avail >= 36.0 {
            let video_rich = egui::RichText::new(text)
                .font(video_font)
                .color(palette.text_secondary);
            let resp = ui
                .allocate_ui_with_layout(
                    egui::vec2(video_avail, 20.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(egui::Label::new(video_rich).truncate())
                            .on_hover_text(&full_status)
                    },
                )
                .inner;
            last_x = last_x.max(resp.rect.max.x);
        }
    }

    last_x
}

#[allow(clippy::too_many_arguments)]
fn draw_video_placeholder_card(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    compact: bool,
    show_spinner: bool,
    title: &str,
    detail: &str,
    extra: Option<&str>,
    help: Option<&str>,
) -> Option<egui::Rect> {
    let palette = theme::palette_for(ui.ctx());
    let margin_x = if compact {
        theme::SPACE_4
    } else {
        theme::SPACE_6
    };
    let card_w = (rect.width() - margin_x * 2.0).clamp(0.0, 420.0);
    if card_w < 80.0 || rect.height() < 60.0 {
        return None;
    }
    let card_pad = if compact {
        theme::SPACE_4
    } else {
        theme::SPACE_5
    };
    let inner_w = (card_w - card_pad * 2.0).max(40.0);

    let painter = ui.painter();
    let title_galley = painter.layout(
        title.to_owned(),
        theme::semibold_font(theme::FONT_SIZE_SUBHEADING),
        palette.video_text_primary,
        inner_w,
    );
    let detail_galley = (!detail.is_empty()).then(|| {
        painter.layout(
            detail.to_owned(),
            egui::FontId::new(theme::FONT_SIZE_BODY, egui::FontFamily::Proportional),
            palette.video_text_secondary,
            inner_w,
        )
    });
    let extra_galley = extra.map(|text| {
        painter.layout(
            text.to_owned(),
            egui::FontId::new(theme::FONT_SIZE_MONOSPACE, egui::FontFamily::Monospace),
            palette.video_text_secondary,
            inner_w,
        )
    });
    let help_galley = help.map(|text| {
        painter.layout(
            text.to_owned(),
            egui::FontId::new(11.5, egui::FontFamily::Proportional),
            palette.video_text_muted,
            inner_w,
        )
    });

    let spinner_size = 22.0;
    let mut content_h = title_galley.size().y;
    if show_spinner {
        content_h += spinner_size + theme::SPACE_3;
    }
    if let Some(g) = &detail_galley {
        content_h += theme::SPACE_2 + g.size().y;
    }
    if let Some(g) = &extra_galley {
        content_h += theme::SPACE_2 + g.size().y;
    }
    if let Some(g) = &help_galley {
        content_h += theme::SPACE_3 + 1.0 + theme::SPACE_3 + g.size().y;
    }

    let card_h = content_h + card_pad * 2.0;
    let top_y = (rect.center().y - card_h * 0.5).max(rect.min.y + theme::SPACE_3);
    let card_rect = egui::Rect::from_min_size(
        egui::pos2(rect.center().x - card_w * 0.5, top_y),
        egui::vec2(card_w, card_h),
    );

    ui.painter().rect(
        card_rect,
        egui::CornerRadius::same(theme::RADIUS_CARD),
        palette.video_card_bg,
        egui::Stroke::new(1.0, palette.video_bezel),
        egui::StrokeKind::Inside,
    );

    let inner_rect = card_rect.shrink(card_pad);
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.set_max_width(inner_w);
            if show_spinner {
                ui.add(
                    egui::Spinner::new()
                        .size(spinner_size)
                        .color(palette.video_accent),
                );
                ui.add_space(theme::SPACE_3);
            }
            ui.add(
                egui::Label::new(
                    egui::RichText::new(title)
                        .font(theme::semibold_font(theme::FONT_SIZE_SUBHEADING))
                        .color(palette.video_text_primary),
                )
                .wrap(),
            );
            if !detail.is_empty() {
                ui.add_space(theme::SPACE_2);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(detail)
                            .font(egui::FontId::new(
                                theme::FONT_SIZE_BODY,
                                egui::FontFamily::Proportional,
                            ))
                            .color(palette.video_text_secondary),
                    )
                    .wrap(),
                );
            }
            if let Some(extra_text) = extra {
                ui.add_space(theme::SPACE_2);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(extra_text)
                            .font(egui::FontId::new(
                                theme::FONT_SIZE_MONOSPACE,
                                egui::FontFamily::Monospace,
                            ))
                            .color(palette.video_text_secondary),
                    )
                    .wrap(),
                );
            }
            if let Some(help_text) = help {
                ui.add_space(theme::SPACE_3);
                let (line_rect, _) =
                    ui.allocate_exact_size(egui::vec2(inner_w, 1.0), egui::Sense::hover());
                let line_y = ui.painter().round_to_pixel_center(line_rect.center().y);
                ui.painter().hline(
                    line_rect.x_range(),
                    line_y,
                    egui::Stroke::new(1.0, palette.video_bezel),
                );
                ui.add_space(theme::SPACE_3);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(help_text)
                            .font(egui::FontId::new(11.5, egui::FontFamily::Proportional))
                            .color(palette.video_text_muted),
                    )
                    .wrap(),
                );
            }
        });
    });

    Some(card_rect)
}

fn draw_drop_overlay(ui: &mut egui::Ui, rect: egui::Rect, compact: bool) -> Option<egui::Rect> {
    let palette = theme::palette_for(ui.ctx());
    ui.painter()
        .rect_filled(rect, 0.0, palette.drop_overlay_scrim);

    let inset = if compact {
        theme::SPACE_3
    } else {
        theme::SPACE_5
    };
    let frame_rect = rect.shrink(inset);
    if frame_rect.is_positive() {
        ui.painter().rect_stroke(
            frame_rect,
            egui::CornerRadius::same(theme::RADIUS_CARD),
            egui::Stroke::new(1.5, palette.video_accent),
            egui::StrokeKind::Inside,
        );
    }

    let card_w = (rect.width() - inset * 2.0 - theme::SPACE_4 * 2.0).clamp(0.0, 360.0);
    if card_w < 80.0 || rect.height() < 80.0 {
        return None;
    }
    let card_pad = theme::SPACE_5;
    let inner_w = (card_w - card_pad * 2.0).max(40.0);
    let title_h = ui
        .painter()
        .layout(
            String::from("Drop the .zip file to install it"),
            theme::semibold_font(theme::FONT_SIZE_SUBHEADING),
            palette.video_text_primary,
            inner_w,
        )
        .size()
        .y;
    let detail_h = ui
        .painter()
        .layout(
            String::from("Release the file to sideload the app."),
            egui::FontId::new(12.5, egui::FontFamily::Proportional),
            palette.video_text_secondary,
            inner_w,
        )
        .size()
        .y;

    let icon_side = 28.0;
    let content_h = icon_side + theme::SPACE_3 + title_h + theme::SPACE_2 + detail_h;
    let card_h = content_h + card_pad * 2.0;
    let top_y = (rect.center().y - card_h * 0.5).max(rect.min.y + theme::SPACE_2);
    let card_rect = egui::Rect::from_min_size(
        egui::pos2(rect.center().x - card_w * 0.5, top_y),
        egui::vec2(card_w, card_h),
    );

    ui.painter().rect(
        card_rect,
        egui::CornerRadius::same(theme::RADIUS_CARD),
        palette.video_card_bg,
        egui::Stroke::new(1.0, palette.video_accent),
        egui::StrokeKind::Inside,
    );

    let inner_rect = card_rect.shrink(card_pad);
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
            ui.set_max_width(inner_w);
            let (icon_rect, _) =
                ui.allocate_exact_size(egui::Vec2::splat(icon_side), egui::Sense::hover());
            icons::paint_icon(
                ui.painter(),
                icon_rect,
                Icon::Sideload,
                palette.video_accent,
            );
            ui.add_space(theme::SPACE_3);
            ui.add(
                egui::Label::new(
                    egui::RichText::new("Drop the .zip file to install it")
                        .font(theme::semibold_font(theme::FONT_SIZE_SUBHEADING))
                        .color(palette.video_text_primary),
                )
                .wrap(),
            );
            ui.add_space(theme::SPACE_2);
            ui.add(
                egui::Label::new(
                    egui::RichText::new("Release the file to sideload the app.")
                        .font(egui::FontId::new(12.5, egui::FontFamily::Proportional))
                        .color(palette.video_text_secondary),
                )
                .wrap(),
            );
        });
    });

    Some(card_rect)
}

fn color_image_to_rgba(image: &egui::ColorImage) -> RgbaImage {
    let [width, height] = image.resolution();
    let pixels = image.pixels();
    let mut data = Vec::with_capacity(pixels.len().saturating_mul(4));
    for color in pixels {
        data.extend_from_slice(&[color.r(), color.g(), color.b(), color.a()]);
    }
    RgbaImage {
        width: u32::try_from(width).unwrap_or(0),
        height: u32::try_from(height).unwrap_or(0),
        data,
    }
}

fn first_zip_path<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Option<PathBuf> {
    paths
        .into_iter()
        .find(|path| {
            path.extension()
                .and_then(OsStr::to_str)
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        })
        .map(Path::to_path_buf)
}

fn window_title(device_name: Option<&str>) -> String {
    match device_name.filter(|name| !name.is_empty()) {
        Some(name) => format!("{BASE_TITLE} - {name}"),
        None => String::from(BASE_TITLE),
    }
}

fn sideload_message(view: &SideloadView) -> String {
    match view.outcome {
        SideloadResult::Installed => String::from("Installed the developer app."),
        SideloadResult::Identical => String::from("The developer app is identical."),
        SideloadResult::Deleted => String::from("Removed the developer app."),
    }
}

fn panel_action_label(action: PanelAction) -> &'static str {
    match action {
        PanelAction::Sideload => "Sideload",
        PanelAction::Snapshot => "Snapshot",
        PanelAction::Still => "Still",
        PanelAction::Stop => "Stop",
    }
}

#[derive(Default, Clone, Copy)]
struct ViewerButtons {
    pointer: Option<RemoteButton>,
    activated: Option<RemoteButton>,
}

struct RemoteKeyResult {
    pointer_down: bool,
    activated: bool,
    #[cfg(test)]
    rect: egui::Rect,
}

struct InspectorOutput {
    pointer_button: Option<RemoteButton>,
    activated_button: Option<RemoteButton>,
    panel_action: Option<PanelAction>,
    #[cfg(test)]
    panel_rect: egui::Rect,
    #[cfg(test)]
    up_rect: egui::Rect,
    #[cfg(test)]
    sideload_rect: egui::Rect,
    #[cfg(test)]
    snapshot_rect: egui::Rect,
    #[cfg(test)]
    still_rect: egui::Rect,
    #[cfg(test)]
    stop_rect: egui::Rect,
}

#[allow(clippy::too_many_arguments)]
fn draw_viewer_inspector_panel(
    ui: &mut egui::Ui,
    panel_side: PanelSide,
    view: Option<&SessionView>,
    viewport_width: f32,
    is_end: bool,
    audio_state: &OutputState,
    audio_control: &AudioControl,
) -> InspectorOutput {
    let mut pointer_button: Option<RemoteButton> = None;
    let mut activated_button: Option<RemoteButton> = None;
    let mut panel_action: Option<PanelAction> = None;
    #[cfg(test)]
    let mut up_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut sideload_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut snapshot_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut still_rect = egui::Rect::NOTHING;
    #[cfg(test)]
    let mut stop_rect = egui::Rect::NOTHING;

    let compact = is_compact_width(viewport_width);
    let panel_w = inspector_width(viewport_width);
    let pad_x = if compact {
        theme::SPACE_3
    } else {
        theme::SPACE_4
    };
    let pad_y = if compact {
        theme::SPACE_3
    } else {
        theme::SPACE_4
    };
    let palette = theme::palette_for(ui.ctx());
    let panel = match panel_side {
        PanelSide::Left => egui::Panel::left("rv-remote-panel"),
        PanelSide::Right => egui::Panel::right("rv-remote-panel"),
        PanelSide::Hidden => unreachable!(),
    };
    let enabled = view.is_some() && !is_end;
    let mac = cfg!(target_os = "macos");

    let _panel_resp = panel
        .resizable(false)
        .show_separator_line(false)
        .exact_size(panel_w)
        .frame(egui::Frame::NONE.fill(palette.panel_bg))
        .show(ui, |ui| {
            let panel_rect = ui.max_rect();
            let edge_x = match panel_side {
                PanelSide::Right => panel_rect.min.x + 0.5,
                PanelSide::Left => panel_rect.max.x - 0.5,
                PanelSide::Hidden => unreachable!(),
            };
            let edge_x = ui.painter().round_to_pixel_center(edge_x);
            ui.painter().vline(
                edge_x,
                panel_rect.y_range(),
                egui::Stroke::new(1.0, palette.hairline),
            );

            let panel_h = ui.available_height();
            egui::ScrollArea::vertical()
                .id_salt("rv-remote-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::NONE
                        .inner_margin(egui::Margin::symmetric(pad_x as i8, 0))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let content_w = ui.available_width();
                            let top_y = ui.cursor().top();

                            ui.add_space(pad_y);
                            ui.scope(|ui| {
                                ui.spacing_mut().interact_size.y = 18.0;
                                ui.horizontal(|ui| {
                                    theme::section_header(ui, "REMOTE");
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            theme::keyboard_hint_icon(ui, HELP_TEXT);
                                        },
                                    );
                                });
                            });
                            ui.add_space(theme::SPACE_2);

                            ui.add_enabled_ui(enabled, |ui| {
                                // Utility row: circular crimson Power on left, Back and Home on right.
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                                    let power = draw_remote_key(
                                        ui,
                                        view,
                                        RemoteButton::Power,
                                        theme::ButtonKind::Danger,
                                        theme::RADIUS_PILL,
                                        "",
                                        egui::vec2(32.0, 32.0),
                                        Some((Icon::Power, 15.0)),
                                        mac,
                                    );
                                    if power.pointer_down {
                                        pointer_button = Some(RemoteButton::Power);
                                    }
                                    if power.activated {
                                        activated_button = Some(RemoteButton::Power);
                                    }
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                                            let home = draw_remote_key(
                                                ui,
                                                view,
                                                RemoteButton::Home,
                                                theme::ButtonKind::Secondary,
                                                theme::RADIUS_CONTROL,
                                                "",
                                                egui::vec2(32.0, 32.0),
                                                Some((Icon::Home, 15.0)),
                                                mac,
                                            );
                                            if home.pointer_down {
                                                pointer_button = Some(RemoteButton::Home);
                                            }
                                            if home.activated {
                                                activated_button = Some(RemoteButton::Home);
                                            }
                                            let back_w = if compact { 68.0 } else { 76.0 };
                                            let back = draw_remote_key(
                                                ui,
                                                view,
                                                RemoteButton::Back,
                                                theme::ButtonKind::Secondary,
                                                theme::RADIUS_CONTROL,
                                                "Back",
                                                egui::vec2(back_w, 32.0),
                                                Some((Icon::Back, 14.0)),
                                                mac,
                                            );
                                            if back.pointer_down {
                                                pointer_button = Some(RemoteButton::Back);
                                            }
                                            if back.activated {
                                                activated_button = Some(RemoteButton::Back);
                                            }
                                        },
                                    );
                                });

                                ui.add_space(theme::SPACE_3);

                                // Centered recessed squircle D-pad well.
                                let key_size = if compact {
                                    egui::vec2(38.0, 32.0)
                                } else {
                                    egui::vec2(42.0, 36.0)
                                };
                                let dpad_gap = if compact { 6.0 } else { theme::SPACE_2 };
                                let well_pad = if compact {
                                    theme::SPACE_2
                                } else {
                                    theme::SPACE_3
                                };
                                let well_w = key_size.x * 3.0 + dpad_gap * 2.0 + well_pad * 2.0;
                                let side_pad = ((content_w - well_w) * 0.5).max(0.0);

                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.add_space(side_pad);
                                    theme::recessed_well_frame(ui.ctx(), well_pad as i8).show(
                                        ui,
                                        |ui| {
                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing =
                                                    egui::vec2(dpad_gap, 0.0);
                                                ui.horizontal(|ui| {
                                                    ui.add_space(key_size.x + dpad_gap);
                                                    let up = draw_remote_key(
                                                        ui,
                                                        view,
                                                        RemoteButton::Up,
                                                        theme::ButtonKind::Secondary,
                                                        theme::RADIUS_CONTROL,
                                                        "",
                                                        key_size,
                                                        Some((Icon::Up, 15.0)),
                                                        mac,
                                                    );
                                                    #[cfg(test)]
                                                    {
                                                        up_rect = up.rect;
                                                    }
                                                    if up.pointer_down {
                                                        pointer_button = Some(RemoteButton::Up);
                                                    }
                                                    if up.activated {
                                                        activated_button = Some(RemoteButton::Up);
                                                    }
                                                });
                                                ui.add_space(dpad_gap);
                                                ui.horizontal(|ui| {
                                                    let left = draw_remote_key(
                                                        ui,
                                                        view,
                                                        RemoteButton::Left,
                                                        theme::ButtonKind::Secondary,
                                                        theme::RADIUS_CONTROL,
                                                        "",
                                                        key_size,
                                                        Some((Icon::Left, 15.0)),
                                                        mac,
                                                    );
                                                    if left.pointer_down {
                                                        pointer_button = Some(RemoteButton::Left);
                                                    }
                                                    if left.activated {
                                                        activated_button = Some(RemoteButton::Left);
                                                    }
                                                    let select = draw_remote_key(
                                                        ui,
                                                        view,
                                                        RemoteButton::Select,
                                                        theme::ButtonKind::Primary,
                                                        theme::RADIUS_CONTROL,
                                                        "OK",
                                                        key_size,
                                                        None,
                                                        mac,
                                                    );
                                                    if select.pointer_down {
                                                        pointer_button = Some(RemoteButton::Select);
                                                    }
                                                    if select.activated {
                                                        activated_button =
                                                            Some(RemoteButton::Select);
                                                    }
                                                    let right = draw_remote_key(
                                                        ui,
                                                        view,
                                                        RemoteButton::Right,
                                                        theme::ButtonKind::Secondary,
                                                        theme::RADIUS_CONTROL,
                                                        "",
                                                        key_size,
                                                        Some((Icon::Right, 15.0)),
                                                        mac,
                                                    );
                                                    if right.pointer_down {
                                                        pointer_button = Some(RemoteButton::Right);
                                                    }
                                                    if right.activated {
                                                        activated_button =
                                                            Some(RemoteButton::Right);
                                                    }
                                                });
                                                ui.add_space(dpad_gap);
                                                ui.horizontal(|ui| {
                                                    ui.add_space(key_size.x + dpad_gap);
                                                    let down = draw_remote_key(
                                                        ui,
                                                        view,
                                                        RemoteButton::Down,
                                                        theme::ButtonKind::Secondary,
                                                        theme::RADIUS_CONTROL,
                                                        "",
                                                        key_size,
                                                        Some((Icon::Down, 15.0)),
                                                        mac,
                                                    );
                                                    if down.pointer_down {
                                                        pointer_button = Some(RemoteButton::Down);
                                                    }
                                                    if down.activated {
                                                        activated_button = Some(RemoteButton::Down);
                                                    }
                                                });
                                            });
                                        },
                                    );
                                });

                                ui.add_space(theme::SPACE_3);

                                // Replay / Info, media transport, and volume rows.
                                let row_h = if compact { 28.0 } else { 30.0 };
                                let row1 = draw_remote_icon_row(
                                    ui,
                                    view,
                                    &[RemoteButton::InstantReplay, RemoteButton::Info],
                                    content_w,
                                    row_h,
                                    15.0,
                                    mac,
                                );
                                if let Some(btn) = row1.pointer {
                                    pointer_button = Some(btn);
                                }
                                if let Some(btn) = row1.activated {
                                    activated_button = Some(btn);
                                }
                                ui.add_space(theme::SPACE_2);
                                let row2 = draw_remote_icon_row(
                                    ui,
                                    view,
                                    &[RemoteButton::Rev, RemoteButton::Play, RemoteButton::Fwd],
                                    content_w,
                                    row_h,
                                    14.0,
                                    mac,
                                );
                                if let Some(btn) = row2.pointer {
                                    pointer_button = Some(btn);
                                }
                                if let Some(btn) = row2.activated {
                                    activated_button = Some(btn);
                                }
                                ui.add_space(theme::SPACE_2);
                                let row3 = draw_remote_icon_row(
                                    ui,
                                    view,
                                    &[
                                        RemoteButton::VolumeDown,
                                        RemoteButton::VolumeMute,
                                        RemoteButton::VolumeUp,
                                    ],
                                    content_w,
                                    row_h,
                                    15.0,
                                    mac,
                                );
                                if let Some(btn) = row3.pointer {
                                    pointer_button = Some(btn);
                                }
                                if let Some(btn) = row3.activated {
                                    activated_button = Some(btn);
                                }

                                // WINDOW AUDIO section.
                                ui.add_space(theme::SPACE_4);
                                theme::hairline_separator(ui);
                                ui.add_space(theme::SPACE_4);
                                let audio_header = theme::section_header(ui, "WINDOW AUDIO");
                                ui.add_space(theme::SPACE_2);

                                let muted = audio_control.muted();
                                let row = sound_row(audio_state, muted);
                                let mut volume = audio_control.volume();
                                ui.add_enabled_ui(row.enabled, |ui| {
                                    let toggle = theme::sound_toggle_button(
                                        ui, !muted, row.label, content_w,
                                    )
                                    .on_hover_text(&row.hint)
                                    .on_disabled_hover_text(&row.hint);
                                    if toggle.clicked() {
                                        audio_control.toggle_muted();
                                    }
                                    ui.add_space(theme::SPACE_2);
                                    ui.horizontal(|ui| {
                                        let pct_w = 38.0;
                                        let slider_w =
                                            (content_w - pct_w - theme::SPACE_2).max(48.0);
                                        ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                                        ui.spacing_mut().slider_width = slider_w;
                                        let slider = theme::volume_slider(ui, &mut volume, 0..=100)
                                            .labelled_by(audio_header.id)
                                            .on_hover_text(&row.hint)
                                            .on_disabled_hover_text(&row.hint);
                                        if slider.changed() {
                                            audio_control.set_volume(volume);
                                        }
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(pct_w, 18.0),
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    egui::RichText::new(format!("{volume}%"))
                                                        .font(egui::FontId::new(
                                                            theme::FONT_SIZE_MONOSPACE,
                                                            egui::FontFamily::Monospace,
                                                        ))
                                                        .color(palette.text_secondary),
                                                );
                                            },
                                        );
                                    });
                                });

                                // SESSION section.
                                ui.add_space(theme::SPACE_4);
                                theme::hairline_separator(ui);
                                ui.add_space(theme::SPACE_4);
                                theme::section_header(ui, "SESSION");
                                ui.add_space(theme::SPACE_2);

                                let half_left = ((content_w - theme::SPACE_2) * 0.5).floor();
                                let half_right = (content_w - theme::SPACE_2 - half_left).max(48.0);
                                let pair_icon = if compact { 12.0 } else { 14.0 };
                                ui.scope(|ui| {
                                    if compact {
                                        ui.style_mut().text_styles.insert(
                                            egui::TextStyle::Button,
                                            theme::medium_font(12.0),
                                        );
                                    }
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                                        let sideload = theme::icon_button(
                                            ui,
                                            theme::ButtonKind::Secondary,
                                            panel_action_label(PanelAction::Sideload),
                                            panel_action_label(PanelAction::Sideload),
                                            egui::vec2(half_left, theme::CONTROL_HEIGHT),
                                            pair_icon,
                                            |painter, rect, color| {
                                                icons::paint_icon(
                                                    painter,
                                                    rect,
                                                    Icon::Sideload,
                                                    color,
                                                );
                                            },
                                        );
                                        #[cfg(test)]
                                        {
                                            sideload_rect = sideload.rect;
                                        }
                                        if sideload.clicked() {
                                            panel_action = Some(PanelAction::Sideload);
                                        }
                                        let snapshot = theme::icon_button(
                                            ui,
                                            theme::ButtonKind::Secondary,
                                            panel_action_label(PanelAction::Snapshot),
                                            panel_action_label(PanelAction::Snapshot),
                                            egui::vec2(half_right, theme::CONTROL_HEIGHT),
                                            pair_icon,
                                            |painter, rect, color| {
                                                icons::paint_icon(
                                                    painter,
                                                    rect,
                                                    Icon::Snapshot,
                                                    color,
                                                );
                                            },
                                        );
                                        #[cfg(test)]
                                        {
                                            snapshot_rect = snapshot.rect;
                                        }
                                        if snapshot.clicked() {
                                            panel_action = Some(PanelAction::Snapshot);
                                        }
                                    });
                                });
                                ui.add_space(theme::SPACE_2);
                                let still = theme::icon_button(
                                    ui,
                                    theme::ButtonKind::Secondary,
                                    panel_action_label(PanelAction::Still),
                                    panel_action_label(PanelAction::Still),
                                    egui::vec2(content_w, theme::CONTROL_HEIGHT),
                                    14.0,
                                    |painter, rect, color| {
                                        icons::paint_icon(painter, rect, Icon::Still, color);
                                    },
                                );
                                #[cfg(test)]
                                {
                                    still_rect = still.rect;
                                }
                                if still.clicked() {
                                    panel_action = Some(PanelAction::Still);
                                }

                                // Put the crimson Stop button at the bottom when tall, or scroll it below Still at 640x400.
                                let used_h = ui.cursor().top() - top_y;
                                let stop_h = 34.0;
                                let footer_h = 1.0 + theme::SPACE_3 + stop_h + pad_y;
                                let flex_gap =
                                    (panel_h - used_h - footer_h - 1.0).max(theme::SPACE_4);
                                ui.add_space(flex_gap);
                                theme::hairline_separator(ui);
                                ui.add_space(theme::SPACE_3);
                                let stop = theme::icon_button(
                                    ui,
                                    theme::ButtonKind::Danger,
                                    panel_action_label(PanelAction::Stop),
                                    panel_action_label(PanelAction::Stop),
                                    egui::vec2(content_w, stop_h),
                                    12.0,
                                    |painter, rect, color| {
                                        icons::paint_icon(painter, rect, Icon::Stop, color);
                                    },
                                );
                                #[cfg(test)]
                                {
                                    stop_rect = stop.rect;
                                }
                                if stop.clicked() {
                                    panel_action = Some(PanelAction::Stop);
                                }
                                ui.add_space(pad_y);
                            });
                        });
                });
        });

    InspectorOutput {
        pointer_button,
        activated_button,
        panel_action,
        #[cfg(test)]
        panel_rect: _panel_resp.response.rect,
        #[cfg(test)]
        up_rect,
        #[cfg(test)]
        sideload_rect,
        #[cfg(test)]
        snapshot_rect,
        #[cfg(test)]
        still_rect,
        #[cfg(test)]
        stop_rect,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_remote_key(
    ui: &mut egui::Ui,
    view: Option<&SessionView>,
    button: RemoteButton,
    kind: theme::ButtonKind,
    corner_radius: u8,
    label: &str,
    size: egui::Vec2,
    icon: Option<(Icon, f32)>,
    mac: bool,
) -> RemoteKeyResult {
    let held = view.is_some_and(|item| {
        let name = button.key_name();
        item.held_keys.iter().any(|held_key| held_key == name)
    });
    let hint = button.hint(mac);
    let response = theme::remote_key_button(
        ui,
        theme::RemoteKeyStyle {
            kind,
            corner_radius,
            label,
            accessible_label: button.label(),
            size,
            icon,
            held,
        },
    )
    .on_hover_text(&hint)
    .on_disabled_hover_text(hint);
    let enabled = ui.is_enabled();
    let primary_down = ui.input(|i| i.pointer.primary_down());
    RemoteKeyResult {
        pointer_down: enabled && response.is_pointer_button_down_on() && primary_down,
        activated: enabled && response.clicked(),
        #[cfg(test)]
        rect: response.rect,
    }
}

fn draw_remote_icon_row(
    ui: &mut egui::Ui,
    view: Option<&SessionView>,
    buttons: &[RemoteButton],
    row_width: f32,
    height: f32,
    icon_size: f32,
    mac: bool,
) -> ViewerButtons {
    if buttons.is_empty() {
        return ViewerButtons::default();
    }
    let gap = theme::SPACE_2;
    let count = buttons.len();
    let total_gap = gap * (count.saturating_sub(1) as f32);
    let col_w = ((row_width - total_gap) / count as f32).floor().max(24.0);
    let mut result = ViewerButtons::default();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (index, &button) in buttons.iter().enumerate() {
            let width = if index + 1 == count {
                (row_width - total_gap - col_w * (index as f32)).max(24.0)
            } else {
                col_w
            };
            let key = draw_remote_key(
                ui,
                view,
                button,
                theme::ButtonKind::Secondary,
                theme::RADIUS_CONTROL,
                "",
                egui::vec2(width, height),
                Some((Icon::from_remote_button(button), icon_size)),
                mac,
            );
            if key.pointer_down {
                result.pointer = Some(button);
            }
            if key.activated {
                result.activated = Some(button);
            }
        }
    });
    result
}

fn build_session_options(
    defaults: &SessionOptions,
    device: String,
    mode: OpenMode,
    start: StartOptions,
    allow_foreign: bool,
) -> SessionOptions {
    SessionOptions {
        device,
        mode,
        start,
        allow_foreign,
        keep_running: defaults.keep_running,
        idle_stop: defaults.idle_stop,
        video: defaults.video,
        first_actions: FirstActions::default(),
        log_sources: defaults.log_sources.clone(),
        log_capacity: defaults.log_capacity,
        timers: defaults.timers,
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use eframe::egui::{Color32, ColorImage};

    use super::{color_image_to_rgba, first_zip_path, window_title};

    #[test]
    fn color_image_to_rgba_copies_channels_in_order() {
        let pixels = vec![
            Color32::from_rgba_premultiplied(1, 2, 3, 4),
            Color32::from_rgba_premultiplied(10, 20, 30, 255),
        ];
        let image = ColorImage::new([2, 1], pixels);
        let rgba = color_image_to_rgba(&image);
        assert_eq!(rgba.width, 2);
        assert_eq!(rgba.height, 1);
        assert_eq!(rgba.data, vec![1, 2, 3, 4, 10, 20, 30, 255]);
    }

    #[test]
    fn first_zip_path_picks_first_zip_any_case() {
        let paths = [
            Path::new("/tmp/readme.txt"),
            Path::new("/tmp/app.ZIP"),
            Path::new("/tmp/second.zip"),
        ];
        assert_eq!(first_zip_path(paths), Some(PathBuf::from("/tmp/app.ZIP")));

        let no_zip = [Path::new("/tmp/a.txt"), Path::new("/tmp/b")];
        assert_eq!(first_zip_path(no_zip), None);
    }

    #[test]
    fn window_title_includes_non_empty_device_name() {
        assert_eq!(window_title(None), "Roku Vision");
        assert_eq!(window_title(Some("")), "Roku Vision");
        assert_eq!(
            window_title(Some("test-device")),
            "Roku Vision - test-device"
        );
    }

    #[test]
    fn viewer_inspector_keeps_exact_panel_width_scrolls_and_holds_keys() {
        use eframe::egui::{self, RawInput, Rect, pos2, vec2};
        use rv_engine::{RunClassView, SessionState, SessionView, VideoState};

        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        crate::theme::install(&ctx);

        let view = SessionView {
            device_id: 7,
            device_name: String::from("qa-player"),
            run_id: Some(42),
            class: Some(RunClassView::Owned),
            attached: false,
            keep_running: false,
            state: SessionState::Ready,
            video: VideoState::Live {
                transport: String::from("udp"),
            },
            max_runtime_secs: Some(3_600),
            runtime_secs: Some(60),
            remaining_secs: Some(3_540),
            cost_usd: Some(0.01),
            idle_stop_secs: None,
            idle_secs: 0,
            held_keys: vec![String::from("Up")],
            first_actions: Vec::new(),
            notices: Vec::new(),
        };
        let audio_state = crate::audio::OutputState::Playing {
            host: String::from("CoreAudio"),
            device: String::from("Default"),
            rate: 48_000,
            channels: 2,
            format: String::from("f32"),
        };
        let audio_control = crate::audio::AudioControl::new(false);

        for pref in [
            crate::theme::ThemePreference::Dark,
            crate::theme::ThemePreference::Light,
        ] {
            pref.apply(&ctx);
            for side in [
                crate::layout::PanelSide::Right,
                crate::layout::PanelSide::Left,
            ] {
                for (win_w, win_h, expected_panel_w) in [
                    (1508.0_f32, 756.0_f32, 228.0_f32),
                    (640.0, 400.0, 200.0),
                    (1508.0, 756.0, 228.0),
                ] {
                    let raw = RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(win_w, win_h))),
                        ..RawInput::default()
                    };
                    let mut last_out = None;
                    let mut last_central_rect = Rect::NOTHING;
                    for _ in 0..4 {
                        let mut out = ctx.run_ui(raw.clone(), |ui| {
                            let viewport_width = ui.max_rect().width();
                            let palette = crate::theme::palette_for(ui.ctx());
                            egui::Panel::bottom("rv-status-bar")
                                .resizable(false)
                                .show_separator_line(false)
                                .exact_size(crate::layout::STATUS_HEIGHT)
                                .frame(egui::Frame::NONE.fill(palette.panel_bg))
                                .show(ui, |_ui| {});
                            last_out = Some(super::draw_viewer_inspector_panel(
                                ui,
                                side,
                                Some(&view),
                                viewport_width,
                                false,
                                &audio_state,
                                &audio_control,
                            ));
                            let central = egui::CentralPanel::default()
                                .frame(egui::Frame::NONE.fill(palette.video_backdrop))
                                .show(ui, |ui| ui.available_rect_before_wrap());
                            last_central_rect = central.inner;
                        });
                        out.textures_delta.clear();
                    }
                    let insp = last_out.expect("inspector output must exist");
                    assert!(
                        (insp.panel_rect.width() - expected_panel_w).abs() < 1.5,
                        "pref={pref:?} side={side:?} panel rect {:?} width != {expected_panel_w}",
                        insp.panel_rect
                    );
                    match side {
                        crate::layout::PanelSide::Right => assert!(
                            (insp.panel_rect.max.x - win_w).abs() < 1.5,
                            "right panel rect {:?} must stay pinned at {win_w}",
                            insp.panel_rect
                        ),
                        crate::layout::PanelSide::Left => assert!(
                            insp.panel_rect.min.x.abs() < 1.5,
                            "left panel rect {:?} must stay pinned at 0",
                            insp.panel_rect
                        ),
                        crate::layout::PanelSide::Hidden => unreachable!(),
                    }
                    assert!(
                        (last_central_rect.width() - (win_w - expected_panel_w)).abs() < 1.5,
                        "side={side:?} central rect {last_central_rect:?} must match {}",
                        win_w - expected_panel_w
                    );
                    assert!(
                        insp.snapshot_rect.max.x <= insp.panel_rect.max.x + 0.5,
                        "Snapshot {:?} must stay inside panel {:?}",
                        insp.snapshot_rect,
                        insp.panel_rect
                    );
                    assert!(
                        insp.sideload_rect.max.x <= insp.snapshot_rect.min.x + 0.5,
                        "Sideload {:?} must not overlap Snapshot {:?}",
                        insp.sideload_rect,
                        insp.snapshot_rect
                    );
                }
            }
        }

        // Scroll to the bottom at 640x400 with a fixed scrollbar. All four session buttons must fit.
        let scroll_ctx = egui::Context::default();
        crate::fonts::install(&scroll_ctx);
        crate::theme::install(&scroll_ctx);
        scroll_ctx.all_styles_mut(|style| {
            style.spacing.scroll.floating = false;
        });
        let compact_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 400.0));
        let mut up_center = pos2(0.0, 0.0);
        let mut panel_center = pos2(0.0, 0.0);
        for _ in 0..3 {
            let mut out = scroll_ctx.run_ui(
                RawInput {
                    screen_rect: Some(compact_rect),
                    ..RawInput::default()
                },
                |ui| {
                    egui::Panel::bottom("rv-status-bar")
                        .resizable(false)
                        .show_separator_line(false)
                        .exact_size(crate::layout::STATUS_HEIGHT)
                        .show(ui, |_ui| {});
                    let insp = super::draw_viewer_inspector_panel(
                        ui,
                        crate::layout::PanelSide::Right,
                        Some(&view),
                        640.0,
                        false,
                        &audio_state,
                        &audio_control,
                    );
                    up_center = insp.up_rect.center();
                    panel_center = insp.panel_rect.center();
                },
            );
            out.textures_delta.clear();
        }

        // A pointer press on Up inside ScrollArea reports RemoteButton::Up.
        let mut held_button = None;
        let mut out = scroll_ctx.run_ui(
            RawInput {
                screen_rect: Some(compact_rect),
                events: vec![
                    egui::Event::PointerMoved(up_center),
                    egui::Event::PointerButton {
                        pos: up_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..RawInput::default()
            },
            |ui| {
                egui::Panel::bottom("rv-status-bar")
                    .resizable(false)
                    .show_separator_line(false)
                    .exact_size(crate::layout::STATUS_HEIGHT)
                    .show(ui, |_ui| {});
                let insp = super::draw_viewer_inspector_panel(
                    ui,
                    crate::layout::PanelSide::Right,
                    Some(&view),
                    640.0,
                    false,
                    &audio_state,
                    &audio_control,
                );
                held_button = insp.pointer_button;
            },
        );
        out.textures_delta.clear();
        assert_eq!(
            held_button,
            Some(crate::panel::RemoteButton::Up),
            "holding Up inside ScrollArea must report RemoteButton::Up"
        );

        // Release pointer, then wheel-scroll to the bottom of the inspector.
        let mut scrolled_out = None;
        for step in 0..6 {
            let events = if step == 0 {
                vec![
                    egui::Event::PointerMoved(panel_center),
                    egui::Event::PointerButton {
                        pos: up_center,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            } else {
                vec![
                    egui::Event::PointerMoved(panel_center),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0.0, -240.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            let mut out = scroll_ctx.run_ui(
                RawInput {
                    screen_rect: Some(compact_rect),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    egui::Panel::bottom("rv-status-bar")
                        .resizable(false)
                        .show_separator_line(false)
                        .exact_size(crate::layout::STATUS_HEIGHT)
                        .show(ui, |_ui| {});
                    scrolled_out = Some(super::draw_viewer_inspector_panel(
                        ui,
                        crate::layout::PanelSide::Right,
                        Some(&view),
                        640.0,
                        false,
                        &audio_state,
                        &audio_control,
                    ));
                },
            );
            out.textures_delta.clear();
        }
        let bottom = scrolled_out.expect("scrolled inspector output must exist");
        for (name, rect) in [
            ("Sideload", bottom.sideload_rect),
            ("Snapshot", bottom.snapshot_rect),
            ("Still", bottom.still_rect),
            ("Stop", bottom.stop_rect),
        ] {
            assert!(
                rect.min.y >= bottom.panel_rect.min.y - 1.0
                    && rect.max.y <= bottom.panel_rect.max.y + 1.0,
                "{name} rect {rect:?} must scroll inside panel {:?}",
                bottom.panel_rect
            );
            assert!(
                rect.max.x <= bottom.panel_rect.max.x + 0.5,
                "{name} rect {rect:?} must not overflow non-floating panel {:?}",
                bottom.panel_rect
            );
        }
    }

    #[test]
    fn status_bar_and_overlays_render_without_overlap_at_min_and_default_sizes() {
        use eframe::egui::{self, RawInput, Rect, pos2, vec2};
        use rv_engine::{RunClassView, SessionState, SessionView, VideoState};

        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        crate::theme::install(&ctx);

        let view = SessionView {
            device_id: 7,
            device_name: String::from("very-long-production-living-room-qa-device-name-01"),
            run_id: Some(42),
            class: Some(RunClassView::Owned),
            attached: false,
            keep_running: false,
            state: SessionState::Stopping,
            video: VideoState::Connecting { attempt: 12 },
            max_runtime_secs: Some(43_200),
            runtime_secs: Some(36_123),
            remaining_secs: Some(7_077),
            cost_usd: Some(123.45),
            idle_stop_secs: None,
            idle_secs: 0,
            held_keys: vec![String::from("Up")],
            first_actions: Vec::new(),
            notices: Vec::new(),
        };
        let facts = crate::status::DeviceFacts {
            name: view.device_name.clone(),
            device_type: String::from("stb"),
            firmware: Some(String::from("v16.1.4-20261218-debug-b1213")),
        };
        let warning =
            "the run stops in 4 minutes (max_runtime 5m); RCE has no route that adds time";

        for pref in [
            crate::theme::ThemePreference::Dark,
            crate::theme::ThemePreference::Light,
        ] {
            pref.apply(&ctx);
            for (win_w, win_h, side) in [
                (1508.0_f32, 756.0_f32, crate::layout::PanelSide::Right),
                (900.0, 600.0, crate::layout::PanelSide::Hidden),
                (640.0, 400.0, crate::layout::PanelSide::Hidden),
                (640.0, 400.0, crate::layout::PanelSide::Right),
            ] {
                let compact = crate::layout::is_compact_width(win_w);
                let raw = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(win_w, win_h))),
                    ..RawInput::default()
                };
                let mut panel_side = side;
                let mut shown_side = crate::layout::PanelSide::Right;
                let mut bar_out = None;
                let mut hud_out = None;
                let mut card_rect = None;
                let mut drop_rect = None;
                let mut viewport_rect = Rect::NOTHING;
                let mut out = ctx.run_ui(raw, |ui| {
                    let palette = crate::theme::palette_for(ui.ctx());
                    bar_out = Some(super::draw_viewer_status_bar_panel(
                        ui,
                        &mut panel_side,
                        &mut shown_side,
                        Some(&view),
                        Some(&facts),
                        win_w,
                        false,
                    ));
                    if side != crate::layout::PanelSide::Hidden {
                        let panel_w = crate::layout::inspector_width(win_w);
                        egui::Panel::right("rv-remote-panel")
                            .resizable(false)
                            .show_separator_line(false)
                            .exact_size(panel_w)
                            .frame(egui::Frame::NONE.fill(palette.panel_bg))
                            .show(ui, |_ui| {});
                    }
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE.fill(palette.video_backdrop))
                        .show(ui, |ui| {
                            let rect = ui.available_rect_before_wrap();
                            viewport_rect = rect;
                            card_rect = super::draw_video_placeholder_card(
                                ui,
                                rect,
                                compact,
                                true,
                                "Starting the device",
                                "RCE starts the device. This takes 20 s to 45 s.",
                                None,
                                Some(crate::status::HELP_TEXT),
                            );
                            hud_out = Some(super::draw_viewer_hud_overlays_in(
                                ui,
                                rect,
                                compact,
                                Some(warning),
                                Some(("Saved still to /tmp/still.png.", false)),
                            ));
                            drop_rect = super::draw_drop_overlay(ui, rect, compact);
                        });
                });
                out.textures_delta.clear();

                let bar = bar_out.expect("status bar output must exist");
                let hud = hud_out.expect("hud output must exist");
                assert!(
                    bar.cost_rect.max.x <= win_w && bar.cost_rect.min.x >= 0.0,
                    "pref={pref:?} win_w={win_w} cost pill {:?} must stay inside {win_w}",
                    bar.cost_rect
                );
                assert!(
                    bar.clock_rect.max.x <= bar.cost_rect.min.x,
                    "pref={pref:?} win_w={win_w} clock {:?} must not overlap cost pill {:?}",
                    bar.clock_rect,
                    bar.cost_rect
                );
                assert!(
                    bar.left_max_x <= bar.clock_rect.min.x,
                    "pref={pref:?} win_w={win_w} left group max_x={} must not collide with clock min_x={}",
                    bar.left_max_x,
                    bar.clock_rect.min.x
                );

                let warn_rect = hud.warning_rect.expect("warning banner must draw");
                let warn_text_rect = hud.warning_text_rect.expect("warning text must draw");
                let hide_rect = hud.hide_rect.expect("Hide button must draw");
                let toast_rect = hud.toast_rect.expect("toast banner must draw");
                let placeholder = card_rect.expect("placeholder card must draw");
                let drop = drop_rect.expect("drop overlay card must draw");

                assert!(
                    warn_text_rect.max.x < hide_rect.min.x,
                    "warning text {warn_text_rect:?} must not overlap Hide {hide_rect:?}"
                );
                assert!(
                    hide_rect.max.x <= warn_rect.max.x,
                    "Hide {hide_rect:?} must stay inside warning banner {warn_rect:?}"
                );
                assert!(
                    warn_rect.max.y <= placeholder.min.y + 1.0,
                    "top warning {warn_rect:?} must not overlap placeholder {placeholder:?}"
                );
                assert!(
                    placeholder.max.y <= toast_rect.min.y + 1.0,
                    "placeholder {placeholder:?} must not overlap bottom toast {toast_rect:?}"
                );
                assert!(
                    toast_rect.max.y <= viewport_rect.max.y,
                    "bottom toast {toast_rect:?} must stay inside viewport {viewport_rect:?}"
                );
                if !compact {
                    assert!(
                        toast_rect.width() < 360.0,
                        "short toast {toast_rect:?} must hug its text width instead of 560 pt"
                    );
                }
                assert!(
                    drop.min.x >= viewport_rect.min.x && drop.max.x <= viewport_rect.max.x,
                    "drop card {drop:?} must stay inside viewport {viewport_rect:?}"
                );
            }
        }

        // Narrow HUD widths keep Hide inside the warning frame, and a click dismisses it.
        let narrow_vp = Rect::from_min_size(pos2(0.0, 0.0), vec2(160.0, 200.0));
        let mut hide_center = pos2(0.0, 0.0);
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(narrow_vp),
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let hud = super::draw_viewer_hud_overlays_in(
                        ui,
                        narrow_vp,
                        true,
                        Some(warning),
                        None,
                    );
                    let wrect = hud.warning_rect.expect("narrow warning must draw");
                    let hrect = hud.hide_rect.expect("narrow Hide must draw");
                    let trect = hud.warning_text_rect.expect("narrow text must draw");
                    assert!(trect.max.x < hrect.min.x);
                    assert!(hrect.max.x <= wrect.max.x);
                    hide_center = hrect.center();

                    // A tiny viewport must not overflow the placeholder or drop cards.
                    let tiny = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 100.0));
                    if let Some(c) = super::draw_video_placeholder_card(
                        ui, tiny, true, false, "Title", "Detail", None, None,
                    ) {
                        assert!(c.width() <= tiny.width());
                    }
                    if let Some(d) = super::draw_drop_overlay(ui, tiny, true) {
                        assert!(d.width() <= tiny.width());
                    }
                });
            },
        );
        out.textures_delta.clear();

        let mut dismissed = false;
        for pressed in [true, false] {
            let mut click_out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(narrow_vp),
                    events: vec![
                        egui::Event::PointerMoved(hide_center),
                        egui::Event::PointerButton {
                            pos: hide_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let hud = super::draw_viewer_hud_overlays_in(
                            ui,
                            narrow_vp,
                            true,
                            Some(warning),
                            None,
                        );
                        dismissed |= hud.dismiss_warning;
                    });
                },
            );
            click_out.textures_delta.clear();
        }
        assert!(dismissed, "clicking Hide must set dismiss_warning");

        // Pointer hover on the disabled Devices button shows its tooltip after the delay.
        let hover_ctx = egui::Context::default();
        crate::fonts::install(&hover_ctx);
        crate::theme::install(&hover_ctx);
        let mut devices_center = pos2(0.0, 0.0);
        let bar_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 400.0));
        let mut side = crate::layout::PanelSide::Right;
        let mut shown = crate::layout::PanelSide::Right;
        let mut init_out = hover_ctx.run_ui(
            RawInput {
                screen_rect: Some(bar_rect),
                time: Some(0.0),
                ..RawInput::default()
            },
            |ui| {
                let bar = super::draw_viewer_status_bar_panel(
                    ui,
                    &mut side,
                    &mut shown,
                    Some(&view),
                    Some(&facts),
                    640.0,
                    false,
                );
                devices_center = bar.devices_rect.center();
            },
        );
        init_out.textures_delta.clear();
        let mut saw_disabled_tooltip = false;
        for (idx, time) in [0.1_f64, 1.0, 1.2].into_iter().enumerate() {
            let events = if idx == 0 {
                vec![egui::Event::PointerMoved(devices_center)]
            } else {
                Vec::new()
            };
            let mut hover_out = hover_ctx.run_ui(
                RawInput {
                    screen_rect: Some(bar_rect),
                    time: Some(time),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    let _ = super::draw_viewer_status_bar_panel(
                        ui,
                        &mut side,
                        &mut shown,
                        Some(&view),
                        Some(&facts),
                        640.0,
                        false,
                    );
                },
            );
            saw_disabled_tooltip |= hover_out.shapes.iter().any(|clipped| {
                matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text().contains("Stop the device first"))
            });
            hover_out.textures_delta.clear();
        }
        assert!(
            saw_disabled_tooltip,
            "hovering disabled Devices button must show the stop-first tooltip"
        );

        // The panel toggle hides the remote panel and shows it again at the last side.
        let toggle_ctx = egui::Context::default();
        crate::fonts::install(&toggle_ctx);
        crate::theme::install(&toggle_ctx);
        let mut side = crate::layout::PanelSide::Left;
        let mut shown = crate::layout::PanelSide::Right;
        let draw_bar = |ctx: &egui::Context,
                        events: Vec<egui::Event>,
                        side: &mut crate::layout::PanelSide,
                        shown: &mut crate::layout::PanelSide|
         -> egui::Pos2 {
            let mut center = pos2(0.0, 0.0);
            let mut bar_frame = ctx.run_ui(
                RawInput {
                    screen_rect: Some(bar_rect),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    let bar = super::draw_viewer_status_bar_panel(
                        ui,
                        side,
                        shown,
                        Some(&view),
                        Some(&facts),
                        640.0,
                        false,
                    );
                    center = bar.panel_toggle_rect.center();
                },
            );
            bar_frame.textures_delta.clear();
            center
        };
        let mut toggle_center = draw_bar(&toggle_ctx, Vec::new(), &mut side, &mut shown);
        assert_eq!(shown, crate::layout::PanelSide::Left);
        for expected_side in [
            crate::layout::PanelSide::Hidden,
            crate::layout::PanelSide::Left,
        ] {
            for pressed in [true, false] {
                let events = vec![
                    egui::Event::PointerMoved(toggle_center),
                    egui::Event::PointerButton {
                        pos: toggle_center,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ];
                toggle_center = draw_bar(&toggle_ctx, events, &mut side, &mut shown);
            }
            assert_eq!(side, expected_side, "the panel toggle must change the side");
            assert_eq!(shown, crate::layout::PanelSide::Left);
        }
        assert_eq!(super::panel_toggle_label(side), "Hide the remote panel");
        assert_eq!(
            super::panel_toggle_label(crate::layout::PanelSide::Hidden),
            "Show the remote panel"
        );
    }

    #[test]
    fn token_screen_centers_card_preserves_steps_toggles_visibility_and_scrolls() {
        use eframe::egui::{self, RawInput, Rect, pos2, vec2};

        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        crate::theme::install(&ctx);

        for pref in [
            crate::theme::ThemePreference::Dark,
            crate::theme::ThemePreference::Light,
        ] {
            pref.apply(&ctx);
            for (win_w, win_h) in [(1508.0_f32, 756.0_f32), (640.0, 400.0)] {
                let raw = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(win_w, win_h))),
                    ..RawInput::default()
                };
                let mut token = String::from("made-up-token");
                let mut visible = false;
                let mut last_panel = None;
                let mut rendered_text = String::new();
                for _ in 0..4 {
                    let mut out = ctx.run_ui(raw.clone(), |ui| {
                        last_panel = Some(super::draw_token_screen_panel(
                            ui,
                            &mut token,
                            &mut visible,
                            Some("Token check failed."),
                            false,
                        ));
                    });
                    rendered_text.clear();
                    for clipped in &out.shapes {
                        if let egui::Shape::Text(shape) = &clipped.shape {
                            rendered_text.push_str(shape.galley.text());
                            rendered_text.push('\n');
                        }
                    }
                    out.textures_delta.clear();
                }
                let panel = last_panel.expect("token screen output must exist");
                assert!(
                    (panel.card_rect.width() - super::TOKEN_CARD_MAX_WIDTH).abs() <= 1.0,
                    "pref={pref:?} win_w={win_w} card {:?} must match max width",
                    panel.card_rect
                );
                assert!(
                    (panel.card_rect.center().x - win_w * 0.5).abs() < 1.0,
                    "pref={pref:?} win_w={win_w} card {:?} must stay horizontally centered",
                    panel.card_rect
                );
                if win_h >= 700.0 {
                    assert!(
                        panel.card_rect.min.y >= 0.0 && panel.card_rect.max.y <= win_h,
                        "pref={pref:?} card {:?} must stay vertically inside {win_h}",
                        panel.card_rect
                    );
                    assert!(
                        (panel.card_rect.center().y - win_h * 0.5).abs() < 4.0,
                        "pref={pref:?} card {:?} must stay vertically centered in {win_h}",
                        panel.card_rect
                    );
                }
                assert!(
                    panel.theme_rect.max.x <= win_w && panel.theme_rect.min.y >= 0.0,
                    "theme toggle {:?} must stay inside viewport",
                    panel.theme_rect
                );
                assert!(
                    !panel.theme_rect.intersects(panel.card_rect),
                    "theme toggle {:?} must not overlap card {:?}",
                    panel.theme_rect,
                    panel.card_rect
                );
                assert!(rendered_text.contains("Check and save"));
                for (_, step_text) in crate::screens::token_step_lines() {
                    assert!(
                        rendered_text.contains(step_text),
                        "token screen must render step '{step_text}'"
                    );
                }
            }
        }

        // Check initial focus, eye toggle, submit, busy stability, and 640x400 scroll.
        let interact_ctx = egui::Context::default();
        crate::fonts::install(&interact_ctx);
        crate::theme::install(&interact_ctx);
        let default_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(1508.0, 756.0));
        let mut token = String::from("made-up-token");
        let mut visible = false;
        let mut eye_center = pos2(0.0, 0.0);
        let mut submit_center = pos2(0.0, 0.0);
        let mut idle_card_h = 0.0_f32;
        for _ in 0..3 {
            let mut out = interact_ctx.run_ui(
                RawInput {
                    screen_rect: Some(default_rect),
                    ..RawInput::default()
                },
                |ui| {
                    let panel =
                        super::draw_token_screen_panel(ui, &mut token, &mut visible, None, false);
                    eye_center = panel.eye_rect.center();
                    submit_center = panel.submit_rect.center();
                    idle_card_h = panel.card_rect.height();
                },
            );
            out.textures_delta.clear();
        }
        assert!(
            interact_ctx.memory(|m| m.has_focus(egui::Id::unique(super::TOKEN_INPUT_ID))),
            "token input must receive initial focus"
        );

        // Click the eye toggle to reveal the token.
        for pressed in [true, false] {
            let mut out = interact_ctx.run_ui(
                RawInput {
                    screen_rect: Some(default_rect),
                    events: vec![
                        egui::Event::PointerMoved(eye_center),
                        egui::Event::PointerButton {
                            pos: eye_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..RawInput::default()
                },
                |ui| {
                    let _ =
                        super::draw_token_screen_panel(ui, &mut token, &mut visible, None, false);
                },
            );
            out.textures_delta.clear();
        }
        assert!(visible, "eye toggle click must reveal the token");

        // Click Check and save while idle.
        let mut submitted_idle = false;
        for pressed in [true, false] {
            let mut out = interact_ctx.run_ui(
                RawInput {
                    screen_rect: Some(default_rect),
                    events: vec![
                        egui::Event::PointerMoved(submit_center),
                        egui::Event::PointerButton {
                            pos: submit_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..RawInput::default()
                },
                |ui| {
                    let panel =
                        super::draw_token_screen_panel(ui, &mut token, &mut visible, None, false);
                    submitted_idle |= panel.submit;
                },
            );
            out.textures_delta.clear();
        }
        assert!(submitted_idle, "click on Check and save must submit");

        // Enter in the focused token field submits while idle.
        interact_ctx.memory_mut(|m| m.request_focus(egui::Id::unique(super::TOKEN_INPUT_ID)));
        let mut submitted_enter = false;
        let mut enter_out = interact_ctx.run_ui(
            RawInput {
                screen_rect: Some(default_rect),
                events: vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            |ui| {
                let panel =
                    super::draw_token_screen_panel(ui, &mut token, &mut visible, None, false);
                submitted_enter = panel.submit;
            },
        );
        enter_out.textures_delta.clear();
        assert!(submitted_enter, "Enter in token input must submit");

        // Check that busy disables submit and causes no card height jump.
        let mut submitted_busy = false;
        let mut busy_card_h = 0.0_f32;
        for pressed in [true, false] {
            let mut out = interact_ctx.run_ui(
                RawInput {
                    screen_rect: Some(default_rect),
                    events: vec![
                        egui::Event::PointerMoved(submit_center),
                        egui::Event::PointerButton {
                            pos: submit_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..RawInput::default()
                },
                |ui| {
                    let panel =
                        super::draw_token_screen_panel(ui, &mut token, &mut visible, None, true);
                    submitted_busy |= panel.submit;
                    busy_card_h = panel.card_rect.height();
                },
            );
            out.textures_delta.clear();
        }
        assert!(!submitted_busy, "busy state must disable Check and save");
        assert!(
            (busy_card_h - idle_card_h).abs() <= 0.5,
            "busy spinner must not shift card height ({busy_card_h} vs {idle_card_h})"
        );

        // At 640x400 with an error banner, vertical scroll brings Check and save into view.
        let min_rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 400.0));
        let mut scrolled_submit = Rect::NOTHING;
        for step in 0..8 {
            let events = if step == 0 {
                Vec::new()
            } else {
                vec![
                    egui::Event::PointerMoved(min_rect.center()),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0.0, -180.0),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            let mut out = interact_ctx.run_ui(
                RawInput {
                    screen_rect: Some(min_rect),
                    events,
                    ..RawInput::default()
                },
                |ui| {
                    let panel = super::draw_token_screen_panel(
                        ui,
                        &mut token,
                        &mut visible,
                        Some("Invalid personal access token."),
                        false,
                    );
                    scrolled_submit = panel.submit_rect;
                },
            );
            out.textures_delta.clear();
        }
        assert!(
            scrolled_submit.min.y >= 0.0 && scrolled_submit.max.y <= 400.0,
            "Check and save {scrolled_submit:?} must scroll cleanly into 640x400 viewport"
        );
    }

    #[test]
    fn devices_screen_renders_header_table_empty_loading_and_actions() {
        use eframe::egui::{self, RawInput, Rect, pos2, vec2};
        use rv_engine::{DeviceRunView, DeviceState, DeviceView, RunClassView};

        fn sample_device(
            id: i64,
            name: &str,
            device_type: &str,
            status: DeviceState,
            firmware: Option<&str>,
            run: Option<(i64, RunClassView)>,
        ) -> DeviceView {
            DeviceView {
                id,
                name: name.to_owned(),
                device_type: device_type.to_owned(),
                status,
                firmware: firmware.map(str::to_owned),
                firmware_id: None,
                last_snapshot_id: None,
                last_snapshot_name: None,
                note: None,
                serial_number: None,
                run: run.map(|(run_id, class)| DeviceRunView {
                    run_id,
                    class,
                    creator_id: String::from("user-1"),
                    started_at: None,
                    running_at: None,
                    max_runtime_secs: 3_600,
                    snapshot_id: 10,
                    snapshot_name: None,
                    firmware_id: None,
                }),
            }
        }

        let devices = vec![
            sample_device(
                1,
                "living-room-qa",
                "stb",
                DeviceState::Running,
                Some("v16.1.4 b1213"),
                Some((42, RunClassView::Owned)),
            ),
            sample_device(
                2,
                "dev-tv-4k",
                "tv",
                DeviceState::Pending,
                Some("v16.1.4 b1213"),
                Some((45, RunClassView::User)),
            ),
            sample_device(
                3,
                "smoke-box",
                "stb",
                DeviceState::Shutdown,
                Some("v16.0.2 b1180"),
                None,
            ),
            sample_device(
                4,
                "team-shared-tv",
                "tv",
                DeviceState::Running,
                Some("v16.1.4 b1213"),
                Some((41, RunClassView::Foreign)),
            ),
        ];

        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        crate::theme::install(&ctx);

        for pref in [
            crate::theme::ThemePreference::Dark,
            crate::theme::ThemePreference::Light,
        ] {
            pref.apply(&ctx);
            for (win_w, win_h) in [(1508.0_f32, 756.0_f32), (900.0, 600.0), (640.0, 400.0)] {
                let raw = RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(win_w, win_h))),
                    ..RawInput::default()
                };
                let mut last_out = None;
                for _ in 0..4 {
                    let mut out = ctx.run_ui(raw.clone(), |ui| {
                        last_out = Some(super::draw_devices_screen_panel(
                            ui, &devices, true, false, None, None,
                        ));
                    });
                    out.textures_delta.clear();
                }
                let panel = last_out.expect("devices output must exist");
                assert!(
                    panel.header_left_max_x <= panel.header_right_min_x + 0.5,
                    "pref={pref:?} win_w={win_w} header left {} collided with right {}",
                    panel.header_left_max_x,
                    panel.header_right_min_x
                );
                let table = panel.table_rect.expect("table card must draw");
                assert!(
                    table.min.x >= 0.0 && table.max.x <= win_w + 0.5,
                    "pref={pref:?} win_w={win_w} table {:?} must stay inside viewport",
                    table
                );
                assert_eq!(panel.col_rects.len(), 6, "table must render 6 columns");
                for pair in panel.col_rects.windows(2) {
                    assert!(
                        pair[0].max.x <= pair[1].min.x + 0.5,
                        "columns {:?} and {:?} must not overlap",
                        pair[0],
                        pair[1]
                    );
                }
                assert_eq!(
                    panel.action_rects.len(),
                    devices.len(),
                    "each row must render an action slot"
                );
                let expected_right = table.max.x - if win_w < 900.0 { 6.0 } else { 16.0 } - 2.0;
                for (row_idx, action_rect) in panel.action_rects.iter().enumerate() {
                    assert!(
                        action_rect.min.x >= table.min.x && action_rect.max.x <= table.max.x + 0.5,
                        "pref={pref:?} win_w={win_w} row {row_idx} action {action_rect:?} escaped table {table:?}"
                    );
                    assert!(
                        (action_rect.max.x - expected_right).abs() <= 2.5,
                        "pref={pref:?} win_w={win_w} row {row_idx} action {action_rect:?} must align to right edge {expected_right} (table={table:?}, cols={:?})",
                        panel.col_rects
                    );
                }

                // Long device names and long firmware must truncate and keep Action in view.
                let stress_devices = vec![
                    sample_device(
                        91,
                        "very-long-production-living-room-qa-device-name-01",
                        "stb",
                        DeviceState::Running,
                        Some("v16.1.4-20261218-internal-b1213"),
                        Some((42, RunClassView::Foreign)),
                    ),
                    sample_device(
                        92,
                        "another-long-device-name-for-layout-stress-check",
                        "tv",
                        DeviceState::Shutdown,
                        Some("v16.1.4 b1213"),
                        None,
                    ),
                ];
                let mut stress_out = None;
                for _ in 0..4 {
                    let mut out = ctx.run_ui(raw.clone(), |ui| {
                        stress_out = Some(super::draw_devices_screen_panel(
                            ui,
                            &stress_devices,
                            true,
                            false,
                            None,
                            None,
                        ));
                    });
                    out.textures_delta.clear();
                }
                let stress_panel = stress_out.expect("stress devices output must exist");
                let stress_table = stress_panel.table_rect.expect("stress table must draw");
                for (row_idx, action_rect) in stress_panel.action_rects.iter().enumerate() {
                    assert!(
                        action_rect.min.x >= stress_table.min.x
                            && action_rect.max.x <= stress_table.max.x + 0.5,
                        "pref={pref:?} win_w={win_w} stress row {row_idx} action {action_rect:?} escaped table {stress_table:?}"
                    );
                }

                // Wait, error recovery, and empty states render cleanly at each breakpoint.
                let mut loading_out = ctx.run_ui(raw.clone(), |ui| {
                    let p = super::draw_devices_screen_panel(
                        ui,
                        &[],
                        false,
                        true,
                        Some("Network timeout."),
                        None,
                    );
                    assert!(p.table_rect.is_none());
                    assert!(p.header_left_max_x <= p.header_right_min_x + 0.5);
                });
                loading_out.textures_delta.clear();

                let mut error_retry = None;
                let mut error_texts: Vec<String> = Vec::new();
                let mut error_out = ctx.run_ui(raw.clone(), |ui| {
                    let p = super::draw_devices_screen_panel(
                        ui,
                        &[],
                        true,
                        false,
                        Some("Network timeout."),
                        None,
                    );
                    assert!(p.table_rect.is_none());
                    assert!(p.empty_new_device_rect.is_none());
                    assert!(p.header_left_max_x <= p.header_right_min_x + 0.5);
                    error_retry = p.error_retry_rect;
                });
                for clipped in &error_out.shapes {
                    if let egui::Shape::Text(shape) = &clipped.shape {
                        error_texts.push(shape.galley.text().to_owned());
                    }
                }
                error_out.textures_delta.clear();
                assert!(
                    error_texts
                        .iter()
                        .any(|t| t.contains("Device list unavailable")),
                    "initial load error must show error recovery heading"
                );
                assert!(
                    !error_texts.iter().any(|t| t.contains("No cloud devices")),
                    "initial load error must not claim there are no cloud devices"
                );
                assert!(
                    !error_texts.iter().any(|t| t == "0"),
                    "initial load error must not show a false zero count badge"
                );
                let retry_rect = error_retry.expect("initial load error must show Refresh CTA");
                assert!(retry_rect.max.x <= win_w && retry_rect.min.x >= 0.0);

                let mut empty_cta = None;
                let mut empty_out = ctx.run_ui(raw, |ui| {
                    let p = super::draw_devices_screen_panel(
                        ui,
                        &[],
                        true,
                        false,
                        None,
                        Some(("Created device 'qa-box'.", false)),
                    );
                    assert!(p.table_rect.is_none());
                    assert!(p.error_retry_rect.is_none());
                    assert!(p.header_left_max_x <= p.header_right_min_x + 0.5);
                    empty_cta = p.empty_new_device_rect;
                });
                empty_out.textures_delta.clear();
                let cta_rect = empty_cta.expect("empty state must show New device button");
                assert!(cta_rect.max.x <= win_w && cta_rect.min.x >= 0.0);
            }
        }

        // Check error-state Refresh CTA click.
        let retry_ctx = egui::Context::default();
        crate::fonts::install(&retry_ctx);
        crate::theme::install(&retry_ctx);
        let retry_vp = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0));
        let mut retry_center = pos2(0.0, 0.0);
        let mut init_retry = retry_ctx.run_ui(
            RawInput {
                screen_rect: Some(retry_vp),
                ..RawInput::default()
            },
            |ui| {
                let p = super::draw_devices_screen_panel(
                    ui,
                    &[],
                    true,
                    false,
                    Some("Network timeout."),
                    None,
                );
                retry_center = p
                    .error_retry_rect
                    .expect("retry button must exist")
                    .center();
            },
        );
        init_retry.textures_delta.clear();
        let mut retried = false;
        for pressed in [true, false] {
            let mut out = retry_ctx.run_ui(
                RawInput {
                    screen_rect: Some(retry_vp),
                    events: vec![
                        egui::Event::PointerMoved(retry_center),
                        egui::Event::PointerButton {
                            pos: retry_center,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..RawInput::default()
                },
                |ui| {
                    let p = super::draw_devices_screen_panel(
                        ui,
                        &[],
                        true,
                        false,
                        Some("Network timeout."),
                        None,
                    );
                    retried |= p.refresh;
                },
            );
            out.textures_delta.clear();
        }
        assert!(
            retried,
            "click on error recovery Refresh must trigger reload"
        );

        // Verify row action clicks (Attach, Start, AttachWithApproval) and Refresh/New device.
        let click_ctx = egui::Context::default();
        crate::fonts::install(&click_ctx);
        crate::theme::install(&click_ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(1508.0, 756.0));
        let mut action_centers = Vec::new();
        let mut refresh_center = pos2(0.0, 0.0);
        let mut new_center = pos2(0.0, 0.0);
        for _ in 0..4 {
            let mut out = click_ctx.run_ui(
                RawInput {
                    screen_rect: Some(rect),
                    ..RawInput::default()
                },
                |ui| {
                    let p = super::draw_devices_screen_panel(ui, &devices, true, false, None, None);
                    action_centers = p.action_rects.iter().map(|r| r.center()).collect();
                    refresh_center = p.refresh_rect.center();
                    new_center = p.new_device_rect.center();
                },
            );
            out.textures_delta.clear();
        }
        assert_eq!(action_centers.len(), 4);

        let click_at = |pos: egui::Pos2, loading: bool| -> super::DevicesScreenOutput {
            let mut result = None;
            for pressed in [true, false] {
                let mut out = click_ctx.run_ui(
                    RawInput {
                        screen_rect: Some(rect),
                        events: vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..RawInput::default()
                    },
                    |ui| {
                        result = Some(super::draw_devices_screen_panel(
                            ui, &devices, true, loading, None, None,
                        ));
                    },
                );
                out.textures_delta.clear();
            }
            result.expect("click output must exist")
        };

        assert!(matches!(
            click_at(action_centers[0], false).click,
            Some(super::DeviceClick::Attach(ref d)) if d.id == 1
        ));
        assert!(matches!(
            click_at(action_centers[2], false).click,
            Some(super::DeviceClick::Start(ref d)) if d.id == 3
        ));
        assert!(matches!(
            click_at(action_centers[3], false).click,
            Some(super::DeviceClick::AttachWithApproval(ref d)) if d.id == 4
        ));
        assert!(click_at(refresh_center, false).refresh);
        assert!(!click_at(refresh_center, true).refresh);
        assert!(click_at(new_center, false).open_new);
    }

    fn modal_test_device(id: i64, name: &str, run_id: Option<i64>) -> rv_engine::DeviceView {
        rv_engine::DeviceView {
            id,
            name: name.to_owned(),
            device_type: String::from("stb"),
            status: rv_engine::DeviceState::Running,
            firmware: Some(String::from("v16.1.4 b1213")),
            firmware_id: None,
            last_snapshot_id: None,
            last_snapshot_name: None,
            note: None,
            serial_number: None,
            run: run_id.map(|id| rv_engine::DeviceRunView {
                run_id: id,
                class: rv_engine::RunClassView::Foreign,
                creator_id: String::from("other-user"),
                started_at: None,
                running_at: None,
                max_runtime_secs: 3_600,
                snapshot_id: 10,
                snapshot_name: None,
                firmware_id: None,
            }),
        }
    }

    fn run_dialog_frames(
        ctx: &eframe::egui::Context,
        viewport: eframe::egui::Rect,
        dialog: &mut super::Dialog,
        defaults: &rv_engine::SessionOptions,
        has_dev_password: bool,
        frames: usize,
    ) -> (super::DialogDrawOutput, Vec<String>) {
        use eframe::egui;

        let mut last = None;
        let mut texts = Vec::new();
        for _ in 0..frames {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    ..egui::RawInput::default()
                },
                |ui| {
                    last = Some(super::draw_dialog_modal(
                        ui.ctx(),
                        dialog,
                        defaults,
                        has_dev_password,
                    ));
                },
            );
            texts.clear();
            for clipped in &out.shapes {
                if let egui::Shape::Text(shape) = &clipped.shape {
                    texts.push(shape.galley.text().to_owned());
                }
            }
            out.textures_delta.clear();
        }
        (last.expect("dialog output must exist"), texts)
    }

    #[test]
    fn all_six_modals_meet_width_bounds_and_footer_alignment_in_both_themes() {
        use std::time::Duration;

        use eframe::egui::{self, Rect, pos2, vec2};

        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        crate::theme::install(&ctx);
        let defaults = rv_engine::SessionOptions::default();

        for pref in [
            crate::theme::ThemePreference::Dark,
            crate::theme::ThemePreference::Light,
        ] {
            pref.apply(&ctx);
            for (win_w, win_h) in [(1508.0_f32, 756.0_f32), (640.0, 400.0)] {
                let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(win_w, win_h));
                let choices = crate::screens::start_choices(&[], &[], "stb");

                let mut dialogs: Vec<(&str, super::Dialog, bool)> = vec![
                    (
                        "NewDevice",
                        super::Dialog::NewDevice {
                            name: String::from("qa-box"),
                            kind: String::from("stb"),
                            error: Some(String::from("Enter a device name first.")),
                            busy: false,
                            needs_focus: false,
                        },
                        true,
                    ),
                    (
                        "Start-wait",
                        super::Dialog::Start {
                            device: modal_test_device(1, "living-room-qa", None),
                            choices: None,
                            form: crate::screens::start_form(Duration::from_secs(3_600)),
                            error: None,
                        },
                        true,
                    ),
                    (
                        "Start-loaded",
                        super::Dialog::Start {
                            device: modal_test_device(1, "living-room-qa", None),
                            choices: Some(choices),
                            form: crate::screens::start_form(Duration::from_secs(3_600)),
                            error: None,
                        },
                        true,
                    ),
                    (
                        "Approval",
                        super::Dialog::Approval {
                            device: modal_test_device(2, "shared-tv", Some(77)),
                            options: Box::new(rv_engine::SessionOptions::default()),
                            from_initial_open: false,
                        },
                        true,
                    ),
                    (
                        "Sideload-no-pass",
                        super::Dialog::Sideload {
                            path: String::new(),
                            error: None,
                            needs_focus: false,
                        },
                        false,
                    ),
                    (
                        "Snapshot",
                        super::Dialog::Snapshot {
                            device_id: 1,
                            name: String::from("clean-home"),
                            error: None,
                            needs_focus: false,
                        },
                        true,
                    ),
                    (
                        "StopConfirm",
                        super::Dialog::StopConfirm { run_id: Some(42) },
                        true,
                    ),
                ];

                for (name, dialog, has_pass) in &mut dialogs {
                    let (out, texts) =
                        run_dialog_frames(&ctx, viewport, dialog, &defaults, *has_pass, 3);
                    assert!(
                        (380.0..=462.0).contains(&out.modal_rect.width()),
                        "{name} in {pref:?} at {win_w}x{win_h} width {:?} must be in 380..=460",
                        out.modal_rect
                    );
                    assert!(
                        out.modal_rect.min.x >= 0.0
                            && out.modal_rect.max.x <= win_w + 1.0
                            && out.modal_rect.min.y >= 0.0
                            && out.modal_rect.max.y <= win_h + 1.0,
                        "{name} in {pref:?} at {win_w}x{win_h} modal {:?} escaped viewport",
                        out.modal_rect
                    );

                    let cancel = out.cancel_rect.expect("each modal must show Cancel");
                    if let Some(primary) = out.primary_rect {
                        assert!(
                            cancel.max.x < primary.min.x,
                            "{name} Cancel {cancel:?} must sit left of primary CTA {primary:?}"
                        );
                    }
                    if let Some(remove) = out.remove_rect {
                        assert!(
                            remove.max.x < cancel.min.x,
                            "{name} Remove {remove:?} must sit left of Cancel {cancel:?}"
                        );
                    }

                    if *name == "NewDevice" {
                        let name_rect = out
                            .primary_field_rect
                            .expect("NewDevice must expose Name field rect");
                        let type_rect = out
                            .secondary_field_rect
                            .expect("NewDevice must expose Type field rect");
                        assert!(
                            (name_rect.min.x - type_rect.min.x).abs() <= 1.0
                                && (name_rect.max.x - type_rect.max.x).abs() <= 1.0,
                            "NewDevice fields must align: name={name_rect:?}, type={type_rect:?}"
                        );
                    }
                    if *name == "Start-loaded" {
                        let snap_rect = out
                            .snapshot_combo_rect
                            .expect("Start must draw Snapshot combo");
                        let fw_rect = out
                            .firmware_combo_rect
                            .expect("Start must draw Firmware combo");
                        let runtime_rect = out
                            .runtime_input_rect
                            .expect("Start must draw Max runtime field");
                        assert!(
                            snap_rect.width() >= 240.0,
                            "Snapshot combo {snap_rect:?} must span full field width"
                        );
                        assert!(
                            fw_rect.width() >= 240.0,
                            "Firmware combo {fw_rect:?} must span full field width"
                        );
                        assert!(
                            (snap_rect.min.x - fw_rect.min.x).abs() <= 1.0
                                && (snap_rect.min.x - runtime_rect.min.x).abs() <= 1.0
                                && (snap_rect.max.x - fw_rect.max.x).abs() <= 1.0
                                && (snap_rect.max.x - runtime_rect.max.x).abs() <= 1.0,
                            "Start controls must align on one column: snap={snap_rect:?}, fw={fw_rect:?}, rt={runtime_rect:?}"
                        );
                        assert!(
                            (snap_rect.height() - crate::theme::CONTROL_HEIGHT).abs() <= 1.0
                                && (fw_rect.height() - crate::theme::CONTROL_HEIGHT).abs() <= 1.0,
                            "Start ComboBox rows must match control height: snap={snap_rect:?}, fw={fw_rect:?}"
                        );
                        assert!(
                            texts.iter().any(|t| t == "Last state (live)"),
                            "Start must show full 'Last state (live)' label without truncation: {texts:?}"
                        );
                        assert!(
                            texts.iter().any(|t| t == "Firmware of the snapshot"),
                            "Start must show full 'Firmware of the snapshot' label without truncation: {texts:?}"
                        );
                    }
                    if *name == "Sideload-no-pass" {
                        let path_rect = out
                            .primary_field_rect
                            .expect("Sideload must expose Archive path field rect");
                        let helper_rect = out
                            .secondary_field_rect
                            .expect("Sideload must expose helper text rect");
                        assert!(
                            (path_rect.min.x - helper_rect.min.x).abs() <= 1.0,
                            "Sideload helper must align with Archive path: path={path_rect:?}, helper={helper_rect:?}"
                        );
                        let joined = texts.join(" ");
                        assert!(
                            joined.contains("No developer password is set."),
                            "Sideload without password must show the amber notice: {joined}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn modals_focus_primary_inputs_and_submit_valid_input_on_enter() {
        use eframe::egui::{self, Event, Key, Modifiers, RawInput, Rect, pos2, vec2};

        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0));
        let defaults = rv_engine::SessionOptions::default();
        let enter_key = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };

        // NewDevice: focuses Name, rejects empty Enter, submits valid Enter.
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        crate::theme::install(&ctx);
        let mut new_dev = super::Dialog::NewDevice {
            name: String::new(),
            kind: String::from("tv"),
            error: None,
            busy: false,
            needs_focus: true,
        };
        let (open_out, _) = run_dialog_frames(&ctx, viewport, &mut new_dev, &defaults, true, 2);
        let name_id = open_out.input_id.expect("NewDevice must expose input id");
        assert!(ctx.memory(|m| m.has_focus(name_id)));

        let mut empty_event = None;
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                empty_event =
                    super::draw_dialog_modal(ui.ctx(), &mut new_dev, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(
            empty_event.is_none(),
            "empty NewDevice Enter must not submit"
        );
        assert!(matches!(
            new_dev,
            super::Dialog::NewDevice { error: Some(_), .. }
        ));

        if let super::Dialog::NewDevice { name, .. } = &mut new_dev {
            *name = String::from("qa-tv");
        }
        let _ = run_dialog_frames(&ctx, viewport, &mut new_dev, &defaults, true, 1);
        assert!(ctx.memory(|m| m.has_focus(name_id)));
        let mut valid_event = None;
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                valid_event =
                    super::draw_dialog_modal(ui.ctx(), &mut new_dev, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(matches!(
            valid_event,
            Some(super::DialogEvent::CreateDevice(ref req))
                if req.name == "qa-tv" && req.kind == rv_engine::DeviceKind::Tv
        ));

        // Sideload: focuses path, refuses Enter when password is absent, submits when present.
        let ctx_sl = egui::Context::default();
        crate::fonts::install(&ctx_sl);
        crate::theme::install(&ctx_sl);
        let mut sideload = super::Dialog::Sideload {
            path: String::from("/tmp/channel.zip"),
            error: None,
            needs_focus: true,
        };
        let (sl_open, _) = run_dialog_frames(&ctx_sl, viewport, &mut sideload, &defaults, false, 2);
        let sl_id = sl_open.input_id.expect("Sideload must expose input id");
        assert!(ctx_sl.memory(|m| m.has_focus(sl_id)));

        let mut no_pass_event = None;
        let mut out = ctx_sl.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                no_pass_event =
                    super::draw_dialog_modal(ui.ctx(), &mut sideload, &defaults, false).event;
            },
        );
        out.textures_delta.clear();
        assert!(
            no_pass_event.is_none(),
            "Sideload Enter without dev password must not submit"
        );

        ctx_sl.memory_mut(|m| m.request_focus(sl_id));
        let mut pass_event = None;
        let mut out = ctx_sl.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                pass_event =
                    super::draw_dialog_modal(ui.ctx(), &mut sideload, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(matches!(
            pass_event,
            Some(super::DialogEvent::SideloadInstall(ref p)) if p == Path::new("/tmp/channel.zip")
        ));

        // Snapshot: focuses Name and submits valid name on Enter.
        let ctx_snap = egui::Context::default();
        crate::fonts::install(&ctx_snap);
        crate::theme::install(&ctx_snap);
        let mut snapshot = super::Dialog::Snapshot {
            device_id: 9,
            name: String::from("dev-ready"),
            error: None,
            needs_focus: true,
        };
        let (snap_open, _) =
            run_dialog_frames(&ctx_snap, viewport, &mut snapshot, &defaults, true, 2);
        let snap_id = snap_open.input_id.expect("Snapshot must expose input id");
        assert!(ctx_snap.memory(|m| m.has_focus(snap_id)));

        let mut snap_event = None;
        let mut out = ctx_snap.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key],
                ..RawInput::default()
            },
            |ui| {
                snap_event =
                    super::draw_dialog_modal(ui.ctx(), &mut snapshot, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(matches!(
            snap_event,
            Some(super::DialogEvent::Snapshot { device_id: 9, ref name }) if name == "dev-ready"
        ));
    }

    #[test]
    fn modals_obey_should_close_with_busy_from_initial_open_and_popup_guards() {
        use std::time::Duration;

        use eframe::egui::{
            self, Event, Key, Modifiers, PointerButton, RawInput, Rect, pos2, vec2,
        };

        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0));
        let defaults = rv_engine::SessionOptions::default();
        let esc_key = Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };

        // Busy NewDevice must ignore Esc and backdrop clicks.
        let ctx_busy = egui::Context::default();
        crate::fonts::install(&ctx_busy);
        crate::theme::install(&ctx_busy);
        let mut busy_dialog = super::Dialog::NewDevice {
            name: String::from("qa-box"),
            kind: String::from("stb"),
            error: None,
            busy: true,
            needs_focus: false,
        };
        let _ = run_dialog_frames(&ctx_busy, viewport, &mut busy_dialog, &defaults, true, 2);
        let mut busy_esc = None;
        let mut out = ctx_busy.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![esc_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                busy_esc =
                    super::draw_dialog_modal(ui.ctx(), &mut busy_dialog, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(busy_esc.is_none(), "Esc must not close a busy modal");

        let backdrop_pt = pos2(16.0, 16.0);
        let mut busy_backdrop = None;
        for pressed in [true, false] {
            let mut out = ctx_busy.run_ui(
                RawInput {
                    screen_rect: Some(viewport),
                    events: vec![
                        Event::PointerMoved(backdrop_pt),
                        Event::PointerButton {
                            pos: backdrop_pt,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..RawInput::default()
                },
                |ui| {
                    let r = super::draw_dialog_modal(ui.ctx(), &mut busy_dialog, &defaults, true);
                    if r.event.is_some() {
                        busy_backdrop = r.event;
                    }
                },
            );
            out.textures_delta.clear();
        }
        assert!(
            busy_backdrop.is_none(),
            "backdrop click must not close a busy modal"
        );

        // Idle NewDevice closes on Esc.
        if let super::Dialog::NewDevice { busy, .. } = &mut busy_dialog {
            *busy = false;
        }
        let mut idle_esc = None;
        let mut out = ctx_busy.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![esc_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                idle_esc =
                    super::draw_dialog_modal(ui.ctx(), &mut busy_dialog, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(matches!(
            idle_esc,
            Some(super::DialogEvent::Close { to_devices: false })
        ));

        // Approval obeys from_initial_open on Esc and backdrop click.
        for from_initial in [false, true] {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx);
            crate::theme::install(&ctx);
            let mut approval = super::Dialog::Approval {
                device: modal_test_device(2, "shared-tv", Some(77)),
                options: Box::new(rv_engine::SessionOptions::default()),
                from_initial_open: from_initial,
            };
            let _ = run_dialog_frames(&ctx, viewport, &mut approval, &defaults, true, 2);
            let mut esc_evt = None;
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(viewport),
                    events: vec![esc_key.clone()],
                    ..RawInput::default()
                },
                |ui| {
                    esc_evt =
                        super::draw_dialog_modal(ui.ctx(), &mut approval, &defaults, true).event;
                },
            );
            out.textures_delta.clear();
            assert!(matches!(
                esc_evt,
                Some(super::DialogEvent::Close { to_devices }) if to_devices == from_initial
            ));

            let mut bg_evt = None;
            for pressed in [true, false] {
                let mut out = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(viewport),
                        events: vec![
                            Event::PointerMoved(backdrop_pt),
                            Event::PointerButton {
                                pos: backdrop_pt,
                                button: PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ],
                        ..RawInput::default()
                    },
                    |ui| {
                        let r = super::draw_dialog_modal(ui.ctx(), &mut approval, &defaults, true);
                        if r.event.is_some() {
                            bg_evt = r.event;
                        }
                    },
                );
                out.textures_delta.clear();
            }
            assert!(matches!(
                bg_evt,
                Some(super::DialogEvent::Close { to_devices }) if to_devices == from_initial
            ));
        }

        // Start dialog: Esc closes an open ComboBox popup first, then closes the modal.
        let ctx_start = egui::Context::default();
        crate::fonts::install(&ctx_start);
        crate::theme::install(&ctx_start);
        let choices = crate::screens::start_choices(&[], &[], "stb");
        let mut start_dlg = super::Dialog::Start {
            device: modal_test_device(1, "qa-box", None),
            choices: Some(choices),
            form: crate::screens::start_form(Duration::from_secs(3_600)),
            error: None,
        };
        let (init_start, _) =
            run_dialog_frames(&ctx_start, viewport, &mut start_dlg, &defaults, true, 2);
        let combo_pos = init_start
            .snapshot_combo_rect
            .expect("Snapshot combo must draw")
            .center();
        for pressed in [true, false] {
            let mut out = ctx_start.run_ui(
                RawInput {
                    screen_rect: Some(viewport),
                    events: vec![
                        Event::PointerMoved(combo_pos),
                        Event::PointerButton {
                            pos: combo_pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..RawInput::default()
                },
                |ui| {
                    let _ = super::draw_dialog_modal(ui.ctx(), &mut start_dlg, &defaults, true);
                },
            );
            out.textures_delta.clear();
        }
        assert!(
            egui::Popup::is_any_open(&ctx_start),
            "click on Snapshot combo must open its popup"
        );

        let mut esc_popup_evt = None;
        let mut out = ctx_start.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![esc_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                esc_popup_evt =
                    super::draw_dialog_modal(ui.ctx(), &mut start_dlg, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(
            esc_popup_evt.is_none(),
            "first Esc with open combo popup must not close Start dialog"
        );

        let mut esc_modal_evt = None;
        let mut out = ctx_start.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![esc_key],
                ..RawInput::default()
            },
            |ui| {
                esc_modal_evt =
                    super::draw_dialog_modal(ui.ctx(), &mut start_dlg, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(matches!(
            esc_modal_evt,
            Some(super::DialogEvent::Close { to_devices: false })
        ));
    }

    #[test]
    fn modal_close_with_enter_or_escape_does_not_leak_to_viewer_input() {
        use eframe::egui::{self, Event, Key, Modifiers, RawInput, Rect, pos2, vec2};

        use crate::keymap::{InputCommand, InputTranslator, KeyMap};

        assert!(super::viewer_input_allowed(false, false));
        assert!(!super::viewer_input_allowed(true, true));
        assert!(!super::viewer_input_allowed(true, false));
        assert!(!super::viewer_input_allowed(false, true));

        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0));
        let defaults = rv_engine::SessionOptions::default();

        // Enter submits and closes Snapshot with no Select leak on the same frame or on release.
        let ctx_enter = egui::Context::default();
        crate::fonts::install(&ctx_enter);
        crate::theme::install(&ctx_enter);
        let mut translator = InputTranslator::new(KeyMap::default());
        let mut dialog = Some(super::Dialog::Snapshot {
            device_id: 5,
            name: String::from("state-a"),
            error: None,
            needs_focus: true,
        });
        for _ in 0..2 {
            let mut out = ctx_enter.run_ui(
                RawInput {
                    screen_rect: Some(viewport),
                    ..RawInput::default()
                },
                |ui| {
                    if let Some(d) = dialog.as_mut() {
                        let _ = super::draw_dialog_modal(ui.ctx(), d, &defaults, true);
                    }
                },
            );
            out.textures_delta.clear();
        }

        let mut sent: Vec<InputCommand> = Vec::new();
        let mut out = ctx_enter.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            |ui| {
                let dialog_was_open = dialog.is_some();
                if let Some(d) = dialog.as_mut() {
                    let res = super::draw_dialog_modal(ui.ctx(), d, &defaults, true);
                    if matches!(res.event, Some(super::DialogEvent::Snapshot { .. })) {
                        dialog = None;
                    }
                }
                if super::viewer_input_allowed(dialog_was_open, dialog.is_some()) {
                    let events = ui.ctx().input(|i| i.events.clone());
                    sent.extend(
                        translator.translate(&events, !ui.ctx().egui_wants_keyboard_input()),
                    );
                } else {
                    sent.extend(translator.translate(&[], false));
                }
            },
        );
        out.textures_delta.clear();
        assert!(dialog.is_none(), "Enter must submit and close Snapshot");
        assert!(
            sent.is_empty(),
            "Enter on Snapshot close must not leak: {sent:?}"
        );

        // Release of Enter on the next frame must also emit nothing.
        let mut out = ctx_enter.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            |ui| {
                let events = ui.ctx().input(|i| i.events.clone());
                sent.extend(translator.translate(&events, !ui.ctx().egui_wants_keyboard_input()));
            },
        );
        out.textures_delta.clear();
        assert!(
            sent.is_empty(),
            "Enter release after close must not leak: {sent:?}"
        );

        // Esc closes StopConfirm with no Back leak, while a key held before open releases cleanly.
        let ctx_esc = egui::Context::default();
        crate::fonts::install(&ctx_esc);
        crate::theme::install(&ctx_esc);
        let mut translator_esc = InputTranslator::new(KeyMap::default());
        let held = translator_esc.translate(
            &[Event::Key {
                key: Key::ArrowRight,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            true,
        );
        assert_eq!(held.len(), 1);

        let mut stop_dialog = Some(super::Dialog::StopConfirm { run_id: Some(12) });
        let mut open_cmds = Vec::new();
        for _ in 0..2 {
            let mut out = ctx_esc.run_ui(
                RawInput {
                    screen_rect: Some(viewport),
                    ..RawInput::default()
                },
                |ui| {
                    let dialog_was_open = stop_dialog.is_some();
                    if let Some(d) = stop_dialog.as_mut() {
                        let _ = super::draw_dialog_modal(ui.ctx(), d, &defaults, true);
                    }
                    if !super::viewer_input_allowed(dialog_was_open, stop_dialog.is_some()) {
                        open_cmds.extend(translator_esc.translate(&[], false));
                    }
                },
            );
            out.textures_delta.clear();
        }
        assert_eq!(open_cmds, vec![InputCommand::ReleaseAll]);

        let mut esc_cmds = Vec::new();
        let mut out = ctx_esc.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            |ui| {
                let dialog_was_open = stop_dialog.is_some();
                if let Some(d) = stop_dialog.as_mut() {
                    let res = super::draw_dialog_modal(ui.ctx(), d, &defaults, true);
                    if matches!(res.event, Some(super::DialogEvent::Close { .. })) {
                        stop_dialog = None;
                    }
                }
                if super::viewer_input_allowed(dialog_was_open, stop_dialog.is_some()) {
                    let events = ui.ctx().input(|i| i.events.clone());
                    esc_cmds.extend(
                        translator_esc.translate(&events, !ui.ctx().egui_wants_keyboard_input()),
                    );
                } else {
                    esc_cmds.extend(translator_esc.translate(&[], false));
                }
            },
        );
        out.textures_delta.clear();
        assert!(stop_dialog.is_none(), "Esc must close StopConfirm");
        assert!(
            esc_cmds.is_empty(),
            "Esc on StopConfirm close must not leak: {esc_cmds:?}"
        );
    }

    #[test]
    fn modal_edge_cases_cover_focused_escape_long_labels_and_all_actions() {
        use std::time::Duration;

        use eframe::egui::{
            self, Event, Key, Modifiers, PointerButton, RawInput, Rect, pos2, vec2,
        };

        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 400.0));
        let defaults = rv_engine::SessionOptions::default();
        let esc_key = Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let enter_key = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };

        // Esc closes Snapshot on the first press even while its Name input has focus.
        let ctx_esc_focus = egui::Context::default();
        crate::fonts::install(&ctx_esc_focus);
        crate::theme::install(&ctx_esc_focus);
        let mut snap_focus = super::Dialog::Snapshot {
            device_id: 3,
            name: String::from("draft"),
            error: None,
            needs_focus: true,
        };
        let (init_snap, _) = run_dialog_frames(
            &ctx_esc_focus,
            viewport,
            &mut snap_focus,
            &defaults,
            true,
            2,
        );
        let snap_id = init_snap.input_id.expect("Snapshot must expose input id");
        assert!(ctx_esc_focus.memory(|m| m.has_focus(snap_id)));
        let mut esc_from_focus = None;
        let mut out = ctx_esc_focus.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![esc_key],
                ..RawInput::default()
            },
            |ui| {
                esc_from_focus =
                    super::draw_dialog_modal(ui.ctx(), &mut snap_focus, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(matches!(
            esc_from_focus,
            Some(super::DialogEvent::Close { to_devices: false })
        ));

        // Start dialog: long names stay bounded at 640x400, bad runtime fails, valid runtime submits.
        let ctx_start = egui::Context::default();
        crate::fonts::install(&ctx_start);
        crate::theme::install(&ctx_start);
        let long_snapshots = vec![rv_engine::SnapshotView {
            id: 77,
            name: Some(String::from(
                "very-long-release-candidate-snapshot-2026-12-18-build-99999",
            )),
            base: false,
            live: false,
            ready: Some(true),
            created_at: String::from("2026-12-18T00:00:00Z"),
            note: None,
            parent_id: None,
            firmware: None,
            firmware_id: Some(String::from("fw-long")),
        }];
        let long_firmware = vec![rv_engine::FirmwareView {
            id: String::from("fw-long"),
            name: Some(String::from(
                "v16.1.4-20261218-very-long-firmware-channel-build-99999",
            )),
            device_type: String::from("stb"),
        }];
        let mut start_dlg = super::Dialog::Start {
            device: modal_test_device(
                4,
                "very-long-production-living-room-qa-device-name-01",
                None,
            ),
            choices: Some(crate::screens::start_choices(
                &long_snapshots,
                &long_firmware,
                "stb",
            )),
            form: crate::screens::StartForm {
                snapshot: 1,
                firmware: 1,
                max_runtime: String::from("abc"),
            },
            error: None,
        };
        let (long_out, _) =
            run_dialog_frames(&ctx_start, viewport, &mut start_dlg, &defaults, true, 3);
        assert!(
            (380.0..=462.0).contains(&long_out.modal_rect.width()),
            "Start with long labels {:?} must stay within 380..=460",
            long_out.modal_rect
        );
        assert!(long_out.modal_rect.max.x <= 641.0 && long_out.modal_rect.max.y <= 401.0);

        let rt_id = long_out.input_id.expect("Start must expose runtime id");
        ctx_start.memory_mut(|m| m.request_focus(rt_id));
        let mut bad_rt_evt = None;
        let mut out = ctx_start.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                bad_rt_evt =
                    super::draw_dialog_modal(ui.ctx(), &mut start_dlg, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(bad_rt_evt.is_none());
        assert!(matches!(
            start_dlg,
            super::Dialog::Start { error: Some(_), .. }
        ));

        if let super::Dialog::Start { form, .. } = &mut start_dlg {
            form.max_runtime = String::from("30m");
        }
        let _ = run_dialog_frames(&ctx_start, viewport, &mut start_dlg, &defaults, true, 1);
        ctx_start.memory_mut(|m| m.request_focus(rt_id));
        let mut good_rt_evt = None;
        let mut out = ctx_start.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key],
                ..RawInput::default()
            },
            |ui| {
                good_rt_evt =
                    super::draw_dialog_modal(ui.ctx(), &mut start_dlg, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(matches!(
            good_rt_evt,
            Some(super::DialogEvent::Open(ref opts))
                if opts.start.max_runtime == Some(Duration::from_secs(1_800))
        ));

        // Start load error state shows the error banner and Cancel.
        let mut start_err = super::Dialog::Start {
            device: modal_test_device(4, "qa-box", None),
            choices: None,
            form: crate::screens::start_form(Duration::from_secs(3_600)),
            error: Some(String::from("Snapshot list failed.")),
        };
        let (err_out, err_texts) =
            run_dialog_frames(&ctx_start, viewport, &mut start_err, &defaults, true, 2);
        assert!(err_out.primary_rect.is_none());
        assert!(err_out.cancel_rect.is_some());
        assert!(err_texts.join(" ").contains("Snapshot list failed."));

        // Sideload Remove works with a password and stops without a password.
        let click_modal = |ctx: &egui::Context,
                           dialog: &mut super::Dialog,
                           has_pass: bool,
                           pos: egui::Pos2|
         -> Option<super::DialogEvent> {
            let mut result = None;
            for pressed in [true, false] {
                let mut out = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(viewport),
                        events: vec![
                            Event::PointerMoved(pos),
                            Event::PointerButton {
                                pos,
                                button: PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ],
                        ..RawInput::default()
                    },
                    |ui| {
                        let r = super::draw_dialog_modal(ui.ctx(), dialog, &defaults, has_pass);
                        if r.event.is_some() {
                            result = r.event;
                        }
                    },
                );
                out.textures_delta.clear();
            }
            result
        };

        let ctx_sl = egui::Context::default();
        crate::fonts::install(&ctx_sl);
        crate::theme::install(&ctx_sl);
        let mut sl_dlg = super::Dialog::Sideload {
            path: String::new(),
            error: None,
            needs_focus: false,
        };
        let (sl_out, _) = run_dialog_frames(&ctx_sl, viewport, &mut sl_dlg, &defaults, false, 2);
        let remove_pos = sl_out.remove_rect.expect("Remove must draw").center();
        let install_pos = sl_out.primary_rect.expect("Install must draw").center();
        assert!(click_modal(&ctx_sl, &mut sl_dlg, false, remove_pos).is_none());
        assert!(click_modal(&ctx_sl, &mut sl_dlg, false, install_pos).is_none());

        let (sl_out_pw, _) = run_dialog_frames(&ctx_sl, viewport, &mut sl_dlg, &defaults, true, 2);
        let remove_pos_pw = sl_out_pw.remove_rect.expect("Remove must draw").center();
        assert!(matches!(
            click_modal(&ctx_sl, &mut sl_dlg, true, remove_pos_pw),
            Some(super::DialogEvent::SideloadRemove)
        ));

        // Approval Attach sets allow_foreign = true; StopConfirm Stop emits StopSession.
        let ctx_act = egui::Context::default();
        crate::fonts::install(&ctx_act);
        crate::theme::install(&ctx_act);
        let mut approval = super::Dialog::Approval {
            device: modal_test_device(2, "shared-tv", Some(77)),
            options: Box::new(rv_engine::SessionOptions::default()),
            from_initial_open: true,
        };
        let (app_out, _) = run_dialog_frames(&ctx_act, viewport, &mut approval, &defaults, true, 2);
        let attach_pos = app_out.primary_rect.expect("Attach must draw").center();
        assert!(matches!(
            click_modal(&ctx_act, &mut approval, true, attach_pos),
            Some(super::DialogEvent::Open(ref opts)) if opts.allow_foreign
        ));

        let mut stop_dlg = super::Dialog::StopConfirm { run_id: None };
        let (stop_out, stop_texts) =
            run_dialog_frames(&ctx_act, viewport, &mut stop_dlg, &defaults, true, 2);
        assert!(
            stop_texts
                .join(" ")
                .contains("Stop the device? The run ends, and the cost stops.")
        );
        let stop_pos = stop_out.primary_rect.expect("Stop must draw").center();
        assert!(matches!(
            click_modal(&ctx_act, &mut stop_dlg, true, stop_pos),
            Some(super::DialogEvent::StopSession)
        ));
    }

    #[test]
    fn modal_form_focus_survives_reopen_and_ignores_stale_enter_after_tab() {
        use eframe::egui::{
            self, Event, Key, Modifiers, PointerButton, RawInput, Rect, pos2, vec2,
        };

        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0));
        let defaults = rv_engine::SessionOptions::default();
        let enter_key = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let tab_key = Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let esc_key = Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };

        // Tab moves focus from Name to stb; Enter must not submit CreateDevice.
        let ctx_tab = egui::Context::default();
        crate::fonts::install(&ctx_tab);
        crate::theme::install(&ctx_tab);
        let mut new_dev = super::Dialog::NewDevice {
            name: String::from("qa-box"),
            kind: String::from("stb"),
            error: None,
            busy: false,
            needs_focus: true,
        };
        let (nd_open, _) = run_dialog_frames(&ctx_tab, viewport, &mut new_dev, &defaults, true, 2);
        let nd_input_id = nd_open.input_id.expect("NewDevice must expose input id");
        assert!(ctx_tab.memory(|m| m.has_focus(nd_input_id)));

        let mut out = ctx_tab.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![tab_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                let _ = super::draw_dialog_modal(ui.ctx(), &mut new_dev, &defaults, true);
            },
        );
        out.textures_delta.clear();
        assert!(!ctx_tab.memory(|m| m.has_focus(nd_input_id)));

        let mut enter_on_stb = None;
        let mut out = ctx_tab.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                enter_on_stb =
                    super::draw_dialog_modal(ui.ctx(), &mut new_dev, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(
            enter_on_stb.is_none(),
            "Enter on stb one frame after Tab from Name must not create a device"
        );

        // Snapshot moves focus from Name to Cancel; Enter closes the modal instead of a save.
        let ctx_cancel = egui::Context::default();
        crate::fonts::install(&ctx_cancel);
        crate::theme::install(&ctx_cancel);
        let mut snap_cancel = super::Dialog::Snapshot {
            device_id: 9,
            name: String::from("do-not-save"),
            error: None,
            needs_focus: true,
        };
        let (sc_open, _) =
            run_dialog_frames(&ctx_cancel, viewport, &mut snap_cancel, &defaults, true, 2);
        let sc_input_id = sc_open.input_id.expect("Snapshot must expose input id");
        assert!(ctx_cancel.memory(|m| m.has_focus(sc_input_id)));
        // Two Tabs move focus from Name -> Save -> Cancel.
        for _ in 0..2 {
            let mut out = ctx_cancel.run_ui(
                RawInput {
                    screen_rect: Some(viewport),
                    events: vec![tab_key.clone()],
                    ..RawInput::default()
                },
                |ui| {
                    let _ = super::draw_dialog_modal(ui.ctx(), &mut snap_cancel, &defaults, true);
                },
            );
            out.textures_delta.clear();
        }
        let mut cancel_enter_evt = None;
        let mut out = ctx_cancel.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key.clone()],
                ..RawInput::default()
            },
            |ui| {
                cancel_enter_evt =
                    super::draw_dialog_modal(ui.ctx(), &mut snap_cancel, &defaults, true).event;
            },
        );
        out.textures_delta.clear();
        assert!(
            matches!(
                cancel_enter_evt,
                Some(super::DialogEvent::Close { to_devices: false })
            ),
            "Enter on Cancel after Tab from Name must close Snapshot, got {:?}",
            cancel_enter_evt.is_some()
        );

        // Busy state on NewDevice must keep Cancel at the same horizontal position.
        let idle_cancel = nd_open.cancel_rect.expect("NewDevice must draw Cancel");
        if let super::Dialog::NewDevice { busy, .. } = &mut new_dev {
            *busy = true;
        }
        let (nd_busy, _) = run_dialog_frames(&ctx_tab, viewport, &mut new_dev, &defaults, true, 2);
        let busy_cancel = nd_busy
            .cancel_rect
            .expect("Busy NewDevice must draw Cancel");
        assert!(
            (idle_cancel.min.x - busy_cancel.min.x).abs() <= 1.0,
            "NewDevice busy spinner must not shift Cancel: idle={idle_cancel:?}, busy={busy_cancel:?}"
        );

        // Snapshot keeps focus on Name when it reopens from keyboard Enter or a mouse click.
        let ctx_reopen = egui::Context::default();
        crate::fonts::install(&ctx_reopen);
        crate::theme::install(&ctx_reopen);
        let mut snap1 = super::Dialog::Snapshot {
            device_id: 7,
            name: String::new(),
            error: None,
            needs_focus: true,
        };
        let _ = run_dialog_frames(&ctx_reopen, viewport, &mut snap1, &defaults, true, 2);
        let mut out = ctx_reopen.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![esc_key],
                ..RawInput::default()
            },
            |ui| {
                let _ = super::draw_dialog_modal(ui.ctx(), &mut snap1, &defaults, true);
            },
        );
        out.textures_delta.clear();
        let mut out = ctx_reopen.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                ..RawInput::default()
            },
            |_| {},
        );
        out.textures_delta.clear();

        let mut snap2 = super::Dialog::Snapshot {
            device_id: 7,
            name: String::new(),
            error: None,
            needs_focus: true,
        };
        let mut snap2_id = None;
        let mut snap2_evt = None;
        let mut out = ctx_reopen.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![enter_key],
                ..RawInput::default()
            },
            |ui| {
                let res = super::draw_dialog_modal(ui.ctx(), &mut snap2, &defaults, true);
                snap2_id = res.input_id;
                snap2_evt = res.event;
            },
        );
        out.textures_delta.clear();
        assert!(snap2_evt.is_none());
        assert!(matches!(snap2, super::Dialog::Snapshot { error: None, .. }));
        let _ = run_dialog_frames(&ctx_reopen, viewport, &mut snap2, &defaults, true, 1);
        assert!(
            ctx_reopen.memory(|m| m.has_focus(snap2_id.expect("input id"))),
            "reopen of Snapshot via Enter must keep focus on Name"
        );

        let mut out = ctx_reopen.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                ..RawInput::default()
            },
            |_| {},
        );
        out.textures_delta.clear();
        let trigger_pos = pos2(1200.0, 30.0);
        let mut out = ctx_reopen.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![
                    Event::PointerMoved(trigger_pos),
                    Event::PointerButton {
                        pos: trigger_pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..RawInput::default()
            },
            |_| {},
        );
        out.textures_delta.clear();
        let mut snap3 = super::Dialog::Snapshot {
            device_id: 7,
            name: String::new(),
            error: None,
            needs_focus: true,
        };
        let mut snap3_id = None;
        let mut snap3_evt = None;
        let mut out = ctx_reopen.run_ui(
            RawInput {
                screen_rect: Some(viewport),
                events: vec![
                    Event::PointerMoved(trigger_pos),
                    Event::PointerButton {
                        pos: trigger_pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..RawInput::default()
            },
            |ui| {
                let res = super::draw_dialog_modal(ui.ctx(), &mut snap3, &defaults, true);
                snap3_id = res.input_id;
                snap3_evt = res.event;
            },
        );
        out.textures_delta.clear();
        assert!(snap3_evt.is_none(), "mouse open must not close modal");
        let _ = run_dialog_frames(&ctx_reopen, viewport, &mut snap3, &defaults, true, 1);
        assert!(
            ctx_reopen.memory(|m| m.has_focus(snap3_id.expect("input id"))),
            "reopen of Snapshot via mouse click must keep focus on Name"
        );
    }

    #[test]
    fn modals_scroll_long_errors_inside_minimum_viewport_and_keep_footer_visible() {
        use std::time::Duration;

        use eframe::egui::{self, Event, Modifiers, PointerButton, RawInput, Rect, pos2, vec2};

        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 400.0));
        let defaults = rv_engine::SessionOptions::default();
        let long_error = "The server refused the request. Check the archive path, confirm the developer password, verify the network route, check the device limit on your account, inspect the log output, and try again when the cloud device returns to a ready state. ".repeat(3);

        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        crate::theme::install(&ctx);

        // Sideload with amber warning and a long error keeps its footer inside 640x400.
        let mut sideload = super::Dialog::Sideload {
            path: String::from("/Users/example/workspace/very-long-channel-archive-2026-12-18.zip"),
            error: Some(long_error.clone()),
            needs_focus: false,
        };
        let (sl_out, _) = run_dialog_frames(&ctx, viewport, &mut sideload, &defaults, false, 3);
        assert!(
            sl_out.modal_rect.min.y >= 0.0 && sl_out.modal_rect.max.y <= 400.5,
            "Sideload with long error escaped 640x400: {:?}",
            sl_out.modal_rect
        );
        let sl_cancel = sl_out.cancel_rect.expect("Sideload must show Cancel");
        assert!(
            sl_cancel.min.y >= 0.0 && sl_cancel.max.y <= 400.0,
            "Sideload Cancel must stay visible inside 640x400: {sl_cancel:?}"
        );

        // Start with long title, 12 items, and long error keeps footer and popup usable at 640x400.
        let snaps: Vec<_> = (1..=12)
            .map(|i| rv_engine::SnapshotView {
                id: i,
                name: Some(format!("snapshot-release-candidate-{i:02}")),
                base: false,
                live: false,
                ready: Some(true),
                created_at: String::from("2026-12-18T00:00:00Z"),
                note: None,
                parent_id: None,
                firmware: None,
                firmware_id: None,
            })
            .collect();
        let fws: Vec<_> = (1..=12)
            .map(|i| rv_engine::FirmwareView {
                id: format!("fw-{i}"),
                name: Some(format!("v16.{i}.0-build-20261218")),
                device_type: String::from("stb"),
            })
            .collect();
        let mut start = super::Dialog::Start {
            device: modal_test_device(
                1,
                "very-long-production-living-room-qa-device-name-01",
                None,
            ),
            choices: Some(crate::screens::start_choices(&snaps, &fws, "stb")),
            form: crate::screens::start_form(Duration::from_secs(3_600)),
            error: Some(long_error),
        };
        let (st_out, _) = run_dialog_frames(&ctx, viewport, &mut start, &defaults, true, 3);
        assert!(
            st_out.modal_rect.min.y >= 0.0 && st_out.modal_rect.max.y <= 400.5,
            "Start with long error escaped 640x400: {:?}",
            st_out.modal_rect
        );
        let st_cancel = st_out.cancel_rect.expect("Start must show Cancel");
        let st_start = st_out.primary_rect.expect("Start must show Start");
        assert!(
            st_cancel.max.y <= 400.0 && st_start.max.y <= 400.0,
            "Start footer buttons must stay inside 640x400: cancel={st_cancel:?}, start={st_start:?}"
        );

        // Open the Firmware ComboBox inside the scrollable modal body at 640x400.
        let fw_pos = st_out
            .firmware_combo_rect
            .expect("Start must draw Firmware combo")
            .center();
        for pressed in [true, false] {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(viewport),
                    events: vec![
                        Event::PointerMoved(fw_pos),
                        Event::PointerButton {
                            pos: fw_pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                    ..RawInput::default()
                },
                |ui| {
                    let _ = super::draw_dialog_modal(ui.ctx(), &mut start, &defaults, true);
                },
            );
            out.textures_delta.clear();
        }
        assert!(
            egui::Popup::is_any_open(&ctx),
            "Firmware ComboBox must open inside scrollable modal body at 640x400"
        );
    }

    #[test]
    fn rv_app_modal_lifecycle_isolates_viewer_input_and_drops() {
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        use eframe::egui::{
            self, Event, Key, Modifiers, PointerButton, RawInput, Rect, pos2, vec2,
        };
        use rv_engine::{
            AccountOptions, CancellationToken, Endpoints, MemoryStore, ProtectList, RunClassView,
            Secret, SessionOptions, SessionState, SessionView, VideoState,
        };

        #[derive(Debug)]
        struct TestDrop(PathBuf);

        impl egui::DroppedFile for TestDrop {
            fn path(&self) -> &Path {
                &self.0
            }

            fn bytes(&self) -> Result<Vec<u8>, String> {
                Ok(Vec::new())
            }
        }

        use crate::screens::Screen;
        use crate::{GuiInputs, WindowOptions};

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime must build");
        let ctx = egui::Context::default();
        let viewport = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0));
        let now = Instant::now();

        let inputs = GuiInputs {
            runtime: rt.handle().clone(),
            account_options: AccountOptions {
                endpoints: Endpoints::default(),
                profile: String::from("test"),
                protect: ProtectList::default(),
                default_max_runtime: Duration::from_secs(3_600),
                journal_path: PathBuf::from("journal.json"),
                request_timeout: Duration::from_secs(5),
                poll_interval: Duration::from_secs(1),
                start_run_wait: Duration::from_secs(5),
                record_dir: None,
            },
            token: Some(Secret::new("sample-token")),
            token_store: Box::new(MemoryStore::default()),
            open: None,
            defaults: SessionOptions::default(),
            dev_password: Some(Secret::new("sample-dev-pass")),
            still_dir: PathBuf::from("."),
            on_session: None,
            cancel: CancellationToken::new(),
        };
        let outcome = Arc::new(Mutex::new(super::OutcomeSlot::default()));
        let mut app = super::RvApp::build(&ctx, inputs, WindowOptions::default(), outcome);
        app.devices_loaded = true;
        app.devices = vec![modal_test_device(1, "qa-box", None)];

        let run_app = |app: &mut super::RvApp, raw: RawInput, view: Option<&SessionView>| {
            let mut out = ctx.run_ui(raw, |ui| {
                let ui_ctx = ui.ctx().clone();
                app.draw_ui_and_handle_input(ui, &ui_ctx, view, now);
            });
            out.textures_delta.clear();
        };

        // Devices screen: click New device twice across an Esc close and confirm focus both times.
        let mut new_btn_pos = pos2(0.0, 0.0);
        for _ in 0..2 {
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(viewport),
                    ..RawInput::default()
                },
                |ui| {
                    let p =
                        super::draw_devices_screen_panel(ui, &app.devices, true, false, None, None);
                    new_btn_pos = p.new_device_rect.center();
                },
            );
            out.textures_delta.clear();
        }
        let name_input_id = egui::Id::unique(super::NEW_DEVICE_INPUT_ID);
        for open_num in 1..=2 {
            for pressed in [true, false] {
                run_app(
                    &mut app,
                    RawInput {
                        screen_rect: Some(viewport),
                        events: vec![
                            Event::PointerMoved(new_btn_pos),
                            Event::PointerButton {
                                pos: new_btn_pos,
                                button: PointerButton::Primary,
                                pressed,
                                modifiers: Modifiers::NONE,
                            },
                        ],
                        ..RawInput::default()
                    },
                    None,
                );
            }
            assert!(
                matches!(app.dialog, Some(super::Dialog::NewDevice { .. })),
                "click {open_num} on New device must open NewDevice modal"
            );
            run_app(
                &mut app,
                RawInput {
                    screen_rect: Some(viewport),
                    ..RawInput::default()
                },
                None,
            );
            assert!(
                ctx.memory(|m| m.has_focus(name_input_id)),
                "open {open_num} of NewDevice via mouse click must focus Name"
            );
            run_app(
                &mut app,
                RawInput {
                    screen_rect: Some(viewport),
                    events: vec![Event::Key {
                        key: Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::NONE,
                    }],
                    ..RawInput::default()
                },
                None,
            );
            assert!(app.dialog.is_none(), "Esc must close idle NewDevice");
            run_app(
                &mut app,
                RawInput {
                    screen_rect: Some(viewport),
                    ..RawInput::default()
                },
                None,
            );
        }

        // Busy NewDevice ignores Esc; DeviceCreated error clears busy and restores focus.
        app.dialog = Some(super::Dialog::NewDevice {
            name: String::from("duplicate-box"),
            kind: String::from("stb"),
            error: None,
            busy: true,
            needs_focus: false,
        });
        for _ in 0..2 {
            run_app(
                &mut app,
                RawInput {
                    screen_rect: Some(viewport),
                    ..RawInput::default()
                },
                None,
            );
        }
        run_app(
            &mut app,
            RawInput {
                screen_rect: Some(viewport),
                events: vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            None,
        );
        assert!(
            matches!(
                app.dialog,
                Some(super::Dialog::NewDevice { busy: true, .. })
            ),
            "Esc must not close busy NewDevice in RvApp"
        );
        let _ = app
            .controller
            .sender()
            .send(crate::controller::UiMsg::DeviceCreated(Err(
                rv_engine::Error::new(
                    rv_engine::ErrorKind::Failed,
                    "A device with this name already exists.",
                ),
            )));
        app.drain_messages(now);
        for _ in 0..2 {
            run_app(
                &mut app,
                RawInput {
                    screen_rect: Some(viewport),
                    ..RawInput::default()
                },
                None,
            );
        }
        assert!(matches!(
            app.dialog,
            Some(super::Dialog::NewDevice {
                busy: false,
                error: Some(_),
                ..
            })
        ));
        assert!(
            ctx.memory(|m| m.has_focus(name_input_id)),
            "DeviceCreated error must restore focus to Name"
        );
        app.dialog = None;

        // Approval with from_initial_open: Esc closes modal and switches from Viewer to Devices.
        app.screen = Screen::Viewer;
        app.dialog = Some(super::Dialog::Approval {
            device: modal_test_device(2, "shared-tv", Some(77)),
            options: Box::new(SessionOptions::default()),
            from_initial_open: true,
        });
        for _ in 0..2 {
            run_app(
                &mut app,
                RawInput {
                    screen_rect: Some(viewport),
                    ..RawInput::default()
                },
                None,
            );
        }
        run_app(
            &mut app,
            RawInput {
                screen_rect: Some(viewport),
                events: vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            None,
        );
        assert!(app.dialog.is_none());
        assert_eq!(app.screen, Screen::Devices);

        // Viewer screen: modal releases held keys, blocks drops, and prevents Enter/Esc leaks.
        let view = SessionView {
            device_id: 5,
            device_name: String::from("qa-box"),
            run_id: Some(12),
            class: Some(RunClassView::Owned),
            attached: false,
            keep_running: false,
            state: SessionState::Ready,
            video: VideoState::Live {
                transport: String::from("udp"),
            },
            max_runtime_secs: Some(3_600),
            runtime_secs: Some(60),
            remaining_secs: Some(3_540),
            cost_usd: Some(0.02),
            idle_stop_secs: None,
            idle_secs: 0,
            held_keys: Vec::new(),
            first_actions: Vec::new(),
            notices: Vec::new(),
        };
        app.screen = Screen::Viewer;
        run_app(
            &mut app,
            RawInput {
                screen_rect: Some(viewport),
                events: vec![Event::Key {
                    key: Key::ArrowRight,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            Some(&view),
        );
        assert_eq!(app.translator.held().len(), 1);

        // Open StopConfirm: held ArrowRight releases and a file drop behind the modal stops.
        app.dialog = Some(super::Dialog::StopConfirm { run_id: Some(12) });
        run_app(
            &mut app,
            RawInput {
                screen_rect: Some(viewport),
                dropped_files: vec![Arc::new(TestDrop(PathBuf::from("/tmp/not-a-zip.txt")))],
                ..RawInput::default()
            },
            Some(&view),
        );
        assert!(
            app.translator.held().is_empty(),
            "opening a modal must release held viewer keys"
        );
        assert!(
            app.message.is_none(),
            "file drop behind an open modal must not run viewer drop logic"
        );

        // Close StopConfirm with Esc: zero Back key enters translator.held().
        run_app(
            &mut app,
            RawInput {
                screen_rect: Some(viewport),
                events: vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            Some(&view),
        );
        assert!(app.dialog.is_none());
        assert!(
            app.translator.held().is_empty(),
            "Esc closing StopConfirm must not leak Back to viewer input"
        );

        // Open Snapshot, submit on Enter, and confirm zero Select leak on close or release.
        app.dialog = Some(super::Dialog::Snapshot {
            device_id: 5,
            name: String::from("clean-state"),
            error: None,
            needs_focus: true,
        });
        for _ in 0..2 {
            run_app(
                &mut app,
                RawInput {
                    screen_rect: Some(viewport),
                    ..RawInput::default()
                },
                Some(&view),
            );
        }
        run_app(
            &mut app,
            RawInput {
                screen_rect: Some(viewport),
                events: vec![Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            Some(&view),
        );
        assert!(app.dialog.is_none(), "Enter must submit and close Snapshot");
        assert!(
            app.translator.held().is_empty(),
            "Enter closing Snapshot must not leak Select to viewer input"
        );
        run_app(
            &mut app,
            RawInput {
                screen_rect: Some(viewport),
                events: vec![Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..RawInput::default()
            },
            Some(&view),
        );
        assert!(app.translator.held().is_empty());
    }
}

#[cfg(test)]
mod kittest_tests;
