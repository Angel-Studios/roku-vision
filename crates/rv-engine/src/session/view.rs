//! Serializable state, outcome, log, and event types for a session.

use serde::{Deserialize, Serialize};

use crate::error::Error;
use crate::logs::LogSource;
use crate::session::options::StateName;
use crate::views::{Notice, RunClassView};

/// Lifecycle state of a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionState {
    /// Start request sent, or attached device is `pending`.
    Starting,
    /// Device is `running`, not yet ready for input.
    Booting,
    /// Device accepts input.
    Ready,
    /// Stop request sent, wait for `shutdown` is active.
    Stopping,
    /// Device reached `shutdown`.
    Stopped {
        /// Final run record when available.
        proof: Option<RunProof>,
    },
    /// Session ended while the device stayed active.
    Closed,
    /// Session ended because of an error.
    Failed {
        /// Snake_case [`crate::ErrorKind`] name.
        kind: String,
        /// Human-readable error message.
        message: String,
    },
}

impl SessionState {
    /// Build a [`SessionState::Failed`] value from `err`.
    pub fn failed(err: &Error) -> Self {
        Self::Failed {
            kind: err.kind().as_str().to_owned(),
            message: err.message().to_owned(),
        }
    }

    /// Return the [`StateName`] that matches this state.
    pub fn name(&self) -> StateName {
        match self {
            Self::Starting => StateName::Starting,
            Self::Booting => StateName::Booting,
            Self::Ready => StateName::Ready,
            Self::Stopping => StateName::Stopping,
            Self::Stopped { .. } => StateName::Stopped,
            Self::Closed => StateName::Closed,
            Self::Failed { .. } => StateName::Failed,
        }
    }

    /// Return `true` when the session reached a terminal state.
    pub fn is_end(&self) -> bool {
        matches!(
            self,
            Self::Stopped { .. } | Self::Closed | Self::Failed { .. }
        )
    }
}

/// Video stream state of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VideoState {
    /// Video is disabled or has not started.
    Off,
    /// A connection attempt is active.
    Connecting {
        /// One-based attempt number.
        attempt: u32,
    },
    /// Video frames arrive on `transport`.
    Live {
        /// Active TURN transport (`udp` or `tls`).
        transport: String,
    },
    /// A retry wait is active after a transient video error.
    Retry {
        /// Attempt number that failed.
        attempt: u32,
        /// Delay before the next attempt in milliseconds.
        delay_ms: u64,
        /// Error message from the failed attempt.
        message: String,
    },
    /// Video ended permanently because of an error.
    Failed {
        /// Error message that caused the failure.
        message: String,
    },
}

/// Final run record summary returned after a device stops.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunProof {
    /// Numeric run ID.
    pub run_id: i64,
    /// Final run status text from RCE.
    pub status: String,
    /// Optional RFC 3339 end timestamp.
    pub ended_at: Option<String>,
    /// Total run time in seconds.
    pub runtime_secs: i64,
    /// Computed run cost in USD.
    pub cost_usd: f64,
}

/// Snapshot of a session returned by status calls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionView {
    /// Numeric device ID.
    pub device_id: i64,
    /// Device display name.
    pub device_name: String,
    /// Active run ID when known.
    pub run_id: Option<i64>,
    /// Ownership class of the run when known.
    pub class: Option<RunClassView>,
    /// `true` when the session did not start the run.
    pub attached: bool,
    /// `true` when default close keeps a started run active.
    pub keep_running: bool,
    /// Current session lifecycle state.
    pub state: SessionState,
    /// Current video stream state.
    pub video: VideoState,
    /// Configured maximum run time in seconds when known.
    pub max_runtime_secs: Option<i64>,
    /// Elapsed run time in seconds when known.
    pub runtime_secs: Option<u64>,
    /// Time left until `max_runtime_secs` in seconds when known.
    pub remaining_secs: Option<u64>,
    /// Estimated cost in USD when known.
    pub cost_usd: Option<f64>,
    /// Configured idle stop limit in seconds when enabled.
    pub idle_stop_secs: Option<u64>,
    /// Elapsed idle seconds since the last activity.
    pub idle_secs: u64,
    /// Names of remote keys currently held down.
    pub held_keys: Vec<String>,
    /// Results of the automatic first actions.
    pub first_actions: Vec<ActionView>,
    /// Accumulated non-fatal notices for this session.
    pub notices: Vec<Notice>,
}

/// Result of one automatic first action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionView {
    /// Kind of action that ran.
    pub action: ActionKind,
    /// `true` when the action succeeded.
    pub ok: bool,
    /// Optional detail or failure message.
    pub message: Option<String>,
}

/// Category of an automatic first action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionKind {
    /// Install a channel archive.
    Sideload,
    /// Launch a channel.
    Launch,
    /// Send remote key presses.
    Press,
    /// Send literal text input.
    Type,
}

