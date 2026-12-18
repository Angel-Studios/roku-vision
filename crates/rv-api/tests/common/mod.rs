//! Shared test host fixture for `rv-api` integration tests.
#![forbid(unsafe_code)]
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rv_api::{ApiListener, ApiServer, ApiToken, DEFAULT_LISTEN, RequestLog, ServerOptions};
use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::{
    Account, AccountOptions, CloseOptions, Endpoints, ProtectList, Secret, Session, SessionOptions,
    SessionTimers, StateName, VideoOptions, WaitFor,
};
use rv_testkit::media::live_clip_packets;
use rv_testkit::rce::{MediaStandInConfig, MediaStandInHandle, RceStandIn};
use tempfile::TempDir;

/// The time limit for each integration test.
pub(crate) const TEST_LIMIT: Duration = Duration::from_secs(60);

/// A live `RceStandIn`, `Account`, `Session`, and `ApiServer` for one test.
pub(crate) struct TestHost {
    pub(crate) standin: RceStandIn,
    pub(crate) device_id: i64,
    pub(crate) account: Arc<Account>,
    pub(crate) session: Session,
    pub(crate) server: ApiServer,
    pub(crate) token: ApiToken,
    pub(crate) client: reqwest::Client,
    pub(crate) logs: Arc<Mutex<Vec<RequestLog>>>,
    _media: Option<MediaStandInHandle>,
    _dir: TempDir,
}

impl TestHost {
    /// Start a test host on `127.0.0.1:0` with automatic stand-in transitions.
    pub(crate) async fn start() -> Self {
        Self::start_with(true, |_, _| {}, |_| {}).await
    }

    /// Start a test host with custom stand-in and session options.
    pub(crate) async fn start_with(
        auto_advance: bool,
        setup_standin: impl FnOnce(&RceStandIn, i64),
        customize_session: impl FnOnce(&mut SessionOptions),
    ) -> Self {
        Self::start_full(auto_advance, false, None, setup_standin, customize_session).await
    }

    /// Start a test host with optional live clip media and host developer password.
    pub(crate) async fn start_full(
        auto_advance: bool,
        enable_media: bool,
        dev_password: Option<Secret>,
        setup_standin: impl FnOnce(&RceStandIn, i64),
        customize_session: impl FnOnce(&mut SessionOptions),
    ) -> Self {
        rv_engine::install_crypto_provider();
        let standin = RceStandIn::start().await;
        let media = if enable_media {
            Some(
                standin
                    .enable_media(MediaStandInConfig {
                        clip: live_clip_packets(),
                        speed: 1.0,
                        repeat: true,
                        rtx: true,
                        ..Default::default()
                    })
                    .await,
            )
        } else {
            None
        };
        if auto_advance {
            standin.set_auto_advance(Some(Duration::from_millis(10)));
        }
        let device_id = standin.add_device("box-1", "stb");
        setup_standin(&standin, device_id);

        let dir = TempDir::new().expect("temp dir");
        let url = reqwest::Url::parse(&standin.base_url()).expect("stand-in URL");
        let account_options = AccountOptions {
            endpoints: Endpoints::test_server(url),
            profile: String::from("default"),
            protect: ProtectList::default(),
            default_max_runtime: DEFAULT_MAX_RUNTIME,
            journal_path: dir.path().join("journal.json"),
            request_timeout: Duration::from_secs(5),
            poll_interval: Duration::from_millis(20),
            start_run_wait: START_RUN_WAIT,
            record_dir: None,
        };
        let account =
            Arc::new(Account::new(Secret::new(standin.token()), account_options).expect("account"));

        let mut session_options = SessionOptions {
            device: String::from("box-1"),
            video: VideoOptions {
                enabled: enable_media,
                ..VideoOptions::default()
            },
            log_sources: Vec::new(),
            timers: SessionTimers {
                ready_poll: Duration::from_millis(50),
                state_poll: Duration::from_millis(100),
                ..SessionTimers::default()
            },
            ..SessionOptions::default()
        };
        customize_session(&mut session_options);
        let session = Session::open(Arc::clone(&account), session_options)
            .await
            .expect("open session");

        let addr: SocketAddr = DEFAULT_LISTEN.parse().expect("default listen");
        let listener = ApiListener::bind(addr).await.expect("bind listener");
        let token = ApiToken::generate().expect("generate token");
        let logs = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&logs);
        let options = ServerOptions {
            token: token.clone(),
            dev_password,
            on_request: Some(Arc::new(move |entry| {
                recorded.lock().expect("logs lock").push(entry.clone());
            })),
            version: String::from("0.0.0-test"),
        };
        let server = ApiServer::start(listener, session.clone(), Arc::clone(&account), options);
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("reqwest client");

        Self {
            standin,
            device_id,
            account,
            session,
            server,
            token,
            client,
            logs,
            _media: media,
            _dir: dir,
        }
    }

    /// Return the `Authorization` header value for the token of this host.
    pub(crate) fn bearer(&self) -> String {
        format!("Bearer {}", self.token.expose())
    }

    /// Build a full URL for a path on this host.
    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.server.url())
    }

    /// Wait until the session reaches `Ready` and has a run ID.
    pub(crate) async fn wait_ready(&self) {
        self.session
            .wait(
                WaitFor::State(StateName::Ready),
                Some(Duration::from_secs(10)),
            )
            .await
            .expect("wait ready");
        wait_until(|| self.session.status().run_id.is_some()).await;
    }

    /// Stop the server and close the session.
    pub(crate) async fn finish(self) {
        self.server.shutdown(Duration::from_secs(1)).await;
        let _ = self.session.close(CloseOptions::default()).await;
    }
}

/// Poll `done` until it returns `true`, or fail after 10 seconds.
pub(crate) async fn wait_until(mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("condition did not become true within 10 s");
}
