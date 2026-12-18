//! Integration tests for the account MCP tools.
#![forbid(unsafe_code)]

mod common;

use std::time::Duration;

use common::{McpFixture, TEST_LIMIT, error_kind, structured};
use rmcp::ServiceError;
use rmcp::model::ErrorCode;
use serde_json::json;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn account_info_returns_user_and_usage() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;
        let result = fx.call("account_info", json!({})).await;
        assert_eq!(result.is_error, Some(false));
        let body = structured(&result);
        assert_eq!(body["me"]["user"]["username"], "test-user");
        assert_eq!(body["me"]["user"]["email"], "test-user@example.com");
        assert!(body["usage"].is_object(), "usage must be a JSON object");
        assert_eq!(body["usage"]["scope"], "user");
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_list_returns_standin_device() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;
        let result = fx.call("devices_list", json!({})).await;
        assert_eq!(result.is_error, Some(false));
        let body = structured(&result);
        let devices = body["devices"].as_array().expect("devices array");
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0]["name"], "box-1");
        assert_eq!(devices[0]["id"], fx.device_id);
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn firmware_list_filters_by_optional_type() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;

        let all = structured(&fx.call("firmware_list", json!({})).await);
        let all_items = all["firmware"].as_array().expect("firmware array");
        assert!(all_items.len() >= 2);
        assert!(all_items.iter().any(|item| item["device_type"] == "stb"));
        assert!(all_items.iter().any(|item| item["device_type"] == "tv"));

        let stb = structured(&fx.call("firmware_list", json!({ "type": "stb" })).await);
        let stb_items = stb["firmware"].as_array().expect("stb firmware array");
        assert!(!stb_items.is_empty());
        assert!(stb_items.iter().all(|item| item["device_type"] == "stb"));

        let tv = structured(&fx.call("firmware_list", json!({ "type": "tv" })).await);
        let tv_items = tv["firmware"].as_array().expect("tv firmware array");
        assert!(!tv_items.is_empty());
        assert!(tv_items.iter().all(|item| item["device_type"] == "tv"));
        assert_eq!(stb_items.len() + tv_items.len(), all_items.len());

        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_token_returns_auth_error_with_login_hint() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start_no_token().await;
        let result = fx.call("account_info", json!({})).await;
        assert_eq!(error_kind(&result), "auth");
        let body = structured(&result);
        assert_eq!(body["error"]["exit_code"], 3);
        let message = body["error"]["message"].as_str().expect("error message");
        assert!(
            message.contains("auth login"),
            "expected 'auth login' in message: {message}"
        );
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_input_field_gives_tool_error() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;
        let result = fx.call("devices_list", json!({ "bogus": 1 })).await;
        assert_eq!(result.is_error, Some(true));
        let text = result
            .content
            .first()
            .and_then(|block| block.as_text())
            .map(|block| block.text.as_str())
            .expect("error text block");
        assert!(
            text.contains("bogus"),
            "expected unknown field name in text: {text}"
        );
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_tool_name_is_protocol_error() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;
        let err = fx
            .try_call("no_such_tool", json!({}))
            .await
            .expect_err("unknown tool must fail at protocol layer");
        match err {
            ServiceError::McpError(data) => {
                assert_eq!(data.code, ErrorCode::INVALID_PARAMS);
            }
            other => panic!("expected McpError, got {other:?}"),
        }
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_create_adds_device_to_list() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;
        let created = fx
            .call(
                "device_create",
                json!({ "name": "tv-spare", "type": "tv", "note": "lab unit" }),
            )
            .await;
        assert_eq!(created.is_error, Some(false));
        let view = structured(&created);
        assert_eq!(view["name"], "tv-spare");
        assert_eq!(view["device_type"], "tv");
        assert_eq!(view["note"], "lab unit");

        let list = structured(&fx.call("devices_list", json!({})).await);
        let devices = list["devices"].as_array().expect("devices array");
        assert!(devices.iter().any(|dev| dev["name"] == "tv-spare"));
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_update_renames_changes_note_and_checks_usage() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;

        let empty = fx.call("device_update", json!({ "device": "box-1" })).await;
        assert_eq!(error_kind(&empty), "usage");
        assert_eq!(
            structured(&empty)["error"]["message"],
            "give name, note, or clear_note"
        );

        let conflict = fx
            .call(
                "device_update",
                json!({ "device": "box-1", "note": "hi", "clear_note": true }),
            )
            .await;
        assert_eq!(error_kind(&conflict), "usage");

        let renamed = structured(
            &fx.call(
                "device_update",
                json!({ "device": "box-1", "name": "box-2" }),
            )
            .await,
        );
        assert_eq!(renamed["name"], "box-2");

        let noted = structured(
            &fx.call(
                "device_update",
                json!({ "device": "box-2", "note": "first note" }),
            )
            .await,
        );
        assert_eq!(noted["note"], "first note");

        let both = structured(
            &fx.call(
                "device_update",
                json!({ "device": "box-2", "name": "box-3", "note": "second note" }),
            )
            .await,
        );
        assert_eq!(both["name"], "box-3");
        assert_eq!(both["note"], "second note");

        let cleared = structured(
            &fx.call(
                "device_update",
                json!({ "device": "box-3", "clear_note": true }),
            )
            .await,
        );
        assert!(cleared["note"].is_null(), "note must be cleared");
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_start_waits_for_run_and_checks_ranges() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;

        let bad_min = fx
            .call(
                "device_start",
                json!({ "device": "box-1", "max_runtime_minutes": 0 }),
            )
            .await;
        assert_eq!(error_kind(&bad_min), "usage");
        let msg = structured(&bad_min)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(msg.contains("max_runtime_minutes"));
        assert!(msg.contains("1440"));

        let bad_max = fx
            .call(
                "device_start",
                json!({ "device": "box-1", "max_runtime_minutes": 1441 }),
            )
            .await;
        assert_eq!(error_kind(&bad_max), "usage");

        let bad_wait = fx
            .call(
                "device_start",
                json!({ "device": "box-1", "wait_secs": 601 }),
            )
            .await;
        assert_eq!(error_kind(&bad_wait), "usage");
        let wait_msg = structured(&bad_wait)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(wait_msg.contains("wait_secs"));
        assert!(wait_msg.contains("600"));

        let started = fx
            .call(
                "device_start",
                json!({ "device": "box-1", "wait_secs": 30, "max_runtime_minutes": 15 }),
            )
            .await;
        assert_eq!(started.is_error, Some(false));
        let outcome = structured(&started);
        let run_id = outcome["run_id"].as_i64().expect("run_id");
        assert!(run_id > 0);
        assert_eq!(outcome["waited"], true);
        assert_eq!(outcome["max_runtime_secs"], 15 * 60);
        assert_eq!(outcome["device"]["run"]["run_id"], run_id);
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_stop_stops_run_and_rejects_wrong_run_id() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;

        let started = structured(
            &fx.call(
                "device_start",
                json!({ "device": "box-1", "wait_secs": 30 }),
            )
            .await,
        );
        let run_id = started["run_id"].as_i64().expect("run_id");

        let wrong = fx
            .call(
                "device_stop",
                json!({ "device": "box-1", "run_id": run_id + 999 }),
            )
            .await;
        assert_eq!(error_kind(&wrong), "busy");

        let stopped = fx
            .call(
                "device_stop",
                json!({ "device": "box-1", "run_id": run_id }),
            )
            .await;
        assert_eq!(stopped.is_error, Some(false));
        let outcome = structured(&stopped);
        assert_eq!(outcome["device_id"], fx.device_id);
        assert_eq!(outcome["run_id"], run_id);
        assert_eq!(outcome["stop_sent"], true);
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_list_returns_completed_run_and_checks_limit() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;

        let bad_low = fx
            .call("runs_list", json!({ "device": "box-1", "limit": 0 }))
            .await;
        assert_eq!(error_kind(&bad_low), "usage");
        let msg = structured(&bad_low)["error"]["message"]
            .as_str()
            .expect("message")
            .to_owned();
        assert!(msg.contains("limit"));
        assert!(msg.contains("100"));

        let bad_high = fx
            .call("runs_list", json!({ "device": "box-1", "limit": 101 }))
            .await;
        assert_eq!(error_kind(&bad_high), "usage");

        let started = structured(
            &fx.call(
                "device_start",
                json!({ "device": "box-1", "wait_secs": 30 }),
            )
            .await,
        );
        let run_id = started["run_id"].as_i64().expect("run_id");
        let stopped = fx.call("device_stop", json!({ "device": "box-1" })).await;
        assert_eq!(stopped.is_error, Some(false));

        let runs_res = fx
            .call("runs_list", json!({ "device": "box-1", "limit": 10 }))
            .await;
        assert_eq!(runs_res.is_error, Some(false));
        let runs_body = structured(&runs_res);
        let runs = runs_body["runs"].as_array().expect("runs array");
        assert!(runs.iter().any(|run| run["run_id"] == run_id));
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshot_tools_list_create_update_and_delete() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;

        let initial = fx
            .call("snapshots_list", json!({ "device": "box-1" }))
            .await;
        assert_eq!(initial.is_error, Some(false));
        assert!(structured(&initial)["snapshots"].is_array());

        let created = fx
            .call(
                "snapshot_create",
                json!({ "device": "box-1", "name": "snap-1", "note": "saved" }),
            )
            .await;
        assert_eq!(created.is_error, Some(false));
        let snap = structured(&created);
        let snap_id = snap["id"].as_i64().expect("snapshot id");
        assert_eq!(snap["name"], "snap-1");
        assert_eq!(snap["note"], "saved");

        let updated = fx
            .call(
                "snapshot_update",
                json!({
                    "device": "box-1",
                    "snapshot": snap_id.to_string(),
                    "name": "snap-renamed"
                }),
            )
            .await;
        assert_eq!(updated.is_error, Some(false));
        assert_eq!(structured(&updated)["name"], "snap-renamed");

        let deleted = fx
            .call(
                "snapshot_delete",
                json!({ "device": "box-1", "snapshot": "snap-renamed" }),
            )
            .await;
        assert_eq!(deleted.is_error, Some(false));
        let deleted_body = structured(&deleted);
        assert_eq!(deleted_body["device_id"], fx.device_id);
        assert_eq!(deleted_body["snapshot"]["id"], snap_id);

        let after = structured(
            &fx.call("snapshots_list", json!({ "device": "box-1" }))
                .await,
        );
        let list = after["snapshots"].as_array().expect("snapshots array");
        assert!(!list.iter().any(|item| item["id"] == snap_id));
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_device_returns_not_found() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;
        let result = fx
            .call("snapshots_list", json!({ "device": "no-such-device" }))
            .await;
        assert_eq!(error_kind(&result), "not_found");
        assert_eq!(structured(&result)["error"]["exit_code"], 4);
        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_start_description_includes_cost_and_default_max_runtime() {
    timeout(TEST_LIMIT, async {
        let fx_default = McpFixture::start().await;
        let tools = fx_default
            .client
            .list_all_tools()
            .await
            .expect("list tools");
        let start_tool = tools
            .iter()
            .find(|tool| tool.name == "device_start")
            .expect("device_start tool");
        let desc = start_tool.description.as_deref().expect("description");
        assert!(desc.contains("USD 0.20"), "missing cost in: {desc}");
        assert!(desc.contains("60 minutes"), "missing 60 minutes in: {desc}");
        assert!(
            desc.contains(
                "The device runs until max_runtime or device_stop, also after the MCP server ends."
            ),
            "missing persistence notice in: {desc}"
        );
        fx_default.finish().await;

        let fx_custom = McpFixture::start_with_max_runtime(Duration::from_secs(45 * 60)).await;
        let tools = fx_custom.client.list_all_tools().await.expect("list tools");
        let start_tool = tools
            .iter()
            .find(|tool| tool.name == "device_start")
            .expect("device_start tool");
        let desc = start_tool.description.as_deref().expect("description");
        assert!(desc.contains("USD 0.20"), "missing cost in: {desc}");
        assert!(desc.contains("45 minutes"), "missing 45 minutes in: {desc}");
        fx_custom.finish().await;
    })
    .await
    .expect("test time limit");
}
