//! Headless `egui_kittest` AccessKit regression checks for `RvApp`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::accesskit::Role;
use eframe::egui::{self, Modifiers, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use rv_engine::{
    AccountOptions, CancellationToken, DeviceRunView, DeviceState, DeviceView, Endpoints,
    FirmwareView, MemoryStore, Notice, NoticeCode, ProtectList, RunClassView, Secret,
    SessionOptions, SessionState, SessionView, SnapshotView, VideoOptions, VideoState,
};
use rv_testkit::rce::RceStandIn;
use tempfile::TempDir;
use url::Url;

use super::{Dialog, OutcomeSlot, RvApp, TimedMessage};
use crate::audio::{AudioControl, OutputState};
use crate::layout::{PanelSide, STATUS_HEIGHT};
use crate::panel::PANEL_ROWS;
use crate::screens::{Screen, start_choices, start_form};
use crate::status::DeviceFacts;
use crate::theme::{self, ThemePreference};
use crate::{GuiInputs, WindowOptions};

fn test_runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime must build")
}

fn test_inputs(
    rt: &tokio::runtime::Runtime,
    token: Option<&str>,
    dev_password: Option<&str>,
) -> GuiInputs {
    GuiInputs {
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
        token: token.map(Secret::new),
        token_store: Box::new(MemoryStore::default()),
        open: None,
        defaults: SessionOptions::default(),
        dev_password: dev_password.map(Secret::new),
        still_dir: PathBuf::from("."),
        on_session: None,
        cancel: CancellationToken::new(),
        opens: crate::PendingOpens::default(),
    }
}

fn sample_device(
    id: i64,
    name: &str,
    status: DeviceState,
    foreign_run_id: Option<i64>,
) -> DeviceView {
    DeviceView {
        id,
        name: String::from(name),
        device_type: String::from("stb"),
        status,
        firmware: Some(String::from("v16.1.4 b1213")),
        firmware_id: None,
        last_snapshot_id: None,
        last_snapshot_name: None,
        note: None,
        serial_number: None,
        run: foreign_run_id.map(|run_id| DeviceRunView {
            run_id,
            class: RunClassView::Foreign,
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

fn ready_session_view(remaining_secs: Option<u64>, with_warning: bool) -> SessionView {
    let notices = if with_warning {
        vec![Notice {
            code: NoticeCode::RuntimeWarning,
            message: String::from(
                "the run stops in 4 minutes (max_runtime 5m); RCE has no route that adds time",
            ),
        }]
    } else {
        Vec::new()
    };
    SessionView {
        device_id: 7,
        device_name: String::from("qa-studio-stb"),
        run_id: Some(42),
        class: Some(RunClassView::Owned),
        attached: false,
        keep_running: false,
        state: SessionState::Ready,
        video: VideoState::Live {
            transport: String::from("udp"),
        },
        max_runtime_secs: Some(3_600),
        runtime_secs: Some(75),
        remaining_secs,
        cost_usd: Some(0.04),
        idle_stop_secs: None,
        idle_secs: 0,
        held_keys: Vec::new(),
        first_actions: Vec::new(),
        notices,
    }
}

fn sample_facts() -> DeviceFacts {
    DeviceFacts {
        name: String::from("qa-studio-stb"),
        device_type: String::from("stb"),
        firmware: Some(String::from("v16.1.4 b1213")),
    }
}

struct ViewerHarnessState {
    app: RvApp,
    view: SessionView,
    now: Instant,
}

fn build_viewer_harness(
    rt: &tokio::runtime::Runtime,
    size: Vec2,
    dev_password: Option<&str>,
    remaining_secs: Option<u64>,
    with_warning: bool,
) -> Harness<'static, ViewerHarnessState> {
    let inputs = test_inputs(rt, Some("sample-token"), dev_password);
    let view = ready_session_view(remaining_secs, with_warning);
    let now = Instant::now();
    let init_ctx = egui::Context::default();
    let outcome = Arc::new(Mutex::new(OutcomeSlot::default()));
    let mut app = RvApp::build(&init_ctx, inputs, WindowOptions::default(), outcome);
    app.add_test_window(7, "qa-studio-stb");
    app.windows[0].has_frame = true;
    app.windows[0].facts = Some(sample_facts());
    app.windows[0].panel_side = PanelSide::Right;

    let mut harness = Harness::builder()
        .with_size(size)
        .with_max_steps(8)
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
            theme::install(ctx);
        })
        .build_ui_state(
            |ui, state: &mut ViewerHarnessState| {
                let ctx = ui.ctx().clone();
                state
                    .app
                    .draw_ui_and_handle_input(ui, &ctx, Some(&state.view), state.now);
            },
            ViewerHarnessState { app, view, now },
        );
    harness.run();
    harness
}

fn build_eframe_harness(
    rt: &tokio::runtime::Runtime,
    size: Vec2,
    token: Option<&str>,
    dev_password: Option<&str>,
    configure: impl FnOnce(&mut RvApp),
) -> Harness<'static, RvApp> {
    let inputs = test_inputs(rt, token, dev_password);
    let mut harness = Harness::builder()
        .with_size(size)
        .with_max_steps(8)
        .build_eframe(move |cc| {
            let outcome = Arc::new(Mutex::new(OutcomeSlot::default()));
            let mut app = RvApp::new(cc, inputs, WindowOptions::default(), outcome);
            configure(&mut app);
            app
        });
    harness.run();
    harness
}

fn click_backdrop<State>(harness: &mut Harness<'_, State>) {
    let pos = harness.ctx.content_rect().min + vec2(4.0, 4.0);
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(pos));
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
}

fn assert_theme_cycle<State>(harness: &mut Harness<'_, State>) {
    ThemePreference::System.apply(&harness.ctx);
    harness.run();
    assert_eq!(
        theme::current_preference(&harness.ctx),
        ThemePreference::System
    );

    harness
        .get_by_role_and_label(Role::Button, ThemePreference::System.tooltip())
        .click();
    harness.run();
    assert_eq!(
        theme::current_preference(&harness.ctx),
        ThemePreference::Dark
    );
    assert_eq!(harness.ctx.theme(), egui::Theme::Dark);

    harness
        .get_by_role_and_label(Role::Button, ThemePreference::Dark.tooltip())
        .click();
    harness.run();
    assert_eq!(
        theme::current_preference(&harness.ctx),
        ThemePreference::Light
    );
    assert_eq!(harness.ctx.theme(), egui::Theme::Light);

    harness
        .get_by_role_and_label(Role::Button, ThemePreference::Light.tooltip())
        .click();
    harness.run();
    assert_eq!(
        theme::current_preference(&harness.ctx),
        ThemePreference::System
    );
}

