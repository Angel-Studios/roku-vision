//! The state and the drawing of one device window.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use rv_engine::frame::{Rect as FrameRect, encode_png};
use rv_engine::{
    AudioSlot, CancellationToken, Secret, Session, SessionOptions, SessionView, StateName,
};

use super::{
    Dialog, DialogEvent, MESSAGE_LIFETIME, NO_DEV_PASSWORD_MESSAGE, TimedMessage, ViewerButtons,
    active_area_uv, color_image_to_rgba, draw_dialog_modal, draw_drop_overlay,
    draw_video_placeholder_card, draw_viewer_hud_overlays_in, draw_viewer_inspector_panel,
    draw_viewer_status_bar_panel, first_zip_path, sideload_message, window_title,
};
use crate::audio::{AudioControl, AudioOutput, OutputState};
use crate::controller::{
    Controller, FrameSink, InputHandle, UiMsg, WindowTag, spawn_frame_feeder, spawn_input_worker,
};
use crate::keymap::{InputCommand, InputTranslator, KeyMap};
use crate::layout::{MIN_WINDOW, PanelSide, default_window_size, fit_aspect, is_compact_width};
use crate::panel::{ButtonTracker, PanelAction, RemoteButton};
use crate::script::{Script, ScriptAction, ScriptInputs, ScriptReport, ScriptRunner};
use crate::stats::{
    AdapterView, AudioStatsView, BufferStatsView, WindowStats, WindowStatsView, stats_line,
};
use crate::status::{
    DeviceFacts, HELP_TEXT, close_text, runtime_warning, video_area_text, video_label,
    video_shows_spinner,
};
use crate::theme;
use crate::video::VideoTexture;

/// The options of a new device window.
#[derive(Debug, Default)]
pub(super) struct DeviceWindowOptions {
    /// The device of the window, and the ID of the open of the window.
    pub(super) tag: WindowTag,
    /// The name of the device, for the window title until the session opens.
    pub(super) device_name: String,
    /// `true` for the first device window of the process.
    pub(super) is_first: bool,
    /// The first inner size of the window. `None` uses the default size for `remote`.
    pub(super) size: Option<[f32; 2]>,
    /// The first outer position of the window. `None` lets the system select it.
    pub(super) position: Option<[f32; 2]>,
    /// Keep the window above other windows.
    pub(super) always_on_top: bool,
    /// The first side of the remote panel.
    pub(super) remote: PanelSide,
    /// Start with the sound of the window off.
    pub(super) mute: bool,
    /// Write a stats line and the event lines to stderr at this interval.
    pub(super) stats_interval: Option<Duration>,
    /// The window script that drives the input path of this window.
    pub(super) script: Option<Script>,
}

/// The shared handles that a device window uses for the actions of its session.
pub(super) struct WindowEnv<'a> {
    /// The async runtime for the input worker and the frame feeder.
    pub(super) runtime: &'a tokio::runtime::Handle,
    /// The controller that runs the engine operations.
    pub(super) controller: &'a Controller,
    /// The default session options for the dialogs.
    pub(super) defaults: &'a SessionOptions,
    /// The developer password for a sideload.
    pub(super) dev_password: Option<&'a Secret>,
    /// The folder for the stills of the Still button.
    pub(super) still_dir: &'a Path,
}

/// The requests of the user in a device window during one frame.
#[derive(Debug, Default)]
pub(super) struct ViewerOutput {
    /// The user clicked the Devices button.
    pub(super) go_devices: bool,
}

/// The requests of a device window to the Devices window after one frame.
#[derive(Debug, Default)]
pub(super) struct WindowOutput {
    /// The user closed the device window.
    pub(super) close: bool,
    /// The window script asked to close all windows.
    pub(super) close_all: bool,
}

