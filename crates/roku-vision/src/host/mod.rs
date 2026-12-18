//! The session host composition: the account, the session, the API server, and the instance file.
//!
//! `open` calls this module with a window.

pub(crate) mod args;
#[cfg(feature = "gui")]
pub(crate) mod window;

use std::future::Future;
use std::io::{self, Write as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use rv_api::{
    ApiClient, ApiListener, ApiServer, ApiToken, HEALTH_LIMIT, INSTANCE_FILE_VERSION, InstanceDir,
    InstanceFile, InstanceGuard, RequestLog, ServerOptions,
};
use rv_engine::time::format_timestamp;
use rv_engine::{
    Account, CloseOptions, CloseOutcome, Config, Error, ErrorKind, Notice, NoticeCode, Result,
    Secret, Session, SessionOptions, SessionState, WaitFor,
};
use serde::Serialize;

const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// Whether the session host starts the local HTTP API server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ApiChoice {
    /// Start no API server and write no instance file.
    Off,
    /// Bind and serve the local API on this loopback address.
    Listen(SocketAddr),
}

/// Options for [`Host::start`].
pub(crate) struct HostOptions {
    /// Options passed to [`Session::open`].
    pub(crate) session: SessionOptions,
    /// Local API server configuration.
    pub(crate) api: ApiChoice,
    /// Optional host developer password for sideload requests with no password.
    pub(crate) dev_password: Option<Secret>,
    /// `false` for `serve`, `true` for `open` with a window.
    pub(crate) window: bool,
}

/// Public summary of a live session host (holds no bearer token).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct HostView {
    /// Numeric device ID.
    pub(crate) device_id: i64,
    /// Device name.
    pub(crate) device_name: String,
    /// Process ID of the host.
    pub(crate) pid: u32,
    /// Base loopback URL of the API server, when active.
    pub(crate) api_url: Option<String>,
    /// Path to the written instance file, when active.
    pub(crate) instance_file: Option<String>,
}

/// Final outcome returned when [`Host::run`] ends.
#[derive(Debug, Clone)]
pub(crate) struct HostEnd {
    /// Close outcome, when a close completed.
    pub(crate) outcome: Option<CloseOutcome>,
    /// Last observed session state.
    pub(crate) state: SessionState,
    /// Notices collected at startup or close.
    pub(crate) notices: Vec<Notice>,
}

/// A live session host with its session and optional local API.
pub(crate) struct Host {
    session: Session,
    api: Option<HostApi>,
    view: HostView,
    startup_notices: Vec<Notice>,
}

/// Callback that runs for each local API request.
pub(crate) type RequestCallback = Arc<dyn Fn(&RequestLog) + Send + Sync>;

/// Return a callback that writes one line to stderr for each local API request.
pub(crate) fn stderr_request_log() -> RequestCallback {
    Arc::new(|log| {
        let _ = writeln!(
            io::stderr(),
            "api: {} {} {} {} ms",
            log.method,
            log.route,
            log.status,
            log.elapsed_ms
        );
    })
}

/// The API part of a host before the session opens.
pub(crate) struct ApiPrep {
    dir: InstanceDir,
    listener: ApiListener,
    token: ApiToken,
    device_id: i64,
}

impl ApiPrep {
    /// Prepare the local API before the session opens.
    ///
    /// This function reads the instance file of the device.
    /// It stops with `Busy` when that host answers or reaches the time limit.
    /// It removes a stale file and adds a `stale_instance` notice.
    /// It then binds the listener and makes the API token.
    pub(crate) async fn prepare(
        state_dir: &Path,
        device_id: i64,
        device_name: &str,
        listen: SocketAddr,
    ) -> Result<(Self, Vec<Notice>)> {
        let dir = InstanceDir::new(state_dir);
        let mut notices = Vec::new();
        if let Some(existing) = dir.read(device_id)? {
            let client = ApiClient::from_instance(&existing)?;
            match client.health(HEALTH_LIMIT).await {
                Ok(health) if health.pid == existing.pid => {
                    return Err(Error::new(
                        ErrorKind::Busy,
                        format!(
                            "a session host already runs for the device '{}' (process {}, {})",
                            device_name, existing.pid, existing.api_url
                        ),
                    ));
                }
                Err(err) if err.kind() == ErrorKind::TimeLimit => {
                    let file_path = dir.file_path(existing.device_id);
                    return Err(Error::new(
                        ErrorKind::Busy,
                        format!(
                            "the session host of the device '{}' (process {}) does not answer in time; stop it, or remove {}",
                            device_name,
                            existing.pid,
                            file_path.display()
                        ),
                    ));
                }
                _ => {
                    if dir.remove_if_pid(existing.device_id, existing.pid)? {
                        notices.push(Notice {
                            code: NoticeCode::StaleInstance,
                            message: format!(
                                "removed the instance file of device {}: its host does not answer",
                                existing.device_id
                            ),
                        });
                    }
                }
            }
        }
        let listener = ApiListener::bind(listen).await?;
        let token = ApiToken::generate()?;
        Ok((
            Self {
                dir,
                listener,
                token,
                device_id,
            },
            notices,
        ))
    }

    /// Return the numeric ID of the device.
    #[cfg_attr(not(feature = "gui"), allow(dead_code))]
    pub(crate) fn device_id(&self) -> i64 {
        self.device_id
    }