#[test]
fn kittest_viewer_session_actions_reachable_via_scroll_at_min_size() {
    let rt = test_runtime();
    let inspector_bottom = 400.0 - STATUS_HEIGHT;

    for pref in [ThemePreference::Dark, ThemePreference::Light] {
        let mut harness = build_viewer_harness(
            &rt,
            vec2(640.0, 400.0),
            Some("sample-dev-pass"),
            Some(3_525),
            false,
        );
        pref.apply(&harness.ctx);
        harness.run();
        harness.check_accessibility();

        // Confirm that Stop starts below the 640x400 inspector viewport before scroll.
        let initial_stop = harness.get_by_role_and_label(Role::Button, "Stop").rect();
        assert!(
            initial_stop.max.y > inspector_bottom,
            "Stop must start below the 640x400 inspector bottom before scroll: {initial_stop:?}"
        );

        // Each Session action scrolls into view and stays enabled inside the compact inspector.
        for label in ["Sideload", "Snapshot", "Still", "Stop"] {
            harness
                .get_by_role_and_label(Role::Button, label)
                .scroll_to_me();
            harness.run();

            let node = harness.get_by_role_and_label(Role::Button, label);
            let rect = node.rect();
            assert!(
                rect.min.y >= 0.0 && rect.max.y <= inspector_bottom + 0.5,
                "{label} must scroll inside the 640x400 inspector in {pref:?}: {rect:?}"
            );
            assert!(
                rect.min.x >= 440.0 && rect.max.x <= 640.0,
                "{label} must stay inside the compact inspector width in {pref:?}: {rect:?}"
            );
            assert!(!node.accesskit_node().is_disabled());
        }

        // Each Session button opens its modal after scroll.
        harness
            .get_by_role_and_label(Role::Button, "Sideload")
            .scroll_to_me();
        harness.run();
        harness
            .get_by_role_and_label(Role::Button, "Sideload")
            .click();
        harness.run();
        assert!(matches!(
            harness.state().app.windows[0].dialog,
            Some(Dialog::Sideload { .. })
        ));
        harness.key_press(egui::Key::Escape);
        harness.run();
        assert!(harness.state().app.windows[0].dialog.is_none());

        harness
            .get_by_role_and_label(Role::Button, "Snapshot")
            .scroll_to_me();
        harness.run();
        harness
            .get_by_role_and_label(Role::Button, "Snapshot")
            .click();
        harness.run();
        assert!(matches!(
            harness.state().app.windows[0].dialog,
            Some(Dialog::Snapshot { .. })
        ));
        harness.key_press(egui::Key::Escape);
        harness.run();
        assert!(harness.state().app.windows[0].dialog.is_none());

        harness
            .get_by_role_and_label(Role::Button, "Stop")
            .scroll_to_me();
        harness.run();
        harness.get_by_role_and_label(Role::Button, "Stop").click();
        harness.run();
        assert!(matches!(
            harness.state().app.windows[0].dialog,
            Some(Dialog::StopConfirm { run_id: Some(42) })
        ));
    }
}

