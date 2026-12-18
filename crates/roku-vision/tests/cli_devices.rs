//! Shell integration tests for `devices` commands.
#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::time::Duration;

use common::{TestEnv, json, run, wait_child};
use serde_json::{Value, json as json_value};

fn last_post_json(env: &TestEnv, path: &str) -> Value {
    let req = env
        .standin
        .requests()
        .into_iter()
        .rev()
        .find(|item| item.method == "POST" && item.path == path)
        .expect("matching POST");
    serde_json::from_slice(&req.body).expect("JSON body")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_show_create_rename_and_note() {
    let env = TestEnv::new().await;
    let id1 = env.standin.add_device("alpha", "stb");
    env.standin.add_device("beta", "tv");

    let mut cmd = env.with_token();
    cmd.args(["devices", "list", "--json"]);
    let list_json = run(cmd).await;
    assert_eq!(list_json.status.code(), Some(0));
    let items = json(&list_json).as_array().expect("array").clone();
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item["status"] == "shutdown"));

    let mut cmd = env.with_token();
    cmd.args(["devices", "list"]);
    let list_text = run(cmd).await;
    assert_eq!(list_text.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&list_text.stdout);
    assert!(stdout.contains("alpha") && stdout.contains("beta"));

    let mut cmd = env.with_token();
    cmd.args(["devices", "show", "alpha", "--json"]);
    let show_name = run(cmd).await;
    assert_eq!(show_name.status.code(), Some(0));
    assert_eq!(json(&show_name)["id"], id1);

    let mut cmd = env.with_token();
    cmd.args(["devices", "show", &id1.to_string()]);
    let show_id = run(cmd).await;
    assert_eq!(show_id.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&show_id.stdout).contains("name: alpha"));

    let mut cmd = env.with_token();
    cmd.args(["devices", "show", "missing"]);
    assert_eq!(run(cmd).await.status.code(), Some(4));

    env.standin.add_device("dup", "stb");
    env.standin.add_device("dup", "stb");
    let mut cmd = env.with_token();
    cmd.args(["devices", "show", "dup"]);
    assert_eq!(run(cmd).await.status.code(), Some(2));

    let mut cmd = env.with_token();
    cmd.args([
        "devices", "create", "new-tv", "--type", "tv", "--note", "hello", "--json",
    ]);
    let created = run(cmd).await;
    assert_eq!(created.status.code(), Some(0));
    let created_body = json(&created);
    assert_eq!(created_body["name"], "new-tv");
    assert_eq!(created_body["device_type"], "tv");
    assert_eq!(created_body["note"], "hello");

    let mut cmd = env.with_token();
    cmd.args(["devices", "rename", "new-tv", "den-tv"]);
    assert_eq!(run(cmd).await.status.code(), Some(0));

    let mut cmd = env.with_token();
    cmd.args(["devices", "note", "den-tv", "text"]);
    assert_eq!(run(cmd).await.status.code(), Some(0));

    let mut cmd = env.with_token();
    cmd.args(["devices", "note", "den-tv", "--clear", "--json"]);
    let cleared = run(cmd).await;
    assert_eq!(cleared.status.code(), Some(0));
    assert!(json(&cleared)["note"].is_null());

    let mut cmd = env.with_token();
    cmd.args(["devices", "note", "den-tv"]);
    assert_eq!(run(cmd).await.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_runtime_sources_and_validation() {
    let env = TestEnv::new().await;
    let id1 = env.standin.add_device("d1", "stb");
    let mut cmd = env.with_token();
    cmd.args(["snapshots", "list", "d1", "--json"]);
    let snaps = json(&run(cmd).await).as_array().expect("snaps").clone();
    let live_id = snaps.iter().find(|s| s["live"] == true).expect("live")["id"]
        .as_i64()
        .unwrap();

    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "d1", "--json"]);
    let started = run(cmd).await;
    assert_eq!(started.status.code(), Some(0));
    let start_body = json(&started);
    assert_eq!(start_body["max_runtime_secs"], 3_600);
    let run_id = start_body["run_id"].as_i64().unwrap();

    let req_body = last_post_json(&env, &format!("/api/v1/devices/{id1}/start"));
    assert_eq!(req_body["max_runtime"], 3_600);
    assert_eq!(req_body["snapshot_id"], live_id);

    let journal_text = fs::read_to_string(env.state.join("journal.json")).expect("read journal");
    assert!(journal_text.contains(&run_id.to_string()));

    let id2 = env.standin.add_device("d2", "stb");
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "d2", "--max-runtime", "30m"]);
    assert_eq!(run(cmd).await.status.code(), Some(0));
    assert_eq!(
        last_post_json(&env, &format!("/api/v1/devices/{id2}/start"))["max_runtime"],
        1_800
    );

    let id3 = env.standin.add_device("d3", "stb");
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "d3", "--max-runtime", "5h"]);
    assert_eq!(run(cmd).await.status.code(), Some(6));
    assert_eq!(
        env.standin
            .request_count("POST", &format!("/api/v1/devices/{id3}/start")),
        0
    );

    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "d3", "--max-runtime", "10x"]);
    assert_eq!(run(cmd).await.status.code(), Some(2));

    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "d3"])
        .env("ROKU_VISION_MAX_RUNTIME", "10m");
    assert_eq!(run(cmd).await.status.code(), Some(0));
    assert_eq!(
        last_post_json(&env, &format!("/api/v1/devices/{id3}/start"))["max_runtime"],
        600
    );

    let id4 = env.standin.add_device("d4", "stb");
    let cfg = format!(
        "max_runtime = \"20m\"\n\n[developer]\nserver_url = \"{}\"\nkey_store = \"file\"\n",
        env.standin.base_url()
    );
    fs::write(env.config.join("config.toml"), cfg).expect("rewrite config");
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "d4"]);
    assert_eq!(run(cmd).await.status.code(), Some(0));
    assert_eq!(
        last_post_json(&env, &format!("/api/v1/devices/{id4}/start"))["max_runtime"],
        1_200
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_and_stop_safety_rules_and_error_codes() {
    let env = TestEnv::new().await;
    env.standin.add_device("base-box", "stb");

    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "base-box", "--snapshot", "Base"]);
    let base_err = run(cmd).await;
    assert_eq!(base_err.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&base_err.stderr).contains("--allow-base"));

    let mut cmd = env.with_token();
    cmd.args([
        "devices",
        "start",
        "base-box",
        "--snapshot",
        "Base",
        "--allow-base",
    ]);
    assert_eq!(run(cmd).await.status.code(), Some(0));

    fs::write(
        env.work.join(".roku-vision.toml"),
        "protect = [\"prod-*\"]\n",
    )
    .expect("write project file");
    let prod_id = env.standin.add_device("prod-1", "stb");

    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "prod-1"]);
    let prot_start = run(cmd).await;
    assert_eq!(prot_start.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&prot_start.stderr).contains("--allow-protected"));

    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "prod-1", "--allow-protected"]);
    assert_eq!(run(cmd).await.status.code(), Some(0));
    env.standin.advance(prod_id);

    let mut cmd = env.with_token();
    cmd.args(["devices", "stop", "prod-1"]);
    assert_eq!(run(cmd).await.status.code(), Some(2));

    let id_409 = env.standin.add_device("err-409", "stb");
    env.standin.fail_next(
        "POST",
        &format!("/api/v1/devices/{id_409}/start"),
        409,
        json_value!({ "detail": "busy" }),
        1,
    );
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "err-409"]);
    assert_eq!(run(cmd).await.status.code(), Some(5));

    let id_402 = env.standin.add_device("err-402", "stb");
    env.standin.fail_next(
        "POST",
        &format!("/api/v1/devices/{id_402}/start"),
        402,
        json_value!({ "detail": "quota" }),
        1,
    );
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "err-402"]);
    assert_eq!(run(cmd).await.status.code(), Some(6));

    let foreign_id = env.standin.add_device("foreign-1", "stb");
    env.standin.start_foreign_run(
        foreign_id,
        "00000000-0000-4000-8000-000000000099",
        "other-user",
    );

    let mut cmd = env.with_token();
    cmd.args(["devices", "stop", "foreign-1", "--run", "1", "--json"]);
    assert_eq!(run(cmd).await.status.code(), Some(5));

    let mut cmd = env.with_token();
    cmd.args(["devices", "stop", "foreign-1"]);
    let foreign_err = run(cmd).await;
    assert_eq!(foreign_err.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&foreign_err.stderr).contains("--force"));

    let mut cmd = env.with_token();
    cmd.args(["devices", "stop", "foreign-1", "--force", "--json"]);
    let foreign_ok = run(cmd).await;
    assert_eq!(foreign_ok.status.code(), Some(0));
    assert_eq!(json(&foreign_ok)["class"], "foreign");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_wait_device_wait_and_runs() {
    let env = TestEnv::new().await;
    let id1 = env.standin.add_device("w1", "stb");

    let mut cmd = env.with_token();
    cmd.args(["devices", "wait", "w1", "--timeout", "1s"]);
    assert_eq!(run(cmd).await.status.code(), Some(7));

    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "w1", "--json"]);
    let start1 = run(cmd).await;
    assert_eq!(start1.status.code(), Some(0));
    let run1 = json(&start1)["run_id"].as_i64().unwrap();

    let ws_before = env
        .standin
        .request_count("GET", &format!("/api/v1/devices/{id1}/ws"));
    let mut cmd = env.std_with_token();
    cmd.args(["devices", "wait", "w1", "--status", "running"]);
    let wait_child_proc = cmd.spawn().expect("spawn wait");
    env.wait_for_ws(id1, ws_before).await;
    env.standin.advance(id1);
    assert_eq!(wait_child(wait_child_proc).await.status.code(), Some(0));

    let ws_before_stop = env
        .standin
        .request_count("GET", &format!("/api/v1/devices/{id1}/ws"));
    let mut cmd = env.std_with_token();
    cmd.args(["devices", "stop", "w1", "--wait", "--json"]);
    let stop_child = cmd.spawn().expect("spawn stop");
    env.wait_for_ws(id1, ws_before_stop).await;
    env.standin.advance(id1);
    let stop_out = wait_child(stop_child).await;
    assert_eq!(stop_out.status.code(), Some(0));
    let stop_body = json(&stop_out);
    assert_eq!(stop_body["runtime_secs"], 125);
    assert_eq!(stop_body["cost_usd"], 0.006944);
    assert_eq!(stop_body["status"], "shutdown");

    let journal_text = fs::read_to_string(env.state.join("journal.json")).expect("read journal");
    assert!(!journal_text.contains(&run1.to_string()));

    let id2 = env.standin.add_device("w2", "stb");
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", "w2"]);
    assert_eq!(run(cmd).await.status.code(), Some(0));
    env.standin.advance(id2);
    let ws_before2 = env
        .standin
        .request_count("GET", &format!("/api/v1/devices/{id2}/ws"));
    let mut cmd = env.std_with_token();
    cmd.args(["devices", "stop", "w2", "--wait"]);
    let stop_child2 = cmd.spawn().expect("spawn stop 2");
    env.wait_for_ws(id2, ws_before2).await;
    env.standin.advance(id2);
    let stop_text = wait_child(stop_child2).await;
    assert_eq!(stop_text.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&stop_text.stdout).contains("USD 0.01"));

    let mut cmd = env.with_token();
    cmd.args(["devices", "runs", "w1", "--json"]);
    let runs = run(cmd).await;
    assert_eq!(runs.status.code(), Some(0));
    let run_list = json(&runs).as_array().expect("runs array").clone();
    assert_eq!(run_list.len(), 1);
    assert_eq!(run_list[0]["cost_usd"], 0.006944);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_runs_shows_active_run() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let env = TestEnv::new().await;
        env.standin.set_start_run_hidden(true);
        env.standin
            .set_auto_advance(Some(Duration::from_millis(50)));
        env.standin.add_device("active-1", "stb");

        let mut start_cmd = env.with_token();
        start_cmd.args(["devices", "start", "active-1", "--json"]);
        let started = run(start_cmd).await;
        assert_eq!(started.status.code(), Some(0));
        let run_id = json(&started)["run_id"].as_i64().expect("run_id");

        let mut runs_cmd = env.with_token();
        runs_cmd.args(["devices", "runs", "active-1", "--json"]);
        let runs_out = run(runs_cmd).await;
        assert_eq!(runs_out.status.code(), Some(0));
        let run_list = json(&runs_out).as_array().expect("runs array").clone();
        assert_eq!(run_list.len(), 1);
        assert_eq!(run_list[0]["run_id"], run_id);
        assert_eq!(run_list[0]["status"], "running");
        assert_eq!(run_list[0]["class"], "owned");
        assert!(run_list[0]["ended_at"].is_null());
    })
    .await
    .expect("test within 60 s");
}
