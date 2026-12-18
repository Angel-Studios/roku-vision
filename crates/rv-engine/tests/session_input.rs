//! Integration tests for the session input queue, held keys, idle stop, and warning.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, Clock, CloseOptions, CloseReason, Endpoints, ErrorKind, ManualClock,
    NoticeCode, ProtectList, RemoteKey, Secret, Session, SessionOptions, SessionState, StateName,
    StopChoice, VideoOptions, WaitFor, parse_key,
};
use rv_testkit::rce::RceStandIn;
use tempfile::TempDir;
use tokio::time::timeout;
use url::Url;

const TEST_LIMIT: Duration = Duration::from_secs(60);

fn base_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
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

fn session_options(device: &str) -> SessionOptions {
    SessionOptions {
        device: device.to_owned(),
        video: VideoOptions {
            enabled: false,
            ..VideoOptions::default()
        },
        log_sources: Vec::new(),
        ..SessionOptions::default()
    }
}

fn key(name: &str) -> RemoteKey {
    parse_key(name).expect("valid key")
}

async fn wait_real(mut done: impl FnMut() -> bool) {
    let task = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(10), task)
        .await
        .expect("real-time condition did not become true within 10 s");
}

async fn reach_ready_no_advance(standin: &RceStandIn, id: i64, session: &Session) {
    wait_real(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1).await;
    standin.advance(id);
    standin.set_instance_ready(id, true);
    session
        .wait(WaitFor::State(StateName::Ready), None)
        .await
        .expect("wait ready");
    wait_real(|| session.status().run_id.is_some()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_keeps_order_of_two_callers() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;

        let s1 = session.clone();
        let s2 = session.clone();
        let group_a = vec![key("Up"), key("Up"), key("Up")];
        let group_b = vec![key("Down"), key("Down"), key("Down")];
        let delay = Duration::from_millis(50);

        let (r1, r2) = tokio::join!(
            tokio::spawn(async move { s1.press(&group_a, delay).await }),
            tokio::spawn(async move { s2.press(&group_b, delay).await }),
        );
        r1.expect("task 1").expect("press 1");
        r2.expect("task 2").expect("press 2");

        let logged = standin.keys(id);
        assert_eq!(logged.len(), 6, "logged: {logged:?}");
        let names: Vec<&str> = logged
            .iter()
            .map(|(kind, name)| {
                assert_eq!(kind, "keypress");
                name.as_str()
            })
            .collect();
        let expected_ab = vec!["Up", "Up", "Up", "Down", "Down", "Down"];
        let expected_ba = vec!["Down", "Down", "Down", "Up", "Up", "Up"];
        assert!(
            names == expected_ab || names == expected_ba,
            "keys interleaved: {names:?}"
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
async fn input_held_keys_follow_down_and_up() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;

        session.key_down(&key("Right")).await.expect("down right");
        session.key_down(&key("Up")).await.expect("down up");
        session.key_down(&key("Right")).await.expect("dup right");
        session.key_up(&key("Up")).await.expect("up up");

        assert_eq!(session.status().held_keys, vec!["Right"]);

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
async fn input_release_sends_keyup_in_order_of_downs() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;

        session.key_down(&key("Left")).await.expect("down left");
        session.key_down(&key("Down")).await.expect("down down");

        let outcomes = session.release_keys().await.expect("release");
        assert_eq!(outcomes.len(), 2);
        assert!(session.status().held_keys.is_empty());

        let logged = standin.keys(id);
        assert_eq!(
            logged.as_slice(),
            &[
                (String::from("keydown"), String::from("Left")),
                (String::from("keydown"), String::from("Down")),
                (String::from("keyup"), String::from("Left")),
                (String::from("keyup"), String::from("Down")),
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
async fn input_close_releases_held_keys() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;

        session.key_down(&key("Right")).await.expect("down right");
        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("close");

        let logged = standin.keys(id);
        assert_eq!(
            logged.last(),
            Some(&(String::from("keyup"), String::from("Right")))
        );
        assert!(session.status().held_keys.is_empty());
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_before_ready_gives_unavailable() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("open");
        wait_real(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1).await;
        standin.advance(id);
        session
            .wait(WaitFor::State(StateName::Booting), None)
            .await
            .expect("booting");

        let err = session
            .press(&[key("Home")], Duration::ZERO)
            .await
            .expect_err("press before ready");
        assert_eq!(err.kind(), ErrorKind::Unavailable);
        assert!(err.message().contains("not ready"));

        let read_err = session.apps().await.expect_err("apps before ready");
        assert_eq!(read_err.kind(), ErrorKind::Unavailable);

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
async fn input_after_close_gives_unavailable() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;

        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("close");

        let err = session
            .press(&[key("Home")], Duration::ZERO)
            .await
            .expect_err("press after close");
        assert_eq!(err.kind(), ErrorKind::Unavailable);
        assert!(err.message().contains("ended"));

        let read_err = session
            .active_app()
            .await
            .expect_err("active_app after close");
        assert_eq!(read_err.kind(), ErrorKind::Unavailable);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn input_text_launch_and_reads() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;

        let empty_err = session
            .press(&[], Duration::ZERO)
            .await
            .expect_err("empty press");
        assert_eq!(empty_err.kind(), ErrorKind::Usage);

        session.text("ab", Duration::ZERO).await.expect("text");
        let logged = standin.keys(id);
        assert_eq!(
            logged.as_slice(),
            &[
                (String::from("keypress"), String::from("Lit_a")),
                (String::from("keypress"), String::from("Lit_b")),
            ]
        );

        session.launch("dev", &[]).await.expect("launch dev");
        assert_eq!(standin.ecp_launches(id), vec!["launch/dev"]);

        let active = session.active_app().await.expect("active_app");
        assert_eq!(active.device_id, id);

        let info = session
            .ecp_get("query/device-info")
            .await
            .expect("device-info");
        assert_eq!(info.status, 200);
        assert!(info.body.contains("Test Device"));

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
async fn cost_idle_stop_after_set_time() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));
        let stop_path = format!("/api/v1/devices/{id}/stop");

        let mut opts = session_options("box-1");
        opts.idle_stop = Some(Duration::from_secs(15 * 60));
        let session = Session::open_with_clock(account, opts, Arc::clone(&clock) as Arc<dyn Clock>)
            .await
            .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;

        assert_eq!(session.status().idle_stop_secs, Some(900));
        assert_eq!(session.status().idle_secs, 0);

        clock.advance(Duration::from_secs(15 * 60));
        wait_real(|| standin.request_count("POST", &stop_path) == 1).await;
        standin.advance(id);

        let outcome = session
            .close(CloseOptions::default())
            .await
            .expect("outcome");
        assert_eq!(outcome.reason, CloseReason::IdleStop);
        assert!(outcome.stop_sent);
        assert!(outcome.shutdown);
        assert!(
            outcome
                .notices
                .iter()
                .any(|notice| notice.code == NoticeCode::IdleStop)
        );
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_idle_stop_resets_at_input() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));
        let stop_path = format!("/api/v1/devices/{id}/stop");

        let mut opts = session_options("box-1");
        opts.idle_stop = Some(Duration::from_secs(15 * 60));
        let session = Session::open_with_clock(account, opts, Arc::clone(&clock) as Arc<dyn Clock>)
            .await
            .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;

        clock.advance(Duration::from_secs(10 * 60));
        assert_eq!(session.status().idle_secs, 600);
        session
            .press(&[key("Home")], Duration::ZERO)
            .await
            .expect("press");
        wait_real(|| session.status().idle_secs == 0).await;

        clock.advance(Duration::from_secs(5 * 60));
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(session.status().state, SessionState::Ready);
        assert_eq!(standin.request_count("POST", &stop_path), 0);

        clock.advance(Duration::from_secs(10 * 60));
        wait_real(|| standin.request_count("POST", &stop_path) == 1).await;
        standin.advance(id);
        let outcome = session
            .close(CloseOptions::default())
            .await
            .expect("outcome");
        assert_eq!(outcome.reason, CloseReason::IdleStop);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_idle_stop_off_by_default() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));
        let stop_path = format!("/api/v1/devices/{id}/stop");

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;

        clock.advance(Duration::from_secs(2 * 60 * 60));
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(session.status().state, SessionState::Ready);
        assert_eq!(standin.request_count("POST", &stop_path), 0);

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
async fn cost_idle_stop_leaves_attached_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        standin.start_foreign_run(id, &standin.user_id(), "user");
        standin.set_instance_ready(id, true);
        let clock = Arc::new(ManualClock::new(base_time()));
        let stop_path = format!("/api/v1/devices/{id}/stop");

        let mut opts = session_options("box-1");
        opts.idle_stop = Some(Duration::from_secs(15 * 60));
        let session = Session::open_with_clock(account, opts, Arc::clone(&clock) as Arc<dyn Clock>)
            .await
            .expect("attach");
        session
            .wait(WaitFor::State(StateName::Ready), None)
            .await
            .expect("ready");

        clock.advance(Duration::from_secs(15 * 60));
        session.wait(WaitFor::End, None).await.expect("end");

        assert_eq!(session.status().state, SessionState::Closed);
        assert_eq!(standin.request_count("POST", &stop_path), 0);
        let outcome = session
            .close(CloseOptions::default())
            .await
            .expect("outcome");
        assert_eq!(outcome.reason, CloseReason::IdleStop);
        assert!(!outcome.stop_sent);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_warning_5_minutes_before_max_runtime() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let mut opts = session_options("box-1");
        opts.start.max_runtime = Some(Duration::from_secs(10 * 60));
        let session = Session::open_with_clock(account, opts, Arc::clone(&clock) as Arc<dyn Clock>)
            .await
            .expect("open");
        reach_ready_no_advance(&standin, id, &session).await;
        wait_real(|| session.status().runtime_secs.is_some()).await;

        clock.advance(Duration::from_secs(4 * 60 + 59));
        tokio::time::sleep(Duration::from_millis(30)).await;
        let warnings_before = session
            .status()
            .notices
            .iter()
            .filter(|notice| notice.code == NoticeCode::RuntimeWarning)
            .count();
        assert_eq!(warnings_before, 0);

        clock.advance(Duration::from_secs(1));
        wait_real(|| {
            session
                .status()
                .notices
                .iter()
                .any(|notice| notice.code == NoticeCode::RuntimeWarning)
        })
        .await;
        let warnings: Vec<_> = session
            .status()
            .notices
            .into_iter()
            .filter(|notice| notice.code == NoticeCode::RuntimeWarning)
            .collect();
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].message,
            "the run stops in 5 minutes (max_runtime 10m); RCE has no route that adds time"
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
