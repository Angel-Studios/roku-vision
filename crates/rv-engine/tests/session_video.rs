//! Integration tests for session video, retry loop, stills, and video waits.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, Clock, CloseOptions, Endpoints, ErrorKind, ManualClock, ProtectList,
    Secret, Session, SessionEvent, SessionOptions, SessionState, StateName, StillFormat,
    StillOptions, StopChoice, VideoOptions, VideoState, WaitFor, install_crypto_provider,
    parse_key,
};
use rv_testkit::media::live_clip_packets;
use rv_testkit::rce::{MediaStandInConfig, MediaStandInHandle, RceStandIn};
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

async fn start_media_standin() -> (RceStandIn, MediaStandInHandle) {
    install_crypto_provider();
    let standin = RceStandIn::start().await;
    let handle = standin
        .enable_media(MediaStandInConfig {
            clip: live_clip_packets(),
            speed: 1.0,
            repeat: true,
            rtx: true,
            ..Default::default()
        })
        .await;
    (standin, handle)
}

fn video_options(device: &str, enabled: bool) -> SessionOptions {
    SessionOptions {
        device: device.to_owned(),
        video: VideoOptions {
            enabled,
            ..VideoOptions::default()
        },
        log_sources: Vec::new(),
        ..SessionOptions::default()
    }
}

async fn wait_real(mut done: impl FnMut() -> bool) {
    let task = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(20), task)
        .await
        .expect("real-time condition did not become true");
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

async fn wait_first_frame(session: &Session) {
    let mut slot = session.frames().expect("frame slot");
    loop {
        if slot.borrow_and_update().is_some() {
            return;
        }
        slot.changed().await.expect("slot open");
    }
}

