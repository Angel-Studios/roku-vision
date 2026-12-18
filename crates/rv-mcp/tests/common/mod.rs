//! Shared integration test fixture for `rv-mcp` over a duplex transport.
#![forbid(unsafe_code)]
#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, Implementation,
};
use rmcp::service::{RoleClient, RunningService};
use rmcp::{ClientHandler, ServiceError, ServiceExt};
use rv_api::{
    ApiListener, ApiServer, ApiToken, DEFAULT_LISTEN, INSTANCE_FILE_VERSION, InstanceDir,
    InstanceFile, InstanceGuard, ServerOptions,
};
use rv_engine::account::{DEFAULT_MAX_RUNTIME, START_RUN_WAIT};
use rv_engine::time::format_timestamp;
use rv_engine::{
    Account, AccountOptions, CloseOptions, Endpoints, Error, ErrorKind, LogSource, ProtectList,
    Secret, Session, SessionOptions, SessionTimers, StateName, VideoOptions, WaitFor,
};
use rv_mcp::{AccountSource, DEFAULT_IDLE_STOP, HostLauncher, McpOptions, McpServer};
use rv_testkit::media::live_clip_packets;
use rv_testkit::rce::{MediaStandInConfig, MediaStandInHandle, RceStandIn};
use serde_json::Value;
use tempfile::TempDir;
use tokio::task::JoinHandle;

/// The time limit for each integration test.
pub(crate) const TEST_LIMIT: Duration = Duration::from_secs(60);

/// Buffer size for the in-memory duplex transport (2 MiB).
const DUPLEX_BUFFER: usize = 2 * 1024 * 1024;

/// Minimal MCP client handler for integration tests.
#[derive(Clone, Default)]
pub(crate) struct TestClient;

impl ClientHandler for TestClient {
    fn get_info(&self) -> ClientConfig {
        ClientConfig::new(
            ClientCapabilities::default(),
            Implementation::new("rv-mcp-test-client", "0.0.0"),
        )
    }
}

/// Settings to start an in-process session host inside [`McpFixture`].
pub(crate) struct HostConfig {
    pub(crate) device_id: i64,
    pub(crate) device_name: String,
    pub(crate) enable_media: bool,
    pub(crate) dev_password: Option<Secret>,
    pub(crate) log_sources: Vec<LogSource>,
    pub(crate) allow_foreign: bool,
}

impl HostConfig {
    /// Build default host settings for one device with no media and no logs.
    pub(crate) fn for_device(device_id: i64, device_name: impl Into<String>) -> Self {
        Self {
            device_id,
            device_name: device_name.into(),
            enable_media: false,
            dev_password: None,
            log_sources: Vec::new(),
            allow_foreign: false,
        }
    }
}

/// One in-process `Session`, `ApiServer`, and instance file guard.
pub(crate) struct InProcessHost {
    pub(crate) device_id: i64,
    pub(crate) device_name: String,
    pub(crate) session: Session,
    pub(crate) server: Option<ApiServer>,
    pub(crate) token: ApiToken,
    pub(crate) guard: InstanceGuard,
}

/// A live `RceStandIn`, `McpServer`, optional in-process hosts, and duplex `rmcp` client.
pub(crate) struct McpFixture {
    pub(crate) standin: RceStandIn,
    pub(crate) device_id: i64,
    pub(crate) account: Arc<Account>,
    pub(crate) server: McpServer,
    pub(crate) client: RunningService<RoleClient, TestClient>,
    pub(crate) state_dir: PathBuf,
    pub(crate) dir: TempDir,
    pub(crate) hosts: Vec<InProcessHost>,
    media: Option<MediaStandInHandle>,
    server_task: JoinHandle<()>,
}

impl McpFixture {
    /// Start a fixture with default options and one `box-1` (`stb`) device.
    pub(crate) async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    /// Start a fixture whose `AccountSource` returns the engine no-token error.
    pub(crate) async fn start_no_token() -> Self {
        Self::start_with(|options| {
            options.account = Arc::new(|| {
                Err(Error::new(
                    ErrorKind::Auth,
                    "no token is set; run 'roku-vision auth login', set RCE_TOKEN, or pass --token-file",
                ))
            });
        })
        .await
    }

    /// Start a fixture with a custom default `max_runtime`.
    pub(crate) async fn start_with_max_runtime(default_max_runtime: Duration) -> Self {
        Self::start_with(|options| {
            options.default_max_runtime = default_max_runtime;
        })
        .await
    }