/// The state of one session: the video, the sound, the keys, the dialogs, and the messages.
pub(super) struct DeviceWindow {
    tag: WindowTag,
    device_name: String,
    is_first: bool,
    viewport_id: egui::ViewportId,
    builder: egui::ViewportBuilder,
    focus_requested: bool,
    pub(super) panel_side: PanelSide,
    /// The side where the remote panel comes back after the user shows it again.
    pub(super) shown_side: PanelSide,
    stats_interval: Option<Duration>,
    last_stats_log: Option<Instant>,
    stats: WindowStats,
    frames_presented: u64,
    first_frame_logged: bool,
    last_state_name: Option<StateName>,
    last_video_label: Option<String>,
    last_run_id: Option<i64>,
    last_audio_state: Option<&'static str>,
    last_audio_muted: Option<bool>,
    last_title: String,
    video: VideoTexture,
    video_active_area: Option<FrameRect>,
    pub(super) has_frame: bool,
    session: Option<Session>,
    pub(super) facts: Option<DeviceFacts>,
    input: Option<InputHandle>,
    frame_sink: Option<Arc<FrameSink>>,
    feeder_cancel: Option<CancellationToken>,
    pub(super) audio_control: Arc<AudioControl>,
    audio_output: Option<AudioOutput>,
    audio_slot: Option<AudioSlot>,
    last_audio: AudioStatsView,
    pub(super) translator: InputTranslator,
    tracker: ButtonTracker,
    was_end_state: bool,
    pub(super) close_summary: Option<String>,
    pub(super) dismissed_warning: Option<String>,
    pub(super) message: Option<TimedMessage>,
    pub(super) dialog: Option<Dialog>,
    script: Option<ScriptRunner>,
    script_failure_logged: bool,
    script_events: Vec<egui::Event>,
    script_button: Option<RemoteButton>,
    script_file_done: Option<Result<(), String>>,
}

impl DeviceWindow {
    /// Make a device window with no session.
    pub(super) fn new(options: DeviceWindowOptions) -> Self {
        let size = options
            .size
            .unwrap_or_else(|| default_window_size(options.remote));
        let mut builder = egui::ViewportBuilder::default()
            .with_title(window_title(Some(&options.device_name)))
            .with_app_id(crate::WINDOW_APP_ID)
            .with_inner_size(size)
            .with_min_inner_size(MIN_WINDOW);
        if let Some(icon) = crate::window_icon() {
            builder = builder.with_icon(icon);
        }
        if let Some(position) = options.position {
            builder = builder.with_position(position);
        }
        if options.always_on_top {
            builder = builder.with_window_level(egui::WindowLevel::AlwaysOnTop);
        }
        Self {
            tag: options.tag,
            device_name: options.device_name,
            is_first: options.is_first,
            viewport_id: egui::ViewportId::from_hash_of((
                "rv-device-window",
                options.tag.device_id,
                options.tag.open_id,
            )),
            builder,
            focus_requested: false,
            panel_side: options.remote,
            shown_side: PanelSide::default(),
            stats_interval: options.stats_interval,
            last_stats_log: None,
            stats: WindowStats::default(),
            frames_presented: 0,
            first_frame_logged: false,
            last_state_name: None,
            last_video_label: None,
            last_run_id: None,
            last_audio_state: None,
            last_audio_muted: None,
            last_title: String::new(),
            video: VideoTexture::default(),
            video_active_area: None,
            has_frame: false,
            session: None,
            facts: None,
            input: None,
            frame_sink: None,
            feeder_cancel: None,
            audio_control: Arc::new(AudioControl::new(options.mute)),
            audio_output: None,
            audio_slot: None,
            last_audio: AudioStatsView::default(),
            translator: InputTranslator::new(KeyMap::default()),
            tracker: ButtonTracker::default(),
            was_end_state: false,
            close_summary: None,
            dismissed_warning: None,
            message: None,
            dialog: None,
            script: options.script.map(ScriptRunner::new),
            script_failure_logged: false,
            script_events: Vec::new(),
            script_button: None,
            script_file_done: None,
        }
    }

    /// Return the ID of the device of this window.
    pub(super) fn device_id(&self) -> i64 {
        self.tag.device_id
    }

