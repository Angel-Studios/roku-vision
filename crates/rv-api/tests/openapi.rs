//! Integration tests for `docs/api/openapi.json` and `ROUTES`.
#![forbid(unsafe_code)]

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use common::{TEST_LIMIT, TestHost};
use rv_api::{ErrorEnvelope, ROUTES};
use serde_json::Value;
use tokio::time::timeout;

fn openapi_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/openapi.json")
}

fn fill_route_params(template: &str) -> String {
    let mut out = String::new();
    for segment in template.split('/') {
        if !out.is_empty() {
            out.push('/');
        }
        if segment.starts_with("{*") && segment.ends_with('}') {
            out.push_str("query/device-info");
        } else if segment.starts_with('{') && segment.ends_with('}') {
            if segment == "{source}" {
                out.push_str("firmware");
            } else {
                out.push('1');
            }
        } else {
            out.push_str(segment);
        }
    }
    if template.starts_with('/') && !out.starts_with('/') {
        format!("/{out}")
    } else {
        out
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openapi_route_serves_repository_file() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;
        let expected = fs::read(openapi_path()).expect("read openapi.json");

        let resp = host
            .client
            .get(host.url("/v1/openapi.json"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("openapi request");
        assert_eq!(resp.status().as_u16(), 200);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let body = resp.bytes().await.expect("read body");
        assert_eq!(body.as_ref(), expected.as_slice());

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[test]
fn openapi_has_each_route() {
    let text = fs::read_to_string(openapi_path()).expect("read openapi.json");
    let doc: Value = serde_json::from_str(&text).expect("parse openapi.json");
    let paths = doc
        .get("paths")
        .and_then(Value::as_object)
        .expect("paths object");

    let mut from_doc = BTreeSet::new();
    for (path, item) in paths {
        let methods = item.as_object().expect("path item object");
        for method in methods.keys() {
            from_doc.insert((method.to_ascii_uppercase(), path.clone()));
        }
    }

    let from_routes: BTreeSet<(String, String)> = ROUTES
        .iter()
        .map(|(method, path)| ((*method).to_owned(), (*path).to_owned()))
        .collect();

    assert_eq!(from_doc, from_routes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn router_answers_each_route() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;

        for (method, template) in ROUTES {
            let path = fill_route_params(template);
            let http_method = reqwest::Method::from_bytes(method.as_bytes()).expect("method");
            let resp = host
                .client
                .request(http_method, host.url(&path))
                .header("authorization", host.bearer())
                .send()
                .await
                .expect("route request");
            let status = resp.status().as_u16();
            assert_ne!(status, 405, "route {method} {template} gave 405");
            if status == 404 {
                let body = resp.text().await.expect("body");
                if let Ok(env) = serde_json::from_str::<ErrorEnvelope>(&body) {
                    assert!(
                        !(env.error.kind == "not_found"
                            && env.error.message == "no route for this path"),
                        "route {method} {template} hit the unknown route fallback"
                    );
                }
            }
        }

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[test]
fn openapi_is_valid_json() {
    let text = fs::read_to_string(openapi_path()).expect("read openapi.json");
    assert!(text.ends_with('\n'));
    let doc: Value = serde_json::from_str(&text).expect("parse openapi.json");
    assert_eq!(doc.get("openapi").and_then(Value::as_str), Some("3.1.0"));

    let paths = doc
        .get("paths")
        .and_then(Value::as_object)
        .expect("paths object");
    for (path, item) in paths {
        let methods = item.as_object().expect("path item object");
        for (method, operation) in methods {
            assert!(
                operation.get("responses").is_some(),
                "operation {method} {path} has no responses"
            );
        }
    }
}