#[test]
fn kittest_theme_cycle_renders_cleanly_across_all_screens() {
    let rt = test_runtime();

    // 1. Token screen: themes cycle, the eye toggle flips input mode, and empty submit sets an error.
    let mut token_harness = build_eframe_harness(&rt, vec2(1280.0, 720.0), None, None, |_| {});
    assert_eq!(token_harness.state().screen, Screen::Token);
    assert_theme_cycle(&mut token_harness);
    let token_field = token_harness.get_by_label("Personal access token");
    assert_eq!(token_field.accesskit_node().role(), Role::PasswordInput);
    token_harness
        .get_by_role_and_label(Role::Button, "Show token")
        .click();
    token_harness.run();
    assert!(token_harness.state().token_visible);
    assert_eq!(
        token_harness
            .get_by_label("Personal access token")
            .accesskit_node()
            .role(),
        Role::TextInput
    );
    token_harness
        .get_by_role_and_label(Role::Button, "Hide token")
        .click();
    token_harness.run();
    assert!(!token_harness.state().token_visible);

    // Shift+Enter must not submit the token field; unmodified Enter submits it.
    token_harness.get_by_label("Personal access token").focus();
    token_harness.run();
    token_harness.key_press_modifiers(Modifiers::SHIFT, egui::Key::Enter);
    token_harness.run();
    assert!(token_harness.state().token_error.is_none());
    token_harness.get_by_label("Personal access token").focus();
    token_harness.run();
    token_harness.key_press(egui::Key::Enter);
    token_harness.run();
    assert!(token_harness.state().token_error.is_some());

    token_harness.state_mut().token_error = None;
    token_harness.run();
    token_harness
        .get_by_role_and_label(Role::Button, "Check and save")
        .click();
    token_harness.run();
    assert!(token_harness.state().token_error.is_some());
    token_harness.check_accessibility();

    // New input text clears the previous token error banner.
    token_harness
        .get_by_label("Personal access token")
        .type_text("x");
    token_harness.run();
    assert!(token_harness.state().token_error.is_none());
    token_harness.state_mut().token_input.clear();
    token_harness.state_mut().token_busy = true;
    token_harness.run_steps(2);
    token_harness.check_accessibility();
    token_harness.state_mut().token_busy = false;
    token_harness.run();

    // 1b. Token screen at 640x400 keeps "Check and save" reachable via scroll.
    let mut token_min = build_eframe_harness(&rt, vec2(640.0, 400.0), None, None, |_| {});
    assert_theme_cycle(&mut token_min);
    token_min.check_accessibility();
    token_min
        .get_by_role_and_label(Role::Button, "Check and save")
        .scroll_to_me();
    token_min.run();
    let check_rect = token_min
        .get_by_role_and_label(Role::Button, "Check and save")
        .rect();
    assert!(
        check_rect.min.y >= 0.0 && check_rect.max.y <= 400.5,
        "Check and save must scroll into view at 640x400: {check_rect:?}"
    );

    // 2. Devices screen: populated fleet with `running`, `pending`, `shutdown`, and foreign run.
    let mut devices_harness = build_eframe_harness(
        &rt,
        vec2(1280.0, 720.0),
        Some("sample-token"),
        None,
        |app| {
            app.devices_loaded = true;
            app.devices_loading = false;
            app.devices = vec![
                sample_device(1, "living-room-stb", DeviceState::Shutdown, None),
                sample_device(2, "qa-shared-tv", DeviceState::Running, Some(99)),
                sample_device(3, "boot-unit", DeviceState::Pending, None),
            ];
        },
    );
    assert_eq!(devices_harness.state().screen, Screen::Devices);
    assert_theme_cycle(&mut devices_harness);
    devices_harness.check_accessibility();
    assert!(
        devices_harness
            .query_by_role_and_label(Role::Button, "Start")
            .is_some()
    );
    assert!(
        devices_harness
            .query_by_role_and_label(Role::Button, "Attach")
            .is_some()
    );

    // 2b. Devices empty, load-error, and wait states cycle themes and pass accessibility.
    devices_harness.state_mut().devices.clear();
    devices_harness.run();
    assert_theme_cycle(&mut devices_harness);
    devices_harness.check_accessibility();
    devices_harness.state_mut().devices_error = Some(String::from("Network timeout."));
    devices_harness.run();
    assert_theme_cycle(&mut devices_harness);
    devices_harness.check_accessibility();
    devices_harness.state_mut().devices_loaded = false;
    devices_harness.state_mut().devices_loading = true;
    devices_harness.run_steps(2);
    devices_harness.check_accessibility();

    // 2c. Devices screen at 640x400 cycles themes and keeps primary controls reachable.
    let mut devices_min =
        build_eframe_harness(&rt, vec2(640.0, 400.0), Some("sample-token"), None, |app| {
            app.devices_loaded = true;
            app.devices_loading = false;
            app.devices = vec![sample_device(
                1,
                "living-room-stb",
                DeviceState::Shutdown,
                None,
            )];
        });
    assert_theme_cycle(&mut devices_min);
    devices_min.check_accessibility();
    assert!(
        devices_min
            .query_by_role_and_label(Role::Button, "New device")
            .is_some()
    );
    assert!(
        devices_min
            .query_by_role_and_label(Role::Button, "Refresh")
            .is_some()
    );
    assert!(
        devices_min
            .query_by_role_and_label(Role::Button, "Start")
            .is_some()
    );

    // 3. Viewer screen with runtime warning HUD, timed toast, audio slider, and status telemetry.
    let mut viewer_harness = build_viewer_harness(
        &rt,
        vec2(1280.0, 720.0),
        Some("sample-dev-pass"),
        Some(240),
        true,
    );
    let toast_text = "Saved still to /tmp/sample-still.png.";
    let now = viewer_harness.state().now;
    viewer_harness.state_mut().app.windows[0].message = Some(TimedMessage {
        text: String::from(toast_text),
        shown_at: now,
        is_error: false,
    });
    viewer_harness.run();
    assert_theme_cycle(&mut viewer_harness);
    viewer_harness.check_accessibility();
    let warning_text =
        "the run stops in 4 minutes (max_runtime 5m); RCE has no route that adds time";
    assert!(
        viewer_harness
            .query_by_role_and_label(Role::Label, warning_text)
            .is_some(),
        "Runtime warning HUD text must expose an AccessKit Label node"
    );
    assert!(
        viewer_harness
            .query_by_role_and_label(Role::Label, toast_text)
            .is_some(),
        "Timed toast HUD text must expose an AccessKit Label node"
    );
    assert_eq!(
        viewer_harness
            .get_by_role(Role::Slider)
            .accesskit_node()
            .label()
            .as_deref(),
        Some("WINDOW AUDIO"),
        "Volume slider must expose WINDOW AUDIO as its AccessKit label"
    );
    for row in PANEL_ROWS {
        for &button in *row {
            assert!(
                viewer_harness
                    .query_by_role_and_label(Role::Button, button.label())
                    .is_some(),
                "Remote button {} must expose an AccessKit Button node",
                button.label()
            );
        }
    }
    viewer_harness
        .get_by_role_and_label(Role::Button, "Hide")
        .click();
    viewer_harness.run();
    assert!(
        viewer_harness.state().app.windows[0]
            .dismissed_warning
            .is_some()
    );
    assert!(
        viewer_harness
            .query_by_role_and_label(Role::Button, "Hide")
            .is_none()
    );
    assert!(
        viewer_harness
            .query_by_role_and_label(Role::Label, warning_text)
            .is_none()
    );

    // Confirm the volume slider keeps its AccessKit name even when audio fails with empty text.
    let failed_audio = OutputState::Failed {
        message: String::new(),
    };
    let audio_control = AudioControl::new(true);
    let view = ready_session_view(Some(3_525), false);
    let mut failed_audio_harness = Harness::builder()
        .with_size(vec2(640.0, 400.0))
        .with_context_setup(|ctx| {
            crate::fonts::install(ctx);
            theme::install(ctx);
        })
        .build_ui(|ui| {
            super::draw_viewer_inspector_panel(
                ui,
                PanelSide::Right,
                Some(&view),
                640.0,
                false,
                &failed_audio,
                &audio_control,
            );
        });
    failed_audio_harness.run();
    failed_audio_harness.check_accessibility();
    assert_eq!(
        failed_audio_harness
            .get_by_role(Role::Slider)
            .accesskit_node()
            .label()
            .as_deref(),
        Some("WINDOW AUDIO")
    );

    // Cycle Remote side: right -> left -> hidden -> right.
    viewer_harness
        .get_by_role_and_label(Role::Button, "Remote: right")
        .click();
    viewer_harness.run();
    assert_eq!(
        viewer_harness.state().app.windows[0].panel_side,
        PanelSide::Left
    );
    viewer_harness.check_accessibility();
    viewer_harness
        .get_by_role_and_label(Role::Button, "Remote: left")
        .click();
    viewer_harness.run();
    assert_eq!(
        viewer_harness.state().app.windows[0].panel_side,
        PanelSide::Hidden
    );
    viewer_harness.check_accessibility();
    viewer_harness
        .get_by_role_and_label(Role::Button, "Remote: hidden")
        .click();
    viewer_harness.run();
    assert_eq!(
        viewer_harness.state().app.windows[0].panel_side,
        PanelSide::Right
    );

    // 3b. Viewer at 640x400 with warning HUD and toast passes accessibility in both themes.
    let mut viewer_min = build_viewer_harness(
        &rt,
        vec2(640.0, 400.0),
        Some("sample-dev-pass"),
        Some(240),
        true,
    );
    let min_now = viewer_min.state().now;
    viewer_min.state_mut().app.windows[0].message = Some(TimedMessage {
        text: String::from(toast_text),
        shown_at: min_now,
        is_error: false,
    });
    for pref in [ThemePreference::Dark, ThemePreference::Light] {
        pref.apply(&viewer_min.ctx);
        viewer_min.run();
        viewer_min.check_accessibility();
        assert!(
            viewer_min
                .query_by_role_and_label(Role::Label, warning_text)
                .is_some()
        );
        assert!(
            viewer_min
                .query_by_role_and_label(Role::Label, toast_text)
                .is_some()
        );
    }
}

