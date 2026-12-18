//! The MCP server type, its options, server info, and cost description text.

use std::borrow::Cow;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ServerHandler, ServiceExt, tool_handler};
use rv_api::{CloseRequest, InstanceDir};
use rv_engine::{Error, ErrorKind, Result, Secret};
use tokio::sync::Mutex;
use tokio::task::JoinSet;

use crate::account::{AccountCell, AccountSource};
use crate::hosts::{StartedHost, StartedHosts};
use crate::launch::HostLauncher;
use crate::warn;

const SHUTDOWN_CLOSE_LIMIT: Duration = Duration::from_secs(90);
const SHUTDOWN_EXIT_LIMIT: Duration = Duration::from_secs(30);

const SERVER_NAME: &str = "roku-vision";
const SERVER_INSTRUCTIONS: &str = "Roku Vision controls Roku Cloud Emulator devices. Account tools call RCE directly. Call session_open first for the session tools. Each device minute costs money: close the session with session_close when the work is done.";

const DEVICE_START_EXTRA: &str =
    "The device runs until max_runtime or device_stop, also after the MCP server ends.";
const SESSION_OPEN_EXTRA: &str = "A host that this tool starts stops after 15 minutes with no input, and at the end of the MCP server.";

/// Configuration passed by the binary to construct an [`McpServer`].
#[derive(Clone)]
pub struct McpOptions {
    /// The active profile name.
    pub profile: String,
    /// The state folder that holds session host instance files.
    pub state_dir: PathBuf,
    /// The factory that builds an `Account` for account tools.
    pub account: AccountSource,
    /// Settings for child session hosts started by `session_open`.
    pub launcher: HostLauncher,
    /// The developer password of the `mcp` command, sent in a sideload request.
    pub dev_password: Option<Secret>,
    /// The default `max_runtime` of the config, for the cost text.
    pub default_max_runtime: Duration,
    /// The version text of the server info.
    pub version: String,
}

impl fmt::Debug for McpOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpOptions")
            .field("profile", &self.profile)
            .field("state_dir", &self.state_dir)
            .field("launcher", &self.launcher)
            .field("has_dev_password", &self.dev_password.is_some())
            .field("default_max_runtime", &self.default_max_runtime)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
struct McpInner {
    options: McpOptions,
    account: AccountCell,
    started: Mutex<StartedHosts>,
    open_lock: Mutex<()>,
}

/// The Roku Vision MCP server handler.
#[derive(Clone, Debug)]
pub struct McpServer {
    inner: Arc<McpInner>,
    tool_router: ToolRouter<Self>,
}

impl McpServer {
    /// Create a new MCP server with the given options.
    pub fn new(options: McpOptions) -> Self {
        let mut tool_router = Self::tool_router() + Self::session_router();
        let cost = cost_text(options.default_max_runtime);
        append_description(
            &mut tool_router,
            "device_start",
            &format!("{cost} {DEVICE_START_EXTRA}"),
        );
        append_description(
            &mut tool_router,
            "session_open",
            &format!("{cost} {SESSION_OPEN_EXTRA}"),
        );
        let account = AccountCell::new(Arc::clone(&options.account));
        Self {
            inner: Arc::new(McpInner {
                options,
                account,
                started: Mutex::new(StartedHosts::default()),
                open_lock: Mutex::new(()),
            }),
            tool_router,
        }
    }

    /// Close each non-window host that this server started.
    ///
    /// Window hosts stay open. Each failure writes one warning line to stderr.
    pub async fn shutdown(&self) {
        let entries = self.inner.started.lock().await.take_non_window();
        let state_dir = self.inner.options.state_dir.clone();
        let profile = self.inner.options.profile.clone();
        let mut tasks = JoinSet::new();
        for mut entry in entries {
            let state_dir = state_dir.clone();
            let profile = profile.clone();
            tasks.spawn(async move {
                if entry.child.try_exit().is_some() {
                    return;
                }
                let client = match entry.client.take() {
                    Some(client) => client,
                    None => {
                        let dir = InstanceDir::new(&state_dir);
                        match rv_api::live_instances(&dir, &profile).await {
                            Ok((live, notices)) => {
                                for notice in notices {
                                    warn(&notice.message);
                                }
                                match live.into_iter().find(|inst| inst.file.pid == entry.pid) {
                                    Some(inst) => {
                                        entry.device_id = Some(inst.file.device_id);
                                        inst.client
                                    }
                                    None => {
                                        warn(&format!(
                                            "the session host (process {}) has no instance file; it stops after its idle stop",
                                            entry.pid
                                        ));
                                        return;
                                    }
                                }
                            }
                            Err(err) => {
                                warn(&format!(
                                    "cannot list session hosts for process {}: {err}",
                                    entry.pid
                                ));
                                return;
                            }
                        }
                    }
                };
                let label = match entry.device_id {
                    Some(id) => format!("device {id}, pid {}", entry.pid),
                    None => format!("process {}", entry.pid),
                };
                match tokio::time::timeout(
                    SHUTDOWN_CLOSE_LIMIT,
                    client.close(&CloseRequest::default()),
                )
                .await
                {
                    Ok(Ok(_)) => {}
                    Ok(Err(err)) => {
                        warn(&format!("cannot close session host ({label}): {err}"));
                    }
                    Err(_) => {
                        warn(&format!(
                            "close of session host ({label}) reached the {} s time limit",
                            SHUTDOWN_CLOSE_LIMIT.as_secs()
                        ));
                    }
                }
                if !entry.child.wait(SHUTDOWN_EXIT_LIMIT).await {
                    warn(&format!(
                        "session host ({label}) did not exit in {} s",
                        SHUTDOWN_EXIT_LIMIT.as_secs()
                    ));
                }
            });
        }
        while tasks.join_next().await.is_some() {}
    }

