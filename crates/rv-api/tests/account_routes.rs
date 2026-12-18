//! Integration tests for the account, device, run, and snapshot routes.
#![forbid(unsafe_code)]

mod common;

use common::{TEST_LIMIT, TestHost};
use rv_api::ErrorEnvelope;
use serde_json::{Value, json};
use tokio::time::timeout;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn account_routes_success_and_errors() {
    timeout(TEST_LIMIT, async {
        // The session runs on box-1; the start and stop tests use a separate device.
        let host = TestHost::start().await;
        host.wait_ready().await;

        // GET /v1/account
        let resp = host
            .client
            .get(host.url("/v1/account"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("me");
        assert_eq!(resp.status().as_u16(), 200);
        let me: Value = resp.json().await.expect("parse me");
        assert!(me["user"]["username"].is_string());
        assert!(me["organisation"]["id"].is_i64());

        // GET /v1/usage (default and org scope)
        let resp = host
            .client
            .get(host.url("/v1/usage"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("usage default");
        assert_eq!(resp.status().as_u16(), 200);
        let usage: Value = resp.json().await.expect("parse usage");
        assert_eq!(usage["scope"], "user");

        let resp = host
            .client
            .get(host.url("/v1/usage?scope=org&days=7&interval=hour"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("usage org");
        assert_eq!(resp.status().as_u16(), 200);
        let usage_org: Value = resp.json().await.expect("parse usage org");
        assert_eq!(usage_org["scope"], "organisation");

        // GET /v1/firmware
        let resp = host
            .client
            .get(host.url("/v1/firmware?type=stb"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("firmware");
        assert_eq!(resp.status().as_u16(), 200);
        let fw: Value = resp.json().await.expect("parse firmware");
        assert!(fw.is_array());

        // GET /v1/devices
        let resp = host
            .client
            .get(host.url("/v1/devices"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("devices");
        assert_eq!(resp.status().as_u16(), 200);
        let devices: Value = resp.json().await.expect("parse devices");
        assert_eq!(devices.as_array().expect("array").len(), 1);

        // POST /v1/devices -> 201
        let resp = host
            .client
            .post(host.url("/v1/devices"))
            .header("authorization", host.bearer())
            .json(&json!({"name": "spare-box", "type": "stb", "note": "initial"}))
            .send()
            .await
            .expect("create device");
        assert_eq!(resp.status().as_u16(), 201);
        let created: Value = resp.json().await.expect("parse created");
        let spare_id = created["id"].as_i64().expect("spare id");
        assert_eq!(created["name"], "spare-box");
        assert_eq!(created["note"], "initial");

        // Unknown field -> 400
        let resp = host
            .client
            .post(host.url("/v1/devices"))
            .header("authorization", host.bearer())
            .json(&json!({"name": "bad", "type": "stb", "extra": true}))
            .send()
            .await
            .expect("unknown field");
        assert_eq!(resp.status().as_u16(), 400);
        let env: ErrorEnvelope = resp.json().await.expect("parse error");
        assert_eq!(env.error.kind, "usage");

        // GET /v1/devices/{id}
        let resp = host
            .client
            .get(host.url(&format!("/v1/devices/{spare_id}")))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("get device");
        assert_eq!(resp.status().as_u16(), 200);
        let fetched: Value = resp.json().await.expect("parse fetched");
        assert_eq!(fetched["id"], spare_id);

        // Unknown device -> 404
        let resp = host
            .client
            .get(host.url("/v1/devices/no-such-device"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("unknown device");
        assert_eq!(resp.status().as_u16(), 404);
        let env: ErrorEnvelope = resp.json().await.expect("parse 404");
        assert_eq!(env.error.kind, "not_found");

        // PATCH /v1/devices/{id}: empty body -> 400
        let resp = host
            .client
            .patch(host.url("/v1/devices/spare-box"))
            .header("authorization", host.bearer())
            .json(&json!({}))
            .send()
            .await
            .expect("empty patch");
        assert_eq!(resp.status().as_u16(), 400);
        let env: ErrorEnvelope = resp.json().await.expect("parse empty patch");
        assert_eq!(env.error.kind, "usage");
        assert_eq!(env.error.message, "give name or note");

        // PATCH /v1/devices/{id}: rename and update note in one call, then clear note with null.
        let resp = host
            .client
            .patch(host.url("/v1/devices/spare-box"))
            .header("authorization", host.bearer())
            .json(&json!({"name": "spare-renamed", "note": "updated"}))
            .send()
            .await
            .expect("patch rename+note");
        assert_eq!(resp.status().as_u16(), 200);
        let patched: Value = resp.json().await.expect("parse patched");
        assert_eq!(patched["name"], "spare-renamed");
        assert_eq!(patched["note"], "updated");

        let resp = host
            .client
            .patch(host.url("/v1/devices/spare-renamed"))
            .header("authorization", host.bearer())
            .json(&json!({"note": null}))
            .send()
            .await
            .expect("patch clear note");
        assert_eq!(resp.status().as_u16(), 200);
        let cleared: Value = resp.json().await.expect("parse cleared");
        assert!(cleared["note"].is_null());

        // POST /v1/devices/{id}/start with max_runtime_secs and wait_secs
        let resp = host
            .client
            .post(host.url("/v1/devices/spare-renamed/start"))
            .header("authorization", host.bearer())
            .json(&json!({"max_runtime_secs": 300, "wait_secs": 5}))
            .send()
            .await
            .expect("start spare");
        assert_eq!(resp.status().as_u16(), 200);
        let started: Value = resp.json().await.expect("parse start");
        let run_id = started["run_id"].as_i64().expect("run_id");
        assert_eq!(started["max_runtime_secs"], 300);

        let start_path = format!("/api/v1/devices/{spare_id}/start");
        let start_req = host
            .standin
            .requests()
            .into_iter()
            .rev()
            .find(|r| r.method == "POST" && r.path == start_path)
            .expect("start request recorded");
        let start_body: Value = serde_json::from_slice(&start_req.body).expect("start body");
        assert_eq!(start_body["max_runtime"], 300);

        // POST /v1/devices/{id}/stop with run_id
        let resp = host
            .client
            .post(host.url("/v1/devices/spare-renamed/stop"))
            .header("authorization", host.bearer())
            .json(&json!({"run_id": run_id, "wait": true}))
            .send()
            .await
            .expect("stop spare");
        assert_eq!(resp.status().as_u16(), 200);
        let stopped: Value = resp.json().await.expect("parse stop");
        assert_eq!(stopped["stop_sent"], true);
        assert_eq!(stopped["run_id"], run_id);

        // GET /v1/devices/{id}/runs
        let resp = host
            .client
            .get(host.url("/v1/devices/spare-renamed/runs?limit=5"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("runs");
        assert_eq!(resp.status().as_u16(), 200);
        let runs: Value = resp.json().await.expect("parse runs");
        assert!(!runs.as_array().expect("runs array").is_empty());

        // GET /v1/devices/{id}/snapshots
        let resp = host
            .client
            .get(host.url("/v1/devices/spare-renamed/snapshots"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("snapshots");
        assert_eq!(resp.status().as_u16(), 200);

        // POST /v1/devices/{id}/snapshots -> 201
        let resp = host
            .client
            .post(host.url("/v1/devices/spare-renamed/snapshots"))
            .header("authorization", host.bearer())
            .json(&json!({"name": "snap-1", "note": "saved"}))
            .send()
            .await
            .expect("create snapshot");
        assert_eq!(resp.status().as_u16(), 201);
        let snap: Value = resp.json().await.expect("parse snap");
        let snap_id = snap["id"].as_i64().expect("snap id");
        assert_eq!(snap["name"], "snap-1");

        // PATCH /v1/devices/{id}/snapshots/{snapshot}
        let resp = host
            .client
            .patch(host.url(&format!("/v1/devices/spare-renamed/snapshots/{snap_id}")))
            .header("authorization", host.bearer())
            .json(&json!({"name": "snap-renamed"}))
            .send()
            .await
            .expect("rename snapshot");
        assert_eq!(resp.status().as_u16(), 200);
        let renamed_snap: Value = resp.json().await.expect("parse renamed snap");
        assert_eq!(renamed_snap["name"], "snap-renamed");

        // DELETE /v1/devices/{id}/snapshots/{snapshot}
        let resp = host
            .client
            .delete(host.url("/v1/devices/spare-renamed/snapshots/snap-renamed"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("delete snapshot");
        assert_eq!(resp.status().as_u16(), 200);
        let deleted: Value = resp.json().await.expect("parse deleted");
        assert_eq!(deleted["device_id"], spare_id);
        assert_eq!(deleted["snapshot"]["id"], snap_id);

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}