    /// Start a fixture and pass its `McpOptions` to `customize` before server creation.
    pub(crate) async fn start_with(customize: impl FnOnce(&mut McpOptions)) -> Self {
        rv_engine::install_crypto_provider();
        let standin = RceStandIn::start().await;
        standin.set_auto_advance(Some(Duration::from_millis(10)));
        let device_id = standin.add_device("box-1", "stb");

        let dir = TempDir::new().expect("temp dir");
        let state_dir = dir.path().join("state");
        std::fs::create_dir_all(&state_dir).expect("create state dir");

        let base_url = standin.base_url();
        let token = standin.token().to_owned();
        let journal_path = dir.path().join("journal.json");
        let make_account = move || {
            let options = AccountOptions {
                endpoints: Endpoints::test_server(base_url.parse().expect("stand-in URL")),
                profile: String::from("default"),
                protect: ProtectList::default(),
                default_max_runtime: DEFAULT_MAX_RUNTIME,
                journal_path: journal_path.clone(),
                request_timeout: Duration::from_secs(5),
                poll_interval: Duration::from_millis(20),
                start_run_wait: START_RUN_WAIT,
                record_dir: None,
            };
            Account::new(Secret::new(token.clone()), options)
        };
        let account = Arc::new(make_account().expect("create fixture account"));
        let account_source: AccountSource = Arc::new(make_account);

        let launcher = HostLauncher {
            program: dir.path().join("no-such-roku-vision"),
            global_args: Vec::new(),
            dev_password_file: None,
            idle_stop: DEFAULT_IDLE_STOP,
            window_available: false,
        };

        let mut options = McpOptions {
            profile: String::from("default"),
            state_dir: state_dir.clone(),
            account: account_source,
            launcher,
            dev_password: None,
            default_max_runtime: DEFAULT_MAX_RUNTIME,
            version: String::from("0.0.0-test"),
        };
        customize(&mut options);

        let server = McpServer::new(options);
        let (server_io, client_io) = tokio::io::duplex(DUPLEX_BUFFER);
        let served = server.clone();
        let server_task = tokio::spawn(async move {
            if let Ok(running) = served.serve(server_io).await {
                let _ = running.waiting().await;
            }
        });
        let client = TestClient
            .serve(client_io)
            .await
            .expect("connect test client");

        Self {
            standin,
            device_id,
            account,
            server,
            client,
            state_dir,
            dir,
            hosts: Vec::new(),
            media: None,
            server_task,
        }
    }

    /// Start an in-process session host, write its instance file, and wait until `Ready`.
    pub(crate) async fn add_host(&mut self, config: HostConfig) -> usize {
        if config.enable_media && self.media.is_none() {
            let handle = self
                .standin
                .enable_media(MediaStandInConfig {
                    clip: live_clip_packets(),
                    speed: 1.0,
                    repeat: true,
                    rtx: true,
                    ..Default::default()
                })
                .await;
            self.media = Some(handle);
        }

        let session_options = SessionOptions {
            device: config.device_name.clone(),
            allow_foreign: config.allow_foreign,
            video: VideoOptions {
                enabled: config.enable_media,
                ..VideoOptions::default()
            },
            log_sources: config.log_sources,
            timers: SessionTimers {
                ready_poll: Duration::from_millis(50),
                state_poll: Duration::from_millis(100),
                ..SessionTimers::default()
            },
            ..SessionOptions::default()
        };
        let session = Session::open(Arc::clone(&self.account), session_options)
            .await
            .expect("open in-process session");
        session
            .wait(
                WaitFor::State(StateName::Ready),
                Some(Duration::from_secs(10)),
            )
            .await
            .expect("wait session ready");
        wait_until(|| session.status().run_id.is_some()).await;

        let addr: SocketAddr = DEFAULT_LISTEN.parse().expect("default listen");
        let listener = ApiListener::bind(addr).await.expect("bind listener");
        let token = ApiToken::generate().expect("generate token");
        let server_options = ServerOptions {
            token: token.clone(),
            dev_password: config.dev_password,
            on_request: None,
            version: String::from("0.0.0-test"),
        };
        let api_server = ApiServer::start(
            listener,
            session.clone(),
            Arc::clone(&self.account),
            server_options,
        );

        let file = InstanceFile {
            version: INSTANCE_FILE_VERSION,
            pid: std::process::id(),
            profile: String::from("default"),
            device_id: config.device_id,
            device_name: config.device_name.clone(),
            api_url: api_server.url().to_owned(),
            token: token.clone(),
            started_at: format_timestamp(SystemTime::now()),
            window: false,
        };
        let guard = InstanceDir::new(&self.state_dir)
            .write(&file)
            .expect("write instance file");

        let index = self.hosts.len();
        self.hosts.push(InProcessHost {
            device_id: config.device_id,
            device_name: config.device_name,
            session,
            server: Some(api_server),
            token,
            guard,
        });
        index
    }

    /// Call a tool and return the raw client result, including protocol errors.
    pub(crate) async fn try_call(
        &self,
        name: &str,
        args: Value,
    ) -> Result<CallToolResult, ServiceError> {
        let params = match args {
            Value::Object(map) => CallToolRequestParams::new(name.to_owned()).with_arguments(map),
            Value::Null => CallToolRequestParams::new(name.to_owned()),
            other => panic!("tool arguments must be a JSON object or null, got {other}"),
        };
        self.client.call_tool(params).await
    }

    /// Call a tool and panic if the server returns a protocol error.
    pub(crate) async fn call(&self, name: &str, args: Value) -> CallToolResult {
        self.try_call(name, args)
            .await
            .unwrap_or_else(|err| panic!("protocol error for tool {name}: {err}"))
    }

    /// Close the client, wait for the server task, and stop all in-process hosts.
    pub(crate) async fn finish(mut self) {
        let _ = self.client.cancel().await;
        let _ = tokio::time::timeout(Duration::from_secs(5), self.server_task).await;
        for host in self.hosts.drain(..) {
            if let Some(server) = host.server {
                server.shutdown(Duration::from_secs(1)).await;
            }
            let _ = host.session.close(CloseOptions::default()).await;
            drop(host.guard);
        }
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

/// Return a clone of `result.structured_content`, or panic if absent.
pub(crate) fn structured(result: &CallToolResult) -> Value {
    result
        .structured_content
        .clone()
        .expect("tool result has structured_content")
}

/// Assert that `result` is a tool error and return `error.kind`.
pub(crate) fn error_kind(result: &CallToolResult) -> String {
    assert_eq!(result.is_error, Some(true), "expected error tool result");
    structured(result)["error"]["kind"]
        .as_str()
        .expect("error.kind is a string")
        .to_owned()
}
