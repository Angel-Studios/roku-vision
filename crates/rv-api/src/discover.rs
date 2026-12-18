//! Live session host discovery and stale instance file cleanup.

use std::time::Duration;

use rv_engine::{Error, ErrorKind, Notice, NoticeCode, Result};

use crate::client::ApiClient;
use crate::instance::{InstanceDir, InstanceFile};

/// The health check timeout used during host discovery.
///
/// The limit is longer than the connect limit of the client (2 s). Thus a host that does
/// not listen gives `unavailable` (a stale file), and only a host that accepts the connect
/// but does not answer gives `time_limit` (a busy host).
pub const HEALTH_LIMIT: Duration = Duration::from_secs(5);

/// A verified live session host and its typed client.
#[derive(Debug)]
pub struct LiveInstance {
    /// The parsed instance file.
    pub file: InstanceFile,
    /// The client connected to the host URL and token.
    pub client: ApiClient,
}

/// Read each instance file of `profile` and check `GET /v1/health` of each.
///
/// A file whose host refuses the connection (`unavailable`), or answers with a different
/// `pid`, is stale: remove it with `remove_if_pid` and emit a `stale_instance` notice.
/// A health check that reaches its time limit (`time_limit`) keeps the file, omits the
/// host from the list, and emits a `stale_instance` notice. A file of a different profile
/// stays on disk and is not in the returned list.
pub async fn live_instances(
    dir: &InstanceDir,
    profile: &str,
) -> Result<(Vec<LiveInstance>, Vec<Notice>)> {
    let files = dir.list()?;
    let mut live = Vec::new();
    let mut notices = Vec::new();
    for file in files {
        if file.profile != profile {
            continue;
        }
        let client = ApiClient::from_instance(&file)?;
        match client.health(HEALTH_LIMIT).await {
            Ok(health) if health.pid == file.pid => {
                live.push(LiveInstance { file, client });
            }
            Err(err) if err.kind() == ErrorKind::TimeLimit => {
                notices.push(Notice {
                    code: NoticeCode::StaleInstance,
                    message: format!(
                        "the host of device {} did not answer in {} s",
                        file.device_id,
                        HEALTH_LIMIT.as_secs()
                    ),
                });
            }
            _ => {
                if dir.remove_if_pid(file.device_id, file.pid)? {
                    notices.push(Notice {
                        code: NoticeCode::StaleInstance,
                        message: format!(
                            "removed the instance file of device {}: its host does not answer",
                            file.device_id
                        ),
                    });
                }
            }
        }
    }
    Ok((live, notices))
}

/// Select the live session host for a command.
///
/// - When `device` is `Some`, match the device ID (decimal text) or device name.
///   No match returns `Ok((None, notices))`.
/// - When `device` is `None`, return the sole live host, `None` when none runs, or an
///   `Ambiguous` error when two or more hosts run.
pub async fn find_host(
    dir: &InstanceDir,
    profile: &str,
    device: Option<&str>,
) -> Result<(Option<LiveInstance>, Vec<Notice>)> {
    let (mut live, notices) = live_instances(dir, profile).await?;
    match device {
        Some(target) => {
            let found = live.into_iter().find(|inst| {
                inst.file.device_id.to_string() == target || inst.file.device_name == target
            });
            Ok((found, notices))
        }
        None => match live.len() {
            0 => Ok((None, notices)),
            1 => Ok((live.pop(), notices)),
            _ => {
                let names = live
                    .iter()
                    .map(|inst| format!("{} ({})", inst.file.device_name, inst.file.device_id))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(Error::new(
                    ErrorKind::Ambiguous,
                    format!("more than one session host runs ({names}); pass --device"),
                ))
            }
        },
    }
}