#[test]
fn kittest_modal_escape_honors_busy_and_approval() {
    let rt = test_runtime();
    let mut harness = build_eframe_harness(
        &rt,
        vec2(1280.0, 720.0),
        Some("sample-token"),
        None,
        |app| {
            app.devices_loaded = true;
            app.devices_loading = false;
            app.devices = vec![sample_device(1, "qa-box", DeviceState::Shutdown, None)];
        },
    );

    // Idle NewDevice opens on click and closes on Escape.
    harness
        .get_by_role_and_label(Role::Button, "New device")
        .click();
    harness.run();
    assert!(matches!(
        harness.state().dialog,
        Some(Dialog::NewDevice { .. })
    ));
    assert!(harness.get_by_label("Name").is_focused());
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.state().dialog.is_none());

    // Busy NewDevice must ignore Escape and keep buttons disabled.
    harness.state_mut().dialog = Some(Dialog::NewDevice {
        name: String::from("busy-box"),
        kind: String::from("stb"),
        error: None,
        busy: true,
        needs_focus: false,
    });
    harness.run_steps(2);
    harness.check_accessibility();
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Create")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Cancel")
            .accesskit_node()
            .is_disabled()
    );
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    assert!(
        matches!(
            harness.state().dialog,
            Some(Dialog::NewDevice { busy: true, .. })
        ),
        "Escape must not dismiss a busy NewDevice modal"
    );
    // Busy NewDevice must also ignore a backdrop click.
    click_backdrop(&mut harness);
    harness.run_steps(2);
    assert!(
        matches!(
            harness.state().dialog,
            Some(Dialog::NewDevice { busy: true, .. })
        ),
        "Backdrop click must not dismiss a busy NewDevice modal"
    );
    harness.state_mut().dialog = None;
    harness.run();

    // Approval closes on Escape, and the device list stays.
    harness.state_mut().screen = Screen::Devices;
    harness.state_mut().dialog = Some(Dialog::Approval {
        device: sample_device(2, "shared-tv", DeviceState::Running, Some(77)),
        options: Box::new(SessionOptions::default()),
    });
    harness.run();
    assert!(
        harness
            .query_by_role_and_label(Role::Button, "Attach")
            .is_some()
    );
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.state().dialog.is_none());
    assert_eq!(harness.state().screen, Screen::Devices);

    // A backdrop click also closes Approval, and the device list stays.
    harness.state_mut().dialog = Some(Dialog::Approval {
        device: sample_device(2, "shared-tv", DeviceState::Running, Some(77)),
        options: Box::new(SessionOptions::default()),
    });
    harness.run();
    click_backdrop(&mut harness);
    harness.run();
    assert!(harness.state().dialog.is_none());
    assert_eq!(harness.state().screen, Screen::Devices);

    // Start dialog with an open ComboBox popup consumes the first Escape for the popup only.
    let snaps = vec![SnapshotView {
        id: 1,
        name: Some(String::from("clean-dev")),
        base: false,
        live: false,
        ready: Some(true),
        created_at: String::from("2026-12-18T00:00:00Z"),
        note: None,
        parent_id: None,
        firmware: None,
        firmware_id: None,
    }];
    let fws = vec![FirmwareView {
        id: String::from("fw-1"),
        name: Some(String::from("v16.1.4 b1213")),
        device_type: String::from("stb"),
    }];
    harness.state_mut().dialog = Some(Dialog::Start {
        device: sample_device(1, "qa-box", DeviceState::Shutdown, None),
        choices: Some(start_choices(&snaps, &fws, "stb")),
        form: start_form(Duration::from_secs(3_600)),
        error: None,
    });
    harness.run();
    harness.get_by_label("Snapshot").click();
    harness.run();
    assert!(egui::Popup::is_any_open(&harness.ctx));

    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(!egui::Popup::is_any_open(&harness.ctx));
    assert!(
        matches!(harness.state().dialog, Some(Dialog::Start { .. })),
        "First Escape must close only the open ComboBox popup"
    );

    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(
        harness.state().dialog.is_none(),
        "Second Escape must close the Start modal"
    );
}

#[test]
fn kittest_modal_close_never_leaks_enter_or_escape_to_viewer() {
    let rt = test_runtime();
    let mut harness = build_viewer_harness(
        &rt,
        vec2(1280.0, 720.0),
        Some("sample-dev-pass"),
        Some(3_525),
        false,
    );

    // Confirm normal Viewer keyboard translation works before modal checks.
    harness.key_down(egui::Key::ArrowRight);
    harness.step();
    assert_eq!(harness.state().app.windows[0].translator.held().len(), 1);
    harness.key_up(egui::Key::ArrowRight);
    harness.step();
    assert!(harness.state().app.windows[0].translator.held().is_empty());

    // StopConfirm releases a held ArrowUp key and closes on Escape with zero Back leak.
    harness.key_down(egui::Key::ArrowUp);
    harness.step();
    assert_eq!(harness.state().app.windows[0].translator.held().len(), 1);

    harness.get_by_role_and_label(Role::Button, "Stop").click();
    harness.run();
    assert!(matches!(
        harness.state().app.windows[0].dialog,
        Some(Dialog::StopConfirm { .. })
    ));
    assert!(
        harness.state().app.windows[0].translator.held().is_empty(),
        "StopConfirm must release held viewer keys when it opens"
    );

    harness.key_down(egui::Key::Escape);
    harness.step();
    assert!(harness.state().app.windows[0].dialog.is_none());
    assert!(
        harness.state().app.windows[0].translator.held().is_empty(),
        "Escape press that closes StopConfirm must not leak Back to viewer input"
    );
    harness.key_up(egui::Key::Escape);
    harness.step();
    assert!(harness.state().app.windows[0].translator.held().is_empty());

    // Snapshot with a focused Name field closes on Escape with zero Back leak.
    harness
        .get_by_role_and_label(Role::Button, "Snapshot")
        .click();
    harness.run();
    assert!(matches!(
        harness.state().app.windows[0].dialog,
        Some(Dialog::Snapshot { .. })
    ));
    assert!(harness.get_by_label("Name").is_focused());
    harness.key_down(egui::Key::Escape);
    harness.step();
    assert!(
        harness.state().app.windows[0].dialog.is_none(),
        "First Escape must close Snapshot even while Name has focus"
    );
    assert!(
        harness.state().app.windows[0].translator.held().is_empty(),
        "Escape press that closes Snapshot must not leak Back to viewer input"
    );
    harness.key_up(egui::Key::Escape);
    harness.step();
    assert!(harness.state().app.windows[0].translator.held().is_empty());

    // Snapshot submits on Enter with zero Select leak.
    harness
        .get_by_role_and_label(Role::Button, "Snapshot")
        .click();
    harness.run();
    assert!(matches!(
        harness.state().app.windows[0].dialog,
        Some(Dialog::Snapshot { .. })
    ));
    let snap_input = harness.get_by_label("Name");
    assert!(snap_input.is_focused());
    snap_input.type_text("clean-dev-state");
    harness.run();

    harness.key_down(egui::Key::Enter);
    harness.step();
    assert!(
        harness.state().app.windows[0].dialog.is_none(),
        "Enter must submit and close Snapshot"
    );
    assert!(
        harness.state().app.windows[0].translator.held().is_empty(),
        "Enter press that submits Snapshot must not leak Select to viewer input"
    );
    harness.key_up(egui::Key::Enter);
    harness.step();
    assert!(harness.state().app.windows[0].translator.held().is_empty());

    // Sideload with a focused Archive path field closes on Escape with zero Back leak.
    harness
        .get_by_role_and_label(Role::Button, "Sideload")
        .click();
    harness.run();
    assert!(matches!(
        harness.state().app.windows[0].dialog,
        Some(Dialog::Sideload { .. })
    ));
    assert!(harness.get_by_label("Archive path").is_focused());
    harness.key_down(egui::Key::Escape);
    harness.step();
    assert!(
        harness.state().app.windows[0].dialog.is_none(),
        "First Escape must close Sideload even while Archive path has focus"
    );
    assert!(
        harness.state().app.windows[0].translator.held().is_empty(),
        "Escape press that closes Sideload must not leak Back to viewer input"
    );
    harness.key_up(egui::Key::Escape);
    harness.step();
    assert!(harness.state().app.windows[0].translator.held().is_empty());

    // Sideload submits on Enter with zero Select leak.
    harness
        .get_by_role_and_label(Role::Button, "Sideload")
        .click();
    harness.run();
    assert!(matches!(
        harness.state().app.windows[0].dialog,
        Some(Dialog::Sideload { .. })
    ));
    let path_input = harness.get_by_label("Archive path");
    assert!(path_input.is_focused());
    path_input.type_text("/tmp/sample-channel.zip");
    harness.run();

    harness.key_down(egui::Key::Enter);
    harness.step();
    assert!(
        harness.state().app.windows[0].dialog.is_none(),
        "Enter must submit and close Sideload"
    );
    assert!(
        harness.state().app.windows[0].translator.held().is_empty(),
        "Enter press that submits Sideload must not leak Select to viewer input"
    );
    harness.key_up(egui::Key::Enter);
    harness.step();
    assert!(harness.state().app.windows[0].translator.held().is_empty());

    // An Enter press on a focused status bar button sends no Select key.
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Remote: right")
        .focus();
    harness.run();
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Remote: right")
            .is_focused()
    );
    harness.key_down(egui::Key::Enter);
    harness.step();
    assert_eq!(harness.state().app.windows[0].panel_side, PanelSide::Left);
    assert!(harness.state().app.windows[0].translator.held().is_empty());
    harness.key_up(egui::Key::Enter);
    harness.step();
    assert!(harness.state().app.windows[0].translator.held().is_empty());
    // Clear focus so normal viewer keyboard input resumes on the next frame.
    harness.ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
    harness.run();

    // Confirm viewer keyboard input works again on the next frame after the modal closes.
    harness.key_down(egui::Key::Enter);
    harness.step();
    assert_eq!(
        harness.state().app.windows[0].translator.held().len(),
        1,
        "Viewer must resume keyboard input on the frame after modal close"
    );
    harness.key_up(egui::Key::Enter);
    harness.step();
    assert!(harness.state().app.windows[0].translator.held().is_empty());
}

