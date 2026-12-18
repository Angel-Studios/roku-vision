//! Shell integration tests for `screenshot`.
#![forbid(unsafe_code)]

mod common;

use std::fs;
use std::process::Output;
use std::time::Duration;

use common::{TestEnv, json, run};
use rv_testkit::media::live_clip_packets;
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

fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24, "PNG shorter than IHDR");
    assert_eq!(&bytes[0..8], b"\x89PNG\r\n\x1a\n");
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width, height)
}

async fn setup_media_env() -> (TestEnv, MediaStandInHandle) {
    let env = TestEnv::new().await;
    let media = env
        .standin
        .enable_media(MediaStandInConfig {
            clip: live_clip_packets(),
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
async fn screenshot_live_formats_sizes_and_stdout() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let (env, media) = setup_media_env().await;
        let id = start_running_device(&env, "box-still").await;
        let id_text = id.to_string();
        let dir = TempDir::new().expect("tempdir");

        // Active-area PNG with --json.
        let a_path = dir.path().join("a.png");
        let a_str = a_path.to_string_lossy().into_owned();
        let mut cmd = env.with_token();
        cmd.args([
            "screenshot",
            "--device",
            &id_text,
            "-o",
            &a_str,
            "--turn",
            "udp",
            "--json",
        ]);
        let out = run(cmd).await;
        assert_no_secrets(&env, &media, &out);
        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let body = json(&out);
        assert_eq!(body["path"], a_str);
        assert_eq!(body["format"], "png");
        assert_eq!(body["image"]["width"], 1280);
        assert_eq!(body["image"]["height"], 720);
        assert_eq!(body["active_area"]["rule"], "ui_1280x720");
        assert_eq!(
            png_size(&fs::read(&a_path).expect("read a.png")),
            (1280, 720)
        );

        // Text output with --width 640.
        let w_path = dir.path().join("w.png");
        let w_str = w_path.to_string_lossy().into_owned();
        let mut cmd = env.with_token();
        cmd.args([
            "screenshot",
            "--device",
            &id_text,
            "-o",
            &w_str,
            "--width",
            "640",
            "--turn",
            "udp",
        ]);
        let out = run(cmd).await;
        assert_no_secrets(&env, &media, &out);
        assert_eq!(out.status.code(), Some(0));
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(&format!("path: {w_str}")),
            "stdout:\n{stdout}"
        );
        assert!(stdout.contains("image: 640x360"), "stdout:\n{stdout}");
        assert_eq!(
            png_size(&fs::read(&w_path).expect("read w.png")),
            (640, 360)
        );

        // JPEG output.
        let b_path = dir.path().join("b.jpg");
        let b_str = b_path.to_string_lossy().into_owned();
        let mut cmd = env.with_token();
        cmd.args([
            "screenshot",
            "--device",
            &id_text,
            "-o",
            &b_str,
            "--turn",
            "udp",
            "--json",
        ]);
        let out = run(cmd).await;
        assert_no_secrets(&env, &media, &out);
        assert_eq!(out.status.code(), Some(0));
        let body = json(&out);
        assert_eq!(body["format"], "jpeg");
        let jpg_bytes = fs::read(&b_path).expect("read b.jpg");
        assert!(jpg_bytes.starts_with(&[0xff, 0xd8]));

        // Full-frame PNG.
        let f_path = dir.path().join("f.png");
        let f_str = f_path.to_string_lossy().into_owned();
        let mut cmd = env.with_token();
        cmd.args([
            "screenshot",
            "--device",
            &id_text,
            "-o",
            &f_str,
            "--full-frame",
            "--turn",
            "udp",
        ]);
        let out = run(cmd).await;
        assert_no_secrets(&env, &media, &out);
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(
            png_size(&fs::read(&f_path).expect("read f.png")),
            (1920, 1080)
        );

        // Stdout PNG with -o -.
        let mut cmd = env.with_token();
        cmd.args([
            "screenshot",
            "--device",
            &id_text,
            "-o",
            "-",
            "--turn",
            "udp",
        ]);
        let out = run(cmd).await;
        assert_no_secrets(&env, &media, &out);
        assert_eq!(out.status.code(), Some(0));
        assert!(out.stdout.starts_with(&[0x89, 0x50, 0x4e, 0x47]));
    })
    .await
    .expect("screenshot live test timed out");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screenshot_clip_and_exit_codes() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let (env, media) = setup_media_env().await;
        let dir = TempDir::new().expect("tempdir");
        let clip_path = rv_testkit::media_clip_path();
        let clip_str = clip_path.to_string_lossy().into_owned();

        // --clip with no token.
        let c_path = dir.path().join("c.png");
        let c_str = c_path.to_string_lossy().into_owned();
        let mut cmd = env.command();
        cmd.args([
            "screenshot",
            "--clip",
            &clip_str,
            "--at",
            "2s",
            "-o",
            &c_str,
            "--json",
        ]);
        let out = run(cmd).await;
        assert_no_secrets(&env, &media, &out);
        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let body = json(&out);
        assert_eq!(body["source"], "clip");
        assert!(c_path.exists());

        // Exit code 4: no running device.
        let mut cmd = env.with_token();
        cmd.args(["screenshot"]);
        let out = run(cmd).await;
        assert_no_secrets(&env, &media, &out);
        assert_eq!(out.status.code(), Some(4));

        // Exit code 4: missing clip file.
        let missing = dir
            .path()
            .join("absent.rvclip")
            .to_string_lossy()
            .into_owned();
        let mut cmd = env.command();
        cmd.args(["screenshot", "--clip", &missing]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(4));

        // Exit code 2 cases (usage / clap).
        let id = start_running_device(&env, "box-err").await;
        let id_text = id.to_string();
        let bmp = dir.path().join("a.bmp").to_string_lossy().into_owned();
        let png = dir.path().join("a.png").to_string_lossy().into_owned();

        let bad_cases: Vec<Vec<&str>> = vec![
            vec!["screenshot", "--clip", &clip_str, "--device", "1"],
            vec!["screenshot", "--clip", &clip_str, "-o", "-", "--json"],
            vec!["screenshot", "--clip", &clip_str, "-o", &bmp],
            vec![
                "screenshot",
                "--clip",
                &clip_str,
                "--quality",
                "50",
                "-o",
                &png,
            ],
            vec![
                "screenshot",
                "--clip",
                &clip_str,
                "--width",
                "0",
                "-o",
                &png,
            ],
            vec![
                "screenshot",
                "--clip",
                &clip_str,
                "--width",
                "4000",
                "-o",
                &png,
            ],
            vec![
                "screenshot",
                "--device",
                &id_text,
                "--width",
                "0",
                "-o",
                &png,
            ],
        ];
        for args in bad_cases {
            let mut cmd = env.with_token();
            cmd.args(&args);
            let out = run(cmd).await;
            assert_no_secrets(&env, &media, &out);
            assert_eq!(
                out.status.code(),
                Some(2),
                "args: {args:?}, stderr: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    })
    .await
    .expect("screenshot exit code test timed out");
}
