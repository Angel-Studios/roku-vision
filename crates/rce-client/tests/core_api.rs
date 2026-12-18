//! Integration tests for the HTTP transport and Core API operations.
#![forbid(unsafe_code)]

use std::time::Duration;

use rce_client::{
    ClientOptions, DeviceCreate, DeviceId, DeviceType, DeviceUpdate, Endpoints, ErrorKind,
    NewDeviceType, RceClient, Secret, UsageInterval, UsageQuery,
};
use rv_testkit::rce::RceStandIn;
use serde_json::json;

fn make_client(base_url: &str, token: &str, timeout: Duration) -> RceClient {
    let options = ClientOptions {
        endpoints: Endpoints::test_server(base_url.parse().expect("valid stand-in URL")),
        timeout,
        retry_delay: Duration::from_millis(10),
        ..ClientOptions::default()
    };
    RceClient::new(Secret::new(token), options).expect("create client")
}

#[tokio::test]
async fn user_me_auth_and_debug_hide_token() {
    let standin = RceStandIn::start().await;
    let client = make_client(&standin.base_url(), standin.token(), Duration::from_secs(2));

    let debug_text = format!("{client:?}");
    assert!(!debug_text.contains(standin.token()));

    let user = client.user_me().await.expect("user_me");
    assert_eq!(user.id.0, standin.user_id());
    assert_eq!(user.email.as_deref(), Some("test-user@example.com"));
    let recorded = standin.requests();
    assert_eq!(
        recorded[0].authorization.as_deref(),
        Some(format!("Bearer {}", standin.token()).as_str())
    );

    let bad_token = "secret-wrong-token-123";
    let bad_client = make_client(&standin.base_url(), bad_token, Duration::from_secs(2));
    let err = bad_client.user_me().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Auth);
    assert_eq!(err.kind().exit_code(), 3);
    assert!(!format!("{err:?}").contains(bad_token));

    let empty = RceClient::new(Secret::new("   "), ClientOptions::default()).unwrap_err();
    assert_eq!(empty.kind(), ErrorKind::Auth);
}

#[tokio::test]
async fn devices_crud_and_not_found() {
    let standin = RceStandIn::start().await;
    let client = make_client(&standin.base_url(), standin.token(), Duration::from_secs(2));

    let created = client
        .create_device(&DeviceCreate {
            name: "box-1".to_owned(),
            device_type: NewDeviceType::Stb,
            note: Some("initial".to_owned()),
            properties: None,
        })
        .await
        .expect("create");
    assert_eq!(created.name, "box-1");
    assert_eq!(created.note.as_deref(), Some("initial"));

    let updated = client
        .update_device(
            created.id,
            &DeviceUpdate {
                note: Some(None),
                ..DeviceUpdate::default()
            },
        )
        .await
        .expect("update");
    assert_eq!(updated.note, None);

    let fetched = client.device(created.id).await.expect("get device");
    assert_eq!(fetched.id, created.id);
    assert_eq!(fetched.note, None);

    let list = client.list_devices().await.expect("list");
    assert_eq!(list.len(), 1);
    let list_req = standin
        .requests()
        .into_iter()
        .find(|r| r.method == "GET" && r.path == "/api/v1/devices")
        .expect("list request recorded");
    assert_eq!(list_req.query.as_deref(), Some("items=0"));

    let missing = client.device(DeviceId(9999)).await.unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotFound);
    assert_eq!(standin.request_count("GET", "/api/v1/devices/9999"), 1);
}

#[tokio::test]
async fn retry_rules() {
    let standin = RceStandIn::start().await;
    let client = make_client(&standin.base_url(), standin.token(), Duration::from_secs(2));

    // One 503 then success -> 2 requests.
    standin.fail_next(
        "GET",
        "/api/v1/user/me",
        503,
        json!({ "detail": "busy" }),
        1,
    );
    let _ = client.user_me().await.expect("recovered after retry");
    assert_eq!(standin.request_count("GET", "/api/v1/user/me"), 2);

    // Two 503s -> Unavailable with 2 requests (no third).
    standin.fail_next(
        "GET",
        "/api/v1/usage/trial-status",
        503,
        json!({ "detail": "down" }),
        2,
    );
    let err = client.trial_status().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
    assert_eq!(
        standin.request_count("GET", "/api/v1/usage/trial-status"),
        2
    );

    // Timeout on GET retries once and succeeds.
    let fast_client = make_client(
        &standin.base_url(),
        standin.token(),
        Duration::from_millis(400),
    );
    standin.delay_next("GET", "/api/v1/devices", Duration::from_millis(1500), 1);
    let _ = fast_client
        .list_devices()
        .await
        .expect("retried after timeout");
    assert_eq!(standin.request_count("GET", "/api/v1/devices"), 2);

    // POST does not retry on 503.
    standin.fail_next(
        "POST",
        "/api/v1/devices",
        503,
        json!({ "detail": "down" }),
        1,
    );
    let post_err = client
        .create_device(&DeviceCreate {
            name: "no-retry".to_owned(),
            device_type: NewDeviceType::Tv,
            note: None,
            properties: None,
        })
        .await
        .unwrap_err();
    assert_eq!(post_err.kind(), ErrorKind::Unavailable);
    assert_eq!(standin.request_count("POST", "/api/v1/devices"), 1);
}

