//! Server-sent event parser and typed event stream.

use std::collections::VecDeque;
use std::fmt;

use rv_engine::{Error, ErrorKind, Result, SessionEvent};
use serde::Deserialize;

/// One event yielded by [`EventStream`].
#[derive(Debug, Clone, PartialEq)]
pub enum ApiEvent {
    /// A session lifecycle, video, notice, action, log, or close event.
    Session(SessionEvent),
    /// The broadcast receiver missed `missed` events because it lagged.
    Lagged {
        /// Number of skipped events.
        missed: u64,
    },
}

/// One raw server-sent event emitted by [`SseParser`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawEvent {
    pub(crate) event: Option<String>,
    pub(crate) data: String,
}

/// Incremental parser for `text/event-stream` byte chunks.
#[derive(Debug, Default)]
pub(crate) struct SseParser {
    buffer: Vec<u8>,
    event: Option<String>,
    data_lines: Vec<String>,
}

impl SseParser {
    /// Create an empty SSE parser.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Feed a chunk of bytes and return each completed raw event.
    pub(crate) fn push(&mut self, chunk: &[u8]) -> Vec<RawEvent> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.buffer.iter().position(|&byte| byte == b'\n') {
            let mut line_bytes: Vec<u8> = self.buffer.drain(..=pos).collect();
            line_bytes.pop(); // Remove '\n'.
            if line_bytes.last() == Some(&b'\r') {
                line_bytes.pop();
            }
            let line = String::from_utf8_lossy(&line_bytes);
            if line.is_empty() {
                if self.event.is_some() || !self.data_lines.is_empty() {
                    events.push(RawEvent {
                        event: self.event.take(),
                        data: std::mem::take(&mut self.data_lines).join("\n"),
                    });
                }
            } else if line.starts_with(':') {
                // Ignore comment and keep-alive lines.
            } else if let Some(value) = line.strip_prefix("event:") {
                self.event = Some(value.strip_prefix(' ').unwrap_or(value).to_owned());
            } else if let Some(value) = line.strip_prefix("data:") {
                self.data_lines
                    .push(value.strip_prefix(' ').unwrap_or(value).to_owned());
            }
        }
        events
    }
}

#[derive(Deserialize)]
struct LaggedPayload {
    missed: u64,
}

pub(crate) fn parse_raw_event(raw: RawEvent) -> Result<ApiEvent> {
    if raw.event.as_deref() == Some("lagged") {
        let payload: LaggedPayload = serde_json::from_str(&raw.data).map_err(|err| {
            Error::new(ErrorKind::Failed, format!("cannot parse SSE event: {err}"))
        })?;
        return Ok(ApiEvent::Lagged {
            missed: payload.missed,
        });
    }
    let session_event: SessionEvent = serde_json::from_str(&raw.data)
        .map_err(|err| Error::new(ErrorKind::Failed, format!("cannot parse SSE event: {err}")))?;
    Ok(ApiEvent::Session(session_event))
}

/// Async stream of [`ApiEvent`] values read from `GET /v1/events`.
pub struct EventStream {
    response: reqwest::Response,
    parser: SseParser,
    pending: VecDeque<RawEvent>,
    url: String,
    done: bool,
}

impl fmt::Debug for EventStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventStream")
            .field("url", &self.url)
            .finish()
    }
}

impl EventStream {
    pub(crate) fn new(response: reqwest::Response, url: String) -> Self {
        Self {
            response,
            parser: SseParser::new(),
            pending: VecDeque::new(),
            url,
            done: false,
        }
    }

