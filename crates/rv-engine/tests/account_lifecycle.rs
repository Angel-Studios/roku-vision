//! Integration tests for `start_device` and `stop_device` rules in [`rv_engine::Account`].
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rce_client::{ClientOptions, DeviceId, FirmwareId, RceClient, SnapshotId, StartRequest};
use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, DeviceState, Endpoints, ErrorKind, Journal, JournalEntry, NoticeCode,
    ProtectList, RunClassView, Secret, StartOptions, StopOptions,
};
use rv_testkit::rce::RceStandIn;
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;

fn build_account(
    standin: &RceStandIn,
    journal_path: PathBuf,
    protect: ProtectList,
    default_max_runtime: Duration,
) -> Account {
    let url = Url::parse(&standin.base_url()).expect("stand-in URL");
    let options = AccountOptions {
        endpoints: Endpoints::test_server(url),
        profile: String::from("default"),
        protect,
        default_max_runtime,
        journal_path,
        request_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(50),
        start_run_wait: START_RUN_WAIT,
        record_dir: None,
    };
    Account::new(Secret::new(standin.token()), options).expect("create account")
}

fn default_account(standin: &RceStandIn, journal_path: PathBuf) -> Account {
    build_account(
        standin,
        journal_path,
        ProtectList::default(),
        DEFAULT_MAX_RUNTIME,
    )
}

fn last_post_json(standin: &RceStandIn, path: &str) -> Value {
    let req = standin
        .requests()
        .into_iter()
        .rev()
        .find(|item| item.method == "POST" && item.path == path)
        .expect("matching POST request");
    serde_json::from_slice(&req.body).expect("JSON request body")
}

#[tokio::test]
async fn default_start_uses_live_snapshot_and_records_journal() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let journal_path = dir.path().join("journal.json");
    let account = default_account(&standin, journal_path.clone());
    let id = standin.add_device("box-1", "stb");
    let live_id = account
        .snapshots("box-1")
        .await
        .expect("snapshots")
        .into_iter()
        .find(|s| s.live)
        .expect("live")
        .id;

    let outcome = account
        .start_device("box-1", StartOptions::default())
        .await
        .expect("start succeeds");
    assert_eq!(outcome.max_runtime_secs, 3_600);
    assert_eq!(outcome.firmware.id, "fw-3");
    assert_eq!(outcome.snapshot.id, live_id);
    assert!(!outcome.waited);

    let body = last_post_json(&standin, &format!("/api/v1/devices/{id}/start"));
    assert_eq!(body["snapshot_id"], live_id);
    assert_eq!(body["firmware_version_id"], "fw-3");
    assert_eq!(body["max_runtime"], 3_600);

    let entries = Journal::new(journal_path).entries().expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].run_id, outcome.run_id);
}

#[tokio::test]
async fn start_respects_explicit_and_default_max_runtime_and_limit() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let id1 = standin.add_device("box-1", "stb");

    account
        .start_device(
            "box-1",
            StartOptions {
                max_runtime: Some(Duration::from_secs(30 * 60)),
                ..StartOptions::default()
            },
        )
        .await
        .expect("30m start");
    let body1 = last_post_json(&standin, &format!("/api/v1/devices/{id1}/start"));
    assert_eq!(body1["max_runtime"], 1_800);

    let id2 = standin.add_device("box-2", "stb");
    let custom = build_account(
        &standin,
        dir.path().join("journal.json"),
        ProtectList::default(),
        Duration::from_secs(10 * 60),
    );
    custom
        .start_device("box-2", StartOptions::default())
        .await
        .expect("10m default start");
    let body2 = last_post_json(&standin, &format!("/api/v1/devices/{id2}/start"));
    assert_eq!(body2["max_runtime"], 600);

    let id3 = standin.add_device("box-3", "stb");
    let err = account
        .start_device(
            "box-3",
            StartOptions {
                max_runtime: Some(Duration::from_secs(5 * 60 * 60)),
                ..StartOptions::default()
            },
        )
        .await
        .expect_err("above account limit");
    assert_eq!(err.kind(), ErrorKind::AccountLimit);
    assert!(err.message().contains("5h"));
    assert!(err.message().contains("4h"));
    assert_eq!(
        standin.request_count("POST", &format!("/api/v1/devices/{id3}/start")),
        0
    );
}