    /// Return the tag of this window, for the results of the controller.
    pub(super) fn tag(&self) -> WindowTag {
        self.tag
    }

    /// Return the name of the device of this window.
    pub(super) fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Return the device name for the title: the name from the device facts, the session,
    /// or the device list, in that order.
    pub(super) fn title_name<'a>(&'a self, view: Option<&'a SessionView>) -> &'a str {
        self.facts
            .as_ref()
            .map(|facts| facts.name.as_str())
            .filter(|name| !name.is_empty())
            .or_else(|| {
                view.map(|item| item.device_name.as_str())
                    .filter(|name| !name.is_empty())
            })
            .unwrap_or(&self.device_name)
    }

    /// Return `true` for the first device window of the process.
    pub(super) fn is_first(&self) -> bool {
        self.is_first
    }

    /// Bring this window to the front at its next frame.
    pub(super) fn request_focus(&mut self) {
        self.focus_requested = true;
    }

    /// Return the session of this window, when one is open.
    pub(super) fn session(&self) -> Option<&Session> {
        self.session.as_ref()
    }

    /// Return the status of the session, when one is open.
    pub(super) fn view(&self) -> Option<SessionView> {
        self.session.as_ref().map(Session::status)
    }

    /// Return `true` when a window script drives this window.
    pub(super) fn has_script(&self) -> bool {
        self.script.is_some()
    }

    /// Return the report of the window script, when a script runs.
    pub(super) fn script_report(&self) -> Option<ScriptReport> {
        self.script.as_ref().map(ScriptRunner::report)
    }

    /// Record the graphics adapter in the stats of this window.
    pub(super) fn set_adapter(&mut self, adapter: AdapterView) {
        self.stats.set_adapter(adapter);
    }

    /// Return the stats of this window, with the sound stats.
    pub(super) fn stats_view(&self) -> WindowStatsView {
        let mut stats = self.stats.view();
        stats.audio = self.audio_view();
        stats
    }