/// Final outcome produced when a session closes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloseOutcome {
    /// Numeric device ID.
    pub device_id: i64,
    /// Run ID tracked by the session when known.
    pub run_id: Option<i64>,
    /// Ownership class of the run when known.
    pub class: Option<RunClassView>,
    /// Reason for the close decision.
    pub reason: CloseReason,
    /// `true` when the session sent a stop request.
    pub stop_sent: bool,
    /// `true` when the device reached `shutdown`.
    pub shutdown: bool,
    /// Final run record proof when available.
    pub proof: Option<RunProof>,
    /// Notices collected for the session and its close.
    pub notices: Vec<Notice>,
}

/// Reason why a session closed or stopped its device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    /// Default close stopped a run that the session started.
    StopAtExit,
    /// Caller requested an explicit stop.
    ExplicitStop,
    /// Device stayed active because `keep_running` or `Keep` applied.
    KeepRunning,
    /// Device stayed active because the session attached to the run.
    Attached,
    /// Device was already stopped or had no run ID.
    NotRunning,
    /// Idle stop timer triggered the close.
    IdleStop,
    /// Session failed and closed the run that it started.
    Failed,
}

/// Outcome returned when a session wait finishes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaitOutcome {
    /// Description of the satisfied wait condition.
    pub condition: String,
    /// Elapsed wait time in milliseconds.
    pub waited_ms: u64,
    /// Session state when the wait finished.
    pub state: SessionState,
    /// Video state when the wait finished.
    pub video: VideoState,
    /// Reference frame sequence for a stable picture wait.
    pub frame_sequence: Option<u64>,
    /// Last measured luma change fraction for a stable picture wait.
    pub changed_fraction: Option<f64>,
}

/// One stored line in a session log buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    /// Monotonic one-based cursor assigned to this line.
    pub cursor: u64,
    /// Line text with no end line break.
    pub text: String,
}

/// Page of log lines read from one session log buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogPage {
    /// Log stream source.
    pub source: LogSource,
    /// Returned log lines, oldest first.
    pub lines: Vec<LogEntry>,
    /// Cursor to pass as `after` on the next read.
    pub next_cursor: u64,
    /// Count of evicted lines above `after` before this read.
    pub dropped: u64,
    /// `true` when the log reader is currently connected.
    pub connected: bool,
}