#[test]
fn kittest_sideload_without_dev_password_disables_actions_and_blocks_enter() {
    let rt = test_runtime();
    let mut harness = build_viewer_harness(&rt, vec2(1280.0, 720.0), None, Some(3_525), false);

    harness
        .get_by_role_and_label(Role::Button, "Sideload")
        .click();
    harness.run();
    assert!(matches!(
        harness.state().app.windows[0].dialog,
        Some(Dialog::Sideload { .. })
    ));
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Install")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Remove")
            .accesskit_node()
            .is_disabled()
    );

    harness
        .get_by_label("Archive path")
        .type_text("/tmp/sample-channel.zip");
    harness.run();
    harness.key_press(egui::Key::Enter);
    harness.run();
    assert!(
        matches!(
            harness.state().app.windows[0].dialog,
            Some(Dialog::Sideload { .. })
        ),
        "Enter must not submit Sideload when dev_password is absent"
    );
    assert!(harness.state().app.windows[0].translator.held().is_empty());
}

#[test]
fn kittest_all_modals_pass_accessibility_in_dark_and_light_at_default_and_min() {
    let rt = test_runtime();

    for size in [vec2(1280.0, 720.0), vec2(640.0, 400.0)] {
        let mut harness = build_eframe_harness(
            &rt,
            size,
            Some("sample-token"),
            Some("sample-dev-pass"),
            |app| {
                app.devices_loaded = true;
                app.devices_loading = false;
                app.devices = vec![sample_device(1, "qa-box", DeviceState::Shutdown, None)];
            },
        );

        for pref in [ThemePreference::Dark, ThemePreference::Light] {
            pref.apply(&harness.ctx);
            harness.run();

            let modals = [
                Dialog::NewDevice {
                    name: String::new(),
                    kind: String::from("stb"),
                    error: None,
                    busy: false,
                    needs_focus: true,
                },
                Dialog::Start {
                    device: sample_device(1, "qa-box", DeviceState::Shutdown, None),
                    choices: Some(start_choices(&[], &[], "stb")),
                    form: start_form(Duration::from_secs(3_600)),
                    error: None,
                },
                Dialog::Approval {
                    device: sample_device(2, "shared-tv", DeviceState::Running, Some(77)),
                    options: Box::new(SessionOptions::default()),
                },
                Dialog::Sideload {
                    path: String::new(),
                    error: None,
                    needs_focus: true,
                },
                Dialog::Snapshot {
                    name: String::new(),
                    error: None,
                    needs_focus: true,
                },
                Dialog::StopConfirm { run_id: Some(42) },
            ];

            for modal in modals {
                harness.state_mut().dialog = Some(modal);
                harness.run();
                harness.check_accessibility();
            }

            // Start in its wait state draws a spinner, so this check steps twice.
            harness.state_mut().dialog = Some(Dialog::Start {
                device: sample_device(1, "qa-box", DeviceState::Shutdown, None),
                choices: None,
                form: start_form(Duration::from_secs(3_600)),
                error: None,
            });
            harness.run_steps(2);
            harness.check_accessibility();

            harness.state_mut().dialog = Some(Dialog::StopConfirm { run_id: Some(42) });
            harness.run();
            click_backdrop(&mut harness);
            harness.run();
            assert!(
                harness.state().dialog.is_none(),
                "Backdrop click must close StopConfirm at {size:?} in {pref:?}"
            );
        }
    }
}

