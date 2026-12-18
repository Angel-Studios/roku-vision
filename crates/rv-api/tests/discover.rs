//! Integration tests for `live_instances`, `find_host`, and `InstanceView`.
#![forbid(unsafe_code)]

mod common;

use common::{TEST_LIMIT, TestHost};
use rv_api::{
    ApiToken, INSTANCE_FILE_VERSION, InstanceDir, InstanceFile, InstanceView, find_host,
    live_instances,
};
use rv_engine::{ErrorKind, NoticeCode, Secret};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::time::timeout;

fn make_file(
    device_id: i64,
    device_name: &str,
    pid: u32,
    profile: &str,
    api_url: String,
    token: ApiToken,
) -> InstanceFile {
    InstanceFile {
        version: INSTANCE_FILE_VERSION,
        pid,
        profile: profile.to_owned(),
        device_id,
        device_name: device_name.to_owned(),
        api_url,
        token,
        started_at: String::from("2026-12-17T20:00:00Z"),
        window: false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_instances_and_find_host_handle_stale_profiles_and_ambiguity() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;
        let state_dir = TempDir::new().expect("state dir");
        let dir = InstanceDir::new(state_dir.path());
        let my_pid = std::process::id();

        // Bind and drop a listener to get a closed port for a stale instance file.
        let closed_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let closed_addr = closed_listener.local_addr().expect("addr");
        drop(closed_listener);

        let live_file = make_file(
            1,
            "box-1",
            my_pid,
            "default",
            host.server.url(),
            host.token.clone(),
        );
        let stale_file = make_file(
            2,
            "dead-box",
            my_pid,
            "default",
            format!("http://{closed_addr}"),
            ApiToken::from_secret(Secret::new("dead-token")),
        );
        let wrong_pid_file = make_file(
            3,
            "reused-port",
            my_pid.wrapping_add(1),
            "default",
            host.server.url(),
            host.token.clone(),
        );
        let other_profile = make_file(
            4,
            "other-box",
            my_pid,
            "staging",
            format!("http://{closed_addr}"),
            ApiToken::from_secret(Secret::new("other-token")),
        );

        let _g1 = dir.write(&live_file).expect("write live");
        let _g2 = dir.write(&stale_file).expect("write stale");
        let _g3 = dir.write(&wrong_pid_file).expect("write wrong pid");
        let _g4 = dir.write(&other_profile).expect("write other profile");

        // live_instances removes stale and wrong-pid files, keeps other profile.
        let (live, notices) = live_instances(&dir, "default").await.expect("live");
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].file.device_id, 1);
        assert_eq!(notices.len(), 2);
        assert!(notices.iter().all(|n| n.code == NoticeCode::StaleInstance));
        assert!(notices.iter().any(|n| n.message.contains("device 2")));
        assert!(notices.iter().any(|n| n.message.contains("device 3")));
        assert!(!dir.file_path(2).exists());
        assert!(!dir.file_path(3).exists());
        assert!(dir.file_path(4).exists());

        // InstanceView::from_file has state, run_id, and no token.
        let session_view = host.session.status();
        let inst_view = InstanceView::from_file(&live[0].file, Some(&session_view));
        assert_eq!(inst_view.device_id, 1);
        assert_eq!(inst_view.pid, my_pid);
        assert!(inst_view.state.is_some());
        let json = serde_json::to_string(&inst_view).expect("serialize");
        assert!(!json.contains(host.token.expose()));

        // find_host by ID, by name, no match, and None with one host.
        let (by_id, _) = find_host(&dir, "default", Some("1")).await.expect("by id");
        assert_eq!(by_id.expect("found").file.device_name, "box-1");
        let (by_name, _) = find_host(&dir, "default", Some("box-1"))
            .await
            .expect("by name");
        assert_eq!(by_name.expect("found").file.device_id, 1);
        let (missing, _) = find_host(&dir, "default", Some("unknown"))
            .await
            .expect("missing");
        assert!(missing.is_none());
        let (sole, _) = find_host(&dir, "default", None).await.expect("sole");
        assert_eq!(sole.expect("found").file.device_id, 1);

        // find_host with None and two live hosts gives Ambiguous.
        let second_live = make_file(
            5,
            "box-2",
            my_pid,
            "default",
            host.server.url(),
            host.token.clone(),
        );
        let _g5 = dir.write(&second_live).expect("write second");
        let err = find_host(&dir, "default", None)
            .await
            .expect_err("ambiguous");
        assert_eq!(err.kind(), ErrorKind::Ambiguous);
        assert!(err.message().contains("box-1"));
        assert!(err.message().contains("box-2"));
        assert!(err.message().contains("--device"));

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_instances_keeps_file_when_host_times_out() {
    timeout(TEST_LIMIT, async {
        rv_engine::install_crypto_provider();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let accept_task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });

        let state_dir = TempDir::new().expect("state dir");
        let dir = InstanceDir::new(state_dir.path());
        let slow_file = make_file(
            42,
            "slow-box",
            std::process::id(),
            "default",
            format!("http://{addr}"),
            ApiToken::from_secret(Secret::new("slow-token")),
        );
        let _guard = dir.write(&slow_file).expect("write slow file");

        let (live, notices) = live_instances(&dir, "default").await.expect("live");
        assert!(live.is_empty());
        assert!(dir.file_path(42).exists(), "slow host file must stay");
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].code, NoticeCode::StaleInstance);
        assert_eq!(
            notices[0].message,
            "the host of device 42 did not answer in 2 s"
        );

        accept_task.abort();
        let _ = accept_task.await;
    })
    .await
    .expect("test finished in time");
}