/// Receives the events up to and with the first `Live` video event. The status of the
/// session can change before the actor sends the event of that change, so a read with no
/// wait can miss the last event.
async fn events_until_video_live(rx: &mut broadcast::Receiver<SessionEvent>) -> Vec<SessionEvent> {
    let mut out = Vec::new();
    loop {
        let event = timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("no Live video event in 10 s")
            .expect("event channel");
        let live = matches!(
            event,
            SessionEvent::Video {
                video: VideoState::Live { .. }
            }
        );
        out.push(event);
        if live {
            return out;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn video_goes_live_and_gives_frames() {
    timeout(TEST_LIMIT, async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, video_options("box-1", true), clock)
            .await
            .expect("open");
        reach_ready(&standin, id, &session).await;

        let outcome = session
            .wait(WaitFor::VideoLive, None)
            .await
            .expect("video live");
        assert!(matches!(outcome.video, VideoState::Live { .. }));

        wait_first_frame(&session).await;
        let slot = session.frames().expect("frame slot");
        let frame = slot.borrow().clone().expect("decoded frame");
        assert!(frame.frame.width > 0);
        assert!(frame.frame.height > 0);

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
async fn video_still_of_session() {
    timeout(TEST_LIMIT, async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, video_options("box-1", true), clock)
            .await
            .expect("open");
        reach_ready(&standin, id, &session).await;
        let run_id = session.status().run_id.expect("run id");
        wait_first_frame(&session).await;

        let still = session.still(StillOptions::default()).await.expect("still");
        assert_eq!(still.view.format, StillFormat::Png);
        assert_eq!(still.view.image.width, 1280);
        assert_eq!(still.view.image.height, 720);
        assert_eq!(still.view.source, "live");
        assert_eq!(still.view.device_id, Some(id));
        assert_eq!(still.view.run_id, Some(run_id));
        assert!(still.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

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
async fn video_still_before_frame_gives_unavailable() {
    timeout(TEST_LIMIT, async {
        let (standin, media) = start_media_standin().await;
        media.set_offer_delay(Duration::from_secs(10));
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, video_options("box-1", true), clock)
            .await
            .expect("open");
        reach_ready(&standin, id, &session).await;

        let err = session
            .still(StillOptions::default())
            .await
            .expect_err("no frame yet");
        assert_eq!(err.kind(), ErrorKind::Unavailable);
        assert_eq!(err.message(), "no video frame yet");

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
async fn video_retry_after_hangup() {
    timeout(TEST_LIMIT, async {
        let (standin, media) = start_media_standin().await;
        media.set_hangup_after(Some(Duration::from_secs(1)));
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            video_options("box-1", true),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session).await;

        session
            .wait(WaitFor::VideoLive, None)
            .await
            .expect("first live");
        let sleepers_before = clock.sleepers();

        wait_real(|| matches!(session.status().video, VideoState::Retry { .. })).await;
        match session.status().video {
            VideoState::Retry {
                attempt, delay_ms, ..
            } => {
                assert_eq!(attempt, 1);
                assert_eq!(delay_ms, 1000);
            }
            other => panic!("expected Retry, got {other:?}"),
        }
        wait_real(|| clock.sleepers() > sleepers_before).await;

        media.set_hangup_after(None);
        clock.advance(Duration::from_secs(1));
        session
            .wait(WaitFor::VideoLive, None)
            .await
            .expect("second live");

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
async fn video_retry_delays_double() {
    timeout(TEST_LIMIT, async {
        let (standin, media) = start_media_standin().await;
        // Zero hangup fires at `webrtcup` before the first keyframe, so `attempt` stays elevated.
        media.set_hangup_after(Some(Duration::ZERO));
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            video_options("box-1", true),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session).await;

        wait_real(|| {
            matches!(
                session.status().video,
                VideoState::Retry {
                    attempt: 1,
                    delay_ms: 1000,
                    ..
                }
            )
        })
        .await;
        wait_real(|| clock.sleepers() >= 2).await;

        clock.advance(Duration::from_secs(1));
        wait_real(|| {
            matches!(
                session.status().video,
                VideoState::Retry {
                    attempt: 2,
                    delay_ms: 2000,
                    ..
                }
            )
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
async fn video_bad_janus_url_gives_failed() {
    timeout(TEST_LIMIT, async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        standin.set_janus_websocket_url(id, Some(String::from("wss://untrusted.example/janus")));
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, video_options("box-1", true), clock)
            .await
            .expect("open");
        reach_ready(&standin, id, &session).await;

        let wait_err = session
            .wait(WaitFor::VideoLive, None)
            .await
            .expect_err("video failed");
        assert_eq!(wait_err.kind(), ErrorKind::Unavailable);
        assert!(matches!(session.status().video, VideoState::Failed { .. }));
        assert_eq!(session.status().state, SessionState::Ready);

        // Keys still work when video fails (plan 4.3).
        let home = parse_key("Home").expect("key");
        session.press(&[home], Duration::ZERO).await.expect("press");
        assert_eq!(standin.keys(id).len(), 1);
        assert_eq!(session.status().state, SessionState::Ready);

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
async fn video_off_when_disabled() {
    timeout(TEST_LIMIT, async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, video_options("box-1", false), clock)
            .await
            .expect("open");
        reach_ready(&standin, id, &session).await;

        assert_eq!(session.status().video, VideoState::Off);
        assert!(session.frames().is_none());
        assert_eq!(
            session
                .still(StillOptions::default())
                .await
                .expect_err("no video")
                .kind(),
            ErrorKind::Unavailable
        );
        assert_eq!(
            session
                .wait(WaitFor::VideoLive, None)
                .await
                .expect_err("no video")
                .kind(),
            ErrorKind::Unavailable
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
async fn wait_stable_with_live_clip() {
    timeout(TEST_LIMIT, async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            video_options("box-1", true),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session).await;
        wait_first_frame(&session).await;

        let wait_session = session.clone();
        let handle = tokio::spawn(async move {
            wait_session
                .wait(
                    WaitFor::Stable {
                        quiet: Duration::from_secs(1),
                        threshold: 0.002,
                    },
                    None,
                )
                .await
        });
        wait_real(|| {
            clock.advance(Duration::from_millis(500));
            handle.is_finished()
        })
        .await;
        let outcome = handle.await.expect("wait task").expect("stable");
        assert!(outcome.frame_sequence.is_some());
        assert_eq!(outcome.condition, "stable picture");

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
async fn wait_past_limit_gives_time_limit() {
    timeout(TEST_LIMIT, async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(
            account,
            video_options("box-1", false),
            Arc::clone(&clock) as Arc<dyn Clock>,
        )
        .await
        .expect("open");
        reach_ready(&standin, id, &session).await;

        let wait_session = session.clone();
        let handle = tokio::spawn(async move {
            wait_session
                .wait(
                    WaitFor::State(StateName::Stopped),
                    Some(Duration::from_secs(5)),
                )
                .await
        });
        wait_real(|| {
            clock.advance(Duration::from_secs(1));
            handle.is_finished()
        })
        .await;

        let err = handle.await.expect("wait task").expect_err("time limit");
        assert_eq!(err.kind(), ErrorKind::TimeLimit);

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
async fn video_events() {
    timeout(TEST_LIMIT, async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, video_options("box-1", true), clock)
            .await
            .expect("open");
        let mut events = session.subscribe();
        reach_ready(&standin, id, &session).await;

        session
            .wait(WaitFor::VideoLive, None)
            .await
            .expect("video live");

        let received = events_until_video_live(&mut events).await;
        let video_states: Vec<VideoState> = received
            .into_iter()
            .filter_map(|ev| match ev {
                SessionEvent::Video { video } => Some(video),
                _ => None,
            })
            .collect();
        assert_eq!(video_states.len(), 2, "events: {video_states:?}");
        assert_eq!(video_states[0], VideoState::Connecting { attempt: 1 });
        assert!(matches!(video_states[1], VideoState::Live { .. }));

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
