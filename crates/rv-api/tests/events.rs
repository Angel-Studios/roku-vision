//! Integration tests for `GET /v1/events` (server-sent events).
#![forbid(unsafe_code)]

mod common;

use common::{TEST_LIMIT, TestHost, wait_until};
use rv_engine::{LogSource, SessionEvent};
use serde_json::json;
use tokio::time::timeout;

struct SseReader {
    response: reqwest::Response,
    buffer: String,
}

impl SseReader {
    fn new(response: reqwest::Response) -> Self {
        Self {
            response,
            buffer: String::new(),
        }
    }

    async fn next_event(&mut self) -> Option<(String, String)> {
        loop {
            if let Some(pos) = self.buffer.find("\n\n") {
                let block = self.buffer[..pos].to_owned();
                self.buffer.drain(..pos + 2);
                let mut name = String::new();
                let mut data_lines = Vec::new();
                for line in block.lines() {
                    let line = line.strip_suffix('\r').unwrap_or(line);
                    if line.starts_with(':') || line.is_empty() {
                        continue;
                    }
                    if let Some(val) = line.strip_prefix("event:") {
                        name = val.trim_start().to_owned();
                    } else if let Some(val) = line.strip_prefix("data:") {
                        data_lines.push(val.trim_start().to_owned());
                    }
                }
                if !name.is_empty() || !data_lines.is_empty() {
                    return Some((name, data_lines.join("\n")));
                }
                continue;
            }
            let chunk = self.response.chunk().await.expect("read chunk")?;
            let text = String::from_utf8(chunk.to_vec()).expect("utf8 chunk");
            self.buffer.push_str(&text.replace("\r\n", "\n"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_stream_initial_state_video_and_ends_after_closed() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start().await;
        host.wait_ready().await;

        let resp = host
            .client
            .get(host.url("/v1/events"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("open events");
        assert_eq!(resp.status().as_u16(), 200);
        assert!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|ct| ct.starts_with("text/event-stream"))
        );

        let mut reader = SseReader::new(resp);
        let (first_name, first_data) = reader.next_event().await.expect("first event");
        assert_eq!(first_name, "state");
        assert!(matches!(
            serde_json::from_str::<SessionEvent>(&first_data).expect("parse state"),
            SessionEvent::State { .. }
        ));

        let (second_name, second_data) = reader.next_event().await.expect("second event");
        assert_eq!(second_name, "video");
        assert!(matches!(
            serde_json::from_str::<SessionEvent>(&second_data).expect("parse video"),
            SessionEvent::Video { .. }
        ));

        // Send a key press, then close through the API.
        let key_resp = host
            .client
            .post(host.url("/v1/session/keys"))
            .header("authorization", host.bearer())
            .json(&json!({"action": "press", "keys": ["Home"]}))
            .send()
            .await
            .expect("press key");
        assert_eq!(key_resp.status().as_u16(), 200);

        let close_resp = host
            .client
            .post(host.url("/v1/session/close"))
            .header("authorization", host.bearer())
            .json(&json!({"stop": "default"}))
            .send()
            .await
            .expect("close session");
        assert_eq!(close_resp.status().as_u16(), 200);

        let mut names = Vec::new();
        while let Some((name, _data)) = reader.next_event().await {
            names.push(name);
        }
        assert_eq!(names.last().map(String::as_str), Some("closed"));

        // A new subscriber after close receives state, video, closed, then ends.
        let after_resp = host
            .client
            .get(host.url("/v1/events"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("events after close");
        assert_eq!(after_resp.status().as_u16(), 200);
        let mut after_reader = SseReader::new(after_resp);
        let mut after_names = Vec::new();
        while let Some((name, _data)) = after_reader.next_event().await {
            after_names.push(name);
        }
        assert_eq!(after_names, vec!["state", "video", "closed"]);

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_logs_filter_includes_and_excludes_firmware_lines() {
    timeout(TEST_LIMIT, async {
        let host = TestHost::start_with(
            true,
            |_, _| {},
            |opts| {
                opts.log_sources = vec![LogSource::Firmware];
            },
        )
        .await;
        host.wait_ready().await;
        wait_until(|| {
            host.session
                .logs(LogSource::Firmware, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;

        let with_logs_resp = host
            .client
            .get(host.url("/v1/events?logs=true"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("events logs=true");
        let without_logs_resp = host
            .client
            .get(host.url("/v1/events?logs=false"))
            .header("authorization", host.bearer())
            .send()
            .await
            .expect("events logs=false");

        let mut with_logs = SseReader::new(with_logs_resp);
        let mut without_logs = SseReader::new(without_logs_resp);

        // Drain initial state and video events from both streams.
        assert_eq!(with_logs.next_event().await.expect("s1").0, "state");
        assert_eq!(with_logs.next_event().await.expect("v1").0, "video");
        assert_eq!(without_logs.next_event().await.expect("s2").0, "state");
        assert_eq!(without_logs.next_event().await.expect("v2").0, "video");

        host.standin
            .push_firmware_log(host.device_id, "sse-marker-line\n");
        wait_until(|| {
            host.session
                .logs(LogSource::Firmware, None, 100)
                .is_ok_and(|page| page.lines.iter().any(|e| e.text == "sse-marker-line"))
        })
        .await;

        // Close so both streams finish cleanly.
        let _ = host
            .client
            .post(host.url("/v1/session/close"))
            .header("authorization", host.bearer())
            .json(&json!({"stop": "default"}))
            .send()
            .await
            .expect("close");

        let mut saw_marker = false;
        while let Some((name, data)) = with_logs.next_event().await {
            if name == "log" && data.contains("sse-marker-line") {
                saw_marker = true;
            }
        }
        assert!(saw_marker, "logs=true stream missed the firmware log line");

        while let Some((name, _data)) = without_logs.next_event().await {
            assert_ne!(name, "log", "logs=false stream emitted a log event");
        }

        host.finish().await;
    })
    .await
    .expect("test finished in time");
}
