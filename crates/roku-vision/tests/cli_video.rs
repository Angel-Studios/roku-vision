//! Shell integration tests for `video probe`.
#![forbid(unsafe_code)]

mod common;

use std::process::Output;

use common::{TestEnv, json, run};
use rv_testkit::media::{SyntheticSpec, synthetic_clip};
use rv_testkit::rce::{MediaStandInConfig, MediaStandInHandle};
use tempfile::TempDir;

const JANUS_SECRET: &str = "made-up-janus-secret";
const JANUS_PIN: &str = "made-up-pin";

fn assert_no_secrets(env: &TestEnv, media: &MediaStandInHandle, output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    for secret in [
        env.standin.token(),
        JANUS_SECRET,
        JANUS_PIN,
        media.turn().username(),
        media.turn().password(),
    ] {
        assert!(!stdout.contains(secret), "secret leaked to stdout");
        assert!(!stderr.contains(secret), "secret leaked to stderr");
    }
}

async fn setup_media_env() -> (TestEnv, MediaStandInHandle) {
    let env = TestEnv::new().await;
    let clip = synthetic_clip(&SyntheticSpec {
        seconds: 3,
        ..Default::default()
    });
    let media = env
        .standin
        .enable_media(MediaStandInConfig {
            clip,
            speed: 1.0,
            repeat: true,
            rtx: true,
            ..Default::default()
        })
        .await;
    (env, media)
}

async fn start_running_device(env: &TestEnv, name: &str) -> i64 {
    let id = env.standin.add_device(name, "stb");
    let mut cmd = env.with_token();
    cmd.args(["devices", "start", name]);
    assert_eq!(run(cmd).await.status.code(), Some(0));
    env.standin.advance(id);
    id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn video_probe_json_text_and_clip() {
    let (env, media) = setup_media_env().await;
    let id = start_running_device(&env, "box-1").await;
    let id_text = id.to_string();

    let mut json_cmd = env.with_token();
    json_cmd.args([
        "video",
        "probe",
        "--device",
        &id_text,
        "--duration",
        "2s",
        "--turn",
        "udp",
        "--json",
    ]);
    let json_out = run(json_cmd).await;
    assert_no_secrets(&env, &media, &json_out);
    assert_eq!(json_out.status.code(), Some(0));
    let body = json(&json_out);
    assert_eq!(body["complete"], true);
    assert_eq!(body["transport"], "udp");
    assert!(body["video"]["units"].as_u64().unwrap_or(0) > 0);
    assert_eq!(body["video"]["width"], 1920);
    assert!(body["audio"]["packets"].as_u64().unwrap_or(0) > 0);

    let mut text_cmd = env.with_token();
    text_cmd.args([
        "video",
        "probe",
        "--device",
        &id_text,
        "--duration",
        "2s",
        "--turn",
        "udp",
    ]);
    let text_out = run(text_cmd).await;
    assert_no_secrets(&env, &media, &text_out);
    assert_eq!(text_out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(stdout.contains("transport: udp"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("video_size: 1920x1080"),
        "stdout:\n{stdout}"
    );

    let dir = TempDir::new().expect("tempdir");
    let clip_path = dir.path().join("c.rvclip");
    let clip_str = clip_path.to_string_lossy().into_owned();

    let mut clip_cmd = env.with_token();
    clip_cmd.args([
        "video",
        "probe",
        "--device",
        &id_text,
        "--duration",
        "2s",
        "--turn",
        "udp",
        "--clip",
        &clip_str,
        "--json",
    ]);
    let clip_out = run(clip_cmd).await;
    assert_no_secrets(&env, &media, &clip_out);
    assert_eq!(clip_out.status.code(), Some(0));
    let clip_body = json(&clip_out);
    assert!(clip_body["clip"]["records"].as_u64().unwrap_or(0) > 0);
    assert!(clip_path.exists());

    // Second run with the same clip path gives exit code 2.
    let mut dup_cmd = env.with_token();
    dup_cmd.args([
        "video",
        "probe",
        "--device",
        &id_text,
        "--duration",
        "2s",
        "--turn",
        "udp",
        "--clip",
        &clip_str,
    ]);
    let dup_out = run(dup_cmd).await;
    assert_no_secrets(&env, &media, &dup_out);
    assert_eq!(dup_out.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn video_probe_exit_codes() {
    let (env, media) = setup_media_env().await;

    // Bad --turn -> 2 (clap).
    let mut bad_turn = env.with_token();
    bad_turn.args(["video", "probe", "--turn", "bad"]);
    let bad_turn_out = run(bad_turn).await;
    assert_no_secrets(&env, &media, &bad_turn_out);
    assert_eq!(bad_turn_out.status.code(), Some(2));

    // No device runs -> 4.
    let mut none_cmd = env.with_token();
    none_cmd.args(["video", "probe", "--duration", "2s"]);
    let none_out = run(none_cmd).await;
    assert_no_secrets(&env, &media, &none_out);
    assert_eq!(none_out.status.code(), Some(4));

    // Pending device -> 8.
    let pend_id = env.standin.add_device("pend-1", "stb");
    let mut start_pend = env.with_token();
    start_pend.args(["devices", "start", "pend-1"]);
    assert_eq!(run(start_pend).await.status.code(), Some(0));

    let mut pend_cmd = env.with_token();
    pend_cmd.args(["video", "probe", "--device", "pend-1", "--duration", "2s"]);
    let pend_out = run(pend_cmd).await;
    assert_no_secrets(&env, &media, &pend_out);
    assert_eq!(pend_out.status.code(), Some(8));

    // Advance to running, check --duration 0s -> 2.
    env.standin.advance(pend_id);
    let mut zero_cmd = env.with_token();
    zero_cmd.args(["video", "probe", "--device", "pend-1", "--duration", "0s"]);
    let zero_out = run(zero_cmd).await;
    assert_no_secrets(&env, &media, &zero_out);
    assert_eq!(zero_out.status.code(), Some(2));

    // UDP blocked with --turn udp -> 7.
    media.turn().set_udp_blocked(true);
    let mut blocked_cmd = env.with_token();
    blocked_cmd.args([
        "video",
        "probe",
        "--device",
        "pend-1",
        "--duration",
        "2s",
        "--turn",
        "udp",
    ]);
    let blocked_out = run(blocked_cmd).await;
    assert_no_secrets(&env, &media, &blocked_out);
    assert_eq!(blocked_out.status.code(), Some(7));
}