    /// Show `session` in this window: start the input worker, the frame feeder, and the sound.
    pub(super) fn attach(
        &mut self,
        env: &WindowEnv<'_>,
        session: Session,
        facts: Option<DeviceFacts>,
        now: Instant,
    ) {
        self.stop_feeder();
        let input = spawn_input_worker(env.runtime, session.clone(), env.controller.notify());
        let sink = Arc::new(FrameSink::new());
        let feeder_cancel = CancellationToken::new();
        if let Some(slot) = session.frames() {
            spawn_frame_feeder(
                env.runtime,
                slot,
                Arc::clone(&sink),
                env.controller.notify(),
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
    }

    /// Show the result of a session operation of this window.
    pub(super) fn handle_msg(&mut self, msg: UiMsg, now: Instant) {
        match msg {
            UiMsg::StillSaved { result, .. } => match result {
                Ok(path) => {
                    self.set_message(format!("Saved still to {}.", path.display()), false, now);
                }
                Err(err) => self.set_message(err.message().to_owned(), true, now),
            },
            UiMsg::Sideload { result, .. } => match result {
                Ok(view) => self.set_message(sideload_message(&view), false, now),
                Err(err) => self.set_message(err.message().to_owned(), true, now),
            },
            UiMsg::SnapshotSaved { result, .. } => match result {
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
            UiMsg::Closed { result, .. } => match result {
                Ok(outcome) => {
                    let text = close_text(&outcome);
                    self.close_summary = Some(text.clone());
                    self.set_message(text, false, now);
                }
                Err(err) => self.set_message(err.message().to_owned(), true, now),
            },
            UiMsg::ScriptFile { result, .. } => {
                self.script_file_done = Some(result);
            }
            UiMsg::LoggedIn(_)
            | UiMsg::Devices(_)
            | UiMsg::DeviceCreated(_)
            | UiMsg::StartChoices { .. }
            | UiMsg::DeviceForOpen { .. }
            | UiMsg::Opened { .. } => {}
        }
    }

    /// Draw this window in its viewport for one frame.
    ///
    /// Run the window script, draw the device view and the dialog, and send the keys.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        env: &WindowEnv<'_>,
        now: Instant,
    ) -> WindowOutput {
        let ctx = ui.ctx().clone();
        if self.focus_requested {
            self.focus_requested = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        let view = self.view();
        let close_all = self.poll_script(&ctx, env.controller, now, view.as_ref());
        let output = self.draw(ui, &ctx, env, view.as_ref(), now);
        if output.go_devices {
            show_devices_window(&ctx);
        }
        self.update_title(&ctx, view.as_ref());
        // An embedded viewport, as in a test harness, reads the input of its parent.
        let is_own_viewport = ctx.viewport_id() == self.viewport_id;
        WindowOutput {
            close: is_own_viewport && ctx.input(|input| input.viewport().close_requested()),
            close_all,
        }
    }

    /// Return the viewport ID of this window.
    pub(super) fn viewport_id(&self) -> egui::ViewportId {
        self.viewport_id
    }

    /// Return the settings of the native window.
    pub(super) fn viewport_builder(&self) -> egui::ViewportBuilder {
        self.builder.clone()
    }

    /// Draw the device view and its dialog, and send the keys of the frame to the device.
    pub(super) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        env: &WindowEnv<'_>,
        view: Option<&SessionView>,
        now: Instant,
    ) -> ViewerOutput {
        let (buttons, output) = self.draw_viewer_screen(ui, ctx, env, view, now);
        let dialog_was_open = self.dialog.is_some();
        self.draw_dialog(ctx, env);
        let script_events = std::mem::take(&mut self.script_events);
        if super::viewer_input_allowed(dialog_was_open, self.dialog.is_some()) {
            self.process_viewer_input(ctx, view, buttons, script_events, now);
        } else {
            self.release_viewer_input_for_dialog(view, now);
        }
        output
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

    pub(super) fn stop_feeder(&mut self) {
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

    /// Run the window script for one frame. Return `true` when the script asks to close
    /// all windows.
    pub(super) fn poll_script(
        &mut self,
        ctx: &egui::Context,
        controller: &Controller,
        now: Instant,
        view: Option<&SessionView>,
    ) -> bool {
        let Some(runner) = self.script.as_mut() else {
            return false;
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
        let mut close_all = false;
        for action in actions {
            match action {
                ScriptAction::Events(events) => {
                    self.script_events.extend(events);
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
                        controller.still_to(self.tag, session, path);
                    } else {
                        self.script_file_done = Some(Err(String::from("no open session")));
                        request_repaint = true;
                    }
                }
                ScriptAction::WindowShot(path) => {
                    let tag = self.tag;
                    let tx = controller.sender();
                    let notify = controller.notify();
                    ctx.request_screenshot(move |image| {
                        let rgba = color_image_to_rgba(&image);
                        let result = encode_png(&rgba, &[])
                            .map_err(|err| format!("cannot encode screenshot: {err}"))
                            .and_then(|bytes| {
                                fs::write(&path, &bytes).map_err(|err| {
                                    format!("cannot write {}: {err}", path.display())
                                })
                            });
                        let _ = tx.send(UiMsg::ScriptFile { tag, result });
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
                    close_all = true;
                }
            }
        }
        if request_repaint {
            ctx.request_repaint();
        }
        close_all
    }

    pub(super) fn upload_pending_frame(&mut self, frame: &eframe::Frame, now: Instant) {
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

    pub(super) fn log_stats_and_events(&mut self, now: Instant, view: Option<&SessionView>) {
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
            eprintln!("{}", stats_line(&self.stats_view()));
            self.last_stats_log = Some(now);
        }
    }

    pub(super) fn expire_message(&mut self, now: Instant) {
        if let Some(message) = &self.message
            && now.saturating_duration_since(message.shown_at) >= MESSAGE_LIFETIME
        {
            self.message = None;
        }
    }

    pub(super) fn set_message(&mut self, text: String, is_error: bool, now: Instant) {
        self.message = Some(TimedMessage {
            text,
            shown_at: now,
            is_error,
        });
    }

    fn draw_viewer_screen(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        env: &WindowEnv<'_>,
        view: Option<&SessionView>,
        now: Instant,
    ) -> (ViewerButtons, ViewerOutput) {
        let viewport_width = ui.max_rect().width();
        let compact = is_compact_width(viewport_width);
        let is_end = view.is_some_and(|item| item.state.is_end());
        let go_devices = self.draw_viewer_status_bar(ui, view, viewport_width);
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
                        name: String::new(),
                        error: None,
                        needs_focus: true,
                    });
                }
                PanelAction::Still => {
                    if let Some(session) = self.session.clone() {
                        env.controller
                            .still(self.tag, session, env.still_dir.to_path_buf());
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
            self.start_sideload_install(env, path, now);
        } else if bad_drop {
            self.set_message(String::from("drop a .zip file to sideload"), true, now);
        }

        (buttons, ViewerOutput { go_devices })
    }

    fn draw_viewer_status_bar(
        &mut self,
        ui: &mut egui::Ui,
        view: Option<&SessionView>,
        viewport_width: f32,
    ) -> bool {
        let output = draw_viewer_status_bar_panel(
            ui,
            &mut self.panel_side,
            &mut self.shown_side,
            view,
            self.facts.as_ref(),
            viewport_width,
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

    fn start_sideload_install(&mut self, env: &WindowEnv<'_>, path: PathBuf, now: Instant) {
        let Some(password) = env.dev_password.cloned() else {
            self.set_message(String::from(NO_DEV_PASSWORD_MESSAGE), true, now);
            return;
        };
        if let Some(session) = self.session.clone() {
            env.controller
                .sideload_install(self.tag, session, path, password);
        }
    }

    fn draw_dialog(&mut self, ctx: &egui::Context, env: &WindowEnv<'_>) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let output = draw_dialog_modal(ctx, dialog, env.defaults, env.dev_password.is_some());

        if let Some(event) = output.event {
            match event {
                DialogEvent::Close => {
                    self.dialog = None;
                }
                DialogEvent::SideloadInstall(path) => {
                    self.dialog = None;
                    if let (Some(session), Some(password)) =
                        (self.session.clone(), env.dev_password.cloned())
                    {
                        env.controller
                            .sideload_install(self.tag, session, path, password);
                    }
                }
                DialogEvent::SideloadRemove => {
                    self.dialog = None;
                    if let (Some(session), Some(password)) =
                        (self.session.clone(), env.dev_password.cloned())
                    {
                        env.controller.sideload_delete(self.tag, session, password);
                    }
                }
                DialogEvent::Snapshot { name, .. } => {
                    self.dialog = None;
                    env.controller.snapshot(self.tag, name);
                }
                DialogEvent::StopSession => {
                    self.dialog = None;
                    if let Some(session) = self.session.clone() {
                        env.controller.stop(self.tag, session);
                    }
                }
                DialogEvent::Open { .. } | DialogEvent::CreateDevice(_) | DialogEvent::CloseAll => {
                    self.dialog = None;
                }
            }
        }
    }

    fn release_viewer_input_for_dialog(&mut self, view: Option<&SessionView>, now: Instant) {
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
        script_events: Vec<egui::Event>,
        now: Instant,
    ) {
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
            let mut events = ctx.input(|i| i.events.clone());
            events.extend(script_events);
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

    /// Show the device name in the window title.
    fn update_title(&mut self, ctx: &egui::Context, view: Option<&SessionView>) {
        let title = window_title(Some(self.title_name(view)));
        if self.last_title != title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_title = title;
        }
    }
}

/// Bring the Devices window to the front, also when it is minimized.
fn show_devices_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd_to(
        egui::ViewportId::ROOT,
        egui::ViewportCommand::Minimized(false),
    );
    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
}
