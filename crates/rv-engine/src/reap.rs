//! List and stop active device runs of the current user.

use std::time::{Duration, SystemTime};

use rce_client::classify_run;
use serde::Serialize;

use crate::Result;
use crate::account::{Account, StopOptions};
use crate::journal::JournalEntry;
use crate::time::parse_timestamp;
use crate::views::{DeviceState, Notice, NoticeCode, RunClassView, StopOutcome, cost_usd};

/// One active run of the current user that [`Account::reap_list`] reports.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReapItem {
    /// The numeric device ID.
    pub device_id: i64,
    /// The device name.
    pub device_name: String,
    /// The numeric run ID.
    pub run_id: i64,
    /// The ownership class of the run (`owned` or `user`).
    pub class: RunClassView,
    /// `true` when the journal of this profile holds the run ID.
    pub in_journal: bool,
    /// `true` when a protect pattern matches the device name.
    pub protected: bool,
    /// The start timestamp, if present.
    pub started_at: Option<String>,
    /// The maximum run time in seconds.
    pub max_runtime_secs: i64,
    /// The elapsed run time in seconds from `started_at` to now.
    pub runtime_secs: i64,
    /// The computed cost in USD for `runtime_secs`.
    pub cost_usd: f64,
}

/// The result of [`Account::reap_list`] and [`Account::reap_stop`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReapView {
    /// Active `owned` and `user` runs in the order of the device list.
    pub runs: Vec<ReapItem>,
    /// Journal entries of this profile that no longer have an active run.
    pub removed_journal: Vec<JournalEntry>,
    /// Outcomes of the stop requests sent by [`Account::reap_stop`].
    pub stopped: Vec<StopOutcome>,
    /// Notices collected by [`Account::reap_stop`] or the caller.
    pub notices: Vec<Notice>,
}

impl Account {
    /// List each active run of this user (`owned` or `user`), from the API and the journal.
    ///
    /// Remove each journal entry of this profile whose device does not run that run ID.
    pub async fn reap_list(&self) -> Result<ReapView> {
        let devices = self.client().list_devices().await?;
        let user = self.user().await?;
        let entries = self.journal().entries()?;
        let profile = &self.options().profile;
        let now = SystemTime::now();

        let mut runs = Vec::new();
        for device in &devices {
            let Some(running) = device.running_device.as_ref() else {
                continue;
            };
            let in_journal = entries
                .iter()
                .any(|entry| entry.profile == *profile && entry.run_id == running.id.0);
            let class = RunClassView::from(classify_run(&running.creator_id, &user.id, in_journal));
            if !matches!(class, RunClassView::Owned | RunClassView::User) {
                continue;
            }
            let protected = self.options().protect.matching(&device.name).is_some();
            let elapsed_secs = running
                .started_at
                .as_deref()
                .and_then(parse_timestamp)
                .and_then(|started| now.duration_since(started).ok())
                .map_or(0, |elapsed| elapsed.as_secs());
            let runtime_secs = i64::try_from(elapsed_secs).unwrap_or(i64::MAX);
            runs.push(ReapItem {
                device_id: device.id.0,
                device_name: device.name.clone(),
                run_id: running.id.0,
                class,
                in_journal,
                protected,
                started_at: running.started_at.clone(),
                max_runtime_secs: running.max_runtime,
                runtime_secs,
                cost_usd: cost_usd(Duration::from_secs(elapsed_secs)),
            });
        }

        let mut removed_journal = Vec::new();
        for entry in entries {
            if entry.profile != *profile {
                continue;
            }
            let active = devices.iter().any(|device| {
                device.id.0 == entry.device_id
                    && matches!(
                        DeviceState::from(device.status),
                        DeviceState::Pending | DeviceState::Running
                    )
                    && device
                        .running_device
                        .as_ref()
                        .is_some_and(|running| running.id.0 == entry.run_id)
            });
            if !active {
                let _ = self.journal().remove(&entry.profile, entry.run_id)?;
                removed_journal.push(entry);
            }
        }

        Ok(ReapView {
            runs,
            removed_journal,
            stopped: Vec::new(),
            notices: Vec::new(),
        })
    }

    /// Stop each run of `list` with `expected_run` and the 60 s wait.
    ///
    /// Skip a protected device unless `allow_protected` is `true`, and add a
    /// [`NoticeCode::ProtectedSkipped`] notice.
    pub async fn reap_stop(&self, mut list: ReapView, allow_protected: bool) -> Result<ReapView> {
        for item in &list.runs {
            if item.protected && !allow_protected {
                list.notices.push(Notice {
                    code: NoticeCode::ProtectedSkipped,
                    message: format!(
                        "the device '{}' matches the protect list; pass --allow-protected",
                        item.device_name
                    ),
                });
                continue;
            }
            let outcome = self
                .stop_device(
                    &item.device_id.to_string(),
                    StopOptions {
                        expected_run: Some(item.run_id),
                        force: false,
                        allow_protected,
                        wait: true,
                    },
                )
                .await?;
            list.stopped.push(outcome);
        }
        Ok(list)
    }
}
