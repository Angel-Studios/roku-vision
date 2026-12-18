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
    OpenMode, Secret, Session, SessionOptions, SessionState, SessionView, SideloadResult,
    SideloadView, StartOptions, StateName, TokenStore,
};

use crate::audio::{AudioControl, AudioOutput, OutputState, sound_row};
use crate::controller::{
    Controller, FrameSink, InputHandle, UiMsg, spawn_frame_feeder, spawn_input_worker,
};
use crate::icons::{self, Icon};
use crate::keymap::{InputTranslator, KeyMap};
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
    },
    Snapshot {
        device_id: i64,
        name: String,
        error: Option<String>,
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
    CreateDevice { name: String, kind: String },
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
        crate::fonts::install(&cc.egui_ctx);
        theme::install(&cc.egui_ctx);

        let repaint_ctx = cc.egui_ctx.clone();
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
                        if let Some(Dialog::NewDevice { error, busy, .. }) = &mut self.dialog {
                            *busy = false;
                            *error = Some(err.message().to_owned());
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
    ) -> Option<RemoteButton> {
        let viewport_width = ui.max_rect().width();
        let compact = is_compact_width(viewport_width);
        let is_end = view.is_some_and(|item| item.state.is_end());
        let go_devices = self.draw_viewer_status_bar(ui, view, viewport_width, is_end);
        let mut pointer_button: Option<RemoteButton> = None;
        let mut panel_action: Option<PanelAction> = None;

        if self.panel_side != PanelSide::Hidden {
            let (btn, act) = self.draw_viewer_inspector(ui, view, viewport_width, is_end);
            pointer_button = btn;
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

                if view.is_some() && !is_end {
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
                    });
                }
                PanelAction::Snapshot => {
                    self.dialog = Some(Dialog::Snapshot {
                        device_id: view.device_id,
                        name: String::new(),
                        error: None,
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

        pointer_button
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
    ) -> (Option<RemoteButton>, Option<PanelAction>) {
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
        (output.pointer_button, output.panel_action)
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
        let mut event: Option<DialogEvent> = None;
        let default_start = self.defaults.start.clone();
        let error_color = theme::palette_for(ctx).danger_fg;

        match self.dialog.as_mut() {
            Some(Dialog::NewDevice {
                name,
                kind,
                error,
                busy,
            }) => {
                egui::Modal::new(egui::Id::unique("rv-new-device-dialog")).show(ctx, |ui| {
                    ui.heading("New device");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label("Name:");
                        ui.text_edit_singleline(name);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Type:");
                        ui.radio_value(kind, String::from("stb"), "stb");
                        ui.radio_value(kind, String::from("tv"), "tv");
                    });
                    if let Some(text) = error.as_deref() {
                        ui.colored_label(error_color, text);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!*busy, egui::Button::new("Create"))
                            .clicked()
                        {
                            event = Some(DialogEvent::CreateDevice {
                                name: name.clone(),
                                kind: kind.clone(),
                            });
                        }
                        if ui.button("Cancel").clicked() {
                            event = Some(DialogEvent::Close { to_devices: false });
                        }
                    });
                });
            }
            Some(Dialog::Start {
                device,
                choices,
                form,
                error,
            }) => {
                egui::Modal::new(egui::Id::unique("rv-start-dialog")).show(ctx, |ui| {
                    ui.heading(format!("Start {}", device.name));
                    ui.add_space(8.0);
                    match choices.as_ref() {
                        None => {
                            if let Some(text) = error.as_deref() {
                                ui.colored_label(error_color, text);
                            } else {
                                ui.label("Wait for the snapshots and firmware.");
                            }
                            ui.add_space(8.0);
                            if ui.button("Cancel").clicked() {
                                event = Some(DialogEvent::Close { to_devices: false });
                            }
                        }
                        Some(loaded) => {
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
                            egui::ComboBox::from_label("Snapshot")
                                .selected_text(selected_snapshot)
                                .show_ui(ui, |ui| {
                                    for (index, item) in loaded.snapshots.iter().enumerate() {
                                        ui.selectable_value(&mut form.snapshot, index, &item.label);
                                    }
                                });
                            let selected_firmware = loaded
                                .firmware
                                .get(form.firmware)
                                .map_or("", |item| item.label.as_str());
                            egui::ComboBox::from_label("Firmware")
                                .selected_text(selected_firmware)
                                .show_ui(ui, |ui| {
                                    for (index, item) in loaded.firmware.iter().enumerate() {
                                        ui.selectable_value(&mut form.firmware, index, &item.label);
                                    }
                                });
                            ui.horizontal(|ui| {
                                ui.label("Max runtime:");
                                ui.text_edit_singleline(&mut form.max_runtime);
                            });
                            if let Some(text) = error.as_deref() {
                                ui.colored_label(error_color, text);
                            }
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if ui.button("Start").clicked() {
                                    match start_options(form, loaded, &default_start) {
                                        Ok(start) => {
                                            let options = build_session_options(
                                                &self.defaults,
                                                device.id.to_string(),
                                                OpenMode::Auto,
                                                start,
                                                false,
                                            );
                                            event = Some(DialogEvent::Open(Box::new(options)));
                                        }
                                        Err(msg) => {
                                            *error = Some(msg);
                                        }
                                    }
                                }
                                if ui.button("Cancel").clicked() {
                                    event = Some(DialogEvent::Close { to_devices: false });
                                }
                            });
                        }
                    }
                });
            }
            Some(Dialog::Approval {
                device,
                options,
                from_initial_open,
            }) => {
                egui::Modal::new(egui::Id::unique("rv-approval-dialog")).show(ctx, |ui| {
                    ui.heading("Attach to run");
                    ui.add_space(8.0);
                    ui.label(approval_question(device));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Attach").clicked() {
                            let mut approved = options.as_ref().clone();
                            approved.allow_foreign = true;
                            event = Some(DialogEvent::Open(Box::new(approved)));
                        }
                        if ui.button("Cancel").clicked() {
                            event = Some(DialogEvent::Close {
                                to_devices: *from_initial_open,
                            });
                        }
                    });
                });
            }
            Some(Dialog::Sideload { path, error }) => {
                egui::Modal::new(egui::Id::unique("rv-sideload-dialog")).show(ctx, |ui| {
                    ui.heading("Sideload");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label("Archive path:");
                        ui.text_edit_singleline(path);
                    });
                    if let Some(text) = error.as_deref() {
                        ui.colored_label(error_color, text);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Install").clicked() {
                            let trimmed = path.trim();
                            if trimmed.is_empty() {
                                *error = Some(String::from("Enter a .zip file path first."));
                            } else if self.dev_password.is_none() {
                                *error = Some(String::from(NO_DEV_PASSWORD_MESSAGE));
                            } else {
                                event = Some(DialogEvent::SideloadInstall(PathBuf::from(trimmed)));
                            }
                        }
                        if ui.button("Remove").clicked() {
                            if self.dev_password.is_none() {
                                *error = Some(String::from(NO_DEV_PASSWORD_MESSAGE));
                            } else {
                                event = Some(DialogEvent::SideloadRemove);
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            event = Some(DialogEvent::Close { to_devices: false });
                        }
                    });
                });
            }
            Some(Dialog::Snapshot {
                device_id,
                name,
                error,
            }) => {
                egui::Modal::new(egui::Id::unique("rv-snapshot-dialog")).show(ctx, |ui| {
                    ui.heading("Snapshot");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label("Name:");
                        ui.text_edit_singleline(name);
                    });
                    if let Some(text) = error.as_deref() {
                        ui.colored_label(error_color, text);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save").clicked() {
                            let trimmed = name.trim();
                            if trimmed.is_empty() {
                                *error = Some(String::from("Enter a snapshot name first."));
                            } else {
                                event = Some(DialogEvent::Snapshot {
                                    device_id: *device_id,
                                    name: trimmed.to_owned(),
                                });
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            event = Some(DialogEvent::Close { to_devices: false });
                        }
                    });
                });
            }
            Some(Dialog::StopConfirm { run_id }) => {
                egui::Modal::new(egui::Id::unique("rv-stop-dialog")).show(ctx, |ui| {
                    ui.heading("Stop device");
                    ui.add_space(8.0);
                    let question = match run_id {
                        Some(id) => {
                            format!("Stop the device? Run {id} ends, and the cost stops.")
                        }
                        None => String::from("Stop the device? The run ends, and the cost stops."),
                    };
                    ui.label(question);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Stop").clicked() {
                            event = Some(DialogEvent::StopSession);
                        }
                        if ui.button("Cancel").clicked() {
                            event = Some(DialogEvent::Close { to_devices: false });
                        }
                    });
                });
            }
            None => {}
        }

        if let Some(event) = event {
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
                DialogEvent::CreateDevice { name, kind } => {
                    match new_device_request(&name, &kind) {
                        Ok(request) => {
                            if let Some(Dialog::NewDevice { error, busy, .. }) = &mut self.dialog {
                                *error = None;
                                *busy = true;
                            }
                            self.controller.create_device(request);
                        }
                        Err(msg) => {
                            if let Some(Dialog::NewDevice { error, .. }) = &mut self.dialog {
                                *error = Some(msg);
                            }
                        }
                    }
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

    fn process_viewer_input(
        &mut self,
        ctx: &egui::Context,
        view: Option<&SessionView>,
        pointer_button: Option<RemoteButton>,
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
            let active_button = self.script_button.or(pointer_button);
            commands.extend(self.tracker.update(active_button));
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

        let pointer_button = match self.screen {
            Screen::Token => {
                self.draw_token_screen(ui);
                None
            }
            Screen::Devices => {
                self.draw_devices_screen(ui);
                None
            }
            Screen::Viewer => self.draw_viewer_screen(ui, &ctx, view.as_ref(), now),
        };
        self.draw_dialog(&ctx);

        self.process_viewer_input(&ctx, view.as_ref(), pointer_button, now);
        self.update_title(&ctx, view.as_ref());
        self.publish_outcome(now, false);

        ctx.request_repaint_after(REPAINT_INTERVAL);
    }

    fn on_exit(&mut self) {
        self.stop_feeder();
        self.publish_outcome(Instant::now(), true);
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

                        let card_resp = egui::Frame::NONE
                            .fill(palette.card_bg)
                            .stroke(egui::Stroke::new(1.0, palette.hairline_solid))
                            .corner_radius(egui::CornerRadius::same(theme::RADIUS_CARD))
                            .inner_margin(egui::Margin::same(theme::SPACE_6 as i8))
                            .shadow(egui::Shadow::NONE)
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

                                    ui.label(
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
                                    #[cfg(test)]
                                    {
                                        eye_rect = field.toggle.rect;
                                    }
                                    let enter_pressed = !token_busy
                                        && field.input.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter));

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
                    let card_resp = egui::Frame::NONE
                        .fill(palette.card_bg)
                        .stroke(egui::Stroke::new(1.0, palette.hairline_solid))
                        .corner_radius(egui::CornerRadius::same(theme::RADIUS_CARD))
                        .inner_margin(egui::Margin::same(1))
                        .shadow(egui::Shadow::NONE)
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
}

fn draw_viewer_status_bar_panel(
    ui: &mut egui::Ui,
    panel_side: &mut PanelSide,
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

struct InspectorOutput {
    pointer_button: Option<RemoteButton>,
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
                                    if power.0 {
                                        pointer_button = Some(RemoteButton::Power);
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
                                            if home.0 {
                                                pointer_button = Some(RemoteButton::Home);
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
                                            if back.0 {
                                                pointer_button = Some(RemoteButton::Back);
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
                                                    let (down, _rect) = draw_remote_key(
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
                                                        up_rect = _rect;
                                                    }
                                                    if down {
                                                        pointer_button = Some(RemoteButton::Up);
                                                    }
                                                });
                                                ui.add_space(dpad_gap);
                                                ui.horizontal(|ui| {
                                                    if draw_remote_key(
                                                        ui,
                                                        view,
                                                        RemoteButton::Left,
                                                        theme::ButtonKind::Secondary,
                                                        theme::RADIUS_CONTROL,
                                                        "",
                                                        key_size,
                                                        Some((Icon::Left, 15.0)),
                                                        mac,
                                                    )
                                                    .0
                                                    {
                                                        pointer_button = Some(RemoteButton::Left);
                                                    }
                                                    if draw_remote_key(
                                                        ui,
                                                        view,
                                                        RemoteButton::Select,
                                                        theme::ButtonKind::Primary,
                                                        theme::RADIUS_CONTROL,
                                                        "OK",
                                                        key_size,
                                                        None,
                                                        mac,
                                                    )
                                                    .0
                                                    {
                                                        pointer_button = Some(RemoteButton::Select);
                                                    }
                                                    if draw_remote_key(
                                                        ui,
                                                        view,
                                                        RemoteButton::Right,
                                                        theme::ButtonKind::Secondary,
                                                        theme::RADIUS_CONTROL,
                                                        "",
                                                        key_size,
                                                        Some((Icon::Right, 15.0)),
                                                        mac,
                                                    )
                                                    .0
                                                    {
                                                        pointer_button = Some(RemoteButton::Right);
                                                    }
                                                });
                                                ui.add_space(dpad_gap);
                                                ui.horizontal(|ui| {
                                                    ui.add_space(key_size.x + dpad_gap);
                                                    if draw_remote_key(
                                                        ui,
                                                        view,
                                                        RemoteButton::Down,
                                                        theme::ButtonKind::Secondary,
                                                        theme::RADIUS_CONTROL,
                                                        "",
                                                        key_size,
                                                        Some((Icon::Down, 15.0)),
                                                        mac,
                                                    )
                                                    .0
                                                    {
                                                        pointer_button = Some(RemoteButton::Down);
                                                    }
                                                });
                                            });
                                        },
                                    );
                                });

                                ui.add_space(theme::SPACE_3);

                                // Replay / Info, media transport, and volume rows.
                                let row_h = if compact { 28.0 } else { 30.0 };
                                if let Some(btn) = draw_remote_icon_row(
                                    ui,
                                    view,
                                    &[RemoteButton::InstantReplay, RemoteButton::Info],
                                    content_w,
                                    row_h,
                                    15.0,
                                    mac,
                                ) {
                                    pointer_button = Some(btn);
                                }
                                ui.add_space(theme::SPACE_2);
                                if let Some(btn) = draw_remote_icon_row(
                                    ui,
                                    view,
                                    &[RemoteButton::Rev, RemoteButton::Play, RemoteButton::Fwd],
                                    content_w,
                                    row_h,
                                    14.0,
                                    mac,
                                ) {
                                    pointer_button = Some(btn);
                                }
                                ui.add_space(theme::SPACE_2);
                                if let Some(btn) = draw_remote_icon_row(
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
                                ) {
                                    pointer_button = Some(btn);
                                }

                                // WINDOW AUDIO section.
                                ui.add_space(theme::SPACE_4);
                                theme::hairline_separator(ui);
                                ui.add_space(theme::SPACE_4);
                                theme::section_header(ui, "WINDOW AUDIO");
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
) -> (bool, egui::Rect) {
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
    (
        ui.is_enabled() && response.is_pointer_button_down_on(),
        response.rect,
    )
}

fn draw_remote_icon_row(
    ui: &mut egui::Ui,
    view: Option<&SessionView>,
    buttons: &[RemoteButton],
    row_width: f32,
    height: f32,
    icon_size: f32,
    mac: bool,
) -> Option<RemoteButton> {
    if buttons.is_empty() {
        return None;
    }
    let gap = theme::SPACE_2;
    let count = buttons.len();
    let total_gap = gap * (count.saturating_sub(1) as f32);
    let col_w = ((row_width - total_gap) / count as f32).floor().max(24.0);
    let mut pressed = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (index, &button) in buttons.iter().enumerate() {
            let width = if index + 1 == count {
                (row_width - total_gap - col_w * (index as f32)).max(24.0)
            } else {
                col_w
            };
            if draw_remote_key(
                ui,
                view,
                button,
                theme::ButtonKind::Secondary,
                theme::RADIUS_CONTROL,
                "",
                egui::vec2(width, height),
                Some((Icon::from_remote_button(button), icon_size)),
                mac,
            )
            .0
            {
                pressed = Some(button);
            }
        }
    });
    pressed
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
}
