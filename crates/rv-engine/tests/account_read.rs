//! Integration tests for read operations of [`rv_engine::Account`].
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use rce_client::{ClientOptions, DeviceId, FirmwareId, RceClient, SnapshotId, StartRequest};
use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, DeviceKind, DeviceState, Endpoints, ErrorKind, Journal, JournalEntry,
    ProtectList, RunClassView, Secret, UsageRequest, UsageScope, UsageStep,
};
use rv_testkit::rce::RceStandIn;
use serde_json::json;
use tempfile::TempDir;
use url::Url;

const NOW_SECS: u64 = 1_767_225_600;

fn make_account(standin: &RceStandIn, journal_path: PathBuf) -> Account {
    let url = Url::parse(&standin.base_url()).expect("stand-in URL");
    let options = AccountOptions {
        endpoints: Endpoints::test_server(url),
        profile: String::from("default"),
        protect: ProtectList::default(),
        default_max_runtime: DEFAULT_MAX_RUNTIME,
        journal_path,
        request_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(50),
        start_run_wait: START_RUN_WAIT,
        record_dir: None,
    };
    Account::new(Secret::new(standin.token()), options).expect("create account")
}

#[tokio::test]
async fn me_reads_user_org_and_trial_and_handles_missing_trial() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = make_account(&standin, dir.path().join("journal.json"));

    let me = account.me().await.expect("me succeeds");
    assert_eq!(me.user.id, standin.user_id());
    assert_eq!(me.user.username, "test-user");
    assert_eq!(me.organisation.name, "Example Org");
    assert_eq!(me.organisation.max_project_runtime_secs, 14_400);
    let trial = me.trial.expect("trial present");
    assert_eq!(trial.plan_status, "trial");
    assert_eq!(trial.mins_limit, Some(600));
    assert_eq!(trial.mins_used, Some(42));

    standin.fail_next(
        "GET",
        "/api/v1/usage/trial-status",
        404,
        json!({ "detail": "not found" }),
        1,
    );
    let me_no_trial = account.me().await.expect("me without trial");
    assert_eq!(me_no_trial.trial, None);
    assert_eq!(standin.request_count("GET", "/api/v1/user/me"), 1);
}

#[tokio::test]
async fn usage_reads_user_and_org_and_validates_days() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = make_account(&standin, dir.path().join("journal.json"));
    let now = UNIX_EPOCH + Duration::from_secs(NOW_SECS);

    let zero_err = account
        .usage(UsageRequest {
            scope: UsageScope::User,
            days: 0,
            step: UsageStep::Day,
            now,
        })
        .await
        .expect_err("zero days");
    assert_eq!(zero_err.kind(), ErrorKind::Usage);

    let too_many_err = account
        .usage(UsageRequest {
            scope: UsageScope::User,
            days: 367,
            step: UsageStep::Day,
            now,
        })
        .await
        .expect_err("367 days");
    assert_eq!(too_many_err.kind(), ErrorKind::Usage);

    let user_usage = account
        .usage(UsageRequest {
            scope: UsageScope::User,
            days: 7,
            step: UsageStep::Day,
            now,
        })
        .await
        .expect("user usage");
    assert_eq!(user_usage.scope, UsageScope::User);
    assert_eq!(user_usage.interval, "24h");
    assert!(!user_usage.buckets.is_empty());
    assert!(user_usage.buckets.iter().all(|b| b.user_email.is_none()));
    assert_eq!(
        user_usage.total_minutes,
        user_usage.buckets.iter().map(|b| b.minutes).sum::<i64>()
    );

    let org_usage = account
        .usage(UsageRequest {
            scope: UsageScope::Organisation,
            days: 7,
            step: UsageStep::Day,
            now,
        })
        .await
        .expect("org usage");
    assert_eq!(org_usage.scope, UsageScope::Organisation);
    let total_only: i64 = org_usage
        .buckets
        .iter()
        .filter(|b| b.user_email.is_none())
        .map(|b| b.minutes)
        .sum();
    assert_eq!(org_usage.total_minutes, total_only);

    let requests = standin.requests();
    let user_req = requests
        .iter()
        .find(|req| req.path == "/api/v1/usage/user")
        .expect("user usage request");
    assert!(
        user_req
            .query
            .as_deref()
            .is_some_and(|query| query.contains("interval=24h")),
        "query: {:?}",
        user_req.query
    );
}

