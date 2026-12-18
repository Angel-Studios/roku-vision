//! Integration tests for engine still capture, render, clip capture, and doctor.
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, CancellationToken, CaptureOptions, CheckStatus, ControlOptions,
    Endpoints, ErrorKind, ProtectList, Secret, StartOptions, StillArea, StillFormat, StillOptions,
    TurnChoice, capture_from_clip, doctor,
};
use rv_testkit::media::live_clip_packets;
use rv_testkit::rce::{MediaStandInConfig, MediaStandInHandle, RceStandIn};
use serde_json::Value;
use tempfile::TempDir;
use url::Url;

fn parse_framemd5(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.rsplit(',').next().map(str::trim))
        .filter(|hash| !hash.is_empty())
        .map(str::to_owned)
        .collect()
}

fn is_md5_hex(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn build_account(standin: &RceStandIn, journal_path: PathBuf) -> Account {
    let url = Url::parse(&standin.base_url()).expect("stand-in URL");
    let options = AccountOptions {
        endpoints: Endpoints::test_server(url),
        profile: String::from("default"),
        protect: ProtectList::default(),
        default_max_runtime: DEFAULT_MAX_RUNTIME,
        journal_path,
        request_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(20),
        start_run_wait: START_RUN_WAIT,
        record_dir: None,
    };
    Account::new(Secret::new(standin.token()), options).expect("create account")
}

async fn start_media_standin() -> (RceStandIn, MediaStandInHandle) {
    let standin = RceStandIn::start().await;
    let handle = standin
        .enable_media(MediaStandInConfig {
            clip: live_clip_packets(),
            speed: 1.0,
            repeat: true,
            rtx: true,
            ..Default::default()
        })
        .await;
    (standin, handle)
}

async fn start_running(standin: &RceStandIn, account: &Account, name: &str) -> i64 {
    let id = standin.add_device(name, "stb");
    account
        .start_device(
            name,
            StartOptions {
                allow_protected: true,
                ..Default::default()
            },
        )
        .await
        .expect("start device");
    standin.advance(id);
    id
}

fn assert_no_secrets(text: &str, standin: &RceStandIn, media: &MediaStandInHandle) {
    let secrets = [
        standin.token(),
        "made-up-janus-secret",
        "made-up-pin",
        media.turn().username(),
        media.turn().password(),
    ];
    for secret in secrets {
        assert!(!secret.is_empty());
        assert!(
            !text.contains(secret),
            "output leaked secret value: {secret}"
        );
    }
}

#[tokio::test]
async fn live_capture_render_variants_and_no_secret_leak() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let (standin, media) = start_media_standin().await;
        let dir = TempDir::new().expect("tempdir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let dev_id = start_running(&standin, &account, "dev-still").await;

        let target = account
            .media(Some("dev-still"), ControlOptions::default())
            .await
            .expect("target");
        let run_id = target.target().run_id;
        let capture = target
            .capture(
                CaptureOptions {
                    turn: TurnChoice::Udp,
                    delay: Duration::ZERO,
                },
                CancellationToken::new(),
            )
            .await
            .expect("capture succeeded");
        assert_eq!(capture.source(), "live");
        assert_eq!(capture.frame_size(), (1920, 1080));

        // Default render: active area PNG with metadata.
        let rendered = capture
            .render(&StillOptions::default())
            .expect("render png");
        let (decoded, text) = rv_decode::decode_png_rgba(&rendered.bytes).expect("decode png");
        assert_eq!((decoded.width, decoded.height), (1280, 720));
        assert_eq!(text.len(), 1);
        assert_eq!(text[0].0, "roku-vision");
        let meta: Value = serde_json::from_str(&text[0].1).expect("metadata json");
        assert_eq!(meta["active_area"]["rule"], "ui_1280x720");

        let view = &rendered.view;
        assert_eq!(view.source, "live");
        assert_eq!(view.device_id, Some(dev_id));
        assert_eq!(view.run_id, Some(run_id));
        assert_eq!(view.transport.as_deref(), Some("udp"));
        assert_eq!(view.active_area.x, 0);
        assert_eq!(view.active_area.y, 0);
        assert_eq!(view.active_area.width, 1280);
        assert_eq!(view.active_area.height, 720);
        assert_eq!((view.image.width, view.image.height), (1280, 720));
        assert!(is_md5_hex(&view.image.rgba_md5));
        assert!(is_md5_hex(&view.frame.yuv_md5));
        assert_eq!(
            Some(view.decoder.backend.as_str()),
            rv_decode::host_backend().map(rv_decode::BackendKind::as_str)
        );
        assert!(view.times.first_frame_ms.is_some());

        let view_json = serde_json::to_string(view).expect("serialize view");
        assert_no_secrets(&view_json, &standin, &media);
        assert_no_secrets(&text[0].1, &standin, &media);

        // Full frame render.
        let full = capture
            .render(&StillOptions {
                area: StillArea::Full,
                ..Default::default()
            })
            .expect("render full");
        assert_eq!(
            (full.view.image.width, full.view.image.height),
            (1920, 1080)
        );

        // Downscaled width 640.
        let scaled = capture
            .render(&StillOptions {
                width: Some(640),
                ..Default::default()
            })
            .expect("render scaled");
        assert_eq!(
            (scaled.view.image.width, scaled.view.image.height),
            (640, 360)
        );

        // JPEG render.
        let jpeg = capture
            .render(&StillOptions {
                format: StillFormat::Jpeg,
                ..Default::default()
            })
            .expect("render jpeg");
        assert!(jpeg.bytes.starts_with(&[0xff, 0xd8]));

        // Validation errors.
        for bad_width in [8, 2000] {
            let err = capture
                .render(&StillOptions {
                    width: Some(bad_width),
                    ..Default::default()
                })
                .expect_err("bad width");
            assert_eq!(err.kind(), ErrorKind::Usage);
        }
        let err = capture
            .render(&StillOptions {
                format: StillFormat::Jpeg,
                quality: 0,
                ..Default::default()
            })
            .expect_err("bad quality");
        assert_eq!(err.kind(), ErrorKind::Usage);
    })
    .await
    .expect("live capture test timed out");
}

