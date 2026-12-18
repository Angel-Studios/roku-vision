//! Integration tests for the `Host`, `Origin`, bearer token, and fallback checks.
#![forbid(unsafe_code)]

mod common;

use common::{TEST_LIMIT, TestHost};
use rv_api::{ErrorEnvelope, HealthView};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

async fn assert_refusal(
    response: reqwest::Response,
    expected_status: u16,
    expected_kind: &str,
    expected_message: &str,
    secret_values: &[&str],
) {
    assert_eq!(response.status().as_u16(), expected_status);
    let body = response.text().await.expect("response body");
    for secret in secret_values {
        assert!(
            !body.contains(secret),
            "refusal body leaked secret text: {body}"
        );
    }
    let envelope: ErrorEnvelope = serde_json::from_str(&body).expect("parse error envelope");
    assert_eq!(envelope.error.kind, expected_kind);
    assert_eq!(envelope.error.message, expected_message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guard_checks_host_origin_and_token() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;
        let port = host.server.local_addr().port();
        let token = host.token.expose().to_owned();
        let wrong_token = "0".repeat(64);
        let secrets = [token.as_str(), wrong_token.as_str()];

        // Health with no token succeeds.
        let resp = host
            .client
            .get(host.url("/v1/health"))
            .send()
            .await
            .expect("health request");
        assert_eq!(resp.status().as_u16(), 200);
        let health: HealthView = resp.json().await.expect("parse health");
        assert_eq!(health.status, "ok");
        assert_eq!(health.pid, std::process::id());
        assert_eq!(health.version, "0.0.0-test");

        // Protected route without a token, with a wrong token, and with Basic fails with 401.
        let resp = host
            .client
            .get(host.url("/v1/openapi.json"))
            .send()
            .await
            .expect("no token request");
        assert_refusal(
            resp,
            401,
            "auth",
            "the API token is missing or not valid",
            &secrets,
        )
        .await;

        let resp = host
            .client
            .get(host.url("/v1/openapi.json"))
            .header("authorization", format!("Bearer {wrong_token}"))
            .send()
            .await
            .expect("wrong token request");
        assert_refusal(
            resp,
            401,
            "auth",
            "the API token is missing or not valid",
            &secrets,
        )
        .await;

        let resp = host
            .client
            .get(host.url("/v1/openapi.json"))
            .header("authorization", "Basic dXNlcjpwYXNz")
            .send()
            .await
            .expect("basic auth request");
        assert_refusal(
            resp,
            401,
            "auth",
            "the API token is missing or not valid",
            &secrets,
        )
        .await;

        // Wrong Host header and wrong port fail with 403.
        let resp = host
            .client
            .get(host.url("/v1/openapi.json"))
            .header("host", format!("evil.example:{port}"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("evil host request");
        assert_refusal(
            resp,
            403,
            "refused",
            "the Host header is not permitted",
            &secrets,
        )
        .await;

        let wrong_port = if port == u16::MAX { port - 1 } else { port + 1 };
        let resp = host
            .client
            .get(host.url("/v1/health"))
            .header("host", format!("127.0.0.1:{wrong_port}"))
            .send()
            .await
            .expect("wrong port request");
        assert_refusal(
            resp,
            403,
            "refused",
            "the Host header is not permitted",
            &secrets,
        )
        .await;

        // An absent Host header on HTTP/1.0 fails with 403.
        let mut stream = TcpStream::connect(host.server.local_addr())
            .await
            .expect("connect raw");
        stream
            .write_all(b"GET /v1/health HTTP/1.0\r\n\r\n")
            .await
            .expect("write raw request");
        let mut raw = String::new();
        stream
            .read_to_string(&mut raw)
            .await
            .expect("read raw response");
        let status_line = raw.lines().next().expect("status line");
        assert!(
            status_line.contains(" 403 "),
            "expected 403 status line, got: {status_line}"
        );
        assert!(!raw.contains(&token));

        // Origin header fails with 403, also with the correct token and on health.
        for origin in ["http://evil.example", "null"] {
            let resp = host
                .client
                .get(host.url("/v1/openapi.json"))
                .header("authorization", host.bearer())
                .header("origin", origin)
                .send()
                .await
                .expect("origin on protected");
            assert_refusal(
                resp,
                403,
                "refused",
                "a request with an Origin header is refused",
                &secrets,
            )
            .await;

            let resp = host
                .client
                .get(host.url("/v1/health"))
                .header("origin", origin)
                .send()
                .await
                .expect("origin on health");
            assert_refusal(
                resp,
                403,
                "refused",
                "a request with an Origin header is refused",
                &secrets,
            )
            .await;
        }

        // localhost:<port> (any ASCII letter case) and [::1]:<port> succeed.
        for valid_host in [
            format!("localhost:{port}"),
            format!("LOCALHOST:{port}"),
            format!("[::1]:{port}"),
        ] {
            let resp = host
                .client
                .get(host.url("/v1/health"))
                .header("host", &valid_host)
                .send()
                .await
                .expect("valid host request");
            assert_eq!(resp.status().as_u16(), 200, "host: {valid_host}");
        }

        // Unknown route and wrong method return the JSON error envelope.
        let resp = host
            .client
            .get(host.url("/v1/does-not-exist"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("not found request");
        assert_refusal(resp, 404, "not_found", "no route for this path", &secrets).await;

        let resp = host
            .client
            .post(host.url("/v1/health"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("method not allowed request");
        assert_refusal(
            resp,
            405,
            "usage",
            "the method is not permitted for this path",
            &secrets,
        )
        .await;

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}