#[tokio::test]
async fn start_snapshot_and_firmware_selection_rules() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let id1 = standin.add_device("box-1", "stb");
    let base_id = account
        .snapshots("box-1")
        .await
        .expect("snapshots")
        .into_iter()
        .find(|s| s.base)
        .expect("base")
        .id;

    let refused = account
        .start_device(
            "box-1",
            StartOptions {
                snapshot: Some(String::from("Base")),
                ..StartOptions::default()
            },
        )
        .await
        .expect_err("base refused");
    assert_eq!(refused.kind(), ErrorKind::Refused);
    assert!(refused.message().contains("--allow-base"));
    assert_eq!(
        standin.request_count("POST", &format!("/api/v1/devices/{id1}/start")),
        0
    );

    let base_ok = account
        .start_device(
            "box-1",
            StartOptions {
                snapshot: Some(String::from("Base")),
                allow_base: true,
                ..StartOptions::default()
            },
        )
        .await
        .expect("base allowed");
    assert_eq!(base_ok.snapshot.id, base_id);
    let body1 = last_post_json(&standin, &format!("/api/v1/devices/{id1}/start"));
    assert_eq!(body1["snapshot_id"], base_id);

    let id2 = standin.add_device("box-2", "stb");
    let named_id = standin.add_snapshot(id2, "dev-mode");
    let named_ok = account
        .start_device(
            "box-2",
            StartOptions {
                snapshot: Some(String::from("dev-mode")),
                firmware: Some(String::from("v16.1.4")),
                ..StartOptions::default()
            },
        )
        .await
        .expect("named start");
    assert_eq!(named_ok.snapshot.id, named_id);
    assert_eq!(named_ok.firmware.id, "fw-3");
}

#[tokio::test]
async fn protect_list_refuses_start_and_stop_unless_allowed() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let protect = ProtectList::new([String::from("ci-*")]).expect("protect");
    let account = build_account(
        &standin,
        dir.path().join("journal.json"),
        protect,
        DEFAULT_MAX_RUNTIME,
    );
    let id = standin.add_device("ci-player", "stb");

    let start_err = account
        .start_device("ci-player", StartOptions::default())
        .await
        .expect_err("protected start");
    assert_eq!(start_err.kind(), ErrorKind::Refused);
    assert!(start_err.message().contains("ci-*"));
    assert!(start_err.message().contains("--allow-protected"));

    account
        .start_device(
            "ci-player",
            StartOptions {
                allow_protected: true,
                ..StartOptions::default()
            },
        )
        .await
        .expect("allowed start");
    standin.advance(id);

    let stop_err = account
        .stop_device("ci-player", StopOptions::default())
        .await
        .expect_err("protected stop");
    assert_eq!(stop_err.kind(), ErrorKind::Refused);
    assert!(stop_err.message().contains("ci-*"));
    assert!(stop_err.message().contains("--allow-protected"));

    let stopped = account
        .stop_device(
            "ci-player",
            StopOptions {
                allow_protected: true,
                ..StopOptions::default()
            },
        )
        .await
        .expect("allowed stop");
    assert!(stopped.stop_sent);
}

