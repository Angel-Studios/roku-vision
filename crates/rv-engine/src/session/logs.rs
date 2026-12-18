//! Background log reader tasks that feed session log buffers and events.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::control::Control;
use crate::logs::LogSource;
use crate::session::clock::Clock;
use crate::session::logbuf::LogBuffer;
use crate::session::options::SessionTimers;
use crate::session::rules;
use crate::session::view::SessionEvent;

pub(crate) type LogBuffers = Arc<Mutex<HashMap<LogSource, LogBuffer>>>;

pub(crate) struct LogReaderConfig {
    pub(crate) source: LogSource,
    pub(crate) control: Control,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) timers: SessionTimers,
    pub(crate) buffers: LogBuffers,
    pub(crate) events_tx: broadcast::Sender<SessionEvent>,
    pub(crate) cancel: CancellationToken,
    pub(crate) first_open_tx: watch::Sender<usize>,
}

/// Read lines from one [`LogSource`] until `cancel` fires, and retry on close or error.
pub(crate) async fn run(config: LogReaderConfig) {
    let mut attempt: u32 = 1;
    let mut from_start = config.source == LogSource::Firmware;
    let mut signaled_first_open = false;

    loop {
        if config.cancel.is_cancelled() {
            return;
        }

        let open_result = tokio::select! {
            biased;
            () = config.cancel.cancelled() => return,
            res = config.control.logs(config.source, from_start) => res,
        };
        from_start = false;

        let mut stream = match open_result {
            Ok(stream) => {
                set_connected(&config.buffers, config.source, true);
                if !signaled_first_open {
                    signaled_first_open = true;
                    config.first_open_tx.send_modify(|count| *count += 1);
                }
                stream
            }
            Err(_) => {
                set_connected(&config.buffers, config.source, false);
                if !signaled_first_open {
                    signaled_first_open = true;
                    config.first_open_tx.send_modify(|count| *count += 1);
                }
                if !wait_retry(&config, attempt).await {
                    return;
                }
                attempt = attempt.saturating_add(1);
                continue;
            }
        };

        loop {
            let next = tokio::select! {
                biased;
                () = config.cancel.cancelled() => {
                    set_connected(&config.buffers, config.source, false);
                    stream.close().await;
                    return;
                }
                item = stream.next_line() => item,
            };

            match next {
                Some(Ok(line)) => {
                    if let Some(cursor) =
                        push_line(&config.buffers, config.source, line.text.clone())
                    {
                        let _ = config.events_tx.send(SessionEvent::Log {
                            source: config.source,
                            cursor,
                            text: line.text,
                        });
                    }
                    attempt = 1;
                }
                Some(Err(_)) | None => {
                    set_connected(&config.buffers, config.source, false);
                    stream.close().await;
                    break;
                }
            }
        }

        if config.cancel.is_cancelled() {
            return;
        }
        if !wait_retry(&config, attempt).await {
            return;
        }
        attempt = attempt.saturating_add(1);
    }
}

async fn wait_retry(config: &LogReaderConfig, attempt: u32) -> bool {
    let delay = rules::retry_delay(attempt, config.timers.retry_first, config.timers.retry_max);
    let deadline = config.clock.now() + delay;
    tokio::select! {
        biased;
        () = config.cancel.cancelled() => false,
        () = config.clock.sleep_until(deadline) => !config.cancel.is_cancelled(),
    }
}

fn set_connected(buffers: &LogBuffers, source: LogSource, connected: bool) {
    let mut guard = buffers.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(buf) = guard.get_mut(&source) {
        buf.set_connected(connected);
    }
}

fn push_line(buffers: &LogBuffers, source: LogSource, text: String) -> Option<u64> {
    let mut guard = buffers.lock().unwrap_or_else(|err| err.into_inner());
    guard.get_mut(&source).map(|buf| buf.push(text))
}
