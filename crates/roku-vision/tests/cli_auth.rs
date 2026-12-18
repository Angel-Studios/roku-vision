//! Shell integration tests for `auth` commands and token precedence.
#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::{TestEnv, json, run};

const DAY_SECS: u64 = 24 * 60 * 60;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs()
}

fn make_jwt(exp_secs: u64) -> String {
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none","typ":"JWT"}"#);
    let payload = URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp_secs}}}"#));
    format!("{header}.{payload}.sig")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_status_logout_and_source_order() {
    let env = TestEnv::new().await;
    let token = env.standin.token().to_owned();
    let token_path = env.data.join("dev-tokens").join("default.token");

    // No token yet.
    let mut cmd = env.command();
    cmd.args(["auth", "status"]);
    let missing = run(cmd).await;
    assert_eq!(missing.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("auth login"));

    // Wrong token on login saves no file.
    let mut cmd = env.command();
    cmd.args(["auth", "login"]).write_stdin("wrong-token\n");
    let bad = run(cmd).await;
    assert_eq!(bad.status.code(), Some(3));
    assert!(!token_path.exists());

    // Valid login via stdin.
    let mut cmd = env.command();
    cmd.args(["auth", "login"])
        .write_stdin(format!("{token}\n"));
    let login = run(cmd).await;
    assert_eq!(login.status.code(), Some(0));
    assert!(token_path.is_file());
    let login_out = String::from_utf8_lossy(&login.stdout);
    let login_err = String::from_utf8_lossy(&login.stderr);
    assert!(login_out.contains("The token is stored for profile default."));
    assert!(!login_out.contains(&token));
    assert!(!login_err.contains(&token));

    // Status reads from key store and never prints token.
    let mut cmd = env.command();
    cmd.args(["auth", "status", "--json"]);
    let status = run(cmd).await;
    assert_eq!(status.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&status.stdout).contains(&token));
    assert!(!String::from_utf8_lossy(&status.stderr).contains(&token));
    let body = json(&status);
    assert_eq!(body["source"], "key_store");
    assert_eq!(body["user"]["id"], env.standin.user_id());
    assert_eq!(body["organisation"]["name"], "Example Org");

    // RCE_TOKEN wins over stored token.
    let mut cmd = env.command();
    cmd.args(["auth", "status"]).env("RCE_TOKEN", "wrong");
    let env_wins = run(cmd).await;
    assert_eq!(env_wins.status.code(), Some(3));

    // --token-file wins over RCE_TOKEN.
    let file_token = env.work.join("my.token");
    fs::write(&file_token, format!("{token}\n")).expect("write token file");
    let mut cmd = env.command();
    cmd.args(["auth", "status", "--json", "--token-file"])
        .arg(&file_token)
        .env("RCE_TOKEN", "wrong");
    let file_wins = run(cmd).await;
    assert_eq!(file_wins.status.code(), Some(0));
    assert_eq!(json(&file_wins)["source"], "token_file");

    // Separate profile has its own store entry.
    let mut cmd = env.command();
    cmd.args(["auth", "status", "--profile", "work"]);
    let other_profile = run(cmd).await;
    assert_eq!(other_profile.status.code(), Some(3));

    // Logout removes the file.
    let mut cmd = env.command();
    cmd.args(["auth", "logout", "--json"]);
    let logout = run(cmd).await;
    assert_eq!(logout.status.code(), Some(0));
    assert_eq!(json(&logout)["removed"], true);
    assert!(!token_path.exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expired_and_soon_jwts_and_no_token_flag() {
    let env = TestEnv::new().await;
    let now = now_secs();

    let expired = make_jwt(now - DAY_SECS);
    env.standin.accept_token(&expired);
    let mut cmd = env.command();
    cmd.args(["auth", "status"]).env("RCE_TOKEN", &expired);
    let exp_out = run(cmd).await;
    assert_eq!(exp_out.status.code(), Some(3));
    assert!(env.standin.requests().is_empty());

    let soon = make_jwt(now + 3 * DAY_SECS);
    env.standin.accept_token(&soon);
    let mut cmd = env.command();
    cmd.args(["auth", "status"]).env("RCE_TOKEN", &soon);
    let soon_out = run(cmd).await;
    assert_eq!(soon_out.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&soon_out.stderr);
    assert!(stderr.contains("warning:"), "stderr: {stderr}");
    assert!(stderr.contains("expires at"), "stderr: {stderr}");

    let mut cmd = env.command();
    cmd.args(["auth", "status", "--token", "nope"]);
    let flag_out = run(cmd).await;
    assert_eq!(flag_out.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn env_and_token_file_work_when_key_store_fails() {
    let env = TestEnv::new().await;
    let bad_data = env.work.join("not-a-dir");
    fs::write(&bad_data, "blocker").expect("write blocker file");
    let file_token = env.work.join("token.txt");
    fs::write(&file_token, format!("{}\n", env.standin.token())).expect("write token file");

    let mut cmd = env.with_token();
    cmd.args(["me", "--json"])
        .env("ROKU_VISION_DATA_DIR", &bad_data);
    let env_ok = run(cmd).await;
    assert_eq!(env_ok.status.code(), Some(0));

    let mut cmd = env.command();
    cmd.args(["me", "--json", "--token-file"])
        .arg(&file_token)
        .env("ROKU_VISION_DATA_DIR", &bad_data);
    let file_ok = run(cmd).await;
    assert_eq!(file_ok.status.code(), Some(0));

    let mut cmd = env.command();
    cmd.args(["auth", "status"])
        .env("ROKU_VISION_DATA_DIR", &bad_data);
    let no_token = run(cmd).await;
    assert!(!no_token.status.success());
}
