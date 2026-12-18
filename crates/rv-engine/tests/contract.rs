//! Contract tests for serialization, name parsers, and archive checks in `rv-engine`.

use std::collections::BTreeMap;
use std::fmt::Debug;

use rv_engine::{
    ActionKind, ActionView, ActiveAppView, AppView, AreaView, CloseOutcome, CloseReason, ColorView,
    DecodeStatsView, DecoderView, EcpView, Error, ErrorKind, FrameView, ImageView,
    InstallerMessageView, KeyAction, KeysOutcome, LaunchOutcome, LogEntry, LogLine, LogPage,
    LogSource, MAX_ARCHIVE_BYTES, Notice, NoticeCode, RectView, RunClassView, RunProof,
    ScreenshotView, SessionEvent, SessionState, SessionView, SideloadResult, SideloadView,
    StateName, StillFormat, StillTimesView, TextOutcome, VideoState, WaitOutcome, check_archive,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

fn assert_round_trip_eq<T>(value: &T)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let text = serde_json::to_string(value).expect("serialize value");
    let decoded: T = serde_json::from_str(&text).expect("deserialize value");
    assert_eq!(&decoded, value);
}

fn assert_round_trip_json<T>(value: &T)
where
    T: Serialize + DeserializeOwned,
{
    let first = serde_json::to_string(value).expect("serialize first");
    let decoded: T = serde_json::from_str(&first).expect("deserialize value");
    let second = serde_json::to_string(&decoded).expect("serialize second");
    assert_eq!(second, first);
}

#[test]
fn session_views_round_trip() {
    let proof = RunProof {
        run_id: 42,
        status: String::from("completed"),
        ended_at: Some(String::from("2026-12-17T00:01:00Z")),
        runtime_secs: 60,
        cost_usd: 0.003333,
    };
    assert_round_trip_eq(&proof);

    let states = [
        SessionState::Starting,
        SessionState::Booting,
        SessionState::Ready,
        SessionState::Stopping,
        SessionState::Stopped {
            proof: Some(proof.clone()),
        },
        SessionState::Closed,
        SessionState::Failed {
            kind: String::from("time_limit"),
            message: String::from("wait limit"),
        },
    ];
    for state in &states {
        assert_round_trip_eq(state);
    }

    let video_states = [
        VideoState::Off,
        VideoState::Connecting { attempt: 1 },
        VideoState::Live {
            transport: String::from("udp"),
        },
        VideoState::Retry {
            attempt: 2,
            delay_ms: 1500,
            message: String::from("lost"),
        },
        VideoState::Failed {
            message: String::from("no decoder"),
        },
    ];
    for video in &video_states {
        assert_round_trip_eq(video);
    }

    for kind in [
        ActionKind::Sideload,
        ActionKind::Launch,
        ActionKind::Press,
        ActionKind::Type,
    ] {
        assert_round_trip_eq(&kind);
    }

    let action = ActionView {
        action: ActionKind::Launch,
        ok: true,
        message: Some(String::from("started")),
    };
    assert_round_trip_eq(&action);

    for class in [
        RunClassView::Owned,
        RunClassView::User,
        RunClassView::Foreign,
    ] {
        assert_round_trip_eq(&class);
    }

    for code in [
        NoticeCode::TokenExpiresSoon,
        NoticeCode::TestServer,
        NoticeCode::OpenOwnedRun,
        NoticeCode::StopInProgress,
        NoticeCode::Recording,
        NoticeCode::RuntimeWarning,
        NoticeCode::IdleStop,
        NoticeCode::StopWaitTimeLimit,
        NoticeCode::RunEnded,
        NoticeCode::RunChanged,
        NoticeCode::NoRunRecord,
        NoticeCode::ProtectedSkipped,
        NoticeCode::ReapNeedsApproval,
        NoticeCode::StaleInstance,
    ] {
        assert_round_trip_eq(&code);
    }

    let notice = Notice {
        code: NoticeCode::StaleInstance,
        message: String::from("removed stale file"),
    };
    assert_round_trip_eq(&notice);

    let session = SessionView {
        device_id: 7,
        device_name: String::from("device-1"),
        run_id: Some(42),
        class: Some(RunClassView::Owned),
        attached: false,
        keep_running: true,
        state: SessionState::Ready,
        video: VideoState::Live {
            transport: String::from("tls"),
        },
        max_runtime_secs: Some(3600),
        runtime_secs: Some(120),
        remaining_secs: Some(3480),
        cost_usd: Some(0.006667),
        idle_stop_secs: Some(600),
        idle_secs: 12,
        held_keys: vec![String::from("Up")],
        first_actions: vec![action.clone()],
        notices: vec![notice.clone()],
    };
    assert_round_trip_eq(&session);

    for reason in [
        CloseReason::StopAtExit,
        CloseReason::ExplicitStop,
        CloseReason::KeepRunning,
        CloseReason::Attached,
        CloseReason::NotRunning,
        CloseReason::IdleStop,
        CloseReason::Failed,
    ] {
        assert_round_trip_eq(&reason);
    }

    let outcome = CloseOutcome {
        device_id: 7,
        run_id: Some(42),
        class: Some(RunClassView::Owned),
        reason: CloseReason::ExplicitStop,
        stop_sent: true,
        shutdown: true,
        proof: Some(proof),
        notices: vec![notice.clone()],
    };
    assert_round_trip_eq(&outcome);

    let wait = WaitOutcome {
        condition: String::from("stable picture"),
        waited_ms: 850,
        state: SessionState::Ready,
        video: VideoState::Live {
            transport: String::from("udp"),
        },
        frame_sequence: Some(99),
        changed_fraction: Some(0.002),
    };
    assert_round_trip_eq(&wait);

    let events = [
        SessionEvent::State {
            state: SessionState::Booting,
        },
        SessionEvent::Video {
            video: VideoState::Connecting { attempt: 1 },
        },
        SessionEvent::Notice { notice },
        SessionEvent::Action { action },
        SessionEvent::Log {
            source: LogSource::Brightscript,
            cursor: 10,
            text: String::from("ready"),
        },
        SessionEvent::Closed { outcome },
    ];
    for event in &events {
        assert_round_trip_eq(event);
    }
}