#[tokio::test]
async fn capture_rejects_long_delay_and_respects_cancel() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let (standin, media) = start_media_standin().await;
        let dir = TempDir::new().expect("tempdir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let _dev = start_running(&standin, &account, "dev-cancel").await;

        let target = account
            .media(Some("dev-cancel"), ControlOptions::default())
            .await
            .expect("target");
        let start = Instant::now();
        let err = match target
            .capture(
                CaptureOptions {
                    turn: TurnChoice::Udp,
                    delay: Duration::from_secs(31),
                },
                CancellationToken::new(),
            )
            .await
        {
            Ok(_) => panic!("expected Usage for 31s delay"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_no_secrets(err.message(), &standin, &media);

        let target = account
            .media(Some("dev-cancel"), ControlOptions::default())
            .await
            .expect("target");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let start = Instant::now();
        let res = target
            .capture(
                CaptureOptions {
                    turn: TurnChoice::Udp,
                    delay: Duration::ZERO,
                },
                cancel,
            )
            .await;
        assert!(start.elapsed() < Duration::from_secs(10));
        if let Err(err) = res {
            assert_eq!(err.kind(), ErrorKind::TimeLimit);
            assert_no_secrets(err.message(), &standin, &media);
        }
    })
    .await
    .expect("cancel test timed out");
}

#[tokio::test]
async fn capture_keeps_the_frame_when_the_media_session_ends_in_the_delay() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let (standin, media) = start_media_standin().await;
        media.set_hangup_after(Some(Duration::from_secs(3)));
        let dir = TempDir::new().expect("tempdir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let _dev = start_running(&standin, &account, "dev-hangup").await;

        let target = account
            .media(Some("dev-hangup"), ControlOptions::default())
            .await
            .expect("target");
        let capture = target
            .capture(
                CaptureOptions {
                    turn: TurnChoice::Udp,
                    delay: Duration::from_secs(8),
                },
                CancellationToken::new(),
            )
            .await
            .expect("a frame came before the hangup");
        assert_eq!(capture.frame_size(), (1920, 1080));
        let still = capture.render(&StillOptions::default()).expect("render");
        assert!(still.view.transport.is_none());
        assert!(still.view.times.first_frame_ms.is_some());
        assert_no_secrets(
            &serde_json::to_string(&still.view).expect("view JSON"),
            &standin,
            &media,
        );
    })
    .await
    .expect("hangup test timed out");
}

#[tokio::test]
async fn capture_from_clip_and_doctor() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let clip_path = rv_testkit::media_clip_path();
        let md5_text =
            fs::read_to_string(rv_testkit::media_framemd5_path()).expect("read clip.framemd5");
        let hashes = parse_framemd5(&md5_text);

        let at_zero = capture_from_clip(&clip_path, Duration::ZERO).expect("clip at 0s");
        assert_eq!(at_zero.source(), "clip");
        let view_zero = at_zero
            .render(&StillOptions::default())
            .expect("render 0s")
            .view;
        assert_eq!(view_zero.source, "clip");
        assert_eq!(view_zero.device_id, None);
        assert_eq!(view_zero.run_id, None);
        assert_eq!(view_zero.transport, None);
        assert_eq!(view_zero.frame.yuv_md5, hashes[0]);
        let first_ts = view_zero.frame.timestamp_90khz;

        let at_ten = capture_from_clip(&clip_path, Duration::from_secs(10)).expect("clip at 10s");
        let view_ten = at_ten
            .render(&StillOptions::default())
            .expect("render 10s")
            .view;
        assert!(view_ten.frame.timestamp_90khz <= first_ts + 900_000);
        let idx = (view_ten.frame.sequence - 1) as usize;
        assert_eq!(view_ten.frame.yuv_md5, hashes[idx]);

        let dir = TempDir::new().expect("tempdir");
        let missing = match capture_from_clip(&dir.path().join("absent.rvclip"), Duration::ZERO) {
            Ok(_) => panic!("expected NotFound"),
            Err(err) => err,
        };
        assert_eq!(missing.kind(), ErrorKind::NotFound);

        let bad_path = dir.path().join("bad.rvclip");
        fs::write(&bad_path, b"not a clip").expect("write bad clip");
        let bad = match capture_from_clip(&bad_path, Duration::ZERO) {
            Ok(_) => panic!("expected Usage"),
            Err(err) => err,
        };
        assert_eq!(bad.kind(), ErrorKind::Usage);

        let doc = doctor();
        assert!(doc.ok);
        assert_eq!(doc.checks.len(), 1);
        assert_eq!(doc.checks[0].name, "decoder");
        assert_eq!(doc.checks[0].status, CheckStatus::Ok);
        assert!(doc.checks[0].decoder.is_some());
    })
    .await
    .expect("clip and doctor test timed out");
}
