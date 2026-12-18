//! Server-sent event stream handler for `GET /v1/events`.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::Stream;
use futures_util::stream;
use rv_engine::{CancellationToken, CloseOptions, SessionEvent};
use serde::Deserialize;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;

use crate::error::ApiQuery;
use crate::server::ApiState;

const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EventsQuery {
    #[serde(default = "default_logs")]
    logs: bool,
}

fn default_logs() -> bool {
    true
}

struct StreamState {
    pending: VecDeque<Event>,
    rx: broadcast::Receiver<SessionEvent>,
    shutdown: CancellationToken,
    include_logs: bool,
    done: bool,
}

pub(crate) async fn events(
    State(state): State<ApiState>,
    ApiQuery(query): ApiQuery<EventsQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // Subscribe before the status read so no event is lost in between.
    let rx = state.session.subscribe();
    let view = state.session.status();
    let ended = view.state.is_end();

    let mut pending = VecDeque::new();
    pending.push_back(encode_session_event(&SessionEvent::State {
        state: view.state,
    }));
    pending.push_back(encode_session_event(&SessionEvent::Video {
        video: view.video,
    }));
    if ended && let Ok(outcome) = state.session.close(CloseOptions::default()).await {
        pending.push_back(encode_session_event(&SessionEvent::Closed { outcome }));
    }

    let initial = StreamState {
        pending,
        rx,
        shutdown: state.shutdown,
        include_logs: query.logs,
        done: ended,
    };

    let event_stream = stream::unfold(initial, |mut st| async move {
        loop {
            if let Some(event) = st.pending.pop_front() {
                return Some((Ok(event), st));
            }
            if st.done {
                return None;
            }
            let received = tokio::select! {
                () = st.shutdown.cancelled() => return None,
                item = st.rx.recv() => item,
            };
            match received {
                Ok(event) => {
                    if !st.include_logs && matches!(event, SessionEvent::Log { .. }) {
                        continue;
                    }
                    if matches!(event, SessionEvent::Closed { .. }) {
                        st.done = true;
                    }
                    return Some((Ok(encode_session_event(&event)), st));
                }
                Err(RecvError::Lagged(missed)) => {
                    let data = format!(r#"{{"event":"lagged","missed":{missed}}}"#);
                    let sse = Event::default().event("lagged").data(data);
                    return Some((Ok(sse), st));
                }
                Err(RecvError::Closed) => return None,
            }
        }
    });

    Sse::new(event_stream).keep_alive(
        KeepAlive::new()
            .interval(KEEP_ALIVE_INTERVAL)
            .text("keep-alive"),
    )
}

fn encode_session_event(event: &SessionEvent) -> Event {
    let tag = match event {
        SessionEvent::State { .. } => "state",
        SessionEvent::Video { .. } => "video",
        SessionEvent::Notice { .. } => "notice",
        SessionEvent::Action { .. } => "action",
        SessionEvent::Log { .. } => "log",
        SessionEvent::Closed { .. } => "closed",
    };
    let data = serde_json::to_string(event).unwrap_or_else(|_| String::from("{}"));
    Event::default().event(tag).data(data)
}
