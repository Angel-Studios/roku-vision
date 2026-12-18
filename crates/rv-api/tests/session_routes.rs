//! Integration tests for session routes without media.
#![forbid(unsafe_code)]

mod common;

use common::{TEST_LIMIT, TestHost, wait_until};
use rv_api::{ErrorEnvelope, KeysResponse};
use rv_engine::{
    ActiveAppView, AppView, EcpView, KeyAction, LaunchOutcome, LogPage, LogSource, SessionState,
    SessionView, TextOutcome,
};
use serde_json::json;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_status_and_unavailable_before_ready() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start_with(false, |_, _| {}, |_| {}).await;

        let resp = host
            .client
            .get(host.url("/v1/session"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("status request");
        assert_eq!(resp.status().as_u16(), 200);
        let view: SessionView = resp.json().await.expect("parse session view");
        assert_eq!(view.state, SessionState::Starting);

        let resp = host
            .client
            .post(host.url("/v1/session/keys"))
            .header("authorization", host.bearer())
            .json(&json!({"action": "press", "keys": ["Home"]}))
            .send()
            .await
            .expect("keys before ready");
        assert_eq!(resp.status().as_u16(), 503);
        let env: ErrorEnvelope = resp.json().await.expect("parse error");
        assert_eq!(env.error.kind, "unavailable");

        let ws_path = format!("/api/v1/devices/{}/ws", host.device_id);
        wait_until(|| host.standin.request_count("GET", &ws_path) >= 1).await;
        host.standin.advance(host.device_id);
        host.standin.set_instance_ready(host.device_id, true);
        host.wait_ready().await;

        let resp = host
            .client
            .get(host.url("/v1/session"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("status ready");
        assert_eq!(resp.status().as_u16(), 200);
        let view: SessionView = resp.json().await.expect("parse ready view");
        assert_eq!(view.state, SessionState::Ready);

        host.standin
            .set_auto_advance(Some(std::time::Duration::from_millis(10)));
        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_keys_and_text_routes() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;
        host.wait_ready().await;
        let secret_text = "s3cr3t";

        // Press keys.
        let resp = host
            .client
            .post(host.url("/v1/session/keys"))
            .header("authorization", host.bearer())
            .json(&json!({"action": "press", "keys": ["Home", "Down"], "delay_ms": 0}))
            .send()
            .await
            .expect("press keys");
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.expect("press body");
        assert!(!body.contains(secret_text));
        let parsed: KeysResponse = serde_json::from_str(&body).expect("parse press");
        assert_eq!(parsed.outcomes.len(), 1);
        assert_eq!(parsed.outcomes[0].action, KeyAction::Press);
        assert_eq!(parsed.outcomes[0].keys, vec!["Home", "Down"]);

        // Down, check held_keys, up, down again, then release.
        let resp = host
            .client
            .post(host.url("/v1/session/keys"))
            .header("authorization", host.bearer())
            .json(&json!({"action": "down", "keys": ["Right"]}))
            .send()
            .await
            .expect("key down");
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.expect("down body");
        assert!(!body.contains(secret_text));

        let view: SessionView = host
            .client
            .get(host.url("/v1/session"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("status")
            .json()
            .await
            .expect("parse status");
        assert_eq!(view.held_keys, vec!["Right"]);

        let resp = host
            .client
            .post(host.url("/v1/session/keys"))
            .header("authorization", host.bearer())
            .json(&json!({"action": "up", "keys": ["Right"]}))
            .send()
            .await
            .expect("key up");
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.expect("up body");
        assert!(!body.contains(secret_text));

        let resp = host
            .client
            .post(host.url("/v1/session/keys"))
            .header("authorization", host.bearer())
            .json(&json!({"action": "down", "keys": ["Left"]}))
            .send()
            .await
            .expect("key down left");
        assert_eq!(resp.status().as_u16(), 200);

        let resp = host
            .client
            .post(host.url("/v1/session/keys"))
            .header("authorization", host.bearer())
            .json(&json!({"action": "release"}))
            .send()
            .await
            .expect("release");
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.expect("release body");
        assert!(!body.contains(secret_text));
        let released: KeysResponse = serde_json::from_str(&body).expect("parse release");
        assert_eq!(released.outcomes.len(), 1);
        assert_eq!(released.outcomes[0].action, KeyAction::Up);
        assert_eq!(released.outcomes[0].keys, vec!["Left"]);

        // Validation errors.
        for payload in [
            json!({"action": "press", "keys": ["NoSuchKey"]}),
            json!({"action": "down", "keys": ["Left", "Right"]}),
            json!({"action": "up", "keys": []}),
            json!({"action": "release", "keys": ["Left"]}),
            json!({"action": "press", "keys": []}),
            json!({"action": "down", "keys": ["Left"], "delay_ms": 10}),
            json!({"action": "press", "keys": ["Home"], "delay_ms": 60_001}),
            json!({"action": "press", "keys": ["Home"], "extra": 1}),
        ] {
            let resp = host
                .client
                .post(host.url("/v1/session/keys"))
                .header("authorization", host.bearer())
                .json(&payload)
                .send()
                .await
                .expect("invalid keys");
            assert_eq!(resp.status().as_u16(), 400, "payload: {payload}");
            let env: ErrorEnvelope = resp.json().await.expect("parse error");
            assert_eq!(env.error.kind, "usage", "payload: {payload}");
        }

        // Text input: stand-in records Lit_ keys, answer holds no text.
        let resp = host
            .client
            .post(host.url("/v1/session/text"))
            .header("authorization", host.bearer())
            .json(&json!({"text": secret_text, "delay_ms": 0}))
            .send()
            .await
            .expect("send text");
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.expect("text body");
        assert!(!body.contains(secret_text), "text leaked: {body}");
        let outcome: TextOutcome = serde_json::from_str(&body).expect("parse text outcome");
        assert_eq!(outcome.characters, secret_text.len());

        let resp = host
            .client
            .post(host.url("/v1/session/text"))
            .header("authorization", host.bearer())
            .json(&json!({"text": "hi", "delay_ms": 60_001}))
            .send()
            .await
            .expect("text bad delay");
        assert_eq!(resp.status().as_u16(), 400);

        let recorded = host.standin.keys(host.device_id);
        assert!(recorded.contains(&(String::from("keypress"), String::from("Home"))));
        assert!(recorded.contains(&(String::from("keypress"), String::from("Down"))));
        assert!(recorded.contains(&(String::from("keypress"), String::from("Lit_s"))));
        assert!(recorded.contains(&(String::from("keypress"), String::from("Lit_t"))));

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_apps_launch_ecp_and_logs_routes() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start_with(
            true,
            |_, _| {},
            |opts| {
                opts.log_sources = vec![LogSource::Firmware];
            },
        )
        .await;
        host.wait_ready().await;

        // Apps list.
        let resp = host
            .client
            .get(host.url("/v1/session/apps"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("apps");
        assert_eq!(resp.status().as_u16(), 200);
        let apps: Vec<AppView> = resp.json().await.expect("parse apps");
        assert!(!apps.is_empty());

        // Active app.
        let resp = host
            .client
            .get(host.url("/v1/session/active-app"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("active app");
        assert_eq!(resp.status().as_u16(), 200);
        let active: ActiveAppView = resp.json().await.expect("parse active app");
        assert_eq!(active.device_id, host.device_id);

        // Launch with parameters (sorted key order).
        let resp = host
            .client
            .post(host.url("/v1/session/launch"))
            .header("authorization", host.bearer())
            .json(&json!({"app": "dev", "params": {"z": "2", "a": "1"}}))
            .send()
            .await
            .expect("launch");
        assert_eq!(resp.status().as_u16(), 200);
        let launched: LaunchOutcome = resp.json().await.expect("parse launch");
        assert_eq!(launched.app_id, "dev");
        assert_eq!(launched.params.get("a").map(String::as_str), Some("1"));
        assert_eq!(launched.params.get("z").map(String::as_str), Some("2"));
        let launches = host.standin.ecp_launches(host.device_id);
        assert!(
            launches.iter().any(|path| path == "launch/dev?a=1&z=2"),
            "launches: {launches:?}"
        );

        // ECP GET and POST.
        let resp = host
            .client
            .get(host.url("/v1/session/ecp/query/device-info"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("ecp get");
        assert_eq!(resp.status().as_u16(), 200);
        let ecp: EcpView = resp.json().await.expect("parse ecp get");
        assert_eq!(ecp.method, "GET");
        assert_eq!(ecp.path, "query/device-info");
        assert_eq!(ecp.status, 200);

        let resp = host
            .client
            .post(host.url("/v1/session/ecp/keypress/Home"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("ecp post");
        assert_eq!(resp.status().as_u16(), 200);
        let ecp: EcpView = resp.json().await.expect("parse ecp post");
        assert_eq!(ecp.method, "POST");
        assert_eq!(ecp.path, "keypress/Home");
        assert_eq!(ecp.status, 200);

        let resp = host
            .client
            .post(host.url("/v1/session/ecp/launch/dev?from=ecp"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("ecp post query");
        assert_eq!(resp.status().as_u16(), 200);
        assert!(
            host.standin
                .ecp_launches(host.device_id)
                .iter()
                .any(|path| path == "launch/dev?from=ecp")
        );

        // Wait for firmware log reader connection, then push two lines.
        wait_until(|| {
            host.session
                .logs(LogSource::Firmware, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;
        host.standin
            .push_firmware_log(host.device_id, "api line one\n");
        host.standin
            .push_firmware_log(host.device_id, "api line two\n");
        wait_until(|| {
            host.session
                .logs(LogSource::Firmware, None, 100)
                .is_ok_and(|page| page.lines.iter().any(|e| e.text == "api line two"))
        })
        .await;

        let page: LogPage = host
            .client
            .get(host.url("/v1/session/logs/firmware?limit=100"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("logs firmware")
            .json()
            .await
            .expect("parse log page");
        assert_eq!(page.source, LogSource::Firmware);
        let first_cursor = page
            .lines
            .iter()
            .find(|e| e.text == "api line one")
            .expect("first line")
            .cursor;

        let after: LogPage = host
            .client
            .get(host.url(&format!(
                "/v1/session/logs/firmware?after={first_cursor}&limit=10"
            )))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("logs after")
            .json()
            .await
            .expect("parse after page");
        assert_eq!(after.lines.len(), 1);
        assert_eq!(after.lines[0].text, "api line two");

        // Unknown source and limit above 10000 fail with 400.
        let resp = host
            .client
            .get(host.url("/v1/session/logs/unknown"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("unknown source");
        assert_eq!(resp.status().as_u16(), 400);
        let env: ErrorEnvelope = resp.json().await.expect("parse error");
        assert_eq!(env.error.kind, "usage");

        let resp = host
            .client
            .get(host.url("/v1/session/logs/firmware?limit=10001"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("limit too high");
        assert_eq!(resp.status().as_u16(), 400);

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}
