//! Integration tests for [`rv_engine::Account::control`], [`rv_engine::Account::wait_ready`],
//! and [`rv_engine::Control`].
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, ControlOptions, Endpoints, ErrorKind, KeyAction, ProtectList,
    RunClassView, Secret, StartOptions, parse_key, text_keys,
};
use rv_testkit::rce::RceStandIn;
use serde_json::{Value, json};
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

fn default_account(standin: &RceStandIn, journal_path: PathBuf) -> Account {
    build_account(standin, journal_path, ProtectList::default())
}

async fn start_and_ready(standin: &RceStandIn, account: &Account, name: &str) -> (i64, i64) {
    let id = standin.add_device(name, "stb");
    let started = account
        .start_device(name, StartOptions::default())
        .await
        .expect("start device");
    standin.advance(id);
    standin.set_instance_ready(id, true);
    (id, started.run_id)
}

#[tokio::test]
async fn default_target_selection_rules() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));

    let empty_err = account
        .control(None, ControlOptions::default())
        .await
        .expect_err("no active device");
    assert_eq!(empty_err.kind(), ErrorKind::NotFound);
    assert!(empty_err.message().contains("--device"));

    standin.add_device("pending-box", "stb");
    account
        .start_device("pending-box", StartOptions::default())
        .await
        .expect("start pending");
    let pending_only = account
        .control(None, ControlOptions::default())
        .await
        .expect_err("pending does not count");
    assert_eq!(pending_only.kind(), ErrorKind::NotFound);
    assert!(pending_only.message().contains("--device"));

    let foreign_id = standin.add_device("foreign-box", "stb");
    standin.start_foreign_run(foreign_id, FOREIGN_USER_ID, "other-user");
    let foreign_only = account
        .control(None, ControlOptions::default())
        .await
        .expect_err("foreign does not count");
    assert_eq!(foreign_only.kind(), ErrorKind::NotFound);
    assert!(foreign_only.message().contains("--device"));

    let (first_id, first_run) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(None, ControlOptions::default())
        .await
        .expect("select sole user device");
    assert_eq!(control.target().device_id, first_id);
    assert_eq!(control.target().device_name, "box-1");
    assert_eq!(control.target().run_id, first_run);
    assert_eq!(control.target().class, RunClassView::Owned);

    let _ = start_and_ready(&standin, &account, "box-2").await;
    let both_err = account
        .control(None, ControlOptions::default())
        .await
        .expect_err("two active devices");
    assert_eq!(both_err.kind(), ErrorKind::Ambiguous);
    assert!(both_err.message().contains("box-1"));
    assert!(both_err.message().contains("box-2"));
}

#[tokio::test]
async fn protect_list_refuses_control_unless_allowed() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let protect = ProtectList::new([String::from("ci-*")]).expect("protect list");
    let account = build_account(&standin, dir.path().join("journal.json"), protect);
    let id = standin.add_device("ci-player", "stb");
    account
        .start_device(
            "ci-player",
            StartOptions {
                allow_protected: true,
                ..StartOptions::default()
            },
        )
        .await
        .expect("start protected");
    standin.advance(id);

    let refused = account
        .control(Some("ci-player"), ControlOptions::default())
        .await
        .expect_err("protected refused");
    assert_eq!(refused.kind(), ErrorKind::Refused);
    assert!(refused.message().contains("ci-*"));
    assert!(refused.message().contains("--allow-protected"));

    let allowed = account
        .control(
            Some("ci-player"),
            ControlOptions {
                allow_protected: true,
                ..ControlOptions::default()
            },
        )
        .await
        .expect("protected allowed");
    assert_eq!(allowed.target().device_id, id);
}

#[tokio::test]
async fn pending_and_shutdown_devices_are_refused() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));

    standin.add_device("off-box", "stb");
    let off_err = account
        .control(Some("off-box"), ControlOptions::default())
        .await
        .expect_err("shutdown refused");
    assert_eq!(off_err.kind(), ErrorKind::NotFound);
    assert!(off_err.message().contains("roku-vision devices start"));

    standin.add_device("boot-box", "stb");
    account
        .start_device("boot-box", StartOptions::default())
        .await
        .expect("start boot-box");
    let pending_err = account
        .control(Some("boot-box"), ControlOptions::default())
        .await
        .expect_err("pending refused");
    assert_eq!(pending_err.kind(), ErrorKind::Unavailable);
    assert!(
        pending_err
            .message()
            .contains("roku-vision devices wait boot-box --ready")
    );
}

