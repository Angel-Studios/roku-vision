//! Integration tests for `screenshot`, `wait_stable`, and input tools with `still`.
#![forbid(unsafe_code)]

mod common;

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use common::{HostConfig, McpFixture, TEST_LIMIT, error_kind, structured};
use rmcp::model::{CallToolResult, ImageContent};
use rv_engine::{VideoState, WaitFor};
use serde_json::json;
use tokio::time::timeout;

async fn start_media_fixture() -> McpFixture {
    let mut fx = McpFixture::start().await;
    let mut config = HostConfig::for_device(fx.device_id, "box-1");
    config.enable_media = true;
    let idx = fx.add_host(config).await;
    let outcome = fx.hosts[idx]
        .session
        .wait(WaitFor::VideoLive, Some(Duration::from_secs(20)))
        .await
        .expect("wait video live");
    assert!(matches!(outcome.video, VideoState::Live { .. }));
    fx
}

fn image_block(result: &CallToolResult) -> &ImageContent {
    let images: Vec<&ImageContent> = result
        .content
        .iter()
        .filter_map(|block| block.as_image())
        .collect();
    assert_eq!(images.len(), 1, "expected exactly one image block");
    images[0]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn screenshot_formats_sizes_and_validation() {
    timeout(TEST_LIMIT, async {
        let fx = start_media_fixture().await;

        let default_res = fx.call("screenshot", json!({})).await;
        assert_eq!(default_res.is_error, Some(false));
        let default_img = image_block(&default_res);
        assert_eq!(default_img.mime_type, "image/jpeg");
        let jpeg_bytes = BASE64_STANDARD
            .decode(&default_img.data)
            .expect("decode jpeg base64");
        assert!(!jpeg_bytes.is_empty());
        let default_body = structured(&default_res);
        assert_eq!(default_body["still"]["image"]["width"], 960);

        let full_res = fx.call("screenshot", json!({ "full_size": true })).await;
        assert_eq!(full_res.is_error, Some(false));
        let full_width = structured(&full_res)["still"]["image"]["width"]
            .as_u64()
            .expect("full width");
        assert!(full_width > 960, "expected width > 960, got {full_width}");

        let png_res = fx.call("screenshot", json!({ "format": "png" })).await;
        assert_eq!(png_res.is_error, Some(false));
        let png_img = image_block(&png_res);
        assert_eq!(png_img.mime_type, "image/png");
        let png_bytes = BASE64_STANDARD
            .decode(&png_img.data)
            .expect("decode png base64");
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        let small_res = fx.call("screenshot", json!({ "width": 640 })).await;
        assert_eq!(small_res.is_error, Some(false));
        assert_eq!(structured(&small_res)["still"]["image"]["width"], 640);

        let conflict = fx
            .call("screenshot", json!({ "width": 640, "full_size": true }))
            .await;
        assert_eq!(error_kind(&conflict), "usage");

        let too_small = fx.call("screenshot", json!({ "width": 8 })).await;
        assert_eq!(error_kind(&too_small), "usage");

        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn press_and_type_text_with_still_return_image() {
    timeout(TEST_LIMIT, async {
        let fx = start_media_fixture().await;

        let pressed = fx
            .call(
                "press",
                json!({ "keys": ["Home"], "still": true, "quiet_ms": 100, "timeout_ms": 5000 }),
            )
            .await;
        assert_eq!(pressed.is_error, Some(false));
        let pressed_body = structured(&pressed);
        assert!(pressed_body["outcome"].is_object());
        assert!(pressed_body["stable"].is_boolean());
        assert!(pressed_body["still"].is_object());
        let _ = image_block(&pressed);

        let typed = fx
            .call(
                "type_text",
                json!({ "text": "a", "still": true, "quiet_ms": 100, "timeout_ms": 5000 }),
            )
            .await;
        assert_eq!(typed.is_error, Some(false));
        let typed_body = structured(&typed);
        assert!(typed_body["outcome"].is_object());
        assert!(typed_body["stable"].is_boolean());
        let _ = image_block(&typed);

        fx.finish().await;
    })
    .await
    .expect("test time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wait_stable_handles_default_timeout_and_still() {
    timeout(TEST_LIMIT, async {
        let fx = start_media_fixture().await;

        let default_res = fx.call("wait_stable", json!({})).await;
        assert_eq!(default_res.is_error, Some(false));
        assert!(structured(&default_res)["stable"].is_boolean());

        let short_res = fx.call("wait_stable", json!({ "timeout_ms": 1 })).await;
        assert_eq!(short_res.is_error, Some(false));
        let short_body = structured(&short_res);
        assert_eq!(short_body["stable"], false);
        assert!(short_body.get("wait").is_none());

        let with_still = fx
            .call("wait_stable", json!({ "timeout_ms": 1, "still": true }))
            .await;
        assert_eq!(with_still.is_error, Some(false));
        let body = structured(&with_still);
        assert_eq!(body["stable"], false);
        assert!(body["still"].is_object());
        let _ = image_block(&with_still);

        fx.finish().await;
    })
    .await
    .expect("test time limit");
}
