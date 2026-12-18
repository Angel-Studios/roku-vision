//! Shell integration tests for `app` and `ecp` commands.
#![forbid(unsafe_code)]

mod common;

use common::{TestEnv, json, run};

async fn start_ready_device(env: &TestEnv, name: &str) -> i64 {
    let id = env.standin.add_device(name, "stb");
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", name]);
    assert_eq!(run(cmd).await.status.code(), Some(0));
    env.standin.advance(id);
    env.standin.set_instance_ready(id, true);
    id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_list_active_and_launch() {
    let env = TestEnv::new().await;
    let id = start_ready_device(&env, "box-1").await;

    let mut list_json = env.with_token();
    list_json.args(["app", "list", "--json"]);
    let list_out = run(list_json).await;
    assert_eq!(list_out.status.code(), Some(0));
    let apps = json(&list_out);
    assert_eq!(apps.as_array().expect("array").len(), 3);
    assert_eq!(apps[0]["id"], "dev");
    assert_eq!(apps[1]["id"], "11");
    assert_eq!(apps[2]["id"], "tvinput.hdmi1");

    let mut list_text = env.with_token();
    list_text.args(["app", "list"]);
    let list_text_out = run(list_text).await;
    assert_eq!(list_text_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&list_text_out.stdout);
    assert!(stdout.contains("ID"));
    assert!(stdout.contains("NAME"));
    assert!(stdout.contains("dev"));

    let mut active_before = env.with_token();
    active_before.args(["app", "active", "--json"]);
    let before_out = run(active_before).await;
    assert_eq!(before_out.status.code(), Some(0));
    let before_body = json(&before_out);
    assert!(before_body["app"]["id"].is_null());
    assert_eq!(before_body["app"]["name"], "Roku");

    let mut active_text = env.with_token();
    active_text.args(["app", "active"]);
    let active_text_out = run(active_text).await;
    assert_eq!(active_text_out.status.code(), Some(0));
    let active_stdout = String::from_utf8_lossy(&active_text_out.stdout);
    assert!(active_stdout.contains("app: Roku"));
    assert!(active_stdout.contains("screensaver: none"));

    let mut launch = env.with_token();
    launch.args(["app", "launch", "dev", "--param", "contentId=a+b", "--json"]);
    let launch_out = run(launch).await;
    assert_eq!(launch_out.status.code(), Some(0));
    let launch_body = json(&launch_out);
    assert_eq!(launch_body["app_id"], "dev");
    assert_eq!(launch_body["status"], 200);
    assert_eq!(
        env.standin.ecp_launches(id),
        vec![String::from("launch/dev?contentId=a%2Bb")]
    );

    let mut active_after = env.with_token();
    active_after.args(["app", "active", "--json"]);
    let after_out = run(active_after).await;
    assert_eq!(after_out.status.code(), Some(0));
    let after_body = json(&after_out);
    assert_eq!(after_body["app"]["id"], "dev");

    let mut bad_app = env.with_token();
    bad_app.args(["app", "launch", "bad/app"]);
    assert_eq!(run(bad_app).await.status.code(), Some(2));

    let mut bad_param = env.with_token();
    bad_param.args(["app", "launch", "dev", "--param", "novalue"]);
    assert_eq!(run(bad_param).await.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ecp_get_post_and_refused() {
    let env = TestEnv::new().await;
    let id = start_ready_device(&env, "box-1").await;

    let mut raw_get = env.with_token();
    raw_get.args(["ecp", "get", "query/device-info"]);
    let raw_out = run(raw_get).await;
    assert_eq!(raw_out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(raw_out.stdout).expect("UTF-8 stdout"),
        "<device-info><model-name>Test Device</model-name></device-info>"
    );

    let mut json_get = env.with_token();
    json_get.args(["ecp", "get", "query/device-info", "--json"]);
    let json_out = run(json_get).await;
    assert_eq!(json_out.status.code(), Some(0));
    let body = json(&json_out);
    assert_eq!(body["status"], 200);
    assert_eq!(body["content_type"], "text/xml");

    let mut post_ok = env.with_token();
    post_ok.args(["ecp", "post", "launch/dev"]);
    assert_eq!(run(post_ok).await.status.code(), Some(0));

    let mut post_missing = env.with_token();
    post_missing.args(["ecp", "post", "launch/nosuchapp"]);
    assert_eq!(run(post_missing).await.status.code(), Some(4));

    env.standin.set_ecp_refused(id, true);

    let mut apps_refused = env.with_token();
    apps_refused.args(["app", "list"]);
    let apps_refused_out = run(apps_refused).await;
    assert_eq!(apps_refused_out.status.code(), Some(9));
    assert!(
        String::from_utf8_lossy(&apps_refused_out.stderr).contains("developer mode"),
        "stderr: {}",
        String::from_utf8_lossy(&apps_refused_out.stderr)
    );

    let mut ecp_refused = env.with_token();
    ecp_refused.args(["ecp", "get", "query/apps"]);
    let ecp_refused_out = run(ecp_refused).await;
    assert_eq!(ecp_refused_out.status.code(), Some(9));
    assert!(
        String::from_utf8_lossy(&ecp_refused_out.stderr).contains("developer mode"),
        "stderr: {}",
        String::from_utf8_lossy(&ecp_refused_out.stderr)
    );
}
