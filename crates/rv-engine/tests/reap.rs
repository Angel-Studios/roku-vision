//! Integration tests for `Account::reap_list` and `Account::reap_stop` against [`RceStandIn`].
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::time::Duration;

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, DeviceState, Endpoints, Journal, JournalEntry, NoticeCode,
    ProtectList, RunClassView, Secret, StartOptions,
};
use rv_testkit::rce::RceStandIn;
use tempfile::TempDir;
use tokio::time::timeout;
use url::Url;

const TEST_LIMIT: Duration = Duration::from_secs(60);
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

fn stale_entry(profile: &str, device_id: i64, device_name: &str, run_id: i64) -> JournalEntry {
    JournalEntry {
        profile: profile.to_owned(),
        device_id,
        device_name: device_name.to_owned(),
        run_id,
        started_at: String::from("2026-01-01T00:00:00Z"),
        max_runtime_secs: 3_600,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_reap_lists_user_runs() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let root = TempDir::new().expect("temp dir");
        let journal_path = root.path().join("journal.json");
        let account = build_account(&standin, journal_path.clone(), ProtectList::default());

        let owned_id = standin.add_device("owned-box", "stb");
        let user_id = standin.add_device("user-box", "stb");
        let foreign_id = standin.add_device("foreign-box", "stb");
        let idle_id = standin.add_device("idle-box", "stb");

        let started = account
            .start_device("owned-box", StartOptions::default())
            .await
            .expect("start owned");
        standin.advance(owned_id);

        standin.start_foreign_run(user_id, &standin.user_id(), "test-user");
        standin.start_foreign_run(foreign_id, FOREIGN_USER_ID, "other-user");

        let journal = Journal::new(journal_path.clone());
        let stale_shutdown = stale_entry("default", idle_id, "idle-box", 9_001);
        let stale_absent = stale_entry("default", 9_999, "gone-box", 9_002);
        let stale_replaced = stale_entry("default", user_id, "user-box", 9_003);
        let other_profile = stale_entry("other", idle_id, "idle-box", 9_004);
        for entry in [
            stale_shutdown.clone(),
            stale_absent.clone(),
            stale_replaced.clone(),
            other_profile.clone(),
        ] {
            journal.record(entry).expect("record journal entry");
        }

        let view = account.reap_list().await.expect("reap_list");
        assert!(view.stopped.is_empty());
        assert!(view.notices.is_empty());
        assert_eq!(view.runs.len(), 2);

        let device_order: Vec<i64> = account
            .devices()
            .await
            .expect("devices")
            .into_iter()
            .filter(|dev| dev.id == owned_id || dev.id == user_id)
            .map(|dev| dev.id)
            .collect();
        let actual_order: Vec<i64> = view.runs.iter().map(|item| item.device_id).collect();
        assert_eq!(actual_order, device_order);

        let owned = view
            .runs
            .iter()
            .find(|item| item.device_id == owned_id)
            .expect("owned run");
        assert_eq!(owned.run_id, started.run_id);
        assert_eq!(owned.class, RunClassView::Owned);
        assert!(owned.in_journal);
        assert!(!owned.protected);
        assert!(owned.runtime_secs >= 0);
        assert!(owned.cost_usd >= 0.0);

        let user = view
            .runs
            .iter()
            .find(|item| item.device_id == user_id)
            .expect("user run");
        assert_eq!(user.class, RunClassView::User);
        assert!(!user.in_journal);
        assert!(!user.protected);

        assert_eq!(
            view.removed_journal,
            vec![stale_shutdown, stale_absent, stale_replaced]
        );

        let kept = journal.entries().expect("entries after reap");
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().any(|entry| entry.run_id == started.run_id));
        assert!(kept.contains(&other_profile));
    })
    .await
    .expect("test within 60 s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cost_reap_stops_after_approval() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        standin.set_auto_advance(Some(Duration::from_millis(50)));
        let root = TempDir::new().expect("temp dir");
        let journal_path = root.path().join("journal.json");
        let protect = ProtectList::new([String::from("prod-*")]).expect("protect list");
        let account = build_account(&standin, journal_path.clone(), protect);

        let owned_id = standin.add_device("owned-box", "stb");
        let user_id = standin.add_device("user-box", "stb");
        let prod_id = standin.add_device("prod-box", "stb");

        let started = account
            .start_device("owned-box", StartOptions::default())
            .await
            .expect("start owned");
        account
            .wait_device("owned-box", DeviceState::Running, Duration::from_secs(5))
            .await
            .expect("wait owned running");
        standin.start_foreign_run(user_id, &standin.user_id(), "test-user");
        standin.start_foreign_run(prod_id, &standin.user_id(), "test-user");

        let list = account.reap_list().await.expect("reap_list");
        assert_eq!(list.runs.len(), 3);
        let prod_item = list
            .runs
            .iter()
            .find(|item| item.device_id == prod_id)
            .expect("prod item");
        assert!(prod_item.protected);
        let user_run_id = list
            .runs
            .iter()
            .find(|item| item.device_id == user_id)
            .expect("user item")
            .run_id;

        let result = account.reap_stop(list, false).await.expect("reap_stop");
        assert_eq!(result.stopped.len(), 2);
        for outcome in &result.stopped {
            assert!(outcome.stop_sent);
            assert_eq!(outcome.status, Some(DeviceState::Shutdown));
            assert_eq!(outcome.runtime_secs, Some(125));
            assert_eq!(outcome.cost_usd, Some(0.006944));
        }
        assert!(
            result
                .stopped
                .iter()
                .any(|o| o.device_id == owned_id && o.run_id == Some(started.run_id))
        );
        assert!(
            result
                .stopped
                .iter()
                .any(|o| o.device_id == user_id && o.run_id == Some(user_run_id))
        );

        assert_eq!(standin.device_status(owned_id), "shutdown");
        assert_eq!(standin.device_status(user_id), "shutdown");
        assert_eq!(standin.device_status(prod_id), "running");
        assert_eq!(
            standin.request_count("POST", &format!("/api/v1/devices/{prod_id}/stop")),
            0
        );

        assert_eq!(result.notices.len(), 1);
        assert_eq!(result.notices[0].code, NoticeCode::ProtectedSkipped);
        assert_eq!(
            result.notices[0].message,
            "the device 'prod-box' matches the protect list; pass --allow-protected"
        );

        let journal = Journal::new(journal_path);
        assert!(journal.entries().expect("journal").is_empty());

        let remaining = account.reap_list().await.expect("reap_list remaining");
        assert_eq!(remaining.runs.len(), 1);
        let forced = account
            .reap_stop(remaining, true)
            .await
            .expect("reap_stop allow protected");
        assert_eq!(forced.stopped.len(), 1);
        assert!(forced.notices.is_empty());
        assert_eq!(standin.device_status(prod_id), "shutdown");
    })
    .await
    .expect("test within 60 s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reap_never_lists_foreign_run() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let root = TempDir::new().expect("temp dir");
        let account = build_account(
            &standin,
            root.path().join("journal.json"),
            ProtectList::default(),
        );

        let foreign_id = standin.add_device("foreign-only", "stb");
        standin.start_foreign_run(foreign_id, FOREIGN_USER_ID, "other-user");

        let view = account.reap_list().await.expect("reap_list");
        assert!(view.runs.is_empty());
        assert!(view.removed_journal.is_empty());
        assert!(view.stopped.is_empty());
        assert!(view.notices.is_empty());
    })
    .await
    .expect("test within 60 s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reap_skips_protected_device_with_notice() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let root = TempDir::new().expect("temp dir");
        let protect = ProtectList::new([String::from("ci-*")]).expect("protect list");
        let account = build_account(&standin, root.path().join("journal.json"), protect);

        let ci_id = standin.add_device("ci-1", "stb");
        standin.start_foreign_run(ci_id, &standin.user_id(), "test-user");

        let list = account.reap_list().await.expect("reap_list");
        assert_eq!(list.runs.len(), 1);
        assert!(list.runs[0].protected);

        let result = account.reap_stop(list, false).await.expect("reap_stop");
        assert!(result.stopped.is_empty());
        assert_eq!(result.notices.len(), 1);
        assert_eq!(result.notices[0].code, NoticeCode::ProtectedSkipped);
        assert_eq!(
            result.notices[0].message,
            "the device 'ci-1' matches the protect list; pass --allow-protected"
        );
        assert_eq!(standin.device_status(ci_id), "running");
        assert_eq!(
            standin.request_count("POST", &format!("/api/v1/devices/{ci_id}/stop")),
            0
        );
    })
    .await
    .expect("test within 60 s");
}
