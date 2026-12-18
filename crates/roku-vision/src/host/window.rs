//! The local API host for sessions that the window opens.

use std::fmt;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rv_engine::{Account, Notice, Result, Secret, Session, WaitFor};
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use crate::host::{ApiChoice, ApiPrep, ApiServeOptions, HostApi, RequestCallback};

/// Options for the local API host of each window session.
pub(crate) struct WindowHostOptions {
    /// Local API choice (`Off` or a loopback listen address).
    pub(crate) api: ApiChoice,
    /// State folder that holds the `instances` folder.
    pub(crate) state_dir: PathBuf,
    /// Profile name for each instance file.
    pub(crate) profile: String,
    /// Optional developer password for a sideload request with no password.
    pub(crate) dev_password: Option<Secret>,
    /// Optional callback that runs for each local API request.
    pub(crate) on_request: Option<RequestCallback>,
}

impl fmt::Debug for WindowHostOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowHostOptions")
            .field("api", &self.api)
            .field("state_dir", &self.state_dir)
            .field("profile", &self.profile)
            .field(
                "dev_password",
                &self.dev_password.as_ref().map(|_| "<redacted>"),
            )
            .field("on_request", &self.on_request.as_ref().map(|_| "<fn>"))
            .finish()
    }
}

/// Manager for the local API host tasks of one window run.
pub(crate) struct WindowHosts {
    runtime: Handle,
    options: Arc<WindowHostOptions>,
    prepared: Mutex<Option<ApiPrep>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl fmt::Debug for WindowHosts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let has_prepared = self
            .prepared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some();
        let task_count = self
            .tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        f.debug_struct("WindowHosts")
            .field("options", &self.options)
            .field("has_prepared", &has_prepared)
            .field("task_count", &task_count)
            .finish()
    }
}

impl WindowHosts {
    /// Create a host task manager with an optional prepared API listener.
    pub(crate) fn new(
        runtime: Handle,
        options: WindowHostOptions,
        prepared: Option<ApiPrep>,
    ) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            options: Arc::new(options),
            prepared: Mutex::new(prepared),
            tasks: Mutex::new(Vec::new()),
        })
    }

    /// Start the host task for `session` without a wait on the caller thread.
    pub(crate) fn on_session(self: &Arc<Self>, session: &Session, account: &Arc<Account>) {
        let prepared = self
            .prepared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let options = Arc::clone(&self.options);
        let session = session.clone();
        let account = Arc::clone(account);

        let handle = self.runtime.spawn(async move {
            let result = window_host(&options, prepared, session, account, |api| {
                let _ = writeln!(io::stderr(), "api: {}", api.api_url());
            })
            .await;
            match result {
                Ok(notices) => {
                    for notice in notices {
                        let _ = writeln!(io::stderr(), "notice: {}", notice.message);
                    }
                }
                Err(err) => {
                    let _ = writeln!(
                        io::stderr(),
                        "warning: no local API for this session: {}",
                        err.message()
                    );
                }
            }
        });

        self.tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(handle);
    }

    /// Wait for each host task, `limit` at most.
    ///
    /// Abort each task that does not end within `limit`.
    pub(crate) async fn finish(&self, limit: Duration) {
        let mut tasks =
            std::mem::take(&mut *self.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        let waited = tokio::time::timeout(limit, async {
            for task in &mut tasks {
                let _ = task.await;
            }
        })
        .await;
        if waited.is_err() {
            for task in &tasks {
                if !task.is_finished() {
                    task.abort();
                }
            }
        }
    }
}

