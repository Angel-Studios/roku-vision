//! Integration tests for first actions, event order, secret safety, and the full session.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, ActionKind, Clock, CloseOptions, CloseOutcome, CloseReason, Endpoints,
    FirstActions, Journal, LaunchAction, LogSource, ManualClock, ProtectList, RemoteKey, Secret,
    Session, SessionEvent, SessionOptions, SessionState, SideloadAction, StateName, StillFormat,
    StillOptions, StopChoice, VideoOptions, WaitFor, install_crypto_provider, parse_key,
};
use rv_testkit::media::live_clip_packets;
use rv_testkit::rce::{MediaStandInConfig, MediaStandInHandle, RceStandIn};
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio::time::timeout;
use url::Url;

const TEST_LIMIT: Duration = Duration::from_secs(60);
const DEV_PASSWORD: &str = "made-up-dev-password";
const ARCHIVE: &[u8] = b"PK\x03\x04made-up-archive";

fn base_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn key(name: &str) -> RemoteKey {
    parse_key(name).expect("valid key")
}

fn build_account(standin: &RceStandIn, journal_path: PathBuf) -> Arc<Account> {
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
    Arc::new(Account::new(Secret::new(standin.token()), options).expect("create account"))
}

async fn start_media_standin() -> (RceStandIn, MediaStandInHandle) {
    install_crypto_provider();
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

async fn wait_real(mut done: impl FnMut() -> bool) {
    let task = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(20), task)
        .await
        .expect("real-time condition did not become true");
}

async fn reach_ready(standin: &RceStandIn, id: i64, session: &Session) {
    wait_real(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1).await;
    standin.advance(id);
    standin.set_instance_ready(id, true);
    session
        .wait(WaitFor::State(StateName::Ready), None)
        .await
        .expect("wait ready");
    wait_real(|| session.status().run_id.is_some()).await;
}

async fn close_and_shutdown(standin: &RceStandIn, id: i64, session: &Session) -> CloseOutcome {
    let stop_path = format!("/api/v1/devices/{id}/stop");
    let before = standin.request_count("POST", &stop_path);
    let cloned = session.clone();
    let handle = tokio::spawn(async move { cloned.close(CloseOptions::default()).await });
    wait_real(|| standin.request_count("POST", &stop_path) > before).await;
    standin.advance(id);
    handle.await.expect("close task").expect("close outcome")
}

