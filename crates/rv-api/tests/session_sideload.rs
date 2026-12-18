//! Integration tests for `POST /v1/session/sideload` and `DELETE /v1/session/sideload`.
#![forbid(unsafe_code)]

mod common;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use common::{TEST_LIMIT, TestHost};
use rv_api::ErrorEnvelope;
use rv_engine::{Secret, SideloadResult, SideloadView};
use serde_json::json;
use tokio::time::timeout;

const DEV_PASSWORD: &str = "test-dev-pass";

fn sample_zip_base64() -> String {
    BASE64_STANDARD.encode(b"PK\x03\x04sample-zip-payload")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sideload_with_body_password_and_validation_errors() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start_full(
            true,
            false,
            None,
            |standin, id| standin.set_dev_password(id, DEV_PASSWORD),
            |_| {},
        )
        .await;
        host.wait_ready().await;

        // No password in body and no host password fails with 400.
        let resp = host
            .client
            .post(host.url("/v1/session/sideload"))
            .header("authorization", host.bearer())
            .json(&json!({"archive_base64": sample_zip_base64()}))
            .send()
            .await
            .expect("no password");
        assert_eq!(resp.status().as_u16(), 400);
        let env: ErrorEnvelope = resp.json().await.expect("parse error");
        assert_eq!(env.error.kind, "usage");

        // Invalid base64 fails with 400.
        let resp = host
            .client
            .post(host.url("/v1/session/sideload"))
            .header("authorization", host.bearer())
            .json(&json!({"archive_base64": "!!!not-base64!!!", "dev_password": DEV_PASSWORD}))
            .send()
            .await
            .expect("bad base64");
        assert_eq!(resp.status().as_u16(), 400);
        let env: ErrorEnvelope = resp.json().await.expect("parse error");
        assert_eq!(env.error.kind, "usage");

        // Not a ZIP archive fails with 400.
        let not_zip = BASE64_STANDARD.encode(b"not a zip file");
        let resp = host
            .client
            .post(host.url("/v1/session/sideload"))
            .header("authorization", host.bearer())
            .json(&json!({"archive_base64": not_zip, "dev_password": DEV_PASSWORD}))
            .send()
            .await
            .expect("not zip");
        assert_eq!(resp.status().as_u16(), 400);
        let env: ErrorEnvelope = resp.json().await.expect("parse error");
        assert_eq!(env.error.kind, "usage");

        // Install with password in body succeeds, and password is not in answer.
        let resp = host
            .client
            .post(host.url("/v1/session/sideload"))
            .header("authorization", host.bearer())
            .json(&json!({"archive_base64": sample_zip_base64(), "dev_password": DEV_PASSWORD}))
            .send()
            .await
            .expect("install with password");
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.expect("install body");
        assert!(!body.contains(DEV_PASSWORD));
        let view: SideloadView = serde_json::from_str(&body).expect("parse sideload");
        assert_eq!(view.outcome, SideloadResult::Installed);

        // Delete with password in body succeeds.
        let resp = host
            .client
            .delete(host.url("/v1/session/sideload"))
            .header("authorization", host.bearer())
            .json(&json!({"dev_password": DEV_PASSWORD}))
            .send()
            .await
            .expect("delete with password");
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.expect("delete body");
        assert!(!body.contains(DEV_PASSWORD));
        let view: SideloadView = serde_json::from_str(&body).expect("parse delete");
        assert_eq!(view.outcome, SideloadResult::Deleted);

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sideload_uses_host_password_when_request_omits_it() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start_full(
            true,
            false,
            Some(Secret::new(DEV_PASSWORD)),
            |standin, id| standin.set_dev_password(id, DEV_PASSWORD),
            |_| {},
        )
        .await;
        host.wait_ready().await;

        let resp = host
            .client
            .post(host.url("/v1/session/sideload"))
            .header("authorization", host.bearer())
            .json(&json!({"archive_base64": sample_zip_base64()}))
            .send()
            .await
            .expect("install with host password");
        assert_eq!(resp.status().as_u16(), 200);
        let view: SideloadView = resp.json().await.expect("parse install");
        assert_eq!(view.outcome, SideloadResult::Installed);

        // Empty dev_password in request counts as absent and uses the host password.
        let resp = host
            .client
            .delete(host.url("/v1/session/sideload"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("delete with no body");
        assert_eq!(resp.status().as_u16(), 200);
        let view: SideloadView = resp.json().await.expect("parse delete");
        assert_eq!(view.outcome, SideloadResult::Deleted);

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}
