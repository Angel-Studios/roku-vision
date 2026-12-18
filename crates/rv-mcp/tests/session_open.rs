//! Integration tests for `session_open`.
#![forbid(unsafe_code)]

mod common;

use common::{HostConfig, McpFixture, TEST_LIMIT, error_kind, structured};
use rv_engine::{SessionState, SessionView};
use serde_json::json;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_open_reuses_running_host_and_reports_notice() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start().await;
        fx.add_host(HostConfig::for_device(fx.device_id, "box-1"))
            .await;

        let plain = fx.call("session_open", json!({ "device": "box-1" })).await;
        assert_eq!(plain.is_error, Some(false));
        let body = structured(&plain);
        assert_eq!(body["reused"], true);
        assert_eq!(body["host"]["started_by_mcp"], false);
        assert_eq!(body["host"]["device_id"], fx.device_id);
        let session: SessionView =
            serde_json::from_value(body["session"].clone()).expect("session view");
        assert_eq!(session.state, SessionState::Ready);
        assert_eq!(body["notices"], json!([]));

        let with_opt = fx
            .call(
                "session_open",
                json!({ "device": "box-1", "snapshot": "live" }),
            )
            .await;
        assert_eq!(with_opt.is_error, Some(false));
        let opt_body = structured(&with_opt);
        assert_eq!(opt_body["reused"], true);
        let notices = opt_body["notices"].as_array().expect("notices array");
        assert_eq!(notices.len(), 1);
        assert!(
            notices[0]
                .as_str()
                .expect("notice text")
                .contains("start options have no effect")
        );
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_open_requires_allow_foreign_for_foreign_run() {
    timeout(TEST_LIMIT, async {
        let mut fx = McpFixture::start().await;
        fx.standin
            .start_foreign_run(fx.device_id, "user-other", "other");
        fx.standin.set_instance_ready(fx.device_id, true);
        let mut config = HostConfig::for_device(fx.device_id, "box-1");
        config.allow_foreign = true;
        fx.add_host(config).await;

        let refused = fx.call("session_open", json!({ "device": "box-1" })).await;
        assert_eq!(error_kind(&refused), "refused");
        let msg = structured(&refused)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(msg.contains("allow_foreign: true"), "message: {msg}");

        let allowed = fx
            .call(
                "session_open",
                json!({ "device": "box-1", "allow_foreign": true }),
            )
            .await;
        assert_eq!(allowed.is_error, Some(false));
        assert_eq!(structured(&allowed)["reused"], true);
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_open_handles_missing_binary_window_and_timeout_errors() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;

        let bad_timeout = fx
            .call(
                "session_open",
                json!({ "device": "box-1", "timeout_secs": 5 }),
            )
            .await;
        assert_eq!(error_kind(&bad_timeout), "usage");

        let no_window = fx
            .call(
                "session_open",
                json!({ "device": "box-1", "show_window": true }),
            )
            .await;
        assert_eq!(error_kind(&no_window), "usage");
        let win_msg = structured(&no_window)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(
            win_msg.contains("this build has no window"),
            "message: {win_msg}"
        );

        let missing = fx.call("session_open", json!({ "device": "box-1" })).await;
        assert_eq!(error_kind(&missing), "failed");
        let msg = structured(&missing)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(msg.contains("no-such-roku-vision"), "message: {msg}");
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}