fn step_until(
    harness: &mut Harness<'_, RvApp>,
    timeout: Duration,
    label: &str,
    mut done: impl FnMut(&Harness<'_, RvApp>) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        harness.step();
        if done(harness) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timeout before {label} finished: screen={:?} dialog={} session={:?} msg={:?}",
            harness.state().screen,
            harness.state().dialog.is_some(),
            harness
                .state()
                .windows
                .first()
                .and_then(super::device_window::DeviceWindow::session)
                .map(|s| s.status().state),
            harness.state().message.as_ref().map(|m| m.text.as_str()),
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn kittest_eframe_live_standin_session_modals_and_remote_keys() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("multi-thread runtime must build");
    let standin = rt.block_on(async {
        let standin = RceStandIn::start().await;
        standin.set_auto_advance(Some(Duration::from_millis(20)));
        standin
    });
    let device_id = standin.add_device("studio-stb", "stb");
    standin.set_instance_ready(device_id, true);

    let dir = TempDir::new().expect("temp dir must build");
    let url = Url::parse(&standin.base_url()).expect("stand-in URL must parse");
    let inputs = GuiInputs {
        runtime: rt.handle().clone(),
        account_options: AccountOptions {
            endpoints: Endpoints::test_server(url),
            profile: String::from("test"),
            protect: ProtectList::default(),
            default_max_runtime: Duration::from_secs(3_600),
            journal_path: dir.path().join("journal.json"),
            request_timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(20),
            start_run_wait: Duration::from_secs(5),
            record_dir: None,
        },
        token: Some(Secret::new(standin.token())),
        token_store: Box::new(MemoryStore::default()),
        open: None,
        defaults: SessionOptions {
            video: VideoOptions {
                enabled: false,
                ..VideoOptions::default()
            },
            log_sources: Vec::new(),
            ..SessionOptions::default()
        },
        dev_password: Some(Secret::new("sample-dev-pass")),
        still_dir: dir.path().to_path_buf(),
        on_session: None,
        cancel: CancellationToken::new(),
        opens: crate::PendingOpens::default(),
    };

    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 720.0))
        .with_max_steps(8)
        .build_eframe(move |cc| {
            let outcome = Arc::new(Mutex::new(OutcomeSlot::default()));
            RvApp::new(cc, inputs, WindowOptions::default(), outcome)
        });

    // Wait for Devices screen to load the live device list from the stand-in.
    step_until(&mut harness, Duration::from_secs(10), "devices load", |h| {
        h.state().screen == Screen::Devices
            && h.state().devices_loaded
            && h.query_by_role_and_label(Role::Button, "Start").is_some()
    });
    harness.check_accessibility();

    // Start opens from the Devices table, loads stand-in choices, and starts the session.
    harness.get_by_role_and_label(Role::Button, "Start").click();
    step_until(
        &mut harness,
        Duration::from_secs(10),
        "start choices",
        |h| {
            matches!(
                h.state().dialog,
                Some(Dialog::Start {
                    choices: Some(_),
                    ..
                })
            )
        },
    );
    harness.run();
    harness.check_accessibility();

    // Find the Start button inside the modal (the table row sits near the right edge).
    let start_buttons: Vec<_> = harness
        .query_all_by_role_and_label(Role::Button, "Start")
        .collect();
    let modal_start = start_buttons
        .iter()
        .find(|btn| btn.rect().center().x < 1000.0)
        .expect("Start modal must expose its centered Start button");
    modal_start.click();
    drop(start_buttons);
    harness.run();

    // Wait until the real eframe::App::ui loop attaches and reaches SessionState::Ready.
    step_until(
        &mut harness,
        Duration::from_secs(15),
        "session ready",
        |h| {
            h.state()
                .windows
                .first()
                .and_then(super::device_window::DeviceWindow::session)
                .is_some_and(|session| session.status().state == SessionState::Ready)
        },
    );
    harness.run();
    harness.check_accessibility();

    // Focused Power activates on Enter and on Space+Text with zero key leak.
    let before_power_enter = standin.keys(device_id).len();
    harness.get_by_role_and_label(Role::Button, "Power").focus();
    harness.run();
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Power")
            .is_focused()
    );
    harness.key_press(egui::Key::Enter);
    harness.run();
    step_until(
        &mut harness,
        Duration::from_secs(5),
        "PowerOff Enter",
        |_| standin.keys(device_id).len() > before_power_enter,
    );
    assert_eq!(
        &standin.keys(device_id)[before_power_enter..],
        &[(String::from("keypress"), String::from("PowerOff"))],
        "Focused Power on Enter must send only PowerOff with zero Select leak"
    );

    let before_power_space = standin.keys(device_id).len();
    harness.input_mut().events.push(egui::Event::Key {
        key: egui::Key::Space,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    harness
        .input_mut()
        .events
        .push(egui::Event::Text(String::from(" ")));
    harness.step();
    harness.input_mut().events.push(egui::Event::Key {
        key: egui::Key::Space,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();
    step_until(
        &mut harness,
        Duration::from_secs(5),
        "PowerOff Space",
        |_| standin.keys(device_id).len() > before_power_space,
    );
    assert_eq!(
        &standin.keys(device_id)[before_power_space..],
        &[(String::from("keypress"), String::from("PowerOff"))],
        "Focused Power on Space must send only PowerOff with zero space text leak"
    );

    // Click the video viewport to clear button focus before pointer checks.
    let video_pos = pos2(300.0, 300.0);
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(video_pos));
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: video_pos,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: video_pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();
    assert!(harness.ctx.memory(|m| m.focused()).is_none());

    // Multi-frame primary click on OK emits one keydown and one keyup with no duplicate press.
    let before_ok = standin.keys(device_id).len();
    harness.get_by_role_and_label(Role::Button, "OK").click();
    harness.run();
    step_until(&mut harness, Duration::from_secs(5), "OK key", |_| {
        standin.keys(device_id).len() >= before_ok + 2
    });
    let ok_keys = &standin.keys(device_id)[before_ok..];
    assert_eq!(
        ok_keys,
        &[
            (String::from("keydown"), String::from("Select")),
            (String::from("keyup"), String::from("Select")),
        ],
        "Pointer click on OK must emit one keydown and one keyup with zero duplicate press"
    );

    // Single-frame primary tap on OK emits one Select keypress instead of silent loss.
    let ok_center = harness
        .get_by_role_and_label(Role::Button, "OK")
        .rect()
        .center();
    let before_tap = standin.keys(device_id).len();
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(ok_center));
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: ok_center,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: ok_center,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness.run();
    step_until(
        &mut harness,
        Duration::from_secs(5),
        "OK single-frame tap",
        |_| standin.keys(device_id).len() > before_tap,
    );
    assert_eq!(
        &standin.keys(device_id)[before_tap..],
        &[(String::from("keypress"), String::from("Select"))],
        "Single-frame primary tap on OK must emit one Select keypress"
    );

    // A primary drag off OK and back sends one keydown and one keyup only.
    let before_drag = standin.keys(device_id).len();
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(ok_center));
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: ok_center,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    harness.step();
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(video_pos));
    harness.step();
    harness
        .input_mut()
        .events
        .push(egui::Event::PointerMoved(ok_center));
    harness.step();
    harness.input_mut().events.push(egui::Event::PointerButton {
        pos: ok_center,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    harness.run();
    step_until(
        &mut harness,
        Duration::from_secs(5),
        "OK drag release",
        |_| standin.keys(device_id).len() >= before_drag + 2,
    );
    assert_eq!(
        &standin.keys(device_id)[before_drag..],
        &[
            (String::from("keydown"), String::from("Select")),
            (String::from("keyup"), String::from("Select")),
        ],
        "Held drag off and back onto OK must emit one keydown and one keyup only"
    );

    // Secondary and middle clicks on OK must send zero remote keys.
    let before_non_primary = standin.keys(device_id).len();
    for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
        harness
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(ok_center));
        harness.input_mut().events.push(egui::Event::PointerButton {
            pos: ok_center,
            button,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        harness.step();
        harness.input_mut().events.push(egui::Event::PointerButton {
            pos: ok_center,
            button,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        harness.run();
    }

    // AccessKit Click on Home sends one Home keypress and confirms silent non-primary clicks.
    harness.get_by_role_and_label(Role::Button, "Home").focus();
    harness.run();
    let home_id = harness
        .ctx
        .memory(|m| m.focused())
        .expect("Home must hold focus before AccessKit click");
    harness.ctx.memory_mut(|m| m.surrender_focus(home_id));
    harness.run();
    harness
        .input_mut()
        .events
        .push(egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target_tree: egui::accesskit::TreeId::ROOT,
                target_node: home_id.accesskit_id(),
                data: None,
            },
        ));
    harness.step();
    harness.run();
    step_until(
        &mut harness,
        Duration::from_secs(5),
        "Home AccessKit click",
        |_| standin.keys(device_id).len() > before_non_primary,
    );
    assert_eq!(
        &standin.keys(device_id)[before_non_primary..],
        &[(String::from("keypress"), String::from("Home"))],
        "Secondary/middle clicks must send zero keys and AccessKit Click must send Home"
    );

    // An Enter press on Snapshot through eframe::App::ui shows the toast with zero Select leak.
    let keys_before_snapshot = standin.keys(device_id).len();
    harness
        .get_by_role_and_label(Role::Button, "Snapshot")
        .click();
    harness.run();
    assert!(matches!(
        harness.state().windows[0].dialog,
        Some(Dialog::Snapshot { .. })
    ));
    harness.get_by_label("Name").type_text("kittest-snap");
    harness.run();
    harness.key_down(egui::Key::Enter);
    harness.step();
    assert!(harness.state().windows[0].dialog.is_none());
    harness.key_up(egui::Key::Enter);
    harness.step();
    step_until(
        &mut harness,
        Duration::from_secs(10),
        "snapshot toast",
        |h| {
            h.query_by_role_and_label(Role::Label, "Saved snapshot 'kittest-snap'.")
                .is_some()
        },
    );
    assert_eq!(
        standin.keys(device_id).len(),
        keys_before_snapshot,
        "Enter on Snapshot modal must leak zero Select keys to the stand-in"
    );

    // StopConfirm closes on Escape with zero Back leak to the stand-in.
    harness
        .get_by_role_and_label(Role::Button, "Stop")
        .scroll_to_me();
    harness.run();
    harness.get_by_role_and_label(Role::Button, "Stop").click();
    harness.run();
    assert!(matches!(
        harness.state().windows[0].dialog,
        Some(Dialog::StopConfirm { .. })
    ));
    harness.key_down(egui::Key::Escape);
    harness.step();
    assert!(harness.state().windows[0].dialog.is_none());
    harness.key_up(egui::Key::Escape);
    harness.step();
    harness.run();
    assert_eq!(
        standin.keys(device_id).len(),
        keys_before_snapshot,
        "Escape on StopConfirm must leak zero Back keys to the stand-in"
    );

    // Confirmed Stop shuts down the run and lets the window return to Devices.
    harness
        .get_by_role_and_label(Role::Button, "Stop")
        .scroll_to_me();
    harness.run();
    harness.get_by_role_and_label(Role::Button, "Stop").click();
    harness.run();
    let stop_buttons: Vec<_> = harness
        .query_all_by_role_and_label(Role::Button, "Stop")
        .collect();
    let modal_stop = stop_buttons
        .iter()
        .find(|btn| btn.rect().center().x < 1000.0)
        .expect("StopConfirm modal must expose its centered Stop button");
    modal_stop.click();
    drop(stop_buttons);
    // The video area can show a spinner while the device stops, so step one frame only.
    harness.step();
    step_until(&mut harness, Duration::from_secs(15), "session stop", |h| {
        h.state()
            .windows
            .first()
            .and_then(super::device_window::DeviceWindow::session)
            .is_some_and(|session| session.status().state.is_end())
    });

    // The Devices button stays on while the session runs and after it ends.
    assert!(
        !harness
            .get_by_role_and_label(Role::Button, "Devices")
            .accesskit_node()
            .is_disabled()
    );
    harness
        .get_by_role_and_label(Role::Button, "Devices")
        .click();
    harness.run();

    // A close of the device window removes it, and the Devices window shows the result.
    harness.state_mut().close_device_window(device_id);
    step_until(&mut harness, Duration::from_secs(10), "close result", |h| {
        h.state().windows.is_empty()
            && h.state()
                .message
                .as_ref()
                .is_some_and(|message| message.text.starts_with("studio-stb: "))
    });
    harness.run();
    harness.check_accessibility();
}

#[test]
fn kittest_late_results_of_a_closed_window_skip_the_new_window_of_the_device() {
    use crate::controller::{UiMsg, WindowTag};

    let rt = test_runtime();
    let inputs = test_inputs(&rt, None, None);
    // A device window with no session shows a wait spinner, so this test steps a fixed count
    // of frames.
    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 720.0))
        .build_eframe(move |cc| {
            let outcome = Arc::new(Mutex::new(OutcomeSlot::default()));
            let mut app = RvApp::new(cc, inputs, WindowOptions::default(), outcome);
            // The first window of device 7 closes before its open ends. Then a second
            // window of device 7 opens.
            app.add_test_window(7, "box-a");
            app.close_device_window(7);
            app.add_test_window(7, "box-a");
            app
        });
    harness.run_steps(2);
    let old = WindowTag {
        device_id: 7,
        open_id: 1,
    };
    let new = WindowTag {
        device_id: 7,
        open_id: 2,
    };
    assert_eq!(harness.state().windows.len(), 1);
    assert_eq!(harness.state().windows[0].tag(), new);

    let tx = harness.state().controller.sender();
    let failed = |text: &str| rv_engine::Error::new(rv_engine::ErrorKind::Failed, text);
    tx.send(UiMsg::Opened {
        tag: old,
        result: Err(failed("late open failure")),
        facts: None,
    })
    .expect("send");
    tx.send(UiMsg::StillSaved {
        tag: old,
        result: Err(failed("late still")),
    })
    .expect("send");
    tx.send(UiMsg::Closed {
        tag: old,
        result: Err(failed("late close")),
    })
    .expect("send");
    harness.run_steps(2);

    // The new window stays, and it shows no result of the old open.
    assert_eq!(harness.state().windows.len(), 1);
    assert!(harness.state().windows[0].message.is_none());
    assert_eq!(
        harness.state().message.as_ref().map(|m| m.text.as_str()),
        Some("Device 7: late close")
    );

    // A result of the new open goes to the new window.
    tx.send(UiMsg::Closed {
        tag: new,
        result: Err(failed("own close")),
    })
    .expect("send");
    harness.run_steps(2);
    assert_eq!(
        harness.state().windows[0]
            .message
            .as_ref()
            .map(|m| m.text.as_str()),
        Some("own close")
    );
}

