//! Session host lookup, metadata view, and tracking of child hosts started by MCP.

use rv_api::{ApiClient, InstanceDir, InstanceFile, InstanceView, LiveInstance};
use rv_engine::{Error, ErrorKind, Result, SessionView};
use serde::Serialize;

use crate::launch::ChildHost;
use crate::warn;

/// Public host metadata returned by `session_status` and `session_open`.
///
/// Contains no bearer token.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct HostInfo {
    #[serde(flatten)]
    pub(crate) instance: InstanceView,
    pub(crate) started_by_mcp: bool,
}

impl HostInfo {
    /// Build host metadata from an instance file and optional session view.
    pub(crate) fn from_file(
        file: &InstanceFile,
        session: Option<&SessionView>,
        started_by_mcp: bool,
    ) -> Self {
        Self {
            instance: InstanceView::from_file(file, session),
            started_by_mcp,
        }
    }
}

/// One child session host started by this MCP server.
#[derive(Debug)]
pub(crate) struct StartedHost<C = ChildHost> {
    pub(crate) device_id: Option<i64>,
    pub(crate) pid: u32,
    pub(crate) window: bool,
    pub(crate) client: Option<ApiClient>,
    pub(crate) child: C,
}

/// The set of child session hosts started by this MCP server.
#[derive(Debug)]
pub(crate) struct StartedHosts<C = ChildHost> {
    entries: Vec<StartedHost<C>>,
}

impl<C> Default for StartedHosts<C> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<C> StartedHosts<C> {
    /// Record a newly started child host.
    pub(crate) fn insert(&mut self, entry: StartedHost<C>) {
        self.entries.push(entry);
    }

    /// Return `true` when this server started the host with `pid`.
    pub(crate) fn contains_pid(&self, pid: u32) -> bool {
        self.entries.iter().any(|entry| entry.pid == pid)
    }

    /// Remove and return the entry with `pid`, if present.
    pub(crate) fn remove_pid(&mut self, pid: u32) -> Option<StartedHost<C>> {
        let pos = self.entries.iter().position(|entry| entry.pid == pid)?;
        Some(self.entries.remove(pos))
    }

    /// Remove and return all entries started without a window (`window: false`).
    pub(crate) fn take_non_window(&mut self) -> Vec<StartedHost<C>> {
        let mut keep = Vec::new();
        let mut close = Vec::new();
        for entry in self.entries.drain(..) {
            if entry.window {
                keep.push(entry);
            } else {
                close.push(entry);
            }
        }
        self.entries = keep;
        close
    }
}

/// Find the live session host for `profile` and an optional `device` ID or name.
///
/// Writes each stale-instance notice to stderr.
pub(crate) async fn select_host(
    dir: &InstanceDir,
    profile: &str,
    device: Option<&str>,
) -> Result<LiveInstance> {
    let (mut live, notices) = rv_api::live_instances(dir, profile).await?;
    for notice in notices {
        warn(&notice.message);
    }
    match device {
        Some(target) => live
            .into_iter()
            .find(|inst| {
                inst.file.device_id.to_string() == target || inst.file.device_name == target
            })
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::NotFound,
                    format!(
                        "no session host runs for the device '{target}'; call session_open first"
                    ),
                )
            }),
        None => match live.len() {
            0 => Err(Error::new(
                ErrorKind::NotFound,
                "no session host runs; call session_open with a device first",
            )),
            1 => Ok(live.pop().expect("one live instance")),
            _ => {
                let names = live
                    .iter()
                    .map(|inst| format!("{} ({})", inst.file.device_name, inst.file.device_id))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(Error::new(
                    ErrorKind::Ambiguous,
                    format!("more than one session host runs ({names}); give the device argument"),
                ))
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{StartedHost, StartedHosts};

    #[test]
    fn started_hosts_tracks_entries_without_client() {
        let mut hosts: StartedHosts<()> = StartedHosts::default();
        hosts.insert(StartedHost {
            device_id: None,
            pid: 101,
            window: false,
            client: None,
            child: (),
        });
        hosts.insert(StartedHost {
            device_id: Some(7),
            pid: 202,
            window: true,
            client: None,
            child: (),
        });
        hosts.insert(StartedHost {
            device_id: Some(8),
            pid: 303,
            window: false,
            client: None,
            child: (),
        });

        assert!(hosts.contains_pid(101));
        assert!(hosts.contains_pid(202));
        assert!(!hosts.contains_pid(999));

        let removed = hosts.remove_pid(303).expect("remove 303");
        assert_eq!(removed.device_id, Some(8));
        assert!(!hosts.contains_pid(303));
        assert!(hosts.remove_pid(303).is_none());

        let non_window = hosts.take_non_window();
        assert_eq!(non_window.len(), 1);
        assert_eq!(non_window[0].pid, 101);
        assert!(non_window[0].client.is_none());
        assert!(!hosts.contains_pid(101));
        assert!(hosts.contains_pid(202));
    }
}
