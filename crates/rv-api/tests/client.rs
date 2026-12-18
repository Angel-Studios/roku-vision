//! Integration tests for `ApiClient` against a live local server.
#![forbid(unsafe_code)]

mod common;

use std::time::Duration;

use common::{TEST_LIMIT, TestHost, wait_until};
use rv_api::{
    ApiClient, ApiEvent, ApiToken, CloseRequest, INSTANCE_FILE_VERSION, InstanceFile, KeysAction,
    KeysRequest, StillQuery, StopField, WaitKind, WaitRequest,
};
use rv_engine::{
    CloseOptions, CloseReason, ErrorKind, LogSource, Secret, SessionEvent, SessionState,
    SideloadResult, StateName, parse_key,
};
use tokio::time::timeout;

const DEV_PASSWORD: &str = "client-dev-pass";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_calls_every_method_and_maps_errors() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start_full(
            true,
            true,
            None,
            |standin, id| standin.set_dev_password(id, DEV_PASSWORD),
            |opts| {
                opts.log_sources = vec![LogSource::Firmware];
            },
        )
        .await;

        let instance = InstanceFile {
            version: INSTANCE_FILE_VERSION,
            pid: std::process::id(),
            profile: String::from("default"),
            device_id: host.device_id,
            device_name: String::from("box-1"),
            api_url: host.server.url(),
            token: host.token.clone(),
            started_at: String::from("2026-12-17T20:00:00Z"),
            window: false,
        };
        let client = ApiClient::from_instance(&instance).expect("create client");
        assert_eq!(client.url(), host.server.url());

        // Debug output holds only the URL and never the token.
        let debug = format!("{client:?}");
        assert!(debug.contains(client.url()));
        assert!(!debug.contains(host.token.expose()));

        // health and openapi
        let health = client.health(Duration::from_secs(2)).await.expect("health");
        assert_eq!(health.status, "ok");
        assert_eq!(health.pid, std::process::id());

        let openapi = client.openapi().await.expect("openapi");
        assert!(openapi.starts_with(b"{"));

        // wait for ready and video_live
        let ready = client
            .wait(&WaitRequest {
                kind: WaitKind::State,
                state: Some(StateName::Ready),
                quiet_ms: None,
                threshold: None,
                timeout_ms: Some(15_000),
            })
            .await
            .expect("wait ready");
        assert_eq!(ready.state, SessionState::Ready);

        let _ = client
            .wait(&WaitRequest {
                kind: WaitKind::VideoLive,
                state: None,
                quiet_ms: None,
                threshold: None,
                timeout_ms: Some(20_000),
            })
            .await
            .expect("wait video live");

        // Wait for at least one frame to be ready, then screenshot.
        let _ = client
            .wait(&WaitRequest {
                kind: WaitKind::Stable,
                state: None,
                quiet_ms: Some(150),
                threshold: None,
                timeout_ms: Some(15_000),
            })
            .await
            .expect("wait stable");

        let (still, png) = client
            .screenshot(&StillQuery::default())
            .await
            .expect("screenshot");
        assert_eq!(still.image.width, 1280);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

        // session
        let view = client.session().await.expect("session");
        assert_eq!(view.state, SessionState::Ready);

        // keys, press, key_down, key_up, text
        let home = parse_key("Home").expect("home");
        let down = parse_key("Down").expect("down");
        let _ = client.press(&[home], Duration::ZERO).await.expect("press");
        let _ = client.key_down(&down).await.expect("key_down");
        let _ = client.key_up(&down).await.expect("key_up");
        let rel = client
            .keys(&KeysRequest {
                action: KeysAction::Release,
                keys: Vec::new(),
                delay_ms: 0,
            })
            .await
            .expect("release");
        assert!(rel.outcomes.is_empty());

        let txt = client.text("ok", Duration::ZERO).await.expect("text");
        assert_eq!(txt.characters, 2);

        // apps, active_app, launch, ecp_get, ecp_post
        let apps = client.apps().await.expect("apps");
        assert!(!apps.is_empty());
        let _ = client.active_app().await.expect("active_app");
        let launched = client
            .launch("dev", &[(String::from("k"), String::from("v"))])
            .await
            .expect("launch");
        assert_eq!(launched.app_id, "dev");

        let ecp_g = client.ecp_get("/query/device-info").await.expect("ecp_get");
        assert_eq!(ecp_g.status, 200);
        let ecp_p = client
            .ecp_post("keypress/Home", None)
            .await
            .expect("ecp_post");
        assert_eq!(ecp_p.status, 200);

        // sideload_install and sideload_delete
        let pw = Secret::new(DEV_PASSWORD);
        let installed = client
            .sideload_install(b"PK\x03\x04payload", Some(&pw))
            .await
            .expect("sideload_install");
        assert_eq!(installed.outcome, SideloadResult::Installed);
        let deleted = client
            .sideload_delete(Some(&pw))
            .await
            .expect("sideload_delete");
        assert_eq!(deleted.outcome, SideloadResult::Deleted);

        // logs
        wait_until(|| {
            host.session
                .logs(LogSource::Firmware, None, 10)
                .is_ok_and(|p| p.connected)
        })
        .await;
        host.standin
            .push_firmware_log(host.device_id, "client-log\n");
        wait_until(|| {
            host.session
                .logs(LogSource::Firmware, None, 100)
                .is_ok_and(|p| p.lines.iter().any(|e| e.text == "client-log"))
        })
        .await;
        let page = client
            .logs(LogSource::Firmware, None, 100)
            .await
            .expect("logs");
        assert!(page.lines.iter().any(|e| e.text == "client-log"));

        // Error body mapping (wrong token -> Auth, bad wait -> Usage).
        let bad_client = ApiClient::new(
            client.url(),
            ApiToken::from_secret(Secret::new("wrong-token")),
        )
        .expect("bad client");
        let auth_err = bad_client.session().await.expect_err("auth fails");
        assert_eq!(auth_err.kind(), ErrorKind::Auth);
        assert!(!auth_err.message().contains(host.token.expose()));

        let usage_err = client
            .wait(&WaitRequest {
                kind: WaitKind::State,
                state: None,
                quiet_ms: None,
                threshold: None,
                timeout_ms: Some(100),
            })
            .await
            .expect_err("usage fails");
        assert_eq!(usage_err.kind(), ErrorKind::Usage);

        // events stream receives state, video, and ends after closed.
        let mut stream = client.events(false).await.expect("events");
        let first = stream.next().await.expect("first").expect("ok first");
        assert!(matches!(
            first,
            ApiEvent::Session(SessionEvent::State { .. })
        ));
        let second = stream.next().await.expect("second").expect("ok second");
        assert!(matches!(
            second,
            ApiEvent::Session(SessionEvent::Video { .. })
        ));

        // close
        let outcome = client
            .close(&CloseRequest {
                stop: StopField::Default,
                force: false,
            })
            .await
            .expect("close");
        assert_eq!(outcome.reason, CloseReason::StopAtExit);

        let mut saw_closed = false;
        while let Some(item) = stream.next().await {
            if matches!(
                item.expect("event"),
                ApiEvent::Session(SessionEvent::Closed { .. })
            ) {
                saw_closed = true;
            }
        }
        assert!(saw_closed);

        // After server shutdown, client gives Unavailable.
        let session = host.session.clone();
        drop(host.client);
        host.server.shutdown(Duration::from_secs(1)).await;
        let stopped_err = client.session().await.expect_err("stopped server fails");
        assert_eq!(stopped_err.kind(), ErrorKind::Unavailable);
        assert!(stopped_err.message().contains(&format!(
            "the session host at {} does not answer",
            client.url()
        )));
        let _ = session.close(CloseOptions::default()).await;
    })
    .await
    .expect("test finished in time");
}
