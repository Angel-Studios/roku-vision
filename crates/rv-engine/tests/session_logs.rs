//! Integration tests for session log buffers, readers, reconnects, and log events.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, Clock, CloseOptions, Endpoints, ErrorKind, LogSource, ManualClock,
    ProtectList, Secret, Session, SessionEvent, SessionOptions, StateName, StopChoice,
    VideoOptions, WaitFor,
};
use rv_testkit::rce::RceStandIn;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio::time::timeout;
use url::Url;

const TEST_LIMIT: Duration = Duration::from_secs(60);

fn base_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn build_account(standin: &RceStandIn, journal_path: PathBuf) -> Arc<Account> {
    let url = Url::parse(&standin.base_url()).expect("stand-in URL");
    let options = AccountOptions {
        endpoints: Endpoints::test_server(url),
        profile: String::from("default"),
        protect: ProtectList::default(),
        default_max_runtime: DEFAULT_MAX_RUNTIME,
        journal_path,
        request_timeout: Duration::from_secs(5),
        poll_interval: Duration::from_millis(20),
        start_run_wait: START_RUN_WAIT,
        record_dir: None,
    };
    Arc::new(Account::new(Secret::new(standin.token()), options).expect("create account"))
}

fn log_options(device: &str, sources: Vec<LogSource>) -> SessionOptions {
    SessionOptions {
        device: device.to_owned(),
        video: VideoOptions {
            enabled: false,
            ..VideoOptions::default()
        },
        log_sources: sources,
        ..SessionOptions::default()
    }
}

async fn wait_real(mut done: impl FnMut() -> bool) {
    let task = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(10), task)
        .await
        .expect("real-time condition did not become true within 10 s");
}