/// Build the inputs of a window for the RCE stand-in at `standin`, with no video.
fn standin_inputs(rt: &tokio::runtime::Runtime, standin: &RceStandIn, dir: &TempDir) -> GuiInputs {
    let url = Url::parse(&standin.base_url()).expect("stand-in URL must parse");
    GuiInputs {
        runtime: rt.handle().clone(),
        account_options: AccountOptions {
            endpoints: Endpoints::test_server(url),
            profile: String::from("test"),
            protect: ProtectList::default(),
            default_max_runtime: Duration::from_secs(3_600),
            journal_path: dir.path().join("journal.json"),
            request_timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(20),
            start_run_wait: Duration::from_secs(5),
            record_dir: None,
        },
        token: Some(Secret::new(standin.token())),
        token_store: Box::new(MemoryStore::default()),
        open: None,
        defaults: standin_defaults(),
        dev_password: Some(Secret::new("sample-dev-pass")),
        still_dir: dir.path().to_path_buf(),
        on_session: None,
        cancel: CancellationToken::new(),
        opens: crate::PendingOpens::default(),
    }
}

fn standin_defaults() -> SessionOptions {
    SessionOptions {
        video: VideoOptions {
            enabled: false,
            ..VideoOptions::default()
        },
        log_sources: Vec::new(),
        ..SessionOptions::default()
    }
}

