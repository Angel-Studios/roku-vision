//! Integration tests for session MCP tools against in-process hosts.
#![forbid(unsafe_code)]

mod common;

use std::time::Duration;

use common::{HostConfig, McpFixture, TEST_LIMIT, error_kind, structured, wait_until};
use rv_engine::{LogPage, LogSource, Secret, SessionState, SessionView, StateName};
use serde_json::json;
use tokio::time::timeout;

const DEV_PASSWORD: &str = "test-dev-pass";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_status_returns_ready_and_no_token() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start().await;
        let idx = fx
            .add_host(HostConfig::for_device(fx.device_id, "box-1"))
            .await;
        let host_token = fx.hosts[idx].token.expose().to_owned();
        let rce_token = fx.standin.token().to_owned();

        let result = fx.call("session_status", json!({})).await;
        assert_eq!(result.is_error, Some(false));
        let body = structured(&result);
        assert_eq!(body["host"]["device_id"], fx.device_id);
        assert_eq!(body["host"]["device_name"], "box-1");
        assert_eq!(body["host"]["state"], "ready");
        assert_eq!(body["host"]["started_by_mcp"], false);

        let session: SessionView =
            serde_json::from_value(body["session"].clone()).expect("parse session view");
        assert_eq!(session.state, SessionState::Ready);

        let serialized = serde_json::to_string(&body).expect("serialize result");
        assert!(!serialized.contains(&host_token), "host token leaked");
        assert!(!serialized.contains(&rce_token), "RCE token leaked");
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn press_and_type_text_send_keys_and_validate_input() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start().await;
        fx.add_host(HostConfig::for_device(fx.device_id, "box-1"))
            .await;

        let bad_key = fx.call("press", json!({ "keys": ["NotARealKey"] })).await;
        assert_eq!(error_kind(&bad_key), "usage");
        let msg = structured(&bad_key)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(msg.contains("NotARealKey"), "message: {msg}");

        let empty_keys = fx.call("press", json!({ "keys": [] })).await;
        assert_eq!(error_kind(&empty_keys), "usage");

        let pressed = fx.call("press", json!({ "keys": ["Home"] })).await;
        assert_eq!(pressed.is_error, Some(false));
        assert!(structured(&pressed)["outcome"].is_object());

        let typed = fx.call("type_text", json!({ "text": "ab" })).await;
        assert_eq!(typed.is_error, Some(false));
        let typed_body = structured(&typed);
        assert_eq!(typed_body["outcome"]["characters"], 2);
        assert!(typed_body.get("text").is_none());
        assert!(typed_body["outcome"].get("text").is_none());

        let recorded = fx.standin.keys(fx.device_id);
        assert!(recorded.contains(&(String::from("keypress"), String::from("Home"))));
        assert!(recorded.contains(&(String::from("keypress"), String::from("Lit_a"))));
        assert!(recorded.contains(&(String::from("keypress"), String::from("Lit_b"))));
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn apps_and_ecp_tools_call_standin() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start().await;
        fx.add_host(HostConfig::for_device(fx.device_id, "box-1"))
            .await;

        let apps = fx.call("apps_list", json!({})).await;
        assert_eq!(apps.is_error, Some(false));
        assert!(structured(&apps)["apps"].is_array());

        let active = fx.call("active_app", json!({})).await;
        assert_eq!(active.is_error, Some(false));
        assert!(structured(&active).is_object());

        let launched = fx
            .call(
                "app_launch",
                json!({ "app": "dev", "params": { "a": "1", "b": "2" } }),
            )
            .await;
        assert_eq!(launched.is_error, Some(false));
        let launched_body = structured(&launched);
        assert_eq!(launched_body["app_id"], "dev");
        let launches = fx.standin.ecp_launches(fx.device_id);
        assert!(
            launches.iter().any(|path| path == "launch/dev?a=1&b=2"),
            "launches: {launches:?}"
        );

        let ecp = fx
            .call("ecp_query", json!({ "path": "query/device-info" }))
            .await;
        assert_eq!(ecp.is_error, Some(false));
        let ecp_body = structured(&ecp);
        assert_eq!(ecp_body["method"], "GET");
        assert_eq!(ecp_body["path"], "query/device-info");
        assert_eq!(ecp_body["status"], 200);
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_read_returns_firmware_lines_and_checks_source() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start().await;
        let mut config = HostConfig::for_device(fx.device_id, "box-1");
        config.log_sources = vec![LogSource::Firmware];
        let idx = fx.add_host(config).await;

        let session = fx.hosts[idx].session.clone();
        wait_until(|| {
            session
                .logs(LogSource::Firmware, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;
        fx.standin.push_firmware_log(fx.device_id, "mcp line one\n");
        fx.standin.push_firmware_log(fx.device_id, "mcp line two\n");
        wait_until(|| {
            session
                .logs(LogSource::Firmware, None, 100)
                .is_ok_and(|page| page.lines.iter().any(|line| line.text == "mcp line two"))
        })
        .await;

        let first_res = fx
            .call("logs_read", json!({ "source": "firmware", "limit": 100 }))
            .await;
        assert_eq!(first_res.is_error, Some(false));
        let first: LogPage =
            serde_json::from_value(structured(&first_res)).expect("parse log page");
        assert_eq!(first.source, LogSource::Firmware);
        let cursor = first
            .lines
            .iter()
            .find(|line| line.text == "mcp line one")
            .expect("first line")
            .cursor;

        let after_res = fx
            .call(
                "logs_read",
                json!({ "source": "firmware", "after": cursor, "limit": 1 }),
            )
            .await;
        assert_eq!(after_res.is_error, Some(false));
        let after: LogPage =
            serde_json::from_value(structured(&after_res)).expect("parse log page after");
        assert_eq!(after.lines.len(), 1);
        assert_eq!(after.lines[0].text, "mcp line two");

        let bad_source = fx.call("logs_read", json!({ "source": "unknown" })).await;
        assert_eq!(bad_source.is_error, Some(true));
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sideload_install_and_delete_with_mcp_password() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start_with(|opts| {
            opts.dev_password = Some(Secret::new(DEV_PASSWORD));
        })
        .await;
        fx.standin.set_dev_password(fx.device_id, DEV_PASSWORD);
        fx.add_host(HostConfig::for_device(fx.device_id, "box-1"))
            .await;

        let missing = fx.call("sideload", json!({ "action": "install" })).await;
        assert_eq!(error_kind(&missing), "usage");
        assert_eq!(
            structured(&missing)["error"]["message"],
            "give archive_path for install"
        );

        let zip_path = fx.dir.path().join("channel.zip");
        std::fs::write(&zip_path, b"PK\x03\x04sample-zip-payload").expect("write zip");

        let installed = fx
            .call(
                "sideload",
                json!({ "action": "install", "archive_path": zip_path }),
            )
            .await;
        assert_eq!(installed.is_error, Some(false));
        assert!(structured(&installed).is_object());

        let bad_delete = fx
            .call(
                "sideload",
                json!({ "action": "delete", "archive_path": fx.dir.path().join("channel.zip") }),
            )
            .await;
        assert_eq!(error_kind(&bad_delete), "usage");

        let deleted = fx.call("sideload", json!({ "action": "delete" })).await;
        assert_eq!(deleted.is_error, Some(false));
        assert!(structured(&deleted).is_object());
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sideload_install_uses_host_password_when_mcp_has_none() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start().await;
        fx.standin.set_dev_password(fx.device_id, DEV_PASSWORD);
        let mut config = HostConfig::for_device(fx.device_id, "box-1");
        config.dev_password = Some(Secret::new(DEV_PASSWORD));
        fx.add_host(config).await;

        let zip_path = fx.dir.path().join("channel.zip");
        std::fs::write(&zip_path, b"PK\x03\x04sample-zip-payload").expect("write zip");

        let installed = fx
            .call(
                "sideload",
                json!({ "action": "install", "archive_path": zip_path }),
            )
            .await;
        assert_eq!(installed.is_error, Some(false));
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_close_stops_run_and_validates_force() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start().await;
        let idx = fx
            .add_host(HostConfig::for_device(fx.device_id, "box-1"))
            .await;

        let bad_force = fx
            .call("session_close", json!({ "stop": "default", "force": true }))
            .await;
        assert_eq!(error_kind(&bad_force), "usage");

        let server = fx.hosts[idx].server.take().expect("host server");
        let session = fx.hosts[idx].session.clone();
        let stopper = tokio::spawn(async move {
            wait_until(|| {
                matches!(
                    session.status().state.name(),
                    StateName::Stopped | StateName::Closed | StateName::Failed
                )
            })
            .await;
            server.shutdown(Duration::from_secs(1)).await;
        });

        let closed = fx.call("session_close", json!({ "stop": "stop" })).await;
        stopper.await.expect("stopper task");
        assert_eq!(closed.is_error, Some(false));
        let body = structured(&closed);
        assert_eq!(body["outcome"]["stop_sent"], true);
        assert_eq!(body["host_ended"], true);
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_selection_handles_none_and_two_hosts() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start().await;

        let none = fx.call("session_status", json!({})).await;
        assert_eq!(error_kind(&none), "not_found");
        let msg = structured(&none)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(msg.contains("session_open"), "message: {msg}");

        let missing_dev = fx
            .call("session_status", json!({ "device": "box-1" }))
            .await;
        assert_eq!(error_kind(&missing_dev), "not_found");
        let dev_msg = structured(&missing_dev)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(dev_msg.contains("session_open"), "message: {dev_msg}");

        let second_id = fx.standin.add_device("box-2", "stb");
        fx.add_host(HostConfig::for_device(fx.device_id, "box-1"))
            .await;
        fx.add_host(HostConfig::for_device(second_id, "box-2"))
            .await;

        let ambiguous = fx.call("session_status", json!({})).await;
        assert_eq!(error_kind(&ambiguous), "ambiguous");

        let selected = fx
            .call("session_status", json!({ "device": "box-2" }))
            .await;
        assert_eq!(selected.is_error, Some(false));
        assert_eq!(structured(&selected)["host"]["device_id"], second_id);
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}