#[test]
fn control_views_round_trip() {
    for action in [KeyAction::Press, KeyAction::Down, KeyAction::Up] {
        assert_round_trip_eq(&action);
    }

    let keys = KeysOutcome {
        device_id: 1,
        run_id: 2,
        action: KeyAction::Press,
        keys: vec![String::from("Home"), String::from("Select")],
        delay_ms: 100,
    };
    assert_round_trip_eq(&keys);

    let text = TextOutcome {
        device_id: 1,
        run_id: 2,
        characters: 5,
        delay_ms: 25,
    };
    assert_round_trip_eq(&text);

    let mut params = BTreeMap::new();
    params.insert(String::from("contentId"), String::from("abc"));
    let launch = LaunchOutcome {
        device_id: 1,
        run_id: 2,
        app_id: String::from("dev"),
        params,
        status: 200,
    };
    assert_round_trip_eq(&launch);

    let ecp = EcpView {
        device_id: 1,
        method: String::from("GET"),
        path: String::from("query/apps"),
        status: 200,
        content_type: Some(String::from("text/xml")),
        body: String::from("<apps/>"),
    };
    assert_round_trip_eq(&ecp);

    for result in [
        SideloadResult::Installed,
        SideloadResult::Identical,
        SideloadResult::Deleted,
    ] {
        assert_round_trip_eq(&result);
    }

    let message = InstallerMessageView {
        kind: String::from("success"),
        text: String::from("Install Success"),
    };
    assert_round_trip_eq(&message);

    let sideload = SideloadView {
        device_id: 1,
        run_id: 2,
        outcome: SideloadResult::Installed,
        route: String::from("/plugin_install"),
        messages: vec![message],
    };
    assert_round_trip_eq(&sideload);

    let app = AppView {
        id: Some(String::from("dev")),
        name: String::from("Sample"),
        kind: Some(String::from("appl")),
        version: Some(String::from("1.0.0")),
    };
    assert_round_trip_eq(&app);

    let active_app = ActiveAppView {
        device_id: 1,
        app: Some(app.clone()),
        screensaver: Some(app),
    };
    assert_round_trip_eq(&active_app);
}

#[test]
fn still_views_round_trip() {
    for format in [StillFormat::Png, StillFormat::Jpeg] {
        assert_round_trip_eq(&format);
    }

    let image = ImageView {
        width: 1280,
        height: 720,
        rgba_md5: String::from("0123456789abcdef0123456789abcdef"),
    };
    assert_round_trip_json(&image);

    let frame = FrameView {
        width: 1920,
        height: 1080,
        timestamp_90khz: 90_000,
        keyframe: true,
        sequence: 3,
        yuv_md5: String::from("fedcba9876543210fedcba9876543210"),
    };
    assert_round_trip_json(&frame);

    let active_area = AreaView {
        x: 0,
        y: 0,
        width: 1280,
        height: 720,
        rule: String::from("ui_1280x720"),
    };
    assert_round_trip_json(&active_area);

    let crop = RectView {
        x: 0,
        y: 0,
        width: 1280,
        height: 720,
    };
    assert_round_trip_json(&crop);

    let color = ColorView {
        matrix: String::from("bt709"),
        range: String::from("limited"),
    };
    assert_round_trip_json(&color);

    let decoder = DecoderView {
        backend: String::from("ffmpeg"),
        name: String::from("h264"),
        version: Some(String::from("60.0")),
        hardware: Some(false),
    };
    assert_round_trip_json(&decoder);

    let decode = DecodeStatsView {
        units: 10,
        frames: 9,
        skipped: 1,
        dropped: 0,
        errors: 0,
        resets: 0,
    };
    assert_round_trip_json(&decode);

    let times = StillTimesView {
        first_packet_ms: Some(10),
        first_keyframe_ms: Some(20),
        first_frame_ms: Some(30),
        capture_ms: 40,
        decode_ms_mean: 1.5,
        decode_ms_max: 3.25,
        convert_ms: 2.0,
        encode_ms: 5.0,
    };
    assert_round_trip_json(&times);

    let screenshot = ScreenshotView {
        source: String::from("live"),
        device_id: Some(7),
        run_id: Some(42),
        path: Some(String::from("out.png")),
        format: StillFormat::Png,
        bytes: 4096,
        image,
        frame,
        active_area,
        crop,
        color,
        decoder,
        decode,
        times,
        transport: Some(String::from("udp")),
    };
    assert_round_trip_json(&screenshot);
}

