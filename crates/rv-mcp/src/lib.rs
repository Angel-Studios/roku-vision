//! The MCP tools for Roku Vision on stdio.
#![forbid(unsafe_code)]

mod account;
mod hosts;
mod launch;
mod params;
mod result;
mod server;
mod tools_account;
mod tools_session;

use std::time::Duration;

pub use account::AccountSource;
pub use launch::HostLauncher;
pub use server::{McpOptions, McpServer, serve_stdio};

/// The idle stop of a host that the MCP server starts.
pub const DEFAULT_IDLE_STOP: Duration = Duration::from_secs(15 * 60);

/// Write one warning line to stderr. Ignore write errors when stderr is closed.
pub(crate) fn warn(message: &str) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "warning: {message}");
}

/// The default width of a still for an agent, in pixels.
pub const DEFAULT_STILL_WIDTH: u32 = 960;

/// The names of the 25 MCP tools, in the order of the project plan.
pub const TOOL_NAMES: &[&str] = &[
    "account_info",
    "devices_list",
    "device_create",
    "device_update",
    "device_start",
    "device_stop",
    "runs_list",
    "snapshots_list",
    "snapshot_create",
    "snapshot_update",
    "snapshot_delete",
    "firmware_list",
    "session_open",
    "session_status",
    "session_close",
    "screenshot",
    "press",
    "type_text",
    "wait_stable",
    "apps_list",
    "app_launch",
    "active_app",
    "ecp_query",
    "sideload",
    "logs_read",
];