/// Serve the local API for one session until that session ends.
///
/// With [`ApiChoice::Off`], this function returns an empty list at once and writes no file.
/// Otherwise it uses `prepared` when its device ID matches `session`, or prepares a new
/// listener for that device. It calls `started` once the API serves, waits for the end of
/// `session`, and then shuts down the API. It never closes `session`.
pub(crate) async fn window_host(
    options: &WindowHostOptions,
    prepared: Option<ApiPrep>,
    session: Session,
    account: Arc<Account>,
    started: impl FnOnce(&HostApi) + Send,
) -> Result<Vec<Notice>> {
    let ApiChoice::Listen(listen) = options.api else {
        return Ok(Vec::new());
    };

    let status = session.status();
    let (prep, mut notices) = match prepared {
        Some(prep) if prep.device_id() == status.device_id => (prep, Vec::new()),
        other => {
            drop(other);
            ApiPrep::prepare(
                &options.state_dir,
                status.device_id,
                &status.device_name,
                listen,
            )
            .await?
        }
    };

    let serve_options = ApiServeOptions {
        dev_password: options.dev_password.clone(),
        window: true,
        on_request: options.on_request.clone(),
    };
    let host_api = prep
        .serve(&session, account, &options.profile, serve_options)
        .await?;
    started(&host_api);

    let _ = session.wait(WaitFor::End, None).await;
    notices.extend(host_api.shutdown().await);
    Ok(notices)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::net::{SocketAddr, TcpStream};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use rv_api::{ApiClient, DEFAULT_LISTEN, HEALTH_LIMIT, InstanceDir};
    use rv_engine::{
        Account, CloseOptions, Config, ConfigInputs, ErrorKind, Paths, Secret, Session,
        SessionOptions, SessionTimers, StateName, VideoOptions, WaitFor, parse_key,
    };
    use rv_testkit::rce::RceStandIn;
    use tempfile::TempDir;
    use tokio::runtime::Handle;
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    use super::{WindowHostOptions, WindowHosts, window_host};
    use crate::host::{ApiChoice, ApiPrep};

    const TEST_LIMIT: Duration = Duration::from_secs(60);

    struct TestRig {
        standin: RceStandIn,
        account: Arc<Account>,
        state_dir: PathBuf,
        _root: TempDir,
    }

    impl TestRig {
        async fn start() -> Self {
            rv_engine::install_crypto_provider();
            let standin = RceStandIn::start().await;
            standin.set_auto_advance(Some(Duration::from_millis(10)));

            let root = TempDir::new().expect("temp dir");
            let config_dir = root.path().join("config");
            let state_dir = root.path().join("state");
            let data_dir = root.path().join("data");
            let work_dir = root.path().join("work");
            for dir in [&config_dir, &state_dir, &data_dir, &work_dir] {
                fs::create_dir_all(dir).expect("create test folder");
            }
            let body = format!(
                "[developer]\nserver_url = \"{}\"\nkey_store = \"file\"\n",
                standin.base_url()
            );
            fs::write(config_dir.join("config.toml"), body).expect("write config");

            let paths = Paths {
                config_dir,
                state_dir: state_dir.clone(),
                data_dir,
            };
            let inputs = ConfigInputs {
                cwd: work_dir,
                ..ConfigInputs::default()
            };
            let config = Config::load(paths, &inputs).expect("load config");
            let mut account_options = config.account_options();
            account_options.request_timeout = Duration::from_secs(5);
            account_options.poll_interval = Duration::from_millis(20);
            let account = Arc::new(
                Account::new(Secret::new(standin.token()), account_options)
                    .expect("create account"),
            );

            Self {
                standin,
                account,
                state_dir,
                _root: root,
            }
        }

        async fn open_session(&self, device: &str) -> Session {
            let options = SessionOptions {
                device: device.to_owned(),
                video: VideoOptions {
                    enabled: false,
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
            Session::open(Arc::clone(&self.account), options)
                .await
                .expect("open session")
        }

        fn host_options(&self, api: ApiChoice) -> WindowHostOptions {
            WindowHostOptions {
                api,
                state_dir: self.state_dir.clone(),
                profile: String::from("default"),
                dev_password: None,
                on_request: None,
            }
        }

        fn instance_dir(&self) -> InstanceDir {
            InstanceDir::new(&self.state_dir)
        }
    }

    fn default_listen() -> SocketAddr {
        DEFAULT_LISTEN.parse().expect("default listen address")
    }

    async fn wait_ready(session: &Session) {
        session
            .wait(
                WaitFor::State(StateName::Ready),
                Some(Duration::from_secs(10)),
            )
            .await
            .expect("wait ready");
    }

    async fn wait_until(mut done: impl FnMut() -> bool) {
        timeout(Duration::from_secs(10), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("condition did not become true within 10 s");
    }

    async fn check_serves_and_ends(use_prepared: bool) {
        let rig = TestRig::start().await;
        let device_id = rig.standin.add_device("box-1", "stb");
        let prepared = if use_prepared {
            let (prep, notices) =
                ApiPrep::prepare(&rig.state_dir, device_id, "box-1", default_listen())
                    .await
                    .expect("prepare API");
            assert!(notices.is_empty());
            Some(prep)
        } else {
            None
        };

        let session = rig.open_session("box-1").await;
        let options = rig.host_options(ApiChoice::Listen(default_listen()));
        let (started_tx, started_rx) = oneshot::channel();
        let task_session = session.clone();
        let task_account = Arc::clone(&rig.account);
        let task = tokio::spawn(async move {
            window_host(&options, prepared, task_session, task_account, |api| {
                let _ = started_tx.send(api.instance_file().to_path_buf());
            })
            .await
        });

        let instance_path = started_rx.await.expect("started callback");
        assert!(instance_path.exists());
        let instance = rig
            .instance_dir()
            .read(device_id)
            .expect("read instance file")
            .expect("instance file present");
        assert!(instance.window);
        assert_eq!(instance.pid, std::process::id());

        let client = ApiClient::from_instance(&instance).expect("create API client");
        let health = client.health(HEALTH_LIMIT).await.expect("health check");
        assert_eq!(health.pid, std::process::id());

        wait_ready(&session).await;
        let home = parse_key("Home").expect("Home key");
        client
            .press(&[home], Duration::ZERO)
            .await
            .expect("press Home");
        assert!(
            rig.standin
                .keys(device_id)
                .iter()
                .any(|(action, key)| action == "keypress" && key == "Home")
        );

        let _ = session
            .close(CloseOptions::default())
            .await
            .expect("close session");
        let notices = task.await.expect("join host task").expect("window_host ok");
        assert!(notices.is_empty());
        assert!(!instance_path.exists());
        assert!(client.health(HEALTH_LIMIT).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepared_api_serves_and_ends() {
        timeout(TEST_LIMIT, check_serves_and_ends(true))
            .await
            .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_prepared_api_prepares_for_the_session() {
        timeout(TEST_LIMIT, check_serves_and_ends(false))
            .await
            .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prepared_api_for_a_different_device_is_not_used() {
        timeout(TEST_LIMIT, async {
            let rig = TestRig::start().await;
            let first_id = rig.standin.add_device("box-1", "stb");
            let second_id = rig.standin.add_device("box-2", "stb");

            let (prepared, _) =
                ApiPrep::prepare(&rig.state_dir, second_id, "box-2", default_listen())
                    .await
                    .expect("prepare second device");
            let prepared_addr = prepared.listener.local_addr();

            let session = rig.open_session("box-1").await;
            let options = rig.host_options(ApiChoice::Listen(default_listen()));
            let (started_tx, started_rx) = oneshot::channel();
            let task_session = session.clone();
            let task_account = Arc::clone(&rig.account);
            let task = tokio::spawn(async move {
                window_host(
                    &options,
                    Some(prepared),
                    task_session,
                    task_account,
                    |api| {
                        let _ = started_tx.send(api.api_url().to_owned());
                    },
                )
                .await
            });

            let served_url = started_rx.await.expect("started callback");
            assert_ne!(served_url, format!("http://{prepared_addr}"));
            let dir = rig.instance_dir();
            assert!(dir.file_path(first_id).exists());
            assert!(dir.read(second_id).expect("read second").is_none());

            let err = TcpStream::connect(prepared_addr).expect_err("prepared listener must close");
            assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);

            let _ = session
                .close(CloseOptions::default())
                .await
                .expect("close session");
            let _ = task.await.expect("join host task").expect("window_host ok");
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_instance_gives_busy() {
        timeout(TEST_LIMIT, async {
            let rig = TestRig::start().await;
            let device_id = rig.standin.add_device("box-1", "stb");
            let session = rig.open_session("box-1").await;

            let options = rig.host_options(ApiChoice::Listen(default_listen()));
            let (started_tx, started_rx) = oneshot::channel();
            let task_session = session.clone();
            let task_account = Arc::clone(&rig.account);
            let task = tokio::spawn(async move {
                window_host(&options, None, task_session, task_account, |_| {
                    let _ = started_tx.send(());
                })
                .await
            });

            started_rx.await.expect("started callback");

            let err = match ApiPrep::prepare(&rig.state_dir, device_id, "box-1", default_listen())
                .await
            {
                Ok(_) => panic!("second prepare must fail with Busy"),
                Err(err) => err,
            };
            assert_eq!(err.kind(), ErrorKind::Busy);
            assert_eq!(rig.instance_dir().list().expect("list instances").len(), 1);

            let _ = session
                .close(CloseOptions::default())
                .await
                .expect("close session");
            let _ = task.await.expect("join host task").expect("window_host ok");
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn api_off_writes_no_file() {
        timeout(TEST_LIMIT, async {
            let rig = TestRig::start().await;
            let _device_id = rig.standin.add_device("box-1", "stb");
            let session = rig.open_session("box-1").await;

            let mut options = rig.host_options(ApiChoice::Off);
            options.dev_password = Some(Secret::new("made-up-dev-password"));
            let debug_text = format!("{options:?}");
            assert!(!debug_text.contains("made-up-dev-password"));
            assert!(debug_text.contains("<redacted>"));

            let mut started_called = false;
            let notices = window_host(
                &options,
                None,
                session.clone(),
                Arc::clone(&rig.account),
                |_| {
                    started_called = true;
                },
            )
            .await
            .expect("window_host off");
            assert!(notices.is_empty());
            assert!(!started_called);
            assert!(
                rig.instance_dir()
                    .list()
                    .expect("list instances")
                    .is_empty()
            );
            assert!(!rig.instance_dir().path().exists());

            let _ = session
                .close(CloseOptions::default())
                .await
                .expect("close session");
        })
        .await
        .expect("test limit");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn finish_waits_for_the_task() {
        timeout(TEST_LIMIT, async {
            let rig = TestRig::start().await;
            let device_id = rig.standin.add_device("box-1", "stb");
            let session = rig.open_session("box-1").await;

            let mut options = rig.host_options(ApiChoice::Listen(default_listen()));
            options.dev_password = Some(Secret::new("made-up-dev-password"));
            let hosts = WindowHosts::new(Handle::current(), options, None);
            let debug_text = format!("{hosts:?}");
            assert!(!debug_text.contains("made-up-dev-password"));

            hosts.on_session(&session, &rig.account);
            let instance_path = rig.instance_dir().file_path(device_id);
            wait_until(|| instance_path.exists()).await;

            let _ = session
                .close(CloseOptions::default())
                .await
                .expect("close session");
            hosts.finish(Duration::from_secs(10)).await;
            assert!(!instance_path.exists());
        })
        .await
        .expect("test limit");
    }
}