#[tokio::test]
async fn status_map_and_redirects() {
    let standin = RceStandIn::start().await;
    let client = make_client(&standin.base_url(), standin.token(), Duration::from_secs(2));

    standin.fail_next(
        "GET",
        "/api/v1/user/me",
        409,
        json!({ "detail": "busy" }),
        1,
    );
    assert_eq!(client.user_me().await.unwrap_err().kind(), ErrorKind::Busy);

    standin.fail_next(
        "GET",
        "/api/v1/user/me",
        402,
        json!({ "detail": { "code": "trial_exhausted", "message": "x" } }),
        1,
    );
    let err402 = client.user_me().await.unwrap_err();
    assert_eq!(err402.kind(), ErrorKind::AccountLimit);
    assert_eq!(err402.api_code(), Some("trial_exhausted"));

    standin.fail_next(
        "GET",
        "/api/v1/user/me",
        429,
        json!({ "detail": "limit" }),
        1,
    );
    assert_eq!(
        client.user_me().await.unwrap_err().kind(),
        ErrorKind::AccountLimit
    );

    // Same-origin redirect is followed.
    standin.redirect_next(
        "GET",
        "/api/v1/user/me",
        &format!("{}/api/v1/user/me", standin.base_url()),
        1,
    );
    let _ = client
        .user_me()
        .await
        .expect("same-origin redirect followed");

    // Cross-origin redirect is refused and target sees zero requests.
    let other = RceStandIn::start().await;
    standin.redirect_next(
        "GET",
        "/api/v1/user/me",
        &format!("{}/api/v1/user/me", other.base_url()),
        1,
    );
    let redir_err = client.user_me().await.unwrap_err();
    assert_eq!(redir_err.kind(), ErrorKind::UntrustedHost);
    assert!(other.requests().is_empty());
}

#[tokio::test]
async fn firmware_and_usage_queries() {
    let standin = RceStandIn::start().await;
    let client = make_client(&standin.base_url(), standin.token(), Duration::from_secs(2));

    let tv = client
        .firmware_versions(Some(DeviceType::Tv))
        .await
        .expect("firmware");
    assert_eq!(tv.len(), 1);
    assert_eq!(tv[0].firmware_version_id.0, "fw-4");

    let query = UsageQuery {
        start: "2026-01-01T00:00:00Z".to_owned(),
        end: "2026-01-02T00:00:00Z".to_owned(),
        interval: UsageInterval::Day,
    };
    let usage = client.usage_user(&query).await.expect("usage");
    assert_eq!(usage.interval, "24h");
    let req = standin
        .requests()
        .into_iter()
        .find(|r| r.path == "/api/v1/usage/user")
        .expect("usage request");
    let q = req.query.as_deref().unwrap_or("");
    assert!(q.contains("start="));
    assert!(q.contains("end="));
    assert!(q.contains("interval=24h"));

    let owner = client.usage_owner(&query).await.expect("owner usage");
    assert_eq!(owner.org_email, "owner@example.com");
}

/// A small HTTP server that closes the first `close_first` connections after it reads
/// the request head, and then answers each request with `200` and the JSON `[]`.
/// It returns the base URL and a counter of the request heads that it read.
fn closing_server(close_first: usize) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{Read as _, Write as _};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let heads = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&heads);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut head = Vec::new();
            let mut buf = [0_u8; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(&buf[..n]),
                }
            }
            let seen = counter.fetch_add(1, Ordering::SeqCst);
            if seen < close_first {
                drop(stream);
                continue;
            }
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n[]",
            );
        }
    });
    (base, heads)
}

#[tokio::test]
async fn get_retries_once_after_a_closed_connection() {
    use std::sync::atomic::Ordering;

    // One closed connection, then an answer -> the read succeeds after 2 request heads.
    let (base, heads) = closing_server(1);
    let client = make_client(&base, "test-token", Duration::from_secs(2));
    let devices = client.list_devices().await.expect("recovered after retry");
    assert!(devices.is_empty());
    assert_eq!(heads.load(Ordering::SeqCst), 2);

    // Two closed connections -> Unavailable after 2 request heads (no third).
    let (base, heads) = closing_server(2);
    let client = make_client(&base, "test-token", Duration::from_secs(2));
    let err = client.list_devices().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
    assert_eq!(heads.load(Ordering::SeqCst), 2);

    // A POST gets no second try after a closed connection.
    let (base, heads) = closing_server(1);
    let client = make_client(&base, "test-token", Duration::from_secs(2));
    let err = client
        .create_device(&DeviceCreate {
            name: "no-retry".to_owned(),
            device_type: NewDeviceType::Tv,
            note: None,
            properties: None,
        })
        .await
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Unavailable);
    assert_eq!(heads.load(Ordering::SeqCst), 1);
}
