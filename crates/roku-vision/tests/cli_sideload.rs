//! Shell integration tests for `sideload` commands.
#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::process::Output;

use common::{TestEnv, json, run};

const DEV_PASSWORD: &str = "made-up-dev-password";

fn assert_no_password(output: &Output, password: &str) {
    assert!(!String::from_utf8_lossy(&output.stdout).contains(password));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(password));
}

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
async fn sideload_install_precedence_delete_and_errors() {
    let env = TestEnv::new().await;
    let id = start_ready_device(&env, "box-1").await;
    let uuid = env.standin.instance_uuid(id).expect("instance uuid");
    let installer_path = format!("/instance/{uuid}/api/v0/ports/80/http/plugin_install");
    let alt_path = format!("/instance/{uuid}/sideload/plugin_install");

    let zip_bytes = b"PK\x03\x04made-up-channel-zip".to_vec();
    let zip_path = env.work.join("channel.zip");
    fs::write(&zip_path, &zip_bytes).expect("write zip");

    let bad_zip_path = env.work.join("not-a-zip.bin");
    fs::write(&bad_zip_path, b"plain-bytes").expect("write bad zip");

    let pass_path = env.work.join("dev-pass.txt");
    fs::write(&pass_path, format!("{DEV_PASSWORD}\n")).expect("write password");

    let mut no_pass = env.with_token();
    no_pass.args(["sideload", "install", zip_path.to_str().expect("utf8 path")]);
    assert_eq!(run(no_pass).await.status.code(), Some(2));
    assert_eq!(env.standin.request_count("POST", &installer_path), 0);
    assert_eq!(env.standin.request_count("POST", &alt_path), 0);

    let mut bad_zip = env.with_token();
    bad_zip.args([
        "sideload",
        "install",
        bad_zip_path.to_str().expect("utf8 path"),
        "--dev-password-file",
        pass_path.to_str().expect("utf8 path"),
    ]);
    let bad_zip_out = run(bad_zip).await;
    assert_eq!(bad_zip_out.status.code(), Some(2));
    assert_no_password(&bad_zip_out, DEV_PASSWORD);

    let mut wrong_pass = env.with_token();
    wrong_pass
        .env("RCE_DEV_PASSWORD", "wrong-dev-password")
        .args(["sideload", "install", zip_path.to_str().expect("utf8 path")]);
    let wrong_out = run(wrong_pass).await;
    assert_eq!(wrong_out.status.code(), Some(9));
    assert_no_password(&wrong_out, "wrong-dev-password");

    let mut install_file = env.with_token();
    install_file.args([
        "sideload",
        "install",
        zip_path.to_str().expect("utf8 path"),
        "--dev-password-file",
        pass_path.to_str().expect("utf8 path"),
        "--json",
    ]);
    let install_out = run(install_file).await;
    assert_eq!(install_out.status.code(), Some(0));
    assert_no_password(&install_out, DEV_PASSWORD);
    assert_eq!(json(&install_out)["outcome"], "installed");
    assert_eq!(env.standin.installed_app(id), Some(zip_bytes.clone()));

    let mut file_wins = env.with_token();
    file_wins
        .env("RCE_DEV_PASSWORD", "wrong-env-password")
        .args([
            "sideload",
            "install",
            zip_path.to_str().expect("utf8 path"),
            "--dev-password-file",
            pass_path.to_str().expect("utf8 path"),
            "--json",
        ]);
    let wins_out = run(file_wins).await;
    assert_eq!(wins_out.status.code(), Some(0));
    assert_no_password(&wins_out, DEV_PASSWORD);
    assert_no_password(&wins_out, "wrong-env-password");
    assert_eq!(json(&wins_out)["outcome"], "identical");

    let mut delete_env = env.with_token();
    delete_env
        .env("RCE_DEV_PASSWORD", DEV_PASSWORD)
        .args(["sideload", "delete", "--json"]);
    let del_out = run(delete_env).await;
    assert_eq!(del_out.status.code(), Some(0));
    assert_no_password(&del_out, DEV_PASSWORD);
    assert_eq!(json(&del_out)["outcome"], "deleted");

    let mut install_env = env.with_token();
    install_env.env("RCE_DEV_PASSWORD", DEV_PASSWORD).args([
        "sideload",
        "install",
        zip_path.to_str().expect("utf8 path"),
    ]);
    let env_out = run(install_env).await;
    assert_eq!(env_out.status.code(), Some(0));
    assert_no_password(&env_out, DEV_PASSWORD);
    let stdout = String::from_utf8_lossy(&env_out.stdout);
    assert!(stdout.contains("outcome: installed"));
    assert_eq!(env.standin.installed_app(id), Some(zip_bytes));
}
