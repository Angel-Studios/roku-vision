//! Integration tests for session cost and stop rules against [`RceStandIn`].
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, Clock, CloseOptions, CloseReason, Endpoints, ErrorKind, Journal,
    ManualClock, NoticeCode, ProtectList, Secret, Session, SessionOptions, SessionState,
    StartOptions, StateName, StopChoice, VideoOptions, WaitFor,
};
use rv_testkit::rce::RceStandIn;
use serde_json::Value;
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_default_max_runtime_is_60_minutes() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        assert_eq!(session.status().max_runtime_secs, Some(3_600));
        let body = last_post_json(&standin, &format!("/api/v1/devices/{id}/start"));
        assert_eq!(body["max_runtime"], 3_600);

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
async fn cost_refuses_max_runtime_above_account_limit() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let mut opts = session_options("box-1");
        opts.start.max_runtime = Some(Duration::from_secs(20_000));
        let err = Session::open_with_clock(account, opts, clock)
            .await
            .expect_err("refuse above account limit");
        assert_eq!(err.kind(), ErrorKind::AccountLimit);
        assert_eq!(
            standin.request_count("POST", &format!("/api/v1/devices/{id}/start")),
            0
        );
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_default_snapshot_is_live() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let live_id = account
            .snapshots("box-1")
            .await
            .expect("snapshots")
            .into_iter()
            .find(|snap| snap.live)
            .expect("live snapshot")
            .id;
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, session_options("box-1"), clock)
            .await
            .expect("open");
        let body = last_post_json(&standin, &format!("/api/v1/devices/{id}/start"));
        assert_eq!(body["snapshot_id"], live_id);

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
async fn cost_keep_running_leaves_owned_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let journal_path = dir.path().join("journal.json");
        let account = build_account(&standin, journal_path.clone());
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let mut opts = session_options("box-1");
        opts.keep_running = true;
        let session = Session::open_with_clock(account, opts, Arc::clone(&clock) as Arc<dyn Clock>)
            .await
            .expect("open");
        reach_ready(&standin, id, &session, &clock).await;

        let outcome = session.close(CloseOptions::default()).await.expect("close");
        assert_eq!(outcome.reason, CloseReason::KeepRunning);
        assert!(!outcome.stop_sent);
        assert_eq!(
            standin.request_count("POST", &format!("/api/v1/devices/{id}/stop")),
            0
        );
        assert_eq!(
            Journal::new(journal_path).entries().expect("entries").len(),
            1
        );
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_drop_without_close_stops_owned_run() {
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
        let clone = session.clone();
        reach_ready(&standin, id, &session, &clock).await;

        drop(session);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(standin.request_count("POST", &stop_path), 0);

        drop(clone);
        wait_real(|| standin.request_count("POST", &stop_path) == 1).await;
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_stop_waits_for_shutdown_and_reads_record() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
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

        let outcome = close_and_shutdown(&standin, id, &session, CloseOptions::default()).await;
        assert!(outcome.shutdown);
        let proof = outcome.proof.expect("run proof");
        assert_eq!(proof.runtime_secs, 125);
        assert_eq!(proof.cost_usd, 0.006944);
        assert!(proof.ended_at.is_some());
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_stop_wait_time_limit() {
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
        reach_ready(&standin, id, &session, &clock).await;

        let cloned = session.clone();
        let handle = tokio::spawn(async move { cloned.close(CloseOptions::default()).await });
        wait_real(|| standin.request_count("POST", &stop_path) == 1).await;
        wait_real(|| session.status().state == SessionState::Stopping).await;
        wait_real(|| clock.sleepers() >= 1).await;

        clock.advance(Duration::from_secs(60));
        let outcome = handle.await.expect("close task").expect("outcome");
        assert!(!outcome.shutdown);
        assert!(
            outcome
                .notices
                .iter()
                .any(|n| n.code == NoticeCode::StopWaitTimeLimit)
        );
        match session.status().state {
            SessionState::Failed { kind, .. } => assert_eq!(kind, "time_limit"),
            other => panic!("expected Failed, got {other:?}"),
        }
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_proof_with_hidden_active_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        standin.set_start_run_hidden(true);
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        assert_eq!(session.status().run_id, None);
        reach_ready(&standin, id, &session, &clock).await;
        assert!(session.status().run_id.is_some());

        let outcome = close_and_shutdown(&standin, id, &session, CloseOptions::default()).await;
        assert!(outcome.shutdown);
        let proof = outcome.proof.expect("proof from completed run");
        assert!(proof.ended_at.is_some());
        assert_eq!(proof.runtime_secs, 125);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_journal_records_owned_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let journal_path = dir.path().join("journal.json");
        let account = build_account(&standin, journal_path.clone());
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        wait_real(|| {
            Journal::new(journal_path.clone())
                .entries()
                .is_ok_and(|list| list.len() == 1)
        })
        .await;

        let _ = close_and_shutdown(&standin, id, &session, CloseOptions::default()).await;
        assert!(
            Journal::new(journal_path)
                .entries()
                .expect("entries")
                .is_empty()
        );
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_open_tells_about_open_owned_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let _id1 = standin.add_device("box-1", "stb");
        standin.add_device("box-2", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        account
            .start_device("box-1", StartOptions::default())
            .await
            .expect("start box-1");

        let session = Session::open_with_clock(account, session_options("box-2"), clock)
            .await
            .expect("open box-2");
        assert!(
            session
                .status()
                .notices
                .iter()
                .any(|notice| notice.code == NoticeCode::OpenOwnedRun)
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
async fn cost_status_gives_time_and_cost() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            session_options("box-1"),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        wait_real(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1).await;
        standin.advance(id);
        standin.set_instance_ready(id, true);
        wait_real(|| {
            matches!(
                session.status().state,
                SessionState::Booting | SessionState::Ready
            )
        })
        .await;
        wait_real(|| session.status().run_id.is_some()).await;
        wait_real(|| session.status().runtime_secs.is_some()).await;

        clock.advance(Duration::from_secs(600));
        let status = session.status();
        assert_eq!(status.runtime_secs, Some(600));
        assert_eq!(status.remaining_secs, Some(3_000));
        assert_eq!(status.cost_usd, Some(0.033333));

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
