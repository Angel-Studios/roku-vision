//! Integration tests for the full MCP tool list, annotations, schemas, and server info.
#![forbid(unsafe_code)]

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use common::{McpFixture, TEST_LIMIT};
use rv_mcp::TOOL_NAMES;
use tokio::time::timeout;

#[derive(Clone, Copy)]
enum Mark {
    Ro,
    Add,
    Del,
}

const EXPECTED_MARKS: &[(&str, Mark)] = &[
    ("account_info", Mark::Ro),
    ("devices_list", Mark::Ro),
    ("device_create", Mark::Add),
    ("device_update", Mark::Del),
    ("device_start", Mark::Del),
    ("device_stop", Mark::Del),
    ("runs_list", Mark::Ro),
    ("snapshots_list", Mark::Ro),
    ("snapshot_create", Mark::Add),
    ("snapshot_update", Mark::Del),
    ("snapshot_delete", Mark::Del),
    ("firmware_list", Mark::Ro),
    ("session_open", Mark::Del),
    ("session_status", Mark::Ro),
    ("session_close", Mark::Del),
    ("screenshot", Mark::Ro),
    ("press", Mark::Add),
    ("type_text", Mark::Add),
    ("wait_stable", Mark::Ro),
    ("apps_list", Mark::Ro),
    ("app_launch", Mark::Add),
    ("active_app", Mark::Ro),
    ("ecp_query", Mark::Ro),
    ("sideload", Mark::Del),
    ("logs_read", Mark::Ro),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_list_matches_design_marks_schemas_and_info() {
    timeout(TEST_LIMIT, async {
        let fx = McpFixture::start().await;

        let peer = fx.client.peer_info().expect("server peer info");
        let server_info = peer.server_info.as_ref().expect("server_info");
        assert_eq!(server_info.name, "roku-vision");

        let tools = fx.client.list_all_tools().await.expect("list tools");
        assert_eq!(TOOL_NAMES.len(), 25);
        assert_eq!(EXPECTED_MARKS.len(), 25);
        let actual: BTreeSet<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
        let expected: BTreeSet<&str> = TOOL_NAMES.iter().copied().collect();
        assert_eq!(actual, expected);

        for (name, mark) in EXPECTED_MARKS {
            let tool = tools
                .iter()
                .find(|t| t.name.as_ref() == *name)
                .unwrap_or_else(|| panic!("missing tool {name}"));
            let ann = tool
                .annotations
                .as_ref()
                .unwrap_or_else(|| panic!("missing annotations on {name}"));
            let (want_ro, want_del) = match mark {
                Mark::Ro => (true, false),
                Mark::Add => (false, false),
                Mark::Del => (false, true),
            };
            assert_eq!(ann.read_only_hint, Some(want_ro), "read_only on {name}");
            assert_eq!(
                ann.destructive_hint,
                Some(want_del),
                "destructive on {name}"
            );
            assert_eq!(ann.open_world_hint, Some(true), "open_world on {name}");
            if want_ro {
                assert_eq!(ann.destructive_hint, Some(false), "RO tool {name}");
            }
            assert_eq!(
                tool.input_schema.get("type").and_then(|v| v.as_str()),
                Some("object"),
                "input schema of {name} must be an object"
            );
        }

        for name in ["device_start", "session_open"] {
            let tool = tools
                .iter()
                .find(|t| t.name.as_ref() == name)
                .unwrap_or_else(|| panic!("missing tool {name}"));
            let desc = tool.description.as_deref().expect("description");
            assert!(desc.contains("USD 0.20"), "{name} desc: {desc}");
            assert!(desc.contains("60 minutes"), "{name} desc: {desc}");
        }
        let open_desc = tools
            .iter()
            .find(|t| t.name.as_ref() == "session_open")
            .expect("session_open")
            .description
            .as_deref()
            .expect("description");
        assert!(
            open_desc.contains("15 minutes with no input"),
            "session_open desc: {open_desc}"
        );
        fx.finish().await;

        let fx45 = McpFixture::start_with_max_runtime(Duration::from_secs(45 * 60)).await;
        let tools45 = fx45.client.list_all_tools().await.expect("list tools 45");
        for name in ["device_start", "session_open"] {
            let desc = tools45
                .iter()
                .find(|t| t.name.as_ref() == name)
                .unwrap_or_else(|| panic!("missing tool {name}"))
                .description
                .as_deref()
                .expect("description");
            assert!(desc.contains("USD 0.20"), "{name} desc: {desc}");
            assert!(desc.contains("45 minutes"), "{name} desc: {desc}");
        }
        fx45.finish().await;
    })
    .await
    .expect("test time limit");
}
