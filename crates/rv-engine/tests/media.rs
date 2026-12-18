//! Integration tests for [`rv_engine::Account::media`] and [`rv_engine::MediaTarget::probe`].
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, CancellationToken, ControlOptions, Endpoints, ErrorKind, ProbeOptions,
    ProtectList, Secret, StartOptions, TurnChoice,
};
use rv_testkit::media::{SyntheticSpec, synthetic_clip};
use rv_testkit::rce::{MediaStandInConfig, MediaStandInHandle, RceStandIn};
use tempfile::TempDir;
use url::Url;

const FOREIGN_USER_ID: &str = "00000000-0000-4000-8000-000000000099";

fn build_account(standin: &RceStandIn, journal_path: PathBuf, protect: ProtectList) -> Account {
    let url = Url::parse(&standin.base_url()).expect("stand-in URL");
    let options = AccountOptions {
        endpoints: Endpoints::test_server(url),
        profile: String::from("default"),
        protect,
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
    let clip = synthetic_clip(&SyntheticSpec {
        seconds: 3,
        ..Default::default()
    });
    let handle = standin
        .enable_media(MediaStandInConfig {
            clip,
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

#[tokio::test]
async fn account_media_enforces_target_and_url_rules() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("tempdir");
        let protect = ProtectList::new([String::from("prod-*")]).expect("protect list");
        let account = build_account(&standin, dir.path().join("journal.json"), protect);

        // No running device.
        let err = account
            .media(None, ControlOptions::default())
            .await
            .expect_err("no device");
        assert_eq!(err.kind(), ErrorKind::NotFound);

        // Protected device.
        let _prod = start_running(&standin, &account, "prod-1").await;
        let err = account
            .media(Some("prod-1"), ControlOptions::default())
            .await
            .expect_err("protected");
        assert_eq!(err.kind(), ErrorKind::Refused);

        // Pending device.
        let _pend = standin.add_device("pend-1", "stb");
        account
            .start_device("pend-1", StartOptions::default())
            .await
            .expect("start pending");
        let err = account
            .media(Some("pend-1"), ControlOptions::default())
            .await
            .expect_err("pending");
        assert_eq!(err.kind(), ErrorKind::Unavailable);

        // Foreign run without allow_foreign.
        let foreign = standin.add_device("foreign-1", "stb");
        standin.start_foreign_run(foreign, FOREIGN_USER_ID, "other");
        let err = account
            .media(Some("foreign-1"), ControlOptions::default())
            .await
            .expect_err("foreign");
        assert_eq!(err.kind(), ErrorKind::Refused);

        // Missing Janus media fields.
        let dev = start_running(&standin, &account, "dev-1").await;
        standin.set_media_fields_absent(dev, true);
        let err = account
            .media(Some("dev-1"), ControlOptions::default())
            .await
            .expect_err("no video data");
        assert_eq!(err.kind(), ErrorKind::Unavailable);
        standin.set_media_fields_absent(dev, false);

        // Janus URL mismatch.
        standin.set_janus_websocket_url(
            dev,
            Some(String::from("wss://evil.example.com/instance/x/janus")),
        );
        let err = account
            .media(Some("dev-1"), ControlOptions::default())
            .await
            .expect_err("url mismatch");
        assert_eq!(err.kind(), ErrorKind::Failed);
    })
    .await
    .expect("account media rules test timed out");
}

#[tokio::test]
async fn probe_validation_and_udp_run_with_clip() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("tempdir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let _dev = start_running(&standin, &account, "dev-1").await;

        // Duration out of range.
        for bad in [Duration::from_secs(0), Duration::from_secs(11 * 60)] {
            let target = account
                .media(Some("dev-1"), ControlOptions::default())
                .await
                .expect("target");
            let err = target
                .probe(
                    ProbeOptions {
                        duration: bad,
                        turn: TurnChoice::Udp,
                        clip: None,
                    },
                    CancellationToken::new(),
                )
                .await
                .expect_err("bad duration");
            assert_eq!(err.kind(), ErrorKind::Usage);
        }

        // Existing clip path.
        let existing = dir.path().join("exists.rvclip");
        fs::write(&existing, b"x").expect("write existing");
        let target = account
            .media(Some("dev-1"), ControlOptions::default())
            .await
            .expect("target");
        let err = target
            .probe(
                ProbeOptions {
                    duration: Duration::from_secs(2),
                    turn: TurnChoice::Udp,
                    clip: Some(existing),
                },
                CancellationToken::new(),
            )
            .await
            .expect_err("existing clip");
        assert_eq!(err.kind(), ErrorKind::Usage);

        // Full 2 s UDP probe with clip.
        let clip_path = dir.path().join("out.rvclip");
        let target = account
            .media(Some("dev-1"), ControlOptions::default())
            .await
            .expect("target");
        assert_eq!(target.target().device_name, "dev-1");
        let view = target
            .probe(
                ProbeOptions {
                    duration: Duration::from_secs(2),
                    turn: TurnChoice::Udp,
                    clip: Some(clip_path.clone()),
                },
                CancellationToken::new(),
            )
            .await
            .expect("probe succeeded");

        assert!(view.complete);
        assert_eq!(view.transport, "udp");
        assert_eq!(view.requested, TurnChoice::Udp);
        assert_eq!(view.fallback, None);
        assert!(view.video.units > 0);
        assert!(view.video.keyframes > 0);
        assert_eq!(
            view.video.keyframes_with_parameter_sets,
            view.video.keyframes
        );
        assert_eq!(view.video.width, Some(1920));
        assert_eq!(view.video.height, Some(1080));
        assert!(view.audio.packets > 0);
        let clip = view.clip.expect("clip summary");
        assert!(clip.records > 0);
        assert!(clip_path.exists());
    })
    .await
    .expect("probe UDP test timed out");
}

#[tokio::test]
async fn probe_cancel_and_turn_faults() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (standin, media) = start_media_standin().await;
        let dir = TempDir::new().expect("tempdir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let _dev = start_running(&standin, &account, "dev-1").await;

        // Cancel before end -> complete: false.
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            trigger.cancel();
        });
        let target = account
            .media(Some("dev-1"), ControlOptions::default())
            .await
            .expect("target");
        let view = target
            .probe(
                ProbeOptions {
                    duration: Duration::from_secs(10),
                    turn: TurnChoice::Udp,
                    clip: None,
                },
                cancel,
            )
            .await
            .expect("cancelled probe");
        assert!(!view.complete);

        // Refused TURN credentials -> Failed.
        media.turn().set_refuse_credentials(true);
        let target = account
            .media(Some("dev-1"), ControlOptions::default())
            .await
            .expect("target");
        let err = target
            .probe(
                ProbeOptions {
                    duration: Duration::from_secs(2),
                    turn: TurnChoice::Udp,
                    clip: None,
                },
                CancellationToken::new(),
            )
            .await
            .expect_err("refused creds");
        assert_eq!(err.kind(), ErrorKind::Failed);
        media.turn().set_refuse_credentials(false);

        // UDP blocked with TurnChoice::Udp -> TimeLimit.
        media.turn().set_udp_blocked(true);
        let target = account
            .media(Some("dev-1"), ControlOptions::default())
            .await
            .expect("target");
        let err = target
            .probe(
                ProbeOptions {
                    duration: Duration::from_secs(2),
                    turn: TurnChoice::Udp,
                    clip: None,
                },
                CancellationToken::new(),
            )
            .await
            .expect_err("UDP blocked");
        assert_eq!(err.kind(), ErrorKind::TimeLimit);
    })
    .await
    .expect("probe faults test timed out");
}