    /// Read the next event, or return `None` after `closed` or at the end of the body.
    pub async fn next(&mut self) -> Option<Result<ApiEvent>> {
        loop {
            if self.done {
                return None;
            }
            if let Some(raw) = self.pending.pop_front() {
                match parse_raw_event(raw) {
                    Ok(event) => {
                        if matches!(event, ApiEvent::Session(SessionEvent::Closed { .. })) {
                            self.done = true;
                        }
                        return Some(Ok(event));
                    }
                    Err(err) => return Some(Err(err)),
                }
            }
            match self.response.chunk().await {
                Ok(Some(chunk)) => {
                    self.pending.extend(self.parser.push(&chunk));
                }
                Ok(None) => {
                    self.done = true;
                    return None;
                }
                Err(err) => {
                    self.done = true;
                    let mapped = if err.is_timeout() {
                        Error::new(
                            ErrorKind::TimeLimit,
                            format!("the event stream at {} reached its time limit", self.url),
                        )
                    } else {
                        Error::new(
                            ErrorKind::Unavailable,
                            format!("the session host at {} does not answer", self.url),
                        )
                    };
                    return Some(Err(mapped));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rv_engine::{CloseOutcome, CloseReason, ErrorKind, SessionEvent, SessionState};

    use super::{ApiEvent, RawEvent, SseParser, parse_raw_event};

    #[test]
    fn parses_single_event() {
        let mut parser = SseParser::new();
        let events = parser
            .push(b"event: state\ndata: {\"event\":\"state\",\"state\":{\"state\":\"ready\"}}\n\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event.as_deref(), Some("state"));
        let parsed = parse_raw_event(events[0].clone()).expect("parse state");
        assert_eq!(
            parsed,
            ApiEvent::Session(SessionEvent::State {
                state: SessionState::Ready
            })
        );
    }

    #[test]
    fn joins_multiple_data_lines_with_newline() {
        let mut parser = SseParser::new();
        let events = parser.push(b"event: state\ndata: line1\ndata: line2\n\n");
        assert_eq!(
            events,
            vec![RawEvent {
                event: Some(String::from("state")),
                data: String::from("line1\nline2"),
            }]
        );
    }

    #[test]
    fn ignores_comment_lines() {
        let mut parser = SseParser::new();
        let events =
            parser.push(b": keep-alive\n\n: another\nevent: lagged\ndata: {\"missed\":3}\n\n");
        assert_eq!(events.len(), 1);
        let parsed = parse_raw_event(events[0].clone()).expect("parse lagged");
        assert_eq!(parsed, ApiEvent::Lagged { missed: 3 });
    }

    #[test]
    fn parses_event_split_across_two_chunks() {
        let mut parser = SseParser::new();
        assert!(parser.push(b"event: lag").is_empty());
        assert!(parser.push(b"ged\ndata: {\"mis").is_empty());
        let events = parser.push(b"sed\":7}\n\n");
        assert_eq!(events.len(), 1);
        let parsed = parse_raw_event(events[0].clone()).expect("parse lagged");
        assert_eq!(parsed, ApiEvent::Lagged { missed: 7 });
    }

    #[test]
    fn recognizes_closed_event() {
        let outcome = CloseOutcome {
            device_id: 1,
            run_id: None,
            class: None,
            reason: CloseReason::KeepRunning,
            stop_sent: false,
            shutdown: false,
            proof: None,
            notices: Vec::new(),
        };
        let json = serde_json::to_string(&SessionEvent::Closed {
            outcome: outcome.clone(),
        })
        .expect("serialize closed");
        let raw = format!("event: closed\ndata: {json}\n\n");
        let mut parser = SseParser::new();
        let events = parser.push(raw.as_bytes());
        assert_eq!(events.len(), 1);
        let parsed = parse_raw_event(events[0].clone()).expect("parse closed");
        assert_eq!(parsed, ApiEvent::Session(SessionEvent::Closed { outcome }));
    }

    #[test]
    fn invalid_json_gives_failed_error() {
        let raw = RawEvent {
            event: Some(String::from("state")),
            data: String::from("{not json"),
        };
        let err = parse_raw_event(raw).expect_err("invalid json fails");
        assert_eq!(err.kind(), ErrorKind::Failed);
    }
}