#[tokio::test]
async fn start_rejects_running_device_and_does_not_retry_errors() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let id1 = standin.add_device("busy-box", "stb");
    account
        .start_device("busy-box", StartOptions::default())
        .await
        .expect("first start");
    standin.advance(id1);

    let busy_err = account
        .start_device("busy-box", StartOptions::default())
        .await
        .expect_err("already running");
    assert_eq!(busy_err.kind(), ErrorKind::Busy);
    assert_eq!(
        standin.request_count("POST", &format!("/api/v1/devices/{id1}/start")),
        1
    );

    let id2 = standin.add_device("err-409", "stb");
    let path2 = format!("/api/v1/devices/{id2}/start");
    standin.fail_next("POST", &path2, 409, json!({ "detail": "busy" }), 2);
    let err_409 = account
        .start_device("err-409", StartOptions::default())
        .await
        .expect_err("409");
    assert_eq!(err_409.kind(), ErrorKind::Busy);
    assert_eq!(standin.request_count("POST", &path2), 1);

    let id3 = standin.add_device("err-402", "stb");
    let path3 = format!("/api/v1/devices/{id3}/start");
    standin.fail_next("POST", &path3, 402, json!({ "detail": "quota" }), 2);
    let err_402 = account
        .start_device("err-402", StartOptions::default())
        .await
        .expect_err("402");
    assert_eq!(err_402.kind(), ErrorKind::AccountLimit);
    assert_eq!(standin.request_count("POST", &path3), 1);
}

#[tokio::test]
async fn start_reports_open_owned_run_and_prunes_ended_entry() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let journal_path = dir.path().join("journal.json");
    let journal = Journal::new(journal_path.clone());
    let account = default_account(&standin, journal_path);

    let id1 = standin.add_device("box-1", "stb");
    let first = account
        .start_device("box-1", StartOptions::default())
        .await
        .expect("start box-1");
    standin.advance(id1);

    journal
        .record(JournalEntry {
            profile: String::from("default"),
            device_id: 999,
            device_name: String::from("old-box"),
            run_id: 42,
            started_at: String::from("2026-01-01T00:00:00Z"),
            max_runtime_secs: 600,
        })
        .expect("record stale entry");

    standin.add_device("box-2", "stb");
    let second = account
        .start_device("box-2", StartOptions::default())
        .await
        .expect("start box-2");
    assert_eq!(second.notices.len(), 1);
    assert_eq!(second.notices[0].code, NoticeCode::OpenOwnedRun);
    assert!(second.notices[0].message.contains("box-1"));
    assert!(
        second.notices[0]
            .message
            .contains(&first.run_id.to_string())
    );
    assert!(!journal.contains("default", 42).expect("stale removed"));
}

#[tokio::test]
async fn stop_handles_owned_user_foreign_expected_run_and_idle() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let journal_path = dir.path().join("journal.json");
    let journal = Journal::new(journal_path.clone());
    let account = default_account(&standin, journal_path);

    let id_owned = standin.add_device("owned-box", "stb");
    let idle = account
        .stop_device("owned-box", StopOptions::default())
        .await
        .expect("idle stop");
    assert!(!idle.stop_sent);
    assert_eq!(idle.run_id, None);
    assert_eq!(
        standin.request_count("POST", &format!("/api/v1/devices/{id_owned}/stop")),
        0
    );

    let started = account
        .start_device("owned-box", StartOptions::default())
        .await
        .expect("start owned");
    standin.advance(id_owned);

    let wrong_run = account
        .stop_device(
            "owned-box",
            StopOptions {
                expected_run: Some(started.run_id + 1),
                ..StopOptions::default()
            },
        )
        .await
        .expect_err("wrong run ID");
    assert_eq!(wrong_run.kind(), ErrorKind::Busy);
    assert_eq!(
        standin.request_count("POST", &format!("/api/v1/devices/{id_owned}/stop")),
        0
    );

    let stopped_owned = account
        .stop_device(
            "owned-box",
            StopOptions {
                expected_run: Some(started.run_id),
                ..StopOptions::default()
            },
        )
        .await
        .expect("stop owned");
    assert!(stopped_owned.stop_sent);
    assert_eq!(stopped_owned.class, Some(RunClassView::Owned));
    assert!(!journal.contains("default", started.run_id).unwrap());

    let id_user = standin.add_device("user-box", "stb");
    let live_id = account
        .snapshots("user-box")
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.live)
        .unwrap()
        .id;
    let url = Url::parse(&standin.base_url()).unwrap();
    RceClient::new(
        Secret::new(standin.token()),
        ClientOptions {
            endpoints: Endpoints::test_server(url),
            ..ClientOptions::default()
        },
    )
    .unwrap()
    .start_device(
        DeviceId(id_user),
        &StartRequest {
            snapshot_id: SnapshotId(live_id),
            firmware_version_id: FirmwareId(String::from("fw-3")),
            max_runtime: 600,
        },
    )
    .await
    .unwrap();
    standin.advance(id_user);
    let stopped_user = account
        .stop_device("user-box", StopOptions::default())
        .await
        .expect("stop user run");
    assert_eq!(stopped_user.class, Some(RunClassView::User));

    let id_foreign = standin.add_device("foreign-box", "stb");
    standin.start_foreign_run(
        id_foreign,
        "00000000-0000-4000-8000-000000000099",
        "other-user",
    );
    let foreign_err = account
        .stop_device("foreign-box", StopOptions::default())
        .await
        .expect_err("foreign refused");
    assert_eq!(foreign_err.kind(), ErrorKind::Refused);
    assert!(foreign_err.message().contains("--force"));
    assert_eq!(
        standin.request_count("POST", &format!("/api/v1/devices/{id_foreign}/stop")),
        0
    );

    let stopped_foreign = account
        .stop_device(
            "foreign-box",
            StopOptions {
                force: true,
                ..StopOptions::default()
            },
        )
        .await
        .expect("force stop foreign");
    assert_eq!(stopped_foreign.class, Some(RunClassView::Foreign));
}

