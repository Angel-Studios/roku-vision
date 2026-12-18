//! Shell integration tests for `snapshots` commands.
#![forbid(unsafe_code)]

mod common;

use std::time::Duration;

use common::{TestEnv, json, run, wait_child};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshots_list_create_rename_delete_and_wait() {
    let env = TestEnv::new().await;
    let id = env.standin.add_device("snap-box", "stb");

    let mut cmd = env.with_token();
    cmd.args(["snapshots", "list", "snap-box", "--json"]);
    let list = run(cmd).await;
    assert_eq!(list.status.code(), Some(0));
    let snaps = json(&list).as_array().expect("array").clone();
    assert!(snaps.iter().any(|s| s["base"] == true));
    assert!(snaps.iter().any(|s| s["live"] == true));

    let mut cmd = env.with_token();
    cmd.args([
        "snapshots",
        "create",
        "snap-box",
        "dev-mode",
        "--note",
        "x",
        "--json",
    ]);
    let created = run(cmd).await;
    assert_eq!(created.status.code(), Some(0));
    let snap_id = json(&created)["id"].as_i64().unwrap();

    let mut cmd = env.with_token();
    cmd.args(["snapshots", "rename", "snap-box", "dev-mode", "dev-mode-2"]);
    assert_eq!(run(cmd).await.status.code(), Some(0));

    env.standin.set_snapshot_ready(id, snap_id, false);
    let mut cmd = env.with_token();
    cmd.args([
        "snapshots",
        "wait",
        "snap-box",
        "dev-mode-2",
        "--timeout",
        "1s",
    ]);
    assert_eq!(run(cmd).await.status.code(), Some(7));

    let mut cmd = env.std_with_token();
    cmd.args(["snapshots", "wait", "snap-box", "dev-mode-2"]);
    let child = cmd.spawn().expect("spawn snapshot wait");
    tokio::time::sleep(Duration::from_millis(300)).await;
    env.standin.set_snapshot_ready(id, snap_id, true);
    let waited = wait_child(child).await;
    assert_eq!(waited.status.code(), Some(0));

    let mut cmd = env.with_token();
    cmd.args(["snapshots", "delete", "snap-box", "live"]);
    assert_eq!(run(cmd).await.status.code(), Some(1));

    let mut cmd = env.with_token();
    cmd.args(["snapshots", "delete", "snap-box", "missing"]);
    assert_eq!(run(cmd).await.status.code(), Some(4));

    let mut cmd = env.with_token();
    cmd.args(["snapshots", "delete", "snap-box", "dev-mode-2", "--json"]);
    let deleted = run(cmd).await;
    assert_eq!(deleted.status.code(), Some(0));
    assert_eq!(json(&deleted)["snapshot"]["id"], snap_id);
}
