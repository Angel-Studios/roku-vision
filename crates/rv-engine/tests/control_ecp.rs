//! Integration tests for ECP and app operations on [`rv_engine::Control`].
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, ControlOptions, Endpoints, ErrorKind, ProtectList, Secret,
    StartOptions,
};
use rv_testkit::rce::RceStandIn;
use tempfile::TempDir;
use url::Url;

fn default_account(standin: &RceStandIn, journal_path: PathBuf) -> Account {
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
async fn apps_returns_three_made_up_apps() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let _ = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let apps = control.apps().await.expect("list apps");
    assert_eq!(apps.len(), 3);
    assert_eq!(apps[0].id.as_deref(), Some("dev"));
    assert_eq!(apps[0].kind.as_deref(), Some("appl"));
    assert!(apps[0].version.is_some());
    assert_eq!(apps[1].id.as_deref(), Some("11"));
    assert_eq!(apps[1].kind.as_deref(), Some("appl"));
    assert!(apps[1].version.is_some());
    assert_eq!(apps[2].id.as_deref(), Some("tvinput.hdmi1"));
    assert_eq!(apps[2].kind.as_deref(), Some("tvin"));
    assert!(apps[2].version.is_some());
}

#[tokio::test]
async fn active_app_updates_on_launch_and_records_query() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, run_id) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let before = control.active_app().await.expect("active app before");
    assert_eq!(before.device_id, id);
    let home = before.app.expect("home screen app");
    assert_eq!(home.id, None);
    assert_eq!(home.name, "Roku");
    assert_eq!(before.screensaver, None);

    let params = vec![
        (String::from("contentId"), String::from("a b")),
        (String::from("x"), String::from("1")),
    ];
    let launched = control.launch("dev", &params).await.expect("launch dev");
    assert_eq!(launched.device_id, id);
    assert_eq!(launched.run_id, run_id);
    assert_eq!(launched.app_id, "dev");
    assert_eq!(launched.status, 200);
    assert_eq!(
        launched.params,
        BTreeMap::from([
            (String::from("contentId"), String::from("a b")),
            (String::from("x"), String::from("1")),
        ])
    );

    assert_eq!(
        standin.ecp_launches(id),
        vec![String::from("launch/dev?contentId=a+b&x=1")]
    );

    let after = control.active_app().await.expect("active app after");
    let active = after.app.expect("active dev app");
    assert_eq!(active.id.as_deref(), Some("dev"));
    assert_eq!(active.kind.as_deref(), Some("appl"));
    assert_eq!(active.version.as_deref(), Some("1.0.0"));

    control
        .launch("11", &[])
        .await
        .expect("launch without params");
    assert_eq!(
        standin.ecp_launches(id),
        vec![
            String::from("launch/dev?contentId=a+b&x=1"),
            String::from("launch/11"),
        ]
    );
}

#[tokio::test]
async fn launch_rejects_invalid_app_id_and_empty_param_key() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, _) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let slash = control
        .launch("dev/1", &[])
        .await
        .expect_err("slash in app ID");
    assert_eq!(slash.kind(), ErrorKind::Usage);

    let empty = control.launch("", &[]).await.expect_err("empty app ID");
    assert_eq!(empty.kind(), ErrorKind::Usage);

    let too_long = "a".repeat(65);
    let long_err = control
        .launch(&too_long, &[])
        .await
        .expect_err("65-char app ID");
    assert_eq!(long_err.kind(), ErrorKind::Usage);

    let empty_key = control
        .launch("dev", &[(String::new(), String::from("1"))])
        .await
        .expect_err("empty param key");
    assert_eq!(empty_key.kind(), ErrorKind::Usage);

    assert!(standin.ecp_launches(id).is_empty());

    let max_len = "a".repeat(64);
    let unknown = control
        .launch(&max_len, &[])
        .await
        .expect_err("64-char unknown app");
    assert_eq!(unknown.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn ecp_get_and_ecp_post_return_views_and_not_found() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, _) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let info = control
        .ecp_get("query/device-info")
        .await
        .expect("device-info");
    assert_eq!(info.device_id, id);
    assert_eq!(info.method, "GET");
    assert_eq!(info.path, "query/device-info");
    assert_eq!(info.status, 200);
    assert_eq!(info.content_type.as_deref(), Some("text/xml"));
    assert!(info.body.contains("Test Device"));

    let trimmed = control
        .ecp_get("/query/device-info")
        .await
        .expect("trimmed leading slash");
    assert_eq!(trimmed.path, "query/device-info");

    let post_ok = control
        .ecp_post("/launch/dev", None)
        .await
        .expect("post launch");
    assert_eq!(post_ok.method, "POST");
    assert_eq!(post_ok.path, "launch/dev");
    assert_eq!(post_ok.status, 200);

    let missing = control
        .ecp_post("launch/missing", None)
        .await
        .expect_err("unknown app");
    assert_eq!(missing.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn ecp_refused_returns_device_refused() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, _) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    standin.set_ecp_refused(id, true);

    assert_eq!(
        control.apps().await.expect_err("apps refused").kind(),
        ErrorKind::DeviceRefused
    );
    assert_eq!(
        control
            .ecp_get("query/device-info")
            .await
            .expect_err("ecp_get refused")
            .kind(),
        ErrorKind::DeviceRefused
    );
    assert_eq!(
        control
            .launch("dev", &[])
            .await
            .expect_err("launch refused")
            .kind(),
        ErrorKind::DeviceRefused
    );
}

#[tokio::test]
async fn ecp_limited_refuses_apps_only() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, _) = start_and_ready(&standin, &account, "box-1").await;
    standin.set_ecp_limited(id, true);
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    assert_eq!(
        control.apps().await.expect_err("apps limited").kind(),
        ErrorKind::DeviceRefused
    );
    let info = control
        .ecp_get("query/device-info")
        .await
        .expect("device-info works");
    assert_eq!(info.status, 200);
    let active = control.active_app().await.expect("active-app works");
    assert!(active.app.is_some());
    let launched = control.launch("dev", &[]).await.expect("launch works");
    assert_eq!(launched.status, 200);
}