fn session_ready(harness: &Harness<'_, RvApp>, device_id: i64) -> bool {
    harness
        .state()
        .windows
        .iter()
        .find(|window| window.device_id() == device_id)
        .and_then(super::device_window::DeviceWindow::session)
        .is_some_and(|session| session.status().state == SessionState::Ready)
}

#[test]
fn kittest_eframe_two_device_windows_keep_their_own_sessions() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("multi-thread runtime must build");
    let standin = rt.block_on(async {
        let standin = RceStandIn::start().await;
        standin.set_auto_advance(Some(Duration::from_millis(20)));
        standin
    });
    let box_a = standin.add_device("box-a", "stb");
    let box_b = standin.add_device("box-b", "stb");
    standin.set_instance_ready(box_a, true);
    standin.set_instance_ready(box_b, true);
    let dir = TempDir::new().expect("temp dir must build");
    let inputs = standin_inputs(&rt, &standin, &dir);

    let outcome = Arc::new(Mutex::new(OutcomeSlot::default()));
    let app_outcome = Arc::clone(&outcome);
    let mut harness = Harness::builder()
        .with_size(vec2(1280.0, 720.0))
        .with_max_steps(8)
        .build_eframe(move |cc| RvApp::new(cc, inputs, WindowOptions::default(), app_outcome));
    step_until(&mut harness, Duration::from_secs(10), "devices load", |h| {
        h.state().devices_loaded && h.state().devices.len() == 2
    });

    // Each open makes its own device window with its own session.
    for (device_id, name) in [(box_a, "box-a"), (box_b, "box-b")] {
        let defaults = standin_defaults();
        let options = super::build_session_options(
            &defaults,
            device_id.to_string(),
            rv_engine::OpenMode::Auto,
            defaults.start.clone(),
            false,
        );
        harness
            .state_mut()
            .begin_open(device_id, String::from(name), options);
    }
    assert_eq!(harness.state().windows.len(), 2);
    step_until(&mut harness, Duration::from_secs(15), "two sessions", |h| {
        session_ready(h, box_a) && session_ready(h, box_b)
    });
    harness.run();
    for window in &harness.state().windows {
        let session = window.session().expect("each window has a session");
        assert_eq!(session.status().device_id, window.device_id());
    }

    // A second open of a device brings its window to the front and opens no new window.
    let defaults = standin_defaults();
    let again = super::build_session_options(
        &defaults,
        box_a.to_string(),
        rv_engine::OpenMode::Auto,
        defaults.start.clone(),
        false,
    );
    harness
        .state_mut()
        .begin_open(box_a, String::from("box-a"), again);
    assert_eq!(harness.state().windows.len(), 2);

    // The device list reads the new runs, and each device with a window has a Show button.
    step_until(
        &mut harness,
        Duration::from_secs(10),
        "two Show buttons",
        |h| h.query_all_by_role_and_label(Role::Button, "Show").count() == 2,
    );
    harness
        .query_all_by_role_and_label(Role::Button, "Show")
        .next()
        .expect("a Show button")
        .click_accesskit();
    harness.run();
    assert_eq!(harness.state().windows.len(), 2);

    // A remote button of one window sends its key to the device of that window only.
    let keys_before = standin.keys(box_a).len() + standin.keys(box_b).len();
    harness
        .query_all_by_role_and_label(Role::Button, "Home")
        .next()
        .expect("a Home button")
        .click_accesskit();
    harness.run();
    step_until(&mut harness, Duration::from_secs(5), "one Home key", |_| {
        standin.keys(box_a).len() + standin.keys(box_b).len() > keys_before
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        standin.keys(box_a).len() + standin.keys(box_b).len(),
        keys_before + 1,
        "one click must send one key to one device"
    );

    // A close of the Devices window asks first. Cancel keeps each window and session.
    request_root_close(&mut harness);
    assert!(matches!(
        &harness.state().dialog,
        Some(Dialog::QuitConfirm { lines, stops_run: true }) if lines.len() == 2
    ));
    assert_eq!(harness.state().windows.len(), 2);
    harness.run();
    harness.check_accessibility();
    harness
        .get_by_role_and_label(Role::Button, "Cancel")
        .click_accesskit();
    harness.run();
    assert!(harness.state().dialog.is_none());
    assert!(!harness.state().close_all_requested);
    assert_eq!(harness.state().windows.len(), 2);

    // A close of one window stops its owned run. The other session stays ready.
    harness.state_mut().close_device_window(box_a);
    assert_eq!(harness.state().windows.len(), 1);
    step_until(&mut harness, Duration::from_secs(15), "box-a close", |h| {
        h.state()
            .message
            .as_ref()
            .is_some_and(|message| message.text.starts_with("box-a: "))
    });
    assert_eq!(standin.device_status(box_a), "shutdown");
    assert!(session_ready(&harness, box_b));

    // The device list reads the stop. box-a has a Start button again, and box-b keeps Show.
    step_until(
        &mut harness,
        Duration::from_secs(10),
        "list after close",
        |h| {
            h.query_all_by_role_and_label(Role::Button, "Show").count() == 1
                && h.query_by_role_and_label(Role::Button, "Start").is_some()
        },
    );

    // "Close all" ends the process: the Devices window sends a close to itself.
    request_root_close(&mut harness);
    assert!(matches!(
        &harness.state().dialog,
        Some(Dialog::QuitConfirm { lines, .. })
            if lines.len() == 1 && lines[0].starts_with("box-b: run ") && lines[0].ends_with(" stops.")
    ));
    harness
        .get_by_role_and_label(Role::Button, "Close all")
        .click_accesskit();
    harness.step();
    assert!(harness.state().close_all_requested);
    let root_commands = &harness.output().viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(root_commands.contains(&egui::ViewportCommand::Close));

    // The outcome holds the first session, and each session in the sequence of the close.
    let gui_outcome = outcome
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let device_of = |session: &rv_engine::Session| session.status().device_id;
    assert_eq!(gui_outcome.session.as_ref().map(device_of), Some(box_a));
    let order: Vec<i64> = gui_outcome.sessions.iter().map(device_of).collect();
    assert_eq!(order, vec![box_a, box_b]);
}

/// Send a close request of the native Devices window for one frame, as the close button
/// does. Check that the app cancels the close.
fn request_root_close(harness: &mut Harness<'_, RvApp>) {
    harness
        .input_mut()
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .expect("the root viewport")
        .events
        .push(egui::ViewportEvent::Close);
    harness.step();
    let root_commands = &harness.output().viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(root_commands.contains(&egui::ViewportCommand::CancelClose));
}
