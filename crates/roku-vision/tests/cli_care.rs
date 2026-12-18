//! Shell integration tests for `completions`, `version`, no command, and warnings.
#![forbid(unsafe_code)]

mod common;

use common::{TestEnv, json, run};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completions_version_no_command_and_test_server_warning() {
    let env = TestEnv::new().await;

    let mut cmd = env.command();
    cmd.args(["completions", "bash"]);
    let comp = run(cmd).await;
    assert_eq!(comp.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&comp.stdout).contains("roku-vision"));

    let mut cmd = env.command();
    cmd.args(["version"]);
    let ver = run(cmd).await;
    assert_eq!(ver.status.code(), Some(0));
    let ver_text = String::from_utf8_lossy(&ver.stdout);
    let expected = if cfg!(feature = "gui") {
        "(window feature: on)"
    } else {
        "(window feature: off)"
    };
    assert!(ver_text.contains(expected), "stdout: {ver_text}");

    let mut cmd = env.command();
    cmd.args(["version", "--json"]);
    let ver_json = run(cmd).await;
    assert_eq!(ver_json.status.code(), Some(0));
    let body = json(&ver_json);
    assert_eq!(body["name"], "roku-vision");
    assert_eq!(body["gui"], cfg!(feature = "gui"));

    #[cfg(not(feature = "gui"))]
    {
        let cmd = env.command();
        let empty = run(cmd).await;
        assert_eq!(empty.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&empty.stderr).contains("Usage:"));
    }

    for args in [
        &["me"][..],
        &["usage"][..],
        &["firmware", "list"][..],
        &["auth", "status"][..],
    ] {
        let mut cmd = env.with_token();
        cmd.args(args);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0), "args: {args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("warning:"),
            "args: {args:?}, stderr: {stderr}"
        );
    }
}