    pub(crate) fn account(&self) -> &AccountCell {
        &self.inner.account
    }

    pub(crate) fn options(&self) -> &McpOptions {
        &self.inner.options
    }

    pub(crate) fn open_lock(&self) -> &Mutex<()> {
        &self.inner.open_lock
    }

    pub(crate) async fn add_started(&self, entry: StartedHost) {
        self.inner.started.lock().await.insert(entry);
    }

    pub(crate) async fn is_started_pid(&self, pid: u32) -> bool {
        self.inner.started.lock().await.contains_pid(pid)
    }

    pub(crate) async fn take_started_pid(&self, pid: u32) -> Option<StartedHost> {
        self.inner.started.lock().await.remove_pid(pid)
    }
}

/// Serve `server` on stdin and stdout until the client closes the connection or a signal arrives.
///
/// Calls [`McpServer::shutdown`] before exit.
pub async fn serve_stdio(server: McpServer) -> Result<()> {
    let running = server
        .clone()
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|err| Error::new(ErrorKind::Failed, format!("cannot start MCP server: {err}")))?;
    tokio::select! {
        _ = running.waiting() => {}
        _ = wait_for_signal() => {}
    }
    server.shutdown().await;
    Ok(())
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Build the cost notice for tools that can start a device.
///
/// The minutes round down, with a minimum of 1 minute.
pub(crate) fn cost_text(default_max_runtime: Duration) -> String {
    let minutes = (default_max_runtime.as_secs() / 60).max(1);
    format!(
        "Cost: RCE bills each device minute (USD 0.20 for each hour). The default max_runtime is {minutes} minutes."
    )
}

fn append_description<S>(router: &mut ToolRouter<S>, name: &str, extra: &str) {
    let Some(route) = router.map.get_mut(name) else {
        return;
    };
    let updated = match route.attr.description.as_deref() {
        Some(existing) if !existing.is_empty() => format!("{existing} {extra}"),
        _ => extra.to_owned(),
    };
    route.attr.description = Some(Cow::Owned(updated));
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                SERVER_NAME,
                self.inner.options.version.clone(),
            ))
            .with_instructions(SERVER_INSTRUCTIONS)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use rv_engine::{Error, ErrorKind};

    use super::{HostLauncher, McpOptions, McpServer, cost_text};

    #[tokio::test]
    async fn shutdown_with_no_started_host_returns_immediately() {
        let server = McpServer::new(McpOptions {
            profile: String::from("default"),
            state_dir: PathBuf::from("/nonexistent"),
            account: Arc::new(|| Err(Error::new(ErrorKind::Auth, "no token"))),
            launcher: HostLauncher {
                program: PathBuf::from("/nonexistent/roku-vision"),
                global_args: Vec::new(),
                dev_password_file: None,
                idle_stop: Duration::from_secs(900),
                window_available: false,
            },
            dev_password: None,
            default_max_runtime: Duration::from_secs(3600),
            version: String::from("0.0.0-test"),
        });
        tokio::time::timeout(Duration::from_secs(1), server.shutdown())
            .await
            .expect("shutdown with no host returns at once");
    }

    #[test]
    fn cost_text_formats_minutes() {
        assert_eq!(
            cost_text(Duration::from_secs(60 * 60)),
            "Cost: RCE bills each device minute (USD 0.20 for each hour). The default max_runtime is 60 minutes."
        );
        assert_eq!(
            cost_text(Duration::from_secs(45 * 60)),
            "Cost: RCE bills each device minute (USD 0.20 for each hour). The default max_runtime is 45 minutes."
        );
        assert_eq!(
            cost_text(Duration::from_secs(45 * 60 + 59)),
            "Cost: RCE bills each device minute (USD 0.20 for each hour). The default max_runtime is 45 minutes."
        );
        assert_eq!(
            cost_text(Duration::from_secs(10)),
            "Cost: RCE bills each device minute (USD 0.20 for each hour). The default max_runtime is 1 minutes."
        );
    }
}