    /// Serve the local API for `session`.
    ///
    /// This function starts the API server and writes the instance file.
    /// When the write fails, it stops the server with a 5 s grace time and returns the error.
    /// It does not close the session.
    pub(crate) async fn serve(
        self,
        session: &Session,
        account: Arc<Account>,
        profile: &str,
        options: ApiServeOptions,
    ) -> Result<HostApi> {
        let status = session.status();
        let server = ApiServer::start(
            self.listener,
            session.clone(),
            account,
            ServerOptions {
                token: self.token.clone(),
                dev_password: options.dev_password,
                on_request: options.on_request,
                version: String::from(env!("CARGO_PKG_VERSION")),
            },
        );
        let api_url = server.url();
        let instance_file = self.dir.file_path(status.device_id);
        let file = InstanceFile {
            version: INSTANCE_FILE_VERSION,
            pid: std::process::id(),
            profile: profile.to_owned(),
            device_id: status.device_id,
            device_name: status.device_name,
            api_url: api_url.clone(),
            token: self.token,
            started_at: format_timestamp(SystemTime::now()),
            window: options.window,
        };
        match self.dir.write(&file) {
            Ok(instance) => Ok(HostApi {
                server,
                instance,
                api_url,
                instance_file,
            }),
            Err(err) => {
                server.shutdown(SHUTDOWN_GRACE).await;
                Err(err)
            }
        }
    }
}

/// Options for [`ApiPrep::serve`].
pub(crate) struct ApiServeOptions {
    /// Optional developer password of the host for a sideload request with no password.
    pub(crate) dev_password: Option<Secret>,
    /// `false` for `serve`, or `true` for `open` with a window.
    pub(crate) window: bool,
    /// Optional callback for each API request.
    pub(crate) on_request: Option<RequestCallback>,
}

/// The live API part of a host.
pub(crate) struct HostApi {
    server: ApiServer,
    instance: InstanceGuard,
    api_url: String,
    instance_file: PathBuf,
}

impl HostApi {
    /// Return the base loopback URL of the API server.
    pub(crate) fn api_url(&self) -> &str {
        &self.api_url
    }

    /// Return the path of the instance file.
    pub(crate) fn instance_file(&self) -> &Path {
        &self.instance_file
    }

    /// Shut down the live API part of a host.
    ///
    /// This function stops the server with a 5 s grace time and removes the instance file.
    /// A remove error gives a `stale_instance` notice.
    pub(crate) async fn shutdown(self) -> Vec<Notice> {
        let mut notices = Vec::new();
        self.server.shutdown(SHUTDOWN_GRACE).await;
        if let Err(err) = self.instance.remove() {
            notices.push(Notice {
                code: NoticeCode::StaleInstance,
                message: err.message().to_owned(),
            });
        }
        notices
    }
}

impl Host {
    /// Start the session host.
    ///
    /// This function reads the device, prepares the API listener, and opens the session.
    /// It then starts the API server and writes the instance file.
    /// When the API start fails, it closes the session and returns the error.
    pub(crate) async fn start(
        account: Arc<Account>,
        config: &Config,
        options: HostOptions,
        on_request: Option<RequestCallback>,
    ) -> Result<Self> {
        let device = account.device(&options.session.device).await?;
        let (prepared, startup_notices) = match options.api {
            ApiChoice::Off => (None, Vec::new()),
            ApiChoice::Listen(listen_addr) => {
                let (prep, notices) = ApiPrep::prepare(
                    &config.paths.state_dir,
                    device.id,
                    &device.name,
                    listen_addr,
                )
                .await?;
                (Some(prep), notices)
            }
        };

        let session = Session::open(Arc::clone(&account), options.session).await?;
        let status = session.status();

        let api = match prepared {
            None => None,
            Some(prep) => {
                let serve_options = ApiServeOptions {
                    dev_password: options.dev_password,
                    window: options.window,
                    on_request,
                };
                match prep
                    .serve(&session, account, &config.profile, serve_options)
                    .await
                {
                    Ok(api) => Some(api),
                    Err(err) => {
                        let _ = session.close(CloseOptions::default()).await;
                        return Err(err);
                    }
                }
            }
        };

        let view = HostView {
            device_id: status.device_id,
            device_name: status.device_name,
            pid: std::process::id(),
            api_url: api.as_ref().map(|live| live.api_url().to_owned()),
            instance_file: api
                .as_ref()
                .map(|live| live.instance_file().display().to_string()),
        };

        Ok(Self {
            session,
            api,
            view,
            startup_notices,
        })
    }

    /// Return the session handle.
    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    /// Return the public host view.
    pub(crate) fn view(&self) -> &HostView {
        &self.view
    }

    /// Return notices emitted during startup.
    pub(crate) fn startup_notices(&self) -> &[Notice] {
        &self.startup_notices
    }

    /// Wait until the session ends or `shutdown` completes.
    ///
    /// At `shutdown`, close the session with `StopChoice::Default`. Then stop the server
    /// with a 5 s grace period and remove the instance file.
    pub(crate) async fn run(self, shutdown: impl Future<Output = ()>) -> Result<HostEnd> {
        let mut notices = Vec::new();
        let session = self.session;

        tokio::select! {
            _ = session.wait(WaitFor::End, None) => {}
            () = shutdown => {}
        }

        let outcome = match session.close(CloseOptions::default()).await {
            Ok(outcome) => Some(outcome),
            Err(err) => {
                notices.push(Notice {
                    code: NoticeCode::RunEnded,
                    message: err.message().to_owned(),
                });
                None
            }
        };

        if let Some(api) = self.api {
            notices.extend(api.shutdown().await);
        }

        let state = session.status().state;
        Ok(HostEnd {
            outcome,
            state,
            notices,
        })
    }
}
