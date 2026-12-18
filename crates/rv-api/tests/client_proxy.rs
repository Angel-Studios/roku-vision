//! Integration test that verifies `ApiClient` ignores `HTTP_PROXY` without `unsafe`.
#![forbid(unsafe_code)]

mod common;

use std::env;
use std::process::Command;
use std::time::Duration;

use common::{TEST_LIMIT, TestHost};
use rv_api::{ApiClient, ApiToken};
use rv_engine::Secret;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_ignores_http_proxy_in_child_process() {
    if let (Ok(url), Ok(token)) = (
        env::var("RV_TEST_PROXY_URL"),
        env::var("RV_TEST_PROXY_TOKEN"),
    ) {
        rv_engine::install_crypto_provider();
        let client =
            ApiClient::new(&url, ApiToken::from_secret(Secret::new(token))).expect("create client");
        let health = client.health(Duration::from_secs(2)).await.expect("health");
        assert_eq!(health.status, "ok");
        let view = client.session().await.expect("session");
        assert_eq!(view.device_name, "box-1");
        return;
    }

    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;
        host.wait_ready().await;

        let exe = env::current_exe().expect("current exe");
        let status = Command::new(exe)
            .arg("--exact")
            .arg("client_ignores_http_proxy_in_child_process")
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env("http_proxy", "http://127.0.0.1:9")
            .env("RV_TEST_PROXY_URL", host.server.url())
            .env("RV_TEST_PROXY_TOKEN", host.token.expose())
            .status()
            .expect("spawn child test");
        assert!(status.success(), "child process failed with {status}");

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}