#[tokio::test]
async fn foreign_run_refuses_control_unless_allowed() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));

    let id = standin.add_device("foreign-box", "stb");
    standin.start_foreign_run(id, FOREIGN_USER_ID, "other-user");

    let refused = account
        .control(Some("foreign-box"), ControlOptions::default())
        .await
        .expect_err("foreign refused");
    assert_eq!(refused.kind(), ErrorKind::Refused);
    assert!(refused.message().contains("--allow-foreign"));

    let allowed = account
        .control(
            Some("foreign-box"),
            ControlOptions {
                allow_foreign: true,
                ..ControlOptions::default()
            },
        )
        .await
        .expect("foreign allowed");
    assert_eq!(allowed.target().device_id, id);
    assert_eq!(allowed.target().class, RunClassView::Foreign);
}

#[tokio::test]
async fn press_sends_keys_in_order_and_rejects_empty() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, run_id) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let empty_err = control
        .press(&[], Duration::ZERO)
        .await
        .expect_err("empty key list");
    assert_eq!(empty_err.kind(), ErrorKind::Usage);

    let mut keys = vec![parse_key("Home").expect("Home"), parse_key("a").expect("a")];
    keys.extend(text_keys("a /€").expect("text keys"));

    let outcome = control
        .press(&keys, Duration::ZERO)
        .await
        .expect("press succeeds");
    assert_eq!(outcome.device_id, id);
    assert_eq!(outcome.run_id, run_id);
    assert_eq!(outcome.action, KeyAction::Press);
    assert_eq!(
        outcome.keys,
        vec!["Home", "Lit_a", "Lit_a", "Lit_ ", "Lit_/", "Lit_€"]
    );
    assert_eq!(outcome.delay_ms, 0);

    let expected = vec![
        (String::from("keypress"), String::from("Home")),
        (String::from("keypress"), String::from("Lit_a")),
        (String::from("keypress"), String::from("Lit_a")),
        (String::from("keypress"), String::from("Lit_%20")),
        (String::from("keypress"), String::from("Lit_%2F")),
        (String::from("keypress"), String::from("Lit_%E2%82%AC")),
    ];
    assert_eq!(standin.keys(id), expected);
}

#[tokio::test]
async fn press_waits_between_keys_for_delay() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let _ = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let keys = vec![
        parse_key("Up").expect("Up"),
        parse_key("Down").expect("Down"),
        parse_key("Select").expect("Select"),
    ];
    let started = Instant::now();
    let outcome = control
        .press(&keys, Duration::from_millis(50))
        .await
        .expect("delayed press");
    let elapsed = started.elapsed();

    assert!(
        elapsed >= Duration::from_millis(100),
        "elapsed delay was {elapsed:?}"
    );
    assert_eq!(outcome.delay_ms, 50);
}

#[tokio::test]
async fn press_failure_in_middle_reports_count_and_stops() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, _) = start_and_ready(&standin, &account, "box-1").await;
    let uuid = standin.instance_uuid(id).expect("instance UUID");
    let second_path = format!("/instance/{uuid}/api/v0/input/keypress/Select");
    let third_path = format!("/instance/{uuid}/api/v0/input/keypress/Back");
    standin.fail_next(
        "POST",
        &second_path,
        503,
        json!({ "detail": { "code": "input_busy", "message": "busy" } }),
        1,
    );

    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");
    let keys = vec![
        parse_key("Home").expect("Home"),
        parse_key("Select").expect("Select"),
        parse_key("Back").expect("Back"),
    ];
    let err = control
        .press(&keys, Duration::ZERO)
        .await
        .expect_err("second key fails");

    assert_eq!(err.kind(), ErrorKind::Unavailable);
    assert_eq!(err.api_code(), Some("input_busy"));
    assert!(
        err.message()
            .starts_with("the device got 1 of 3 keys before the failure: "),
        "message: {}",
        err.message()
    );
    assert_eq!(
        standin.keys(id),
        vec![(String::from("keypress"), String::from("Home"))]
    );
    assert_eq!(standin.request_count("POST", &third_path), 0);
}