async fn advance_until(clock: &ManualClock, step: Duration, mut done: impl FnMut() -> bool) {
    let task = async {
        while !done() {
            clock.advance(step);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(10), task)
        .await
        .expect("condition did not become true within 10 s");
}

async fn reach_ready(standin: &RceStandIn, id: i64, session: &Session) {
    wait_real(|| standin.request_count("GET", &format!("/api/v1/devices/{id}/ws")) >= 1).await;
    standin.advance(id);
    standin.set_instance_ready(id, true);
    session
        .wait(WaitFor::State(StateName::Ready), None)
        .await
        .expect("wait ready");
    wait_real(|| session.status().run_id.is_some()).await;
}

/// Receives the events up to and with the log event that has the text `last`. The log
/// reader puts a line in the buffer before it sends the event of that line, so a read with
/// no wait can miss the last event.
async fn events_until_log(
    rx: &mut broadcast::Receiver<SessionEvent>,
    last: &str,
) -> Vec<SessionEvent> {
    let mut out = Vec::new();
    loop {
        let event = timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("no log event in 10 s")
            .expect("event channel");
        let found = matches!(&event, SessionEvent::Log { text, .. } if text == last);
        out.push(event);
        if found {
            return out;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_firmware_lines_with_cursors() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            log_options("box-1", vec![LogSource::Firmware]),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session).await;

        advance_until(&clock, Duration::from_secs(1), || {
            session
                .logs(LogSource::Firmware, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;

        standin.push_firmware_log(id, "first line\n");
        standin.push_firmware_log(id, "second line\n");

        wait_real(|| {
            session
                .logs(LogSource::Firmware, None, 100)
                .is_ok_and(|page| page.lines.iter().any(|entry| entry.text == "second line"))
        })
        .await;

        let page = session
            .logs(LogSource::Firmware, None, 100)
            .expect("full page");
        assert!(page.lines.len() >= 2);
        assert_eq!(page.lines[0].cursor, 1);
        for (index, entry) in page.lines.iter().enumerate() {
            assert_eq!(entry.cursor, (index + 1) as u64);
        }
        let first_idx = page
            .lines
            .iter()
            .position(|entry| entry.text == "first line")
            .expect("first line present");
        let first_cursor = page.lines[first_idx].cursor;
        assert_eq!(page.lines[first_idx + 1].text, "second line");
        assert_eq!(page.lines[first_idx + 1].cursor, first_cursor + 1);
        assert_eq!(page.next_cursor, page.lines.last().expect("last").cursor);
        assert_eq!(page.dropped, 0);

        let after_first = session
            .logs(LogSource::Firmware, Some(first_cursor), 10)
            .expect("after first");
        assert_eq!(after_first.lines.len(), 1);
        assert_eq!(after_first.lines[0].cursor, first_cursor + 1);
        assert_eq!(after_first.lines[0].text, "second line");

        let total = page.lines.len();
        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("close");

        // Logs remain readable after the session closes.
        let after_close = session
            .logs(LogSource::Firmware, None, 100)
            .expect("after close");
        assert_eq!(after_close.lines.len(), total);
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_console_port_data() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            log_options("box-1", vec![LogSource::Brightscript]),
            clock,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session).await;

        wait_real(|| {
            session
                .logs(LogSource::Brightscript, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;

        standin.push_port_data(id, 8085, b"a\r\nb\n");
        wait_real(|| {
            session
                .logs(LogSource::Brightscript, None, 10)
                .is_ok_and(|page| page.lines.iter().any(|entry| entry.text == "b"))
        })
        .await;

        let page = session
            .logs(LogSource::Brightscript, None, 10)
            .expect("page");
        let texts: Vec<&str> = page.lines.iter().map(|entry| entry.text.as_str()).collect();
        assert!(texts.contains(&"a"), "texts: {texts:?}");
        assert!(texts.contains(&"b"), "texts: {texts:?}");

        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("close");
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_unknown_source_gives_usage() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            log_options("box-1", vec![LogSource::Firmware]),
            clock,
        )
        .await
        .expect("open");

        let err = session
            .logs(LogSource::Screensaver, None, 10)
            .expect_err("unread source");
        assert_eq!(err.kind(), ErrorKind::Usage);
        assert_eq!(
            err.message(),
            "the session does not read the screensaver log"
        );

        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("close");
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_reader_opens_again_after_close() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            log_options("box-1", vec![LogSource::Brightscript]),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session).await;

        wait_real(|| {
            session
                .logs(LogSource::Brightscript, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;
        wait_real(|| session.status().runtime_secs.is_some() && clock.sleepers() >= 1).await;
        let sleepers_before = clock.sleepers();

        standin.close_port_sockets(id);
        wait_real(|| {
            session
                .logs(LogSource::Brightscript, None, 10)
                .is_ok_and(|page| !page.connected)
                && clock.sleepers() > sleepers_before
        })
        .await;

        clock.advance(Duration::from_secs(1));
        wait_real(|| {
            session
                .logs(LogSource::Brightscript, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;

        standin.push_port_data(id, 8085, b"after-reconnect\n");
        wait_real(|| {
            session
                .logs(LogSource::Brightscript, None, 100)
                .is_ok_and(|page| {
                    page.lines
                        .iter()
                        .any(|entry| entry.text == "after-reconnect")
                })
        })
        .await;

        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("close");
    })
    .await
    .expect("test limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_events() {
    timeout(TEST_LIMIT, async {
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            log_options("box-1", vec![LogSource::Firmware]),
            clock,
        )
        .await
        .expect("open");
        let mut events = session.subscribe();
        reach_ready(&standin, id, &session).await;

        wait_real(|| {
            session
                .logs(LogSource::Firmware, None, 10)
                .is_ok_and(|page| page.connected)
        })
        .await;

        standin.push_firmware_log(id, "event-one\n");
        standin.push_firmware_log(id, "event-two\n");
        wait_real(|| {
            session
                .logs(LogSource::Firmware, None, 100)
                .is_ok_and(|page| page.lines.iter().any(|entry| entry.text == "event-two"))
        })
        .await;

        let log_events: Vec<(LogSource, u64, String)> = events_until_log(&mut events, "event-two")
            .await
            .into_iter()
            .filter_map(|event| match event {
                SessionEvent::Log {
                    source,
                    cursor,
                    text,
                } => Some((source, cursor, text)),
                _ => None,
            })
            .collect();
        let pos = log_events
            .iter()
            .position(|(_, _, text)| text == "event-one")
            .expect("event-one present");
        let first_cursor = log_events[pos].1;
        assert_eq!(
            log_events[pos..=pos + 1],
            [
                (LogSource::Firmware, first_cursor, String::from("event-one")),
                (
                    LogSource::Firmware,
                    first_cursor + 1,
                    String::from("event-two")
                ),
            ]
        );

        let _ = session
            .close(CloseOptions {
                stop: StopChoice::Keep,
            })
            .await
            .expect("close");
    })
    .await
    .expect("test limit");
}
