//! Integration tests for `GET /v1/session/screenshot` and `POST /v1/session/wait`.
#![forbid(unsafe_code)]

mod common;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use common::{TEST_LIMIT, TestHost};
use rv_api::{ErrorEnvelope, StillJson};
use rv_engine::{SessionState, StillFormat, VideoState, WaitOutcome};
use serde_json::json;
use tokio::time::timeout;

fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24, "PNG too short");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "invalid PNG signature");
    let width = u32::from_be_bytes(bytes[16..20].try_into().expect("width bytes"));
    let height = u32::from_be_bytes(bytes[20..24].try_into().expect("height bytes"));
    (width, height)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screenshot_and_wait_routes_with_live_clip() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start_full(true, true, None, |_, _| {}, |_| {}).await;

        // Wait for state ready.
        let resp = host
            .client
            .post(host.url("/v1/session/wait"))
            .header("authorization", host.bearer())
            .json(&json!({"for": "state", "state": "ready", "timeout_ms": 15_000}))
            .send()
            .await
            .expect("wait ready");
        assert_eq!(resp.status().as_u16(), 200);
        let outcome: WaitOutcome = resp.json().await.expect("parse wait ready");
        assert_eq!(outcome.state, SessionState::Ready);

        // Wait for video_live.
        let resp = host
            .client
            .post(host.url("/v1/session/wait"))
            .header("authorization", host.bearer())
            .json(&json!({"for": "video_live", "timeout_ms": 20_000}))
            .send()
            .await
            .expect("wait video_live");
        assert_eq!(resp.status().as_u16(), 200);
        let outcome: WaitOutcome = resp.json().await.expect("parse wait video_live");
        assert!(matches!(outcome.video, VideoState::Live { .. }));

        // Wait for stable picture with the live clip.
        let resp = host
            .client
            .post(host.url("/v1/session/wait"))
            .header("authorization", host.bearer())
            .json(&json!({"for": "stable", "quiet_ms": 200, "timeout_ms": 15_000}))
            .send()
            .await
            .expect("wait stable");
        assert_eq!(resp.status().as_u16(), 200);
        let stable: WaitOutcome = resp.json().await.expect("parse wait stable");
        assert!(stable.frame_sequence.is_some());

        // Screenshot in form image (default PNG, 1280 x 720).
        let resp = host
            .client
            .get(host.url("/v1/session/screenshot"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("screenshot png");
        assert_eq!(resp.status().as_u16(), 200);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("image/png")
        );
        let bytes = resp.bytes().await.expect("png bytes");
        assert_eq!(png_dimensions(&bytes), (1280, 720));

        // Screenshot in form json.
        let resp = host
            .client
            .get(host.url("/v1/session/screenshot?form=json"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("screenshot json");
        assert_eq!(resp.status().as_u16(), 200);
        let still_json: StillJson = resp.json().await.expect("parse still json");
        assert_eq!(still_json.still.format, StillFormat::Png);
        assert_eq!(still_json.still.image.width, 1280);
        assert_eq!(still_json.still.image.height, 720);
        let decoded = BASE64_STANDARD
            .decode(&still_json.image_base64)
            .expect("decode base64");
        assert_eq!(png_dimensions(&decoded), (1280, 720));

        // Screenshot with width 640.
        let resp = host
            .client
            .get(host.url("/v1/session/screenshot?width=640"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("screenshot 640");
        assert_eq!(resp.status().as_u16(), 200);
        let bytes_640 = resp.bytes().await.expect("png 640 bytes");
        let (w, h) = png_dimensions(&bytes_640);
        assert_eq!(w, 640);
        assert!(h > 0);

        // Screenshot JPEG with quality.
        let resp = host
            .client
            .get(host.url("/v1/session/screenshot?format=jpeg&quality=75"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("screenshot jpeg");
        assert_eq!(resp.status().as_u16(), 200);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("image/jpeg")
        );
        let jpeg = resp.bytes().await.expect("jpeg bytes");
        assert!(jpeg.starts_with(&[0xff, 0xd8, 0xff]));

        // Validation errors: quality with png, width below minimum, quality out of range.
        for query in [
            "format=png&quality=80",
            "quality=80",
            "format=jpeg&quality=0",
            "format=jpeg&quality=101",
            "width=8",
        ] {
            let resp = host
                .client
                .get(host.url(&format!("/v1/session/screenshot?{query}")))
                .header("authorization", host.bearer())
                .send()
                .await
                .expect("invalid screenshot");
            assert_eq!(resp.status().as_u16(), 400, "query: {query}");
            let env: ErrorEnvelope = resp.json().await.expect("parse error");
            assert_eq!(env.error.kind, "usage", "query: {query}");
        }

        // Wait validation errors.
        for payload in [
            json!({"for": "state"}),
            json!({"for": "end", "state": "ready"}),
            json!({"for": "video_live", "quiet_ms": 100}),
            json!({"for": "stable", "threshold": 1.5}),
            json!({"for": "end", "timeout_ms": 0}),
            json!({"for": "end", "timeout_ms": 600_001}),
        ] {
            let resp = host
                .client
                .post(host.url("/v1/session/wait"))
                .header("authorization", host.bearer())
                .json(&payload)
                .send()
                .await
                .expect("invalid wait");
            assert_eq!(resp.status().as_u16(), 400, "payload: {payload}");
            let env: ErrorEnvelope = resp.json().await.expect("parse error");
            assert_eq!(env.error.kind, "usage", "payload: {payload}");
        }

        // Wait past its limit gives 504 time_limit.
        let resp = host
            .client
            .post(host.url("/v1/session/wait"))
            .header("authorization", host.bearer())
            .json(&json!({"for": "end", "timeout_ms": 50}))
            .send()
            .await
            .expect("wait timeout");
        assert_eq!(resp.status().as_u16(), 504);
        let env: ErrorEnvelope = resp.json().await.expect("parse timeout error");
        assert_eq!(env.error.kind, "time_limit");

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}