#[tokio::test]
async fn key_down_and_key_up_use_matching_routes() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, _) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");
    let key = parse_key("Right").expect("Right");

    let down = control.key_down(&key).await.expect("key down");
    assert_eq!(down.action, KeyAction::Down);
    assert_eq!(down.keys, vec!["Right"]);
    assert_eq!(down.delay_ms, 0);

    let up = control.key_up(&key).await.expect("key up");
    assert_eq!(up.action, KeyAction::Up);
    assert_eq!(up.keys, vec!["Right"]);
    assert_eq!(up.delay_ms, 0);

    assert_eq!(
        standin.keys(id),
        vec![
            (String::from("keydown"), String::from("Right")),
            (String::from("keyup"), String::from("Right")),
        ]
    );
}

#[tokio::test]
async fn text_sends_encoded_keys_and_hides_text_from_outcome() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, run_id) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let outcome = control
        .text("a /€", Duration::ZERO)
        .await
        .expect("text succeeds");
    assert_eq!(outcome.device_id, id);
    assert_eq!(outcome.run_id, run_id);
    assert_eq!(outcome.characters, 4);
    assert_eq!(outcome.delay_ms, 0);

    let value: Value = serde_json::to_value(&outcome).expect("serialize text outcome");
    assert_eq!(value["characters"], 4);
    assert!(value.get("text").is_none());
    let serialized = value.to_string();
    assert!(!serialized.contains("a /€"));

    assert_eq!(
        standin.keys(id),
        vec![
            (String::from("keypress"), String::from("Lit_a")),
            (String::from("keypress"), String::from("Lit_%20")),
            (String::from("keypress"), String::from("Lit_%2F")),
            (String::from("keypress"), String::from("Lit_%E2%82%AC")),
        ]
    );
}

#[tokio::test]
async fn wait_ready_handles_ready_delayed_pending_and_time_limit() {
    let standin = Arc::new(RceStandIn::start().await);
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));

    let (ready_id, ready_run) = start_and_ready(&standin, &account, "ready-box").await;
    let immediate = account
        .wait_ready("ready-box", Duration::from_secs(2))
        .await
        .expect("ready at once");
    assert_eq!(immediate.device_id, ready_id);
    assert_eq!(immediate.device_name, "ready-box");
    assert_eq!(immediate.run_id, ready_run);
    assert_eq!(immediate.class, RunClassView::Owned);
    assert!(immediate.ready);

    let delayed_id = standin.add_device("delayed-box", "stb");
    account
        .start_device("delayed-box", StartOptions::default())
        .await
        .expect("start delayed");
    standin.advance(delayed_id);
    let standin_delayed = Arc::clone(&standin);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        standin_delayed.set_instance_ready(delayed_id, true);
    });
    let delayed = account
        .wait_ready("delayed-box", Duration::from_secs(2))
        .await
        .expect("ready after sleep");
    assert_eq!(delayed.device_id, delayed_id);
    assert!(delayed.ready);

    let pending_id = standin.add_device("pending-box", "stb");
    account
        .start_device("pending-box", StartOptions::default())
        .await
        .expect("start pending");
    let standin_pending = Arc::clone(&standin);
    tokio::spawn(async move {
        let ws_path = format!("/api/v1/devices/{pending_id}/ws");
        while standin_pending.request_count("GET", &ws_path) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        standin_pending.advance(pending_id);
        standin_pending.set_instance_ready(pending_id, true);
    });
    let from_pending = account
        .wait_ready("pending-box", Duration::from_secs(2))
        .await
        .expect("ready from pending");
    assert_eq!(from_pending.device_id, pending_id);
    assert!(from_pending.ready);

    let slow_id = standin.add_device("slow-box", "stb");
    account
        .start_device("slow-box", StartOptions::default())
        .await
        .expect("start slow");
    standin.advance(slow_id);
    let timeout_err = account
        .wait_ready("slow-box", Duration::from_millis(80))
        .await
        .expect_err("wait reaches time limit");
    assert_eq!(timeout_err.kind(), ErrorKind::TimeLimit);
}