fn drain_events(rx: &mut broadcast::Receiver<SessionEvent>) -> Vec<SessionEvent> {
    let mut out = Vec::new();
    while let Ok(event) = rx.try_recv() {
        out.push(event);
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_actions_run_in_order() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        standin.set_dev_password(id, DEV_PASSWORD);
        let clock = Arc::new(ManualClock::new(base_time()));

        let options = SessionOptions {
            device: String::from("box-1"),
            video: VideoOptions {
                enabled: false,
                ..VideoOptions::default()
            },
            log_sources: Vec::new(),
            first_actions: FirstActions {
                sideload: Some(SideloadAction {
                    archive: ARCHIVE.to_vec(),
                    password: Secret::new(DEV_PASSWORD),
                }),
                launch: Some(LaunchAction {
                    app: String::from("dev"),
                    params: Vec::new(),
                }),
                press: vec![key("Home")],
                press_delay: Duration::ZERO,
                text: Some(String::from("ab")),
            },
            ..SessionOptions::default()
        };

        let session = Session::open_with_clock(account, options, clock)
            .await
            .expect("open");
        reach_ready(&standin, id, &session).await;

        wait_real(|| session.status().first_actions.len() == 4).await;
        let actions = session.status().first_actions;
        let kinds: Vec<(ActionKind, bool)> = actions.iter().map(|a| (a.action, a.ok)).collect();
        assert_eq!(
            kinds,
            vec![
                (ActionKind::Sideload, true),
                (ActionKind::Launch, true),
                (ActionKind::Press, true),
                (ActionKind::Type, true),
            ]
        );
        assert!(actions.iter().all(|a| a.message.is_none()));

        assert_eq!(standin.installed_app(id).as_deref(), Some(ARCHIVE));
        assert_eq!(standin.ecp_launches(id), vec!["launch/dev"]);
        assert_eq!(
            standin.keys(id),
            vec![
                (String::from("keypress"), String::from("Home")),
                (String::from("keypress"), String::from("Lit_a")),
                (String::from("keypress"), String::from("Lit_b")),
            ]
        );

        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("close");
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_action_failure_stops_the_rest() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        standin.set_dev_password(id, DEV_PASSWORD);
        let clock = Arc::new(ManualClock::new(base_time()));

        let options = SessionOptions {
            device: String::from("box-1"),
            video: VideoOptions {
                enabled: false,
                ..VideoOptions::default()
            },
            log_sources: Vec::new(),
            first_actions: FirstActions {
                sideload: Some(SideloadAction {
                    archive: ARCHIVE.to_vec(),
                    password: Secret::new("wrong-password"),
                }),
                launch: Some(LaunchAction {
                    app: String::from("dev"),
                    params: Vec::new(),
                }),
                press: vec![key("Home")],
                press_delay: Duration::ZERO,
                text: Some(String::from("ab")),
            },
            ..SessionOptions::default()
        };

        let session = Session::open_with_clock(account, options, clock)
            .await
            .expect("open");
        reach_ready(&standin, id, &session).await;

        wait_real(|| !session.status().first_actions.is_empty()).await;
        tokio::time::sleep(Duration::from_millis(40)).await;

        let status = session.status();
        assert_eq!(status.state, SessionState::Ready);
        assert_eq!(status.first_actions.len(), 1);
        assert_eq!(status.first_actions[0].action, ActionKind::Sideload);
        assert!(!status.first_actions[0].ok);
        assert!(status.first_actions[0].message.is_some());
        assert!(standin.ecp_launches(id).is_empty());
        assert!(standin.keys(id).is_empty());

        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("close");
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_session_against_stand_ins() {
    timeout(TEST_LIMIT, async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let journal_path = dir.path().join("journal.json");
        let account = build_account(&standin, journal_path.clone());
        let id = standin.add_device("box-1", "stb");
        standin.set_dev_password(id, DEV_PASSWORD);
        standin.set_sideload_marker(id, 8085, Some(b"APP_STARTED\n"));
        let clock = Arc::new(ManualClock::new(base_time()));

        let options = SessionOptions {
            device: String::from("box-1"),
            video: VideoOptions {
                enabled: true,
                ..VideoOptions::default()
            },
            log_sources: vec![LogSource::Firmware, LogSource::Brightscript],
            first_actions: FirstActions {
                sideload: Some(SideloadAction {
                    archive: ARCHIVE.to_vec(),
                    password: Secret::new(DEV_PASSWORD),
                }),
                launch: Some(LaunchAction {
                    app: String::from("dev"),
                    params: Vec::new(),
                }),
                press: vec![key("Home")],
                press_delay: Duration::ZERO,
                text: None,
            },
            ..SessionOptions::default()
        };

        let session =
            Session::open_with_clock(account, options, Arc::clone(&clock) as Arc<dyn Clock>)
                .await
                .expect("open");
        let mut events = session.subscribe();
        reach_ready(&standin, id, &session).await;

        wait_real(|| session.status().first_actions.len() == 3).await;
        let actions = session.status().first_actions;
        assert!(actions.iter().all(|a| a.ok), "actions: {actions:?}");
        assert_eq!(actions[0].action, ActionKind::Sideload);
        assert_eq!(actions[1].action, ActionKind::Launch);
        assert_eq!(actions[2].action, ActionKind::Press);

        wait_real(|| {
            session
                .logs(LogSource::Brightscript, None, 100)
                .is_ok_and(|page| page.lines.iter().any(|entry| entry.text == "APP_STARTED"))
        })
        .await;

        session
            .wait(WaitFor::VideoLive, None)
            .await
            .expect("video live");

        let mut slot = session.frames().expect("frame slot");
        while slot.borrow_and_update().is_none() {
            slot.changed().await.expect("slot");
        }

        let stable_session = session.clone();
        let stable_handle = tokio::spawn(async move {
            stable_session
                .wait(
                    WaitFor::Stable {
                        quiet: Duration::from_secs(1),
                        threshold: 0.002,
                    },
                    None,
                )
                .await
        });
        wait_real(|| {
            clock.advance(Duration::from_millis(500));
            stable_handle.is_finished()
        })
        .await;
        stable_handle.await.expect("stable task").expect("stable");

        let still = session.still(StillOptions::default()).await.expect("still");
        assert_eq!(still.view.format, StillFormat::Png);
        assert_eq!(still.view.image.width, 1280);
        assert_eq!(still.view.image.height, 720);

        session
            .press(&[key("Down")], Duration::ZERO)
            .await
            .expect("down");
        session
            .press(&[key("Up")], Duration::ZERO)
            .await
            .expect("up");
        session.key_down(&key("Right")).await.expect("down right");
        let released = session.release_keys().await.expect("release");
        assert_eq!(released.len(), 1);

        wait_real(|| {
            session
                .logs(LogSource::Firmware, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;
        standin.push_firmware_log(id, "fw-1\n");
        standin.push_firmware_log(id, "fw-2\n");
        wait_real(|| {
            session
                .logs(LogSource::Firmware, None, 100)
                .is_ok_and(|page| {
                    page.lines.iter().any(|entry| entry.text == "fw-1")
                        && page.lines.iter().any(|entry| entry.text == "fw-2")
                })
        })
        .await;

        let outcome = close_and_shutdown(&standin, id, &session).await;
        assert_eq!(outcome.reason, CloseReason::StopAtExit);
        assert!(outcome.stop_sent);
        assert!(outcome.shutdown);
        let proof = outcome.proof.expect("proof");
        assert_eq!(proof.runtime_secs, 125);
        assert_eq!(proof.cost_usd, 0.006944);
        assert!(
            Journal::new(journal_path)
                .entries()
                .expect("entries")
                .is_empty()
        );

        let received = drain_events(&mut events);
        assert!(matches!(received.last(), Some(SessionEvent::Closed { .. })));
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_end_with_closed() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let options = SessionOptions {
            device: String::from("box-1"),
            video: VideoOptions {
                enabled: false,
                ..VideoOptions::default()
            },
            log_sources: Vec::new(),
            ..SessionOptions::default()
        };
        let session = Session::open_with_clock(account, options, clock)
            .await
            .expect("open");
        let mut events = session.subscribe();
        reach_ready(&standin, id, &session).await;
        let _ = close_and_shutdown(&standin, id, &session).await;

        let received = drain_events(&mut events);
        assert!(matches!(received.last(), Some(SessionEvent::Closed { .. })));
        let states: Vec<StateName> = received
            .iter()
            .filter_map(|event| match event {
                SessionEvent::State { state } => Some(state.name()),
                _ => None,
            })
            .collect();
        assert_eq!(
            states,
            vec![
                StateName::Booting,
                StateName::Ready,
                StateName::Stopping,
                StateName::Stopped,
            ]
        );
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn views_and_events_hold_no_secret() {
    timeout(TEST_LIMIT, async {
        let (standin, media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let dev_pw = "super-secret-dev-pw-99";
        let typed = "super-secret-typed-text-99";
        standin.set_dev_password(id, dev_pw);
        let clock = Arc::new(ManualClock::new(base_time()));

        let options = SessionOptions {
            device: String::from("box-1"),
            video: VideoOptions {
                enabled: true,
                ..VideoOptions::default()
            },
            log_sources: vec![LogSource::Firmware],
            first_actions: FirstActions {
                sideload: Some(SideloadAction {
                    archive: ARCHIVE.to_vec(),
                    password: Secret::new(dev_pw),
                }),
                launch: Some(LaunchAction {
                    app: String::from("dev"),
                    params: Vec::new(),
                }),
                press: vec![key("Home")],
                press_delay: Duration::ZERO,
                text: Some(String::from(typed)),
            },
            ..SessionOptions::default()
        };

        let session = Session::open_with_clock(account, options, clock)
            .await
            .expect("open");
        let mut events = session.subscribe();
        reach_ready(&standin, id, &session).await;

        wait_real(|| session.status().first_actions.len() == 4).await;
        session
            .wait(WaitFor::VideoLive, None)
            .await
            .expect("video live");
        wait_real(|| {
            session
                .logs(LogSource::Firmware, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;
        standin.push_firmware_log(id, "benign-line\n");
        wait_real(|| {
            session
                .logs(LogSource::Firmware, None, 10)
                .is_ok_and(|page| !page.lines.is_empty())
        })
        .await;

        let mut corpus = String::new();
        corpus.push_str(&serde_json::to_string(&session.status()).expect("status json"));
        let outcome = close_and_shutdown(&standin, id, &session).await;
        corpus.push_str(&serde_json::to_string(&outcome).expect("outcome json"));
        for event in drain_events(&mut events) {
            corpus.push_str(&serde_json::to_string(&event).expect("event json"));
        }

        let secrets = [
            standin.token(),
            "made-up-janus-secret",
            "made-up-pin",
            media.turn().username(),
            media.turn().password(),
            dev_pw,
            typed,
        ];
        for secret in secrets {
            assert!(!secret.is_empty());
            assert!(!corpus.contains(secret), "leaked secret: {secret}");
        }
    })
    .await
    .expect("test limit");
}
