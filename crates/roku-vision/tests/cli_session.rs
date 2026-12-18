//! Shell integration tests for `roku-vision session` and `roku-vision instances`.
#![forbid(unsafe_code)]

mod common;

use std::time::Duration;

use common::{TestEnv, json, run};
use rv_api::{ApiToken, INSTANCE_FILE_VERSION, InstanceDir, InstanceFile};
use rv_engine::Secret;
use rv_testkit::media::live_clip_packets;
use rv_testkit::rce::MediaStandInConfig;
use tokio::net::TcpListener;
use tokio::time::timeout;

const TEST_LIMIT: Duration = Duration::from_secs(60);
const WAIT_LIMIT: Duration = Duration::from_secs(20);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_and_instances_commands_work_end_to_end() {
    timeout(TEST_LIMIT, async {
        rv_engine::install_crypto_provider();
        let env = TestEnv::new().await;
        env.standin
            .set_auto_advance(Some(Duration::from_millis(50)));
        let id = env.standin.add_device("box-1", "stb");
        let rce_token = env.standin.token().to_owned();

        // No host -> session status exits with code 4.
        let mut cmd = env.with_token();
        cmd.args(["session", "status"]);
        assert_eq!(run(cmd).await.status.code(), Some(4));

        // Write a stale instance file and verify `instances` removes it.
        let closed = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let closed_addr = closed.local_addr().expect("addr");
        drop(closed);
        let dir = InstanceDir::new(&env.state);
        let stale = InstanceFile {
            version: INSTANCE_FILE_VERSION,
            pid: 54_321,
            profile: String::from("default"),
            device_id: 99,
            device_name: String::from("ghost"),
            api_url: format!("http://{closed_addr}"),
            token: ApiToken::from_secret(Secret::new("ghost-token")),
            started_at: String::from("2026-12-17T20:00:00Z"),
            window: false,
        };
        let _g = dir.write(&stale).expect("write stale");

        let _media = env
            .standin
            .enable_media(MediaStandInConfig {
                clip: live_clip_packets(),
                speed: 1.0,
                repeat: true,
                rtx: true,
                ..Default::default()
            })
            .await;

        let mut child = env.spawn_serve(&["box-1", "--api-listen", "127.0.0.1:0"]);
        let _ = child.host_line(WAIT_LIMIT);
        let api_token = dir
            .read(id)
            .expect("read")
            .expect("present")
            .token
            .expose()
            .to_owned();

        // session wait --state ready
        let mut cmd = env.with_token();
        cmd.args(["session", "wait", "--state", "ready", "--json"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(json(&out)["state"]["state"], "ready");

        // session status --json
        let mut cmd = env.with_token();
        cmd.args(["session", "status", "--json"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        let status_json = json(&out);
        assert_eq!(status_json["device_id"], id);
        assert_eq!(status_json["state"]["state"], "ready");

        // session wait --stable --timeout 10s
        let mut cmd = env.with_token();
        cmd.args(["session", "wait", "--video-live", "--timeout", "15s"]);
        assert_eq!(run(cmd).await.status.code(), Some(0));
        let mut cmd = env.with_token();
        cmd.args([
            "session",
            "wait",
            "--stable",
            "--quiet",
            "150ms",
            "--timeout",
            "10s",
        ]);
        assert_eq!(run(cmd).await.status.code(), Some(0));

        // Wait past limit gives exit code 7.
        let mut cmd = env.with_token();
        cmd.args(["session", "wait", "--end", "--timeout", "1s"]);
        assert_eq!(run(cmd).await.status.code(), Some(7));

        // instances --json lists box-1 with no token, and removed the stale ghost file.
        let mut cmd = env.with_token();
        cmd.args(["instances", "--json"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stdout.contains(&api_token));
        assert!(!stdout.contains(&rce_token));
        assert!(!stderr.contains(&api_token));
        assert!(!stderr.contains(&rce_token));
        let list = json(&out);
        let arr = list.as_array().expect("instances array");
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["device_id"], id);
        assert_eq!(arr[0]["pid"], child.pid());
        assert_eq!(arr[0]["state"], "ready");
        assert!(!dir.file_path(99).exists());

        // session close --stop
        let mut cmd = env.with_token();
        cmd.args(["session", "close", "--stop", "--json"]);
        let out = run(cmd).await;
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(json(&out)["reason"], "explicit_stop");
        assert_eq!(child.wait_exit(WAIT_LIMIT).code(), Some(0));
    })
    .await
    .expect("test finished in time");
}
