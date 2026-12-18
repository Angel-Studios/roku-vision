//! Integration tests for `POST /v1/session/close`.
#![forbid(unsafe_code)]

mod common;

use common::{TEST_LIMIT, TestHost};
use rv_api::ErrorEnvelope;
use rv_engine::{CloseOutcome, CloseReason};
use serde_json::json;
use tokio::time::timeout;

const OTHER_USER_ID: &str = "00000000-0000-4000-8000-000000000099";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_default_stops_started_run_and_repeats_outcome() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;
        host.wait_ready().await;

        let resp = host
            .client
            .post(host.url("/v1/session/close"))
            .header("authorization", host.bearer())
            .json(&json!({"stop": "default"}))
            .send()
            .await
            .expect("close default");
        assert_eq!(resp.status().as_u16(), 200);
        let first: CloseOutcome = resp.json().await.expect("parse first outcome");
        assert_eq!(first.reason, CloseReason::StopAtExit);
        assert!(first.stop_sent);
        assert!(first.shutdown);
        assert!(first.proof.is_some());

        // A second close returns the same outcome.
        let resp = host
            .client
            .post(host.url("/v1/session/close"))
            .header("authorization", host.bearer())
            .json(&json!({}))
            .send()
            .await
            .expect("close second");
        assert_eq!(resp.status().as_u16(), 200);
        let second: CloseOutcome = resp.json().await.expect("parse second outcome");
        assert_eq!(second, first);

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_keep_leaves_run_active_and_force_without_stop_is_400() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;
        host.wait_ready().await;

        let resp = host
            .client
            .post(host.url("/v1/session/close"))
            .header("authorization", host.bearer())
            .json(&json!({"stop": "default", "force": true}))
            .send()
            .await
            .expect("force with default");
        assert_eq!(resp.status().as_u16(), 400);
        let env: ErrorEnvelope = resp.json().await.expect("parse error");
        assert_eq!(env.error.kind, "usage");

        let resp = host
            .client
            .post(host.url("/v1/session/close"))
            .header("authorization", host.bearer())
            .json(&json!({"stop": "keep", "force": true}))
            .send()
            .await
            .expect("force with keep");
        assert_eq!(resp.status().as_u16(), 400);

        let resp = host
            .client
            .post(host.url("/v1/session/close"))
            .header("authorization", host.bearer())
            .json(&json!({"stop": "keep"}))
            .send()
            .await
            .expect("close keep");
        assert_eq!(resp.status().as_u16(), 200);
        let outcome: CloseOutcome = resp.json().await.expect("parse keep outcome");
        assert_eq!(outcome.reason, CloseReason::KeepRunning);
        assert!(!outcome.stop_sent);

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_stop_with_force_stops_foreign_run() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start_with(
            true,
            |standin, id| {
                standin.start_foreign_run(id, OTHER_USER_ID, "other");
                standin.set_instance_ready(id, true);
            },
            |opts| {
                opts.allow_foreign = true;
            },
        )
        .await;
        host.wait_ready().await;

        let resp = host
            .client
            .post(host.url("/v1/session/close"))
            .header("authorization", host.bearer())
            .json(&json!({"stop": "stop", "force": true}))
            .send()
            .await
            .expect("close stop force");
        assert_eq!(resp.status().as_u16(), 200);
        let outcome: CloseOutcome = resp.json().await.expect("parse outcome");
        assert_eq!(outcome.reason, CloseReason::ExplicitStop);
        assert!(outcome.stop_sent);
        assert!(outcome.shutdown);

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}