#[tokio::test]
async fn stop_in_progress_returns_notice_and_stop_wait_returns_cost() {
    let standin = Arc::new(RceStandIn::start().await);
    let dir = TempDir::new().expect("temp dir");
    let journal_path = dir.path().join("journal.json");
    let account = default_account(&standin, journal_path.clone());

    let id1 = standin.add_device("dup-stop", "stb");
    account
        .start_device("dup-stop", StartOptions::default())
        .await
        .expect("start dup-stop");
    standin.advance(id1);
    standin.fail_next(
        "POST",
        &format!("/api/v1/devices/{id1}/stop"),
        409,
        json!({ "detail": { "code": "stop_in_progress", "message": "already stopping" } }),
        1,
    );
    let dup_outcome = account
        .stop_device("dup-stop", StopOptions::default())
        .await
        .expect("stop_in_progress ok");
    assert!(!dup_outcome.stop_sent);
    assert_eq!(dup_outcome.notices.len(), 1);
    assert_eq!(dup_outcome.notices[0].code, NoticeCode::StopInProgress);

    let id2 = standin.add_device("wait-stop", "stb");
    account
        .start_device("wait-stop", StartOptions::default())
        .await
        .expect("start wait-stop");
    standin.advance(id2);

    let ws_path = format!("/api/v1/devices/{id2}/ws");
    let stop_account = default_account(&standin, journal_path);
    let handle = tokio::spawn(async move {
        stop_account
            .stop_device(
                "wait-stop",
                StopOptions {
                    wait: true,
                    ..StopOptions::default()
                },
            )
            .await
    });

    while standin.request_count("GET", &ws_path) == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    standin.advance(id2);

    let outcome = handle.await.expect("join").expect("stop wait succeeds");
    assert!(outcome.stop_sent);
    assert_eq!(outcome.status, Some(DeviceState::Shutdown));
    assert_eq!(outcome.runtime_secs, Some(125));
    assert_eq!(outcome.cost_usd, Some(0.006944));
}