/// Event broadcast to subscribers of a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum SessionEvent {
    /// The session lifecycle state changed.
    State {
        /// New session state.
        state: SessionState,
    },
    /// The video state changed.
    Video {
        /// New video state.
        video: VideoState,
    },
    /// The session recorded a new notice.
    Notice {
        /// Recorded notice.
        notice: Notice,
    },
    /// One automatic first action completed.
    Action {
        /// Completed action result.
        action: ActionView,
    },
    /// One log line arrived from a log reader.
    Log {
        /// Source of the log line.
        source: LogSource,
        /// Cursor assigned in the source log buffer.
        cursor: u64,
        /// Line text.
        text: String,
    },
    /// The session closed; this is the final event.
    Closed {
        /// Final close outcome.
        outcome: CloseOutcome,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::{json, to_value};

    use super::{
        ActionKind, ActionView, CloseOutcome, CloseReason, RunProof, SessionEvent, SessionState,
        VideoState,
    };
    use crate::error::{Error, ErrorKind};
    use crate::logs::LogSource;
    use crate::session::options::StateName;
    use crate::views::{Notice, NoticeCode, RunClassView};

    #[test]
    fn session_state_serializes_each_variant() {
        let proof = RunProof {
            run_id: 7,
            status: String::from("completed"),
            ended_at: Some(String::from("2026-12-17T00:00:00Z")),
            runtime_secs: 60,
            cost_usd: 0.003333,
        };
        assert_eq!(
            to_value(&SessionState::Starting).expect("json"),
            json!({"state": "starting"})
        );
        assert_eq!(
            to_value(&SessionState::Booting).expect("json"),
            json!({"state": "booting"})
        );
        assert_eq!(
            to_value(&SessionState::Ready).expect("json"),
            json!({"state": "ready"})
        );
        assert_eq!(
            to_value(&SessionState::Stopping).expect("json"),
            json!({"state": "stopping"})
        );
        assert_eq!(
            to_value(SessionState::Stopped {
                proof: Some(proof.clone())
            })
            .expect("json"),
            json!({
                "state": "stopped",
                "proof": {
                    "run_id": 7,
                    "status": "completed",
                    "ended_at": "2026-12-17T00:00:00Z",
                    "runtime_secs": 60,
                    "cost_usd": 0.003333
                }
            })
        );
        assert_eq!(
            to_value(&SessionState::Closed).expect("json"),
            json!({"state": "closed"})
        );
        let failed = SessionState::failed(&Error::new(ErrorKind::TimeLimit, "too slow"));
        assert_eq!(
            to_value(&failed).expect("json"),
            json!({"state": "failed", "kind": "time_limit", "message": "too slow"})
        );

        assert_eq!(SessionState::Starting.name(), StateName::Starting);
        assert_eq!(SessionState::Booting.name(), StateName::Booting);
        assert_eq!(SessionState::Ready.name(), StateName::Ready);
        assert_eq!(SessionState::Stopping.name(), StateName::Stopping);
        assert_eq!(
            SessionState::Stopped { proof: None }.name(),
            StateName::Stopped
        );
        assert_eq!(SessionState::Closed.name(), StateName::Closed);
        assert_eq!(failed.name(), StateName::Failed);

        assert!(!SessionState::Starting.is_end());
        assert!(!SessionState::Booting.is_end());
        assert!(!SessionState::Ready.is_end());
        assert!(!SessionState::Stopping.is_end());
        assert!(SessionState::Stopped { proof: Some(proof) }.is_end());
        assert!(SessionState::Closed.is_end());
        assert!(failed.is_end());
    }

    #[test]
    fn video_state_serializes_each_variant() {
        assert_eq!(
            to_value(&VideoState::Off).expect("json"),
            json!({"state": "off"})
        );
        assert_eq!(
            to_value(&VideoState::Connecting { attempt: 2 }).expect("json"),
            json!({"state": "connecting", "attempt": 2})
        );
        assert_eq!(
            to_value(&VideoState::Live {
                transport: String::from("udp"),
            })
            .expect("json"),
            json!({"state": "live", "transport": "udp"})
        );
        assert_eq!(
            to_value(&VideoState::Retry {
                attempt: 3,
                delay_ms: 4000,
                message: String::from("lost"),
            })
            .expect("json"),
            json!({"state": "retry", "attempt": 3, "delay_ms": 4000, "message": "lost"})
        );
        assert_eq!(
            to_value(&VideoState::Failed {
                message: String::from("no decoder"),
            })
            .expect("json"),
            json!({"state": "failed", "message": "no decoder"})
        );
    }

    #[test]
    fn session_event_serializes_each_variant() {
        assert_eq!(
            to_value(&SessionEvent::State {
                state: SessionState::Ready,
            })
            .expect("json"),
            json!({"event": "state", "state": {"state": "ready"}})
        );
        assert_eq!(
            to_value(&SessionEvent::Video {
                video: VideoState::Off,
            })
            .expect("json"),
            json!({"event": "video", "video": {"state": "off"}})
        );
        assert_eq!(
            to_value(&SessionEvent::Notice {
                notice: Notice {
                    code: NoticeCode::IdleStop,
                    message: String::from("idle"),
                },
            })
            .expect("json"),
            json!({"event": "notice", "notice": {"code": "idle_stop", "message": "idle"}})
        );
        assert_eq!(
            to_value(&SessionEvent::Action {
                action: ActionView {
                    action: ActionKind::Launch,
                    ok: true,
                    message: None,
                },
            })
            .expect("json"),
            json!({"event": "action", "action": {"action": "launch", "ok": true, "message": null}})
        );
        assert_eq!(
            to_value(&SessionEvent::Log {
                source: LogSource::Firmware,
                cursor: 3,
                text: String::from("hello"),
            })
            .expect("json"),
            json!({"event": "log", "source": "firmware", "cursor": 3, "text": "hello"})
        );
        let outcome = CloseOutcome {
            device_id: 11,
            run_id: Some(99),
            class: Some(RunClassView::Owned),
            reason: CloseReason::StopAtExit,
            stop_sent: true,
            shutdown: true,
            proof: None,
            notices: Vec::new(),
        };
        assert_eq!(
            to_value(&SessionEvent::Closed { outcome }).expect("json"),
            json!({
                "event": "closed",
                "outcome": {
                    "device_id": 11,
                    "run_id": 99,
                    "class": "owned",
                    "reason": "stop_at_exit",
                    "stop_sent": true,
                    "shutdown": true,
                    "proof": null,
                    "notices": []
                }
            })
        );
    }

    #[test]
    fn close_reason_serializes_as_snake_case() {
        let cases = [
            (CloseReason::StopAtExit, "stop_at_exit"),
            (CloseReason::ExplicitStop, "explicit_stop"),
            (CloseReason::KeepRunning, "keep_running"),
            (CloseReason::Attached, "attached"),
            (CloseReason::NotRunning, "not_running"),
            (CloseReason::IdleStop, "idle_stop"),
            (CloseReason::Failed, "failed"),
        ];
        for (reason, expected) in cases {
            assert_eq!(to_value(reason).expect("json"), json!(expected));
        }

        let notice_cases = [
            (NoticeCode::RuntimeWarning, "runtime_warning"),
            (NoticeCode::IdleStop, "idle_stop"),
            (NoticeCode::StopWaitTimeLimit, "stop_wait_time_limit"),
            (NoticeCode::RunEnded, "run_ended"),
            (NoticeCode::RunChanged, "run_changed"),
            (NoticeCode::NoRunRecord, "no_run_record"),
            (NoticeCode::ProtectedSkipped, "protected_skipped"),
            (NoticeCode::ReapNeedsApproval, "reap_needs_approval"),
        ];
        for (code, expected) in notice_cases {
            assert_eq!(to_value(code).expect("json"), json!(expected));
        }
    }
}
