//! Integration tests for session lifecycle rules against [`RceStandIn`].
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, Clock, CloseOptions, Endpoints, ErrorKind, ManualClock, NoticeCode,
    OpenMode, ProtectList, RunClassView, Secret, Session, SessionEvent, SessionOptions,
    SessionState, StartOptions, StateName, StopChoice, StopOptions, VideoOptions, WaitFor,
};
use rv_testkit::rce::RceStandIn;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio::time::timeout;
use url::Url;

const TEST_LIMIT: Duration = Duration::from_secs(60);
const OTHER_USER_ID: &str = "00000000-0000-4000-8000-000000000099";

fn base_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn build_account(
    standin: &RceStandIn,
    journal_path: PathBuf,
    protect: ProtectList,
) -> Arc<Account> {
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

async fn advance_until(clock: &ManualClock, step: Duration, mut done: impl FnMut() -> bool) {
    let task = async {
        while !done() {
            clock.advance(step);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(10), task)
        .await
        .expect("condition did not become true within 10 s");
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

fn last_post_json(standin: &RceStandIn, path: &str) -> Value {
    let req = standin
        .requests()
        .into_iter()
        .rev()
        .find(|item| item.method == "POST" && item.path == path)
        .expect("matching POST request");
    serde_json::from_slice(&req.body).expect("JSON body")
}

async fn reach_ready(standin: &RceStandIn, id: i64, session: &Session, clock: &ManualClock) {
    wait_real(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1).await;
    standin.advance(id);
    session
        .wait(WaitFor::State(StateName::Booting), None)
        .await
        .expect("wait booting");
    standin.set_instance_ready(id, true);
    advance_until(clock, Duration::from_secs(1), || {
        session.status().state == SessionState::Ready
    })
    .await;
    wait_real(|| session.status().run_id.is_some()).await;
}

async fn close_and_shutdown(
    standin: &RceStandIn,
    id: i64,
    session: &Session,
    options: CloseOptions,
) -> rv_engine::CloseOutcome {
    let stop_path = format!("/api/v1/devices/{id}/stop");
    let before = standin.request_count("POST", &stop_path);
    let cloned = session.clone();
    let handle = tokio::spawn(async move { cloned.close(options).await });
    wait_real(|| standin.request_count("POST", &stop_path) > before).await;
    standin.advance(id);
    handle.await.expect("close task").expect("close outcome")
}

/// Receives the events up to and with `Closed`. The status of the session can change
/// before the actor sends the event of that change, so a read with no wait can miss the
/// last events.
async fn events_until_closed(rx: &mut broadcast::Receiver<SessionEvent>) -> Vec<SessionEvent> {
    let mut out = Vec::new();
    loop {
        let event = timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("no Closed event in 10 s")
            .expect("event channel");
        let closed = matches!(event, SessionEvent::Closed { .. });
        out.push(event);
        if closed {
            return out;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_1_start_sends_max_runtime() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id1 = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let s1 = Session::open_with_clock(
            Arc::clone(&account),
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open default");
        let body1 = last_post_json(&standin, &format!("/api/v1/devices/{id1}/start"));
        assert_eq!(body1["max_runtime"], 3_600);
        let _ = close_and_shutdown(&standin, id1, &s1, CloseOptions::default()).await;

        let id2 = standin.add_device("box-2", "stb");
        let mut opts2 = session_options("box-2");
        opts2.start.max_runtime = Some(Duration::from_secs(600));
        let s2 = Session::open_with_clock(account, opts2, clock)
            .await
            .expect("open 10m");
        let body2 = last_post_json(&standin, &format!("/api/v1/devices/{id2}/start"));
        assert_eq!(body2["max_runtime"], 600);
        assert!(s2.same_as(&s2.clone()));
        assert!(!s2.same_as(&s1));
        let _ = close_and_shutdown(&standin, id2, &s2, CloseOptions::default()).await;
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_2_stop_compares_run_id_first() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            Arc::clone(&account),
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session, &clock).await;

        let stop_path = format!("/api/v1/devices/{id}/stop");
        let ws_path = format!("/api/v1/devices/{id}/ws");
        standin.fail_next("GET", &ws_path, 503, json!({}), 10);
        standin.close_state_sockets(id);

        account
            .stop_device("box-1", StopOptions::default())
            .await
            .expect("stop old run");
        standin.advance(id);
        let stops_after_old = standin.request_count("POST", &stop_path);
        assert_eq!(stops_after_old, 1);

        standin.start_foreign_run(id, &standin.user_id(), "user");
        let err = session
            .close(CloseOptions {
                stop: StopChoice::Stop { force: false },
            })
            .await
            .expect_err("close refuses changed run");
        assert_eq!(err.kind(), ErrorKind::Busy);
        assert_eq!(standin.request_count("POST", &stop_path), stops_after_old);

        let status = session.status();
        assert_eq!(status.state, SessionState::Stopped { proof: None });
        assert!(
            status
                .notices
                .iter()
                .any(|n| n.code == NoticeCode::RunChanged)
        );

        // Second check: when the socket stays open, a replaced run sets Stopped with run_changed.
        let id2 = standin.add_device("box-2", "stb");
        let s2 = Session::open_with_clock(
            account,
            session_options("box-2"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open 2");
        reach_ready(&standin, id2, &s2, &clock).await;
        standin.start_foreign_run(id2, &standin.user_id(), "user");
        s2.wait(WaitFor::End, None).await.expect("wait end");
        let st2 = s2.status();
        assert_eq!(st2.state, SessionState::Stopped { proof: None });
        assert!(st2.notices.iter().any(|n| n.code == NoticeCode::RunChanged));
        assert_eq!(
            standin.request_count("POST", &format!("/api/v1/devices/{id2}/stop")),
            0
        );
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_2_close_does_not_stop_a_new_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            Arc::clone(&account),
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session, &clock).await;

        let stop_path = format!("/api/v1/devices/{id}/stop");
        let ws_path = format!("/api/v1/devices/{id}/ws");
        standin.fail_next("GET", &ws_path, 503, json!({}), 10);
        standin.close_state_sockets(id);

        account
            .stop_device("box-1", StopOptions::default())
            .await
            .expect("stop old run");
        standin.advance(id);
        standin.start_foreign_run(id, &standin.user_id(), "user");

        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Default,
            })
            .await;
        assert_eq!(standin.request_count("POST", &stop_path), 1);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_3_exit_stops_only_owned_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id1 = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let owned = Session::open_with_clock(
            Arc::clone(&account),
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open owned");
        reach_ready(&standin, id1, &owned, &clock).await;
        let outcome = close_and_shutdown(&standin, id1, &owned, CloseOptions::default()).await;
        assert_eq!(outcome.reason, rv_engine::CloseReason::StopAtExit);
        assert!(outcome.stop_sent);
        assert!(outcome.shutdown);

        let id2 = standin.add_device("box-2", "stb");
        standin.start_foreign_run(id2, &standin.user_id(), "user");
        let attached = Session::open_with_clock(account, session_options("box-2"), clock)
            .await
            .expect("attach user");
        let stop_path = format!("/api/v1/devices/{id2}/stop");
        let outcome2 = attached
            .close(CloseOptions::default())
            .await
            .expect("close attached");
        assert_eq!(outcome2.reason, rv_engine::CloseReason::Attached);
        assert!(!outcome2.stop_sent);
        assert_eq!(standin.request_count("POST", &stop_path), 0);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_3_attach_to_journal_run_does_not_stop() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        account
            .start_device("box-1", StartOptions::default())
            .await
            .expect("start_device");
        standin.advance(id);

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("attach owned");
        let st = session.status();
        assert!(st.attached);
        assert_eq!(st.class, Some(RunClassView::Owned));

        let outcome = session.close(CloseOptions::default()).await.expect("close");
        assert_eq!(outcome.reason, rv_engine::CloseReason::Attached);
        assert!(!outcome.stop_sent);
        assert_eq!(
            standin.request_count("POST", &format!("/api/v1/devices/{id}/stop")),
            0
        );
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_4_explicit_stop_of_user_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        standin.start_foreign_run(id, &standin.user_id(), "user");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("attach");
        let outcome = close_and_shutdown(
            &standin,
            id,
            &session,
            CloseOptions {
                stop: StopChoice::Stop { force: false },
            },
        )
        .await;
        assert_eq!(outcome.reason, rv_engine::CloseReason::ExplicitStop);
        assert!(outcome.stop_sent);
        assert!(outcome.shutdown);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_4_explicit_stop_of_foreign_run_needs_force() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        standin.start_foreign_run(id, OTHER_USER_ID, "other");
        let clock = Arc::new(ManualClock::new(base_time()));

        let mut opts = session_options("box-1");
        opts.allow_foreign = true;
        let session = Session::open_with_clock(account, opts, clock)
            .await
            .expect("attach foreign");
        let stop_path = format!("/api/v1/devices/{id}/stop");

        let err = session
            .close(CloseOptions {
                stop: StopChoice::Stop { force: false },
            })
            .await
            .expect_err("refuse without force");
        assert_eq!(err.kind(), ErrorKind::Refused);
        assert_eq!(standin.request_count("POST", &stop_path), 0);

        let outcome = close_and_shutdown(
            &standin,
            id,
            &session,
            CloseOptions {
                stop: StopChoice::Stop { force: true },
            },
        )
        .await;
        assert_eq!(outcome.reason, rv_engine::CloseReason::ExplicitStop);
        assert!(outcome.stop_sent);
        assert!(outcome.shutdown);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_5_attach_to_foreign_run_needs_approval() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        standin.start_foreign_run(id, OTHER_USER_ID, "other");
        let clock = Arc::new(ManualClock::new(base_time()));

        let err = Session::open_with_clock(
            Arc::clone(&account),
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect_err("refuse foreign");
        assert_eq!(err.kind(), ErrorKind::Refused);
        assert_eq!(
            standin.request_count("POST", &format!("/api/v1/devices/{id}/start")),
            0
        );
        assert_eq!(
            standin.request_count("POST", &format!("/api/v1/devices/{id}/stop")),
            0
        );

        let mut opts = session_options("box-1");
        opts.allow_foreign = true;
        let session = Session::open_with_clock(account, opts, clock)
            .await
            .expect("attach allowed");
        assert_eq!(session.status().class, Some(RunClassView::Foreign));
        let _ = session.close(CloseOptions::default()).await.expect("close");
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_6_read_gets_one_more_try() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let ws_path = format!("/api/v1/devices/{id}/ws");
        let dev_path = format!("/api/v1/devices/{id}");

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        wait_real(|| standin.request_count("GET", &ws_path) >= 1).await;

        standin.fail_next("GET", &ws_path, 503, json!({}), 10);
        standin.close_state_sockets(id);
        let before = standin.request_count("GET", &dev_path);
        standin.fail_next("GET", &dev_path, 503, json!({"message": "busy"}), 1);
        standin.advance(id);

        advance_until(&clock, Duration::from_secs(1), || {
            standin.request_count("GET", &dev_path) > before
        })
        .await;
        session
            .wait(WaitFor::State(StateName::Booting), None)
            .await
            .expect("booting after retry");
        assert_eq!(standin.request_count("GET", &dev_path) - before, 2);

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
async fn rule_6_start_gets_no_second_try() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let start_path = format!("/api/v1/devices/{id}/start");
        standin.fail_next("POST", &start_path, 503, json!({}), 1);
        let clock = Arc::new(ManualClock::new(base_time()));

        let err = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect_err("start fails");
        assert_eq!(err.kind(), ErrorKind::Unavailable);
        assert_eq!(standin.request_count("POST", &start_path), 1);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_6_stop_gets_no_second_try() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session, &clock).await;

        let stop_path = format!("/api/v1/devices/{id}/stop");
        standin.fail_next("POST", &stop_path, 503, json!({}), 1);
        let err = session
            .close(CloseOptions::default())
            .await
            .expect_err("stop fails");
        assert_eq!(err.kind(), ErrorKind::Unavailable);
        assert_eq!(standin.request_count("POST", &stop_path), 1);
        assert_eq!(session.status().state, SessionState::Ready);

        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("keep");
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_7_base_snapshot_needs_option() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let mut opts = session_options("box-1");
        opts.start.snapshot = Some(String::from("Base"));
        let err = Session::open_with_clock(account, opts, clock)
            .await
            .expect_err("refuse base");
        assert_eq!(err.kind(), ErrorKind::Refused);
        assert_eq!(
            standin.request_count("POST", &format!("/api/v1/devices/{id}/start")),
            0
        );
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_8_protected_device_needs_option() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let protect = ProtectList::new([String::from("ci-*")]).expect("protect");
        let account = build_account(&standin, dir.path().join("journal.json"), protect);
        let id = standin.add_device("ci-box", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let err = Session::open_with_clock(
            Arc::clone(&account),
            session_options("ci-box"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect_err("refuse protected");
        assert_eq!(err.kind(), ErrorKind::Refused);

        let mut opts = session_options("ci-box");
        opts.start.allow_protected = true;
        let session = Session::open_with_clock(account, opts, Arc::clone(&clock) as Arc<dyn Clock>)
            .await
            .expect("open protected");
        reach_ready(&standin, id, &session, &clock).await;
        let outcome = close_and_shutdown(&standin, id, &session, CloseOptions::default()).await;
        assert!(outcome.stop_sent);
        assert!(outcome.shutdown);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_9_state_from_websocket() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("open");
        wait_real(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1).await;
        let polls_before = standin.request_count("GET", &format!("/api/v1/devices/{id}"));

        standin.advance(id);
        session
            .wait(WaitFor::State(StateName::Booting), None)
            .await
            .expect("booting via ws");
        assert_eq!(
            standin.request_count("GET", &format!("/api/v1/devices/{id}")),
            polls_before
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
async fn rule_9_poll_when_websocket_closes() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));
        let ws_path = format!("/api/v1/devices/{id}/ws");
        let dev_path = format!("/api/v1/devices/{id}");

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        wait_real(|| standin.request_count("GET", &ws_path) >= 1).await;

        standin.fail_next("GET", &ws_path, 503, json!({}), 10);
        standin.close_state_sockets(id);
        let polls_before = standin.request_count("GET", &dev_path);

        standin.advance(id);
        advance_until(&clock, Duration::from_secs(2), || {
            session.status().state == SessionState::Booting
        })
        .await;
        assert!(standin.request_count("GET", &dev_path) > polls_before);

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
async fn states_follow_the_device() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        assert_eq!(session.status().state, SessionState::Starting);
        let mut events = session.subscribe();

        reach_ready(&standin, id, &session, &clock).await;
        standin.end_run(id);
        session.wait(WaitFor::End, None).await.expect("wait end");

        let status = session.status();
        assert!(matches!(
            status.state,
            SessionState::Stopped { proof: Some(_) }
        ));
        assert!(
            status
                .notices
                .iter()
                .any(|n| n.code == NoticeCode::RunEnded)
        );

        let received = events_until_closed(&mut events).await;
        let states: Vec<StateName> = received
            .iter()
            .filter_map(|ev| match ev {
                SessionEvent::State { state } => Some(state.name()),
                _ => None,
            })
            .collect();
        assert_eq!(
            states,
            vec![StateName::Booting, StateName::Ready, StateName::Stopped]
        );
        assert!(matches!(received.last(), Some(SessionEvent::Closed { .. })));

        let ready_err = session
            .wait(WaitFor::State(StateName::Ready), None)
            .await
            .expect_err("ready after stopped");
        assert_eq!(ready_err.kind(), ErrorKind::Unavailable);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attach_only_refuses_device_that_does_not_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let mut opts = session_options("box-1");
        opts.mode = OpenMode::AttachOnly;
        let err = Session::open_with_clock(account, opts, clock)
            .await
            .expect_err("refuse shutdown");
        assert_eq!(err.kind(), ErrorKind::NotFound);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_start_stops_the_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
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
        wait_real(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1).await;
        standin.advance(id);
        session
            .wait(WaitFor::State(StateName::Booting), None)
            .await
            .expect("booting");
        wait_real(|| session.status().run_id.is_some()).await;

        advance_until(&clock, Duration::from_secs(30), || {
            matches!(session.status().state, SessionState::Failed { .. })
        })
        .await;
        match session.status().state {
            SessionState::Failed { kind, .. } => assert_eq!(kind, "time_limit"),
            other => panic!("expected Failed, got {other:?}"),
        }

        wait_real(|| standin.request_count("POST", &stop_path) == 1).await;
        standin.advance(id);
        let outcome = session
            .close(CloseOptions::default())
            .await
            .expect("outcome");
        assert_eq!(outcome.reason, rv_engine::CloseReason::Failed);
        assert!(outcome.stop_sent);
        assert!(outcome.shutdown);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_events_end_with_closed_and_wait_errors() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            dir.path().join("journal.json"),
            ProtectList::default(),
        );
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        let mut events = session.subscribe();

        let video_err = session
            .wait(WaitFor::VideoLive, None)
            .await
            .expect_err("no video");
        assert_eq!(video_err.kind(), ErrorKind::Unavailable);
        let stable_err = session
            .wait(
                WaitFor::Stable {
                    quiet: Duration::from_secs(1),
                    threshold: 0.002,
                },
                None,
            )
            .await
            .expect_err("no video");
        assert_eq!(stable_err.kind(), ErrorKind::Unavailable);

        let sleepers_before = clock.sleepers();
        let wait_session = session.clone();
        let wait_handle = tokio::spawn(async move {
            wait_session
                .wait(
                    WaitFor::State(StateName::Ready),
                    Some(Duration::from_secs(5)),
                )
                .await
        });
        wait_real(|| clock.sleepers() > sleepers_before).await;
        clock.advance(Duration::from_secs(5));
        let limit_err = wait_handle
            .await
            .expect("wait task")
            .expect_err("time limit");
        assert_eq!(limit_err.kind(), ErrorKind::TimeLimit);

        reach_ready(&standin, id, &session, &clock).await;
        let first = close_and_shutdown(&standin, id, &session, CloseOptions::default()).await;
        let second = session
            .close(CloseOptions::default())
            .await
            .expect("second close");
        assert_eq!(first, second);

        let received = events_until_closed(&mut events).await;
        let states: Vec<StateName> = received
            .iter()
            .filter_map(|ev| match ev {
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
        assert!(matches!(received.last(), Some(SessionEvent::Closed { .. })));
    })
    .await
    .expect("test limit");
}