#[tokio::test]
async fn start_waits_for_hidden_run_id_and_handles_shutdown_and_timeout() {
    let standin = Arc::new(RceStandIn::start().await);
    standin.set_start_run_hidden(true);
    let dir = TempDir::new().expect("temp dir");
    let journal_path = dir.path().join("journal.json");
    let fast_account = |run_wait: Duration| {
        let url = Url::parse(&standin.base_url()).expect("stand-in URL");
        Account::new(
            Secret::new(standin.token()),
            AccountOptions {
                endpoints: Endpoints::test_server(url),
                profile: String::from("default"),
                protect: ProtectList::default(),
                default_max_runtime: DEFAULT_MAX_RUNTIME,
                journal_path: journal_path.clone(),
                request_timeout: Duration::from_secs(5),
                poll_interval: Duration::from_millis(20),
                start_run_wait: run_wait,
                record_dir: None,
            },
        )
        .expect("create account")
    };

    // Start without `wait` polls until `advance` exposes the run ID and records it.
    let id1 = standin.add_device("hidden-nowait", "stb");
    let standin1 = Arc::clone(&standin);
    tokio::spawn(async move {
        let get_path = format!("/api/v1/devices/{id1}");
        while standin1.request_count("GET", &get_path) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        standin1.advance(id1);
    });
    let out1 = fast_account(Duration::from_secs(2))
        .start_device("hidden-nowait", StartOptions::default())
        .await
        .expect("start without wait gets run ID");
    assert!(!out1.waited);
    assert!(
        Journal::new(journal_path.clone())
            .contains("default", out1.run_id)
            .expect("journal")
    );

    // Start with `wait` gets the run ID and `waited: true`.
    let id2 = standin.add_device("hidden-wait", "stb");
    let standin2 = Arc::clone(&standin);
    tokio::spawn(async move {
        let get_path = format!("/api/v1/devices/{id2}");
        while standin2.request_count("GET", &get_path) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        standin2.advance(id2);
    });
    let out2 = fast_account(Duration::from_secs(2))
        .start_device(
            "hidden-wait",
            StartOptions {
                wait: Some(Duration::from_secs(2)),
                ..StartOptions::default()
            },
        )
        .await
        .expect("start with wait gets run ID");
    assert!(out2.waited);
    assert_eq!(out2.device.status, DeviceState::Running);

    // Device returning to `shutdown` after the first read fails with no journal entry.
    let id3 = standin.add_device("hidden-fail", "stb");
    let standin3 = Arc::clone(&standin);
    tokio::spawn(async move {
        let get_path = format!("/api/v1/devices/{id3}");
        while standin3.request_count("GET", &get_path) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        standin3.fail_pending_start(id3);
    });
    let before_entries = Journal::new(journal_path.clone())
        .entries()
        .expect("entries")
        .len();
    let fail_err = fast_account(Duration::from_secs(2))
        .start_device("hidden-fail", StartOptions::default())
        .await
        .expect_err("shutdown fails start");
    assert_eq!(fail_err.kind(), ErrorKind::Failed);
    assert_eq!(
        Journal::new(journal_path.clone())
            .entries()
            .expect("entries")
            .len(),
        before_entries
    );

    // No `advance` and a short limit returns `Failed` naming `devices show`.
    standin.add_device("hidden-timeout", "stb");
    let timeout_err = fast_account(Duration::from_millis(80))
        .start_device("hidden-timeout", StartOptions::default())
        .await
        .expect_err("timeout fails start");
    assert_eq!(timeout_err.kind(), ErrorKind::Failed);
    assert!(
        timeout_err.message().contains("devices show"),
        "message: {}",
        timeout_err.message()
    );
    assert_eq!(
        Journal::new(journal_path).entries().expect("entries").len(),
        before_entries
    );
}

