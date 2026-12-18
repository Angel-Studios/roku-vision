//! Integration tests for the request log and server shutdown.
#![forbid(unsafe_code)]

mod common;

use std::time::Duration;

use common::{TEST_LIMIT, TestHost};
use rv_engine::CloseOptions;
use tokio::net::TcpStream;
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_log_records_matched_and_unknown_routes() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;

        let resp = host
            .client
            .get(host.url("/v1/health"))
            .send()
            .await
            .expect("health request");
        assert_eq!(resp.status().as_u16(), 200);

        let resp = host
            .client
            .get(host.url("/v1/unknown-path"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("unknown request");
        assert_eq!(resp.status().as_u16(), 404);

        let logs = host.logs.lock().expect("logs lock").clone();
        assert_eq!(logs.len(), 2);

        assert_eq!(logs[0].method, "GET");
        assert_eq!(logs[0].route, "/v1/health");
        assert_eq!(logs[0].status, 200);

        assert_eq!(logs[1].method, "GET");
        assert_eq!(logs[1].route, "-");
        assert_eq!(logs[1].status, 404);

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_stops_new_connections() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;
        let addr = host.server.local_addr();
        let session = host.session.clone();

        // Confirm the server accepts a connection before shutdown.
        let resp = host
            .client
            .get(host.url("/v1/health"))
            .send()
            .await
            .expect("health request");
        assert_eq!(resp.status().as_u16(), 200);
        drop(host.client);

        host.server.shutdown(Duration::from_secs(1)).await;

        let connect = TcpStream::connect(addr).await;
        assert!(connect.is_err(), "connection to stopped server succeeded");

        let _ = session.close(CloseOptions::default()).await;
    })
    .await
    .expect("test finished in time");
}
