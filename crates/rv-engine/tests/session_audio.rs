//! Integration tests for the audio feed of a session.
#![cfg(feature = "audio")]
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, CloseOptions, Endpoints, ManualClock, ProtectList, Secret, Session,
    SessionOptions, StateName, StopChoice, VideoOptions, VideoState, WaitFor,
    install_crypto_provider,
};
use rv_testkit::media::live_clip_packets;
use rv_testkit::rce::{MediaStandInConfig, MediaStandInHandle, RceStandIn};
use tempfile::TempDir;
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

fn audio_options(device: &str, enabled: bool, audio: bool) -> SessionOptions {
    SessionOptions {
        device: device.to_owned(),
        video: VideoOptions {
            enabled,
            audio,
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_with_audio_enabled_decodes_opus_packets() {
    timeout(TEST_LIMIT, async {
        let (standin, _media) = start_media_standin().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, audio_options("box-1", true, true), clock)
            .await
            .expect("open");
        let slot = session.audio().expect("audio slot");

        reach_ready(&standin, id, &session).await;
        let outcome = session
            .wait(WaitFor::VideoLive, None)
            .await
            .expect("video live");
        assert!(matches!(outcome.video, VideoState::Live { .. }));

        wait_real(|| {
            let stats = slot.stats();
            stats.packets > 0 && stats.pushed_frames > 0
        })
        .await;

        let stats = slot.stats();
        assert!(stats.packets > 0);
        assert!(stats.pushed_frames > 0);
        assert_eq!(stats.decode_errors, 0);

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
async fn session_with_audio_disabled_has_no_audio_slot() {
    timeout(TEST_LIMIT, async {
        install_crypto_provider();
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let _id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, audio_options("box-1", true, false), clock)
            .await
            .expect("open");
        assert!(session.audio().is_none());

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
async fn session_with_video_disabled_and_audio_enabled_has_no_audio_slot() {
    timeout(TEST_LIMIT, async {
        install_crypto_provider();
        let standin = RceStandIn::start().await;
        let dir = TempDir::new().expect("temp dir");
        let account = build_account(&standin, dir.path().join("journal.json"));
        let _id = standin.add_device("box-1", "stb");
        let clock = Arc::new(ManualClock::new(base_time()));

        let session = Session::open_with_clock(account, audio_options("box-1", false, true), clock)
            .await
            .expect("open");
        assert!(session.audio().is_none());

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