#[tokio::test]
async fn start_run_hidden_omits_active_run_from_runs_until_stop() {
    let standin = Arc::new(RceStandIn::start().await);
    standin.set_start_run_hidden(true);
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let id = standin.add_device("hidden-runs", "stb");

    let standin_bg = Arc::clone(&standin);
    tokio::spawn(async move {
        let get_path = format!("/api/v1/devices/{id}");
        while standin_bg.request_count("GET", &get_path) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        standin_bg.advance(id);
    });
    let started = account
        .start_device("hidden-runs", StartOptions::default())
        .await
        .expect("start succeeds");

    let raw = RceClient::new(
        Secret::new(standin.token()),
        ClientOptions {
            endpoints: Endpoints::test_server(
                Url::parse(&standin.base_url()).expect("stand-in URL"),
            ),
            ..ClientOptions::default()
        },
    )
    .expect("raw client");
    let raw_runs = raw.runs(DeviceId(id)).await.expect("raw runs");
    assert!(
        raw_runs
            .iter()
            .all(|run| run.instance_id.0 != started.run_id)
    );

    let shown = account.device("hidden-runs").await.expect("device");
    let run = shown.run.expect("active run on device");
    assert_eq!(run.run_id, started.run_id);
    assert_eq!(run.class, RunClassView::Owned);

    account
        .stop_device("hidden-runs", StopOptions::default())
        .await
        .expect("stop");
    standin.advance(id);

    let ended_runs = account.runs("hidden-runs", None).await.expect("ended runs");
    assert_eq!(ended_runs.first().map(|r| r.run_id), Some(started.run_id));
}

#[tokio::test]
async fn runs_shows_active_run_first_when_list_hides_it() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let standin = Arc::new(RceStandIn::start().await);
        standin.set_start_run_hidden(true);
        let dir = TempDir::new().expect("temp dir");
        let account = default_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("active-first", "stb");
        let me = account.me().await.expect("me");

        // Record one earlier run so the limit check cuts off the history.
        let standin_first = Arc::clone(&standin);
        tokio::spawn(async move {
            let get_path = format!("/api/v1/devices/{id}");
            while standin_first.request_count("GET", &get_path) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            standin_first.advance(id);
        });
        let earlier = account
            .start_device("active-first", StartOptions::default())
            .await
            .expect("earlier start");
        standin.end_run(id);

        let before_gets = standin.request_count("GET", &format!("/api/v1/devices/{id}"));
        let standin_second = Arc::clone(&standin);
        tokio::spawn(async move {
            let get_path = format!("/api/v1/devices/{id}");
            while standin_second.request_count("GET", &get_path) <= before_gets {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            standin_second.advance(id);
        });
        let started = account
            .start_device("active-first", StartOptions::default())
            .await
            .expect("active start");

        let runs = account.runs("active-first", None).await.expect("runs");
        assert_eq!(runs.len(), 2);
        let active = &runs[0];
        assert_eq!(active.run_id, started.run_id);
        assert_eq!(active.status, "running");
        assert_eq!(active.class, RunClassView::Owned);
        assert_eq!(active.ended_at, None);
        assert!(active.runtime_secs > 0);
        assert_eq!(active.creator_username, me.user.username);
        assert_eq!(runs[1].run_id, earlier.run_id);

        let limited = account
            .runs("active-first", Some(1))
            .await
            .expect("limited runs");
        assert_eq!(limited.len(), 1);
        assert_eq!(limited[0].run_id, started.run_id);
    })
    .await
    .expect("test within 60 s");
}

#[tokio::test]
async fn runs_does_not_list_active_run_two_times() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = default_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("no-dup-run", "stb");

        let started = account
            .start_device("no-dup-run", StartOptions::default())
            .await
            .expect("start succeeds");
        standin.advance(id);

        let runs = account.runs("no-dup-run", None).await.expect("runs");
        let count = runs
            .iter()
            .filter(|run| run.run_id == started.run_id)
            .count();
        assert_eq!(count, 1);
    })
    .await
    .expect("test within 60 s");
}

#[tokio::test]
async fn runs_after_end_run_gives_completed_record() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = default_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("end-run-box", "stb");

        let started = account
            .start_device("end-run-box", StartOptions::default())
            .await
            .expect("start succeeds");
        standin.advance(id);
        standin.end_run(id);

        let runs = account.runs("end-run-box", None).await.expect("runs");
        let first = runs.first().expect("completed run record");
        assert_eq!(first.run_id, started.run_id);
        assert_eq!(first.status, "completed");
        assert!(first.ended_at.is_some());

        let shown = account.device("end-run-box").await.expect("device");
        assert_eq!(shown.status, DeviceState::Shutdown);
    })
    .await
    .expect("test within 60 s");
}
