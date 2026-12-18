//! Integration tests for sideload, log stream, and console stream operations on
//! [`rv_engine::Control`].
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::time::Duration;

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, ControlOptions, Endpoints, ErrorKind, LogSource, ProtectList, Secret,
    SideloadResult, StartOptions,
};
use rv_testkit::rce::RceStandIn;
use tempfile::TempDir;
use url::Url;

const DEV_PASSWORD: &str = "made-up-dev-password";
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
async fn sideload_install_identical_delete_and_wrong_password() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, run_id) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let password = Secret::new(DEV_PASSWORD);
    let archive = b"PK\x03\x04made-up-archive".to_vec();

    let installed = control
        .sideload_install(archive.clone(), &password)
        .await
        .expect("install");
    assert_eq!(installed.device_id, id);
    assert_eq!(installed.run_id, run_id);
    assert_eq!(installed.outcome, SideloadResult::Installed);

    let active = control.active_app().await.expect("active app");
    assert_eq!(active.app.and_then(|a| a.id).as_deref(), Some("dev"));

    let identical = control
        .sideload_install(archive.clone(), &password)
        .await
        .expect("identical install");
    assert_eq!(identical.outcome, SideloadResult::Identical);

    let deleted = control.sideload_delete(&password).await.expect("delete");
    assert_eq!(deleted.outcome, SideloadResult::Deleted);

    let home = control.active_app().await.expect("home app after delete");
    assert_eq!(home.app.and_then(|a| a.id), None);

    let wrong = control
        .sideload_install(archive, &Secret::new("wrong-password"))
        .await
        .expect_err("wrong password");
    assert_eq!(wrong.kind(), ErrorKind::DeviceRefused);
}

#[tokio::test]
async fn logs_brightscript_firmware_and_port_push() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let (id, _) = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let mut bs = control
        .logs(LogSource::Brightscript, false)
        .await
        .expect("brightscript log");
    assert_eq!(bs.source(), LogSource::Brightscript);
    let banner = bs
        .next_line()
        .await
        .expect("banner item")
        .expect("banner ok");
    assert_eq!(banner.source, "brightscript");
    assert_eq!(banner.port, Some(8085));
    assert_eq!(banner.text, "made-up console banner");
    bs.close().await;

    let mut fw = control
        .logs(LogSource::Firmware, true)
        .await
        .expect("firmware log");
    assert_eq!(fw.source(), LogSource::Firmware);
    let line1 = fw.next_line().await.expect("line 1").expect("line 1 ok");
    let line2 = fw.next_line().await.expect("line 2").expect("line 2 ok");
    assert_eq!(line1.source, "firmware");
    assert_eq!(line1.port, None);
    assert_eq!(line1.text, "made-up log line 1");
    assert_eq!(line2.text, "made-up log line 2");

    standin.push_firmware_log(id, "made-up log line 3\n");
    let line3 = fw.next_line().await.expect("line 3").expect("line 3 ok");
    assert_eq!(line3.text, "made-up log line 3");
    fw.close().await;

    let mut sg = control
        .logs(LogSource::Scenegraph, false)
        .await
        .expect("scenegraph log");
    standin.push_port_data(id, 8080, b"ab");
    standin.push_port_data(id, 8080, b"c\r\nd\n");
    let first = sg.next_line().await.expect("first").expect("first ok");
    let second = sg.next_line().await.expect("second").expect("second ok");
    assert_eq!(first.source, "scenegraph");
    assert_eq!(first.port, Some(8080));
    assert_eq!(first.text, "abc");
    assert_eq!(second.text, "d");
    sg.close().await;
}

#[tokio::test]
async fn console_echo_closed_port_and_invalid_port() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let account = default_account(&standin, dir.path().join("journal.json"));
    let _ = start_and_ready(&standin, &account, "box-1").await;
    let control = account
        .control(Some("box-1"), ControlOptions::default())
        .await
        .expect("control");

    let mut stream = control.console(8080).await.expect("console 8080");
    assert_eq!(stream.port(), 8080);
    stream.send(b"hi").await.expect("send hi");
    let chunk = stream.next_chunk().await.expect("chunk").expect("chunk ok");
    assert_eq!(chunk, b"echo:hi");
    stream.close().await;

    let closed = control.console(8081).await.expect_err("port 8081 closed");
    assert_eq!(closed.kind(), ErrorKind::Unavailable);

    let invalid = control.console(1234).await.expect_err("port 1234 invalid");
    assert_eq!(invalid.kind(), ErrorKind::Usage);
    assert!(invalid.message().contains("8080"));
    assert!(invalid.message().contains("49152"));
}

#[tokio::test]
async fn protect_and_foreign_rules_apply_before_stream_opens() {
    let standin = RceStandIn::start().await;
    let dir = TempDir::new().expect("temp dir");
    let protect = ProtectList::new([String::from("ci-*")]).expect("protect");
    let account = build_account(&standin, dir.path().join("journal.json"), protect);

    let ci_id = standin.add_device("ci-box", "stb");
    account
        .start_device(
            "ci-box",
            StartOptions {
                allow_protected: true,
                ..StartOptions::default()
            },
        )
        .await
        .expect("start ci-box");
    standin.advance(ci_id);
    let ci_uuid = standin.instance_uuid(ci_id).expect("ci uuid");

    let ci_err = account
        .control(Some("ci-box"), ControlOptions::default())
        .await
        .expect_err("protected refused");
    assert_eq!(ci_err.kind(), ErrorKind::Refused);
    assert_eq!(
        standin.request_count("GET", &format!("/instance/{ci_uuid}/api/v0/ports/8080")),
        0
    );

    let foreign_id = standin.add_device("foreign-box", "stb");
    standin.start_foreign_run(foreign_id, FOREIGN_USER_ID, "other-user");
    let foreign_uuid = standin.instance_uuid(foreign_id).expect("foreign uuid");

    let foreign_err = account
        .control(Some("foreign-box"), ControlOptions::default())
        .await
        .expect_err("foreign refused");
    assert_eq!(foreign_err.kind(), ErrorKind::Refused);
    assert_eq!(
        standin.request_count(
            "GET",
            &format!("/instance/{foreign_uuid}/api/v0/device-logs/firmware")
        ),
        0
    );
}