#[test]
fn log_types_round_trip() {
    for source in [
        LogSource::Firmware,
        LogSource::Brightscript,
        LogSource::Scenegraph,
        LogSource::Screensaver,
    ] {
        assert_round_trip_eq(&source);
    }

    let entry = LogEntry {
        cursor: 1,
        text: String::from("hello"),
    };
    assert_round_trip_eq(&entry);

    let page = LogPage {
        source: LogSource::Firmware,
        lines: vec![entry],
        next_cursor: 2,
        dropped: 0,
        connected: true,
    };
    assert_round_trip_eq(&page);

    let line = LogLine {
        source: String::from("brightscript"),
        port: Some(8085),
        text: String::from("ok"),
        cursor: Some(5),
    };
    assert_round_trip_eq(&line);
}

#[test]
fn from_name_and_state_name_serde() {
    for state in [
        StateName::Starting,
        StateName::Booting,
        StateName::Ready,
        StateName::Stopping,
        StateName::Stopped,
        StateName::Closed,
        StateName::Failed,
    ] {
        let name = state.as_str();
        assert_eq!(StateName::from_name(name), Some(state));
        let json = serde_json::to_string(&state).expect("serialize state");
        assert_eq!(json, format!("\"{name}\""));
        assert_eq!(
            serde_json::from_str::<StateName>(&json).expect("parse"),
            state
        );
    }
    assert_eq!(StateName::from_name("unknown"), None);

    for source in [
        LogSource::Firmware,
        LogSource::Brightscript,
        LogSource::Scenegraph,
        LogSource::Screensaver,
    ] {
        assert_eq!(LogSource::from_name(source.as_str()), Some(source));
    }
    assert_eq!(LogSource::from_name("unknown"), None);

    let kinds = [
        ErrorKind::Auth,
        ErrorKind::NotFound,
        ErrorKind::Ambiguous,
        ErrorKind::Busy,
        ErrorKind::AccountLimit,
        ErrorKind::TimeLimit,
        ErrorKind::Unavailable,
        ErrorKind::DeviceRefused,
        ErrorKind::Usage,
        ErrorKind::Refused,
        ErrorKind::Invalid,
        ErrorKind::Config,
        ErrorKind::Store,
        ErrorKind::Failed,
    ];
    assert_eq!(kinds.len(), 14);
    for kind in kinds {
        assert_eq!(ErrorKind::from_name(kind.as_str()), Some(kind));
    }
    assert_eq!(ErrorKind::from_name("unknown"), None);

    let err = Error::new(ErrorKind::Busy, "busy").with_api_code("already_active");
    assert_eq!(err.api_code(), Some("already_active"));
}

#[test]
fn log_line_cursor_serialization() {
    let without = LogLine {
        source: String::from("firmware"),
        port: None,
        text: String::from("boot"),
        cursor: None,
    };
    let text = serde_json::to_string(&without).expect("serialize without cursor");
    assert!(!text.contains("cursor"), "json: {text}");
    let decoded: LogLine = serde_json::from_str(&text).expect("deserialize without cursor");
    assert_eq!(decoded, without);

    let with = LogLine {
        source: String::from("firmware"),
        port: None,
        text: String::from("boot"),
        cursor: Some(5),
    };
    let text = serde_json::to_string(&with).expect("serialize with cursor");
    assert!(text.contains("\"cursor\":5"), "json: {text}");
}

#[test]
fn notice_code_stale_instance_serializes() {
    let text = serde_json::to_string(&NoticeCode::StaleInstance).expect("serialize notice");
    assert_eq!(text, "\"stale_instance\"");
}

#[test]
fn check_archive_validates_bytes() {
    let empty = check_archive(b"").expect_err("empty archive");
    assert_eq!(empty.kind(), ErrorKind::Usage);
    assert_eq!(empty.message(), "the archive is empty");

    let mut huge = vec![0u8; usize::try_from(MAX_ARCHIVE_BYTES).expect("usize") + 1];
    huge[..4].copy_from_slice(b"PK\x03\x04");
    let too_large = check_archive(&huge).expect_err("too large archive");
    assert_eq!(too_large.kind(), ErrorKind::Usage);
    assert_eq!(
        too_large.message(),
        format!("the archive is larger than {MAX_ARCHIVE_BYTES} bytes")
    );

    let bad = check_archive(b"not-a-zip").expect_err("bad signature");
    assert_eq!(bad.kind(), ErrorKind::Usage);
    assert_eq!(
        bad.message(),
        "the archive is not a ZIP file (no ZIP signature)"
    );

    check_archive(b"PK\x03\x04valid").expect("valid ZIP header");
}