#[tokio::test]
async fn firmware_devices_selection_and_run_classes() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let journal_path = dir.path().join("journal.json");
    let account = make_account(&standin, journal_path.clone());

    let all_fw = account.firmware(None).await.expect("all firmware");
    let tv_fw = account
        .firmware(Some(DeviceKind::Tv))
        .await
        .expect("tv firmware");
    assert!(all_fw.len() > tv_fw.len());
    assert_eq!(tv_fw.len(), 1);
    assert_eq!(tv_fw[0].device_type, "tv");

    let idle_id = standin.add_device("idle-box", "stb");
    let busy_id = standin.add_device("busy-box", "tv");
    standin.start_foreign_run(
        busy_id,
        "00000000-0000-4000-8000-000000000099",
        "other-user",
    );

    let list = account.devices().await.expect("devices");
    assert_eq!(list.len(), 2);
    let idle = list.iter().find(|d| d.id == idle_id).expect("idle");
    assert_eq!(idle.status, DeviceState::Shutdown);
    assert!(idle.run.is_none());
    let busy = list.iter().find(|d| d.id == busy_id).expect("busy");
    assert_eq!(busy.status, DeviceState::Running);
    let run = busy.run.as_ref().expect("active run");
    assert_eq!(run.class, RunClassView::Foreign);

    Journal::new(journal_path)
        .record(JournalEntry {
            profile: String::from("default"),
            device_id: busy_id,
            device_name: String::from("busy-box"),
            run_id: run.run_id,
            started_at: String::from("2026-01-01T00:00:00Z"),
            max_runtime_secs: 3_600,
        })
        .expect("record owned run");

    let busy_again = account.device(&busy_id.to_string()).await.expect("by id");
    assert_eq!(
        busy_again.run.as_ref().expect("run").class,
        RunClassView::Owned
    );

    let by_name = account.device("idle-box").await.expect("by name");
    assert_eq!(by_name.id, idle_id);

    let missing = account.device("no-such-box").await.expect_err("missing");
    assert_eq!(missing.kind(), ErrorKind::NotFound);

    standin.add_device("dup", "stb");
    standin.add_device("dup", "stb");
    let dup = account.device("dup").await.expect_err("ambiguous");
    assert_eq!(dup.kind(), ErrorKind::Ambiguous);
}

#[tokio::test]
async fn runs_limit_and_snapshots() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = make_account(&standin, dir.path().join("journal.json"));

    let id = standin.add_device("runner", "stb");
    let snapshots = account.snapshots("runner").await.expect("snapshots");
    assert_eq!(snapshots.iter().filter(|s| s.base).count(), 1);
    assert_eq!(snapshots.iter().filter(|s| s.live).count(), 1);
    let live_id = snapshots.iter().find(|s| s.live).expect("live").id;

    let url = Url::parse(&standin.base_url()).expect("url");
    let raw = RceClient::new(
        Secret::new(standin.token()),
        ClientOptions {
            endpoints: Endpoints::test_server(url),
            ..ClientOptions::default()
        },
    )
    .expect("raw client");

    for _ in 0..2 {
        raw.start_device(
            DeviceId(id),
            &StartRequest {
                snapshot_id: SnapshotId(live_id),
                firmware_version_id: FirmwareId(String::from("fw-3")),
                max_runtime: 600,
            },
        )
        .await
        .expect("start");
        assert_eq!(standin.advance(id), "running");
        raw.stop_device(DeviceId(id)).await.expect("stop");
        assert_eq!(standin.advance(id), "shutdown");
    }

    let all_runs = account.runs("runner", None).await.expect("all runs");
    assert_eq!(all_runs.len(), 2);
    assert!(all_runs[0].run_id > all_runs[1].run_id);
    assert_eq!(all_runs[0].class, RunClassView::User);
    assert_eq!(all_runs[0].cost_usd, 0.006944);

    let limited = account.runs("runner", Some(1)).await.expect("limited runs");
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].run_id, all_runs[0].run_id);
}
