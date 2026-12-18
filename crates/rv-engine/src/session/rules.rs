//! Pure session rules for retries, close decisions, and run times.

use std::time::{Duration, SystemTime};

use crate::error::{Error, ErrorKind, Result};
use crate::session::options::StopChoice;
use crate::session::view::{CloseReason, SessionState};
use crate::time::parse_timestamp;
use crate::views::{self, RunClassView};

/// Compute `first * 2^(attempt - 1)`, capped at `max`, with no overflow.
///
/// Attempt `0` counts as attempt `1`.
pub(crate) fn retry_delay(attempt: u32, first: Duration, max: Duration) -> Duration {
    let exponent = attempt.saturating_sub(1);
    let scaled = match 1_u32.checked_shl(exponent) {
        Some(factor) => first.saturating_mul(factor),
        None if first.is_zero() => Duration::ZERO,
        None => Duration::MAX,
    };
    scaled.min(max)
}

/// Action chosen by [`close_decision`] for a session close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseDecision {
    /// Send a stop request with `force` and record `reason`.
    Stop { force: bool, reason: CloseReason },
    /// Leave the device active and record `reason`.
    Leave(CloseReason),
}

/// Decide whether a session close stops the device or leaves it active.
pub(crate) fn close_decision(
    stop: StopChoice,
    started_by_session: bool,
    keep_running: bool,
    class: Option<RunClassView>,
    run_id: Option<i64>,
    state: &SessionState,
) -> Result<CloseDecision> {
    if matches!(state, SessionState::Stopped { .. }) {
        return Ok(CloseDecision::Leave(CloseReason::NotRunning));
    }

    match stop {
        StopChoice::Default => {
            if !started_by_session {
                Ok(CloseDecision::Leave(CloseReason::Attached))
            } else if keep_running {
                Ok(CloseDecision::Leave(CloseReason::KeepRunning))
            } else if run_id.is_none() {
                Ok(CloseDecision::Leave(CloseReason::NotRunning))
            } else {
                Ok(CloseDecision::Stop {
                    force: false,
                    reason: CloseReason::StopAtExit,
                })
            }
        }
        StopChoice::Keep => Ok(CloseDecision::Leave(CloseReason::KeepRunning)),
        StopChoice::Stop { force } => {
            let Some(id) = run_id else {
                return Ok(CloseDecision::Leave(CloseReason::NotRunning));
            };
            if class == Some(RunClassView::Foreign) && !force {
                return Err(Error::new(
                    ErrorKind::Refused,
                    format!("run {id} belongs to another user; pass --force to stop it"),
                ));
            }
            Ok(CloseDecision::Stop {
                force,
                reason: CloseReason::ExplicitStop,
            })
        }
    }
}

/// Elapsed time, left time, and estimated cost for an active run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RunTimes {
    pub(crate) runtime_secs: u64,
    pub(crate) remaining_secs: u64,
    pub(crate) cost_usd: f64,
}

/// Compute elapsed time, time left, and USD cost from `run_start` to `now`.
pub(crate) fn run_times(run_start: SystemTime, now: SystemTime, max_runtime_secs: i64) -> RunTimes {
    let runtime_secs = now
        .duration_since(run_start)
        .map_or(0, |elapsed| elapsed.as_secs());
    let max_secs = u64::try_from(max_runtime_secs).unwrap_or(0);
    let remaining_secs = max_secs.saturating_sub(runtime_secs);
    let cost_usd = views::cost_usd(Duration::from_secs(runtime_secs));
    RunTimes {
        runtime_secs,
        remaining_secs,
        cost_usd,
    }
}

/// Return the timestamp when the warning before `max_runtime_secs` fires.
pub(crate) fn warning_time(
    run_start: SystemTime,
    max_runtime_secs: i64,
    lead: Duration,
) -> SystemTime {
    let max_secs = u64::try_from(max_runtime_secs).unwrap_or(0);
    let offset = Duration::from_secs(max_secs).saturating_sub(lead);
    run_start + offset
}

/// Parse `started_at` when present and valid, else return `attach_time`.
pub(crate) fn attach_run_start(started_at: Option<&str>, attach_time: SystemTime) -> SystemTime {
    started_at.and_then(parse_timestamp).unwrap_or(attach_time)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use super::{
        CloseDecision, attach_run_start, close_decision, retry_delay, run_times, warning_time,
    };
    use crate::error::ErrorKind;
    use crate::session::options::StopChoice;
    use crate::session::view::{CloseReason, SessionState};
    use crate::views::{RunClassView, cost_usd};

    #[test]
    fn retry_delay_doubles_and_caps_without_overflow() {
        let first = Duration::from_secs(1);
        let max = Duration::from_secs(30);
        let expected = [1, 1, 2, 4, 8, 16, 30, 30, 30];
        for (attempt, secs) in expected.into_iter().enumerate() {
            assert_eq!(
                retry_delay(attempt as u32, first, max),
                Duration::from_secs(secs),
                "attempt {attempt}"
            );
        }
        assert_eq!(retry_delay(u32::MAX, first, max), max);
    }

    #[test]
    fn close_decision_matches_section_6_4_table() {
        let ready = SessionState::Ready;
        let stopped = SessionState::Stopped { proof: None };

        // Row 1: any stop choice when state is Stopped -> Leave(NotRunning).
        for choice in [
            StopChoice::Default,
            StopChoice::Keep,
            StopChoice::Stop { force: false },
            StopChoice::Stop { force: true },
        ] {
            let decision = close_decision(
                choice,
                true,
                false,
                Some(RunClassView::Owned),
                Some(10),
                &stopped,
            )
            .expect("row 1 stopped state");
            assert_eq!(decision, CloseDecision::Leave(CloseReason::NotRunning));
        }

        // Row 2: Default, started by session, keep_running false -> Stop(false, StopAtExit).
        assert_eq!(
            close_decision(
                StopChoice::Default,
                true,
                false,
                Some(RunClassView::Owned),
                Some(10),
                &ready,
            )
            .expect("row 2 default owned stop"),
            CloseDecision::Stop {
                force: false,
                reason: CloseReason::StopAtExit,
            }
        );

        // Row 3: Default, started by session, keep_running true -> Leave(KeepRunning).
        assert_eq!(
            close_decision(
                StopChoice::Default,
                true,
                true,
                Some(RunClassView::Owned),
                Some(10),
                &ready,
            )
            .expect("row 3 default keep_running"),
            CloseDecision::Leave(CloseReason::KeepRunning)
        );

        // Row 4: Default, attached (also for Owned class) -> Leave(Attached).
        assert_eq!(
            close_decision(
                StopChoice::Default,
                false,
                false,
                Some(RunClassView::Owned),
                Some(10),
                &ready,
            )
            .expect("row 4 default attached"),
            CloseDecision::Leave(CloseReason::Attached)
        );

        // Row 5: Keep -> Leave(KeepRunning).
        assert_eq!(
            close_decision(
                StopChoice::Keep,
                true,
                false,
                Some(RunClassView::Owned),
                Some(10),
                &ready,
            )
            .expect("row 5 explicit keep"),
            CloseDecision::Leave(CloseReason::KeepRunning)
        );

        // Row 6: Stop { force } on Owned or User -> Stop(force, ExplicitStop).
        for class in [RunClassView::Owned, RunClassView::User] {
            for force in [false, true] {
                assert_eq!(
                    close_decision(
                        StopChoice::Stop { force },
                        false,
                        true,
                        Some(class),
                        Some(10),
                        &ready,
                    )
                    .expect("row 6 stop owned or user"),
                    CloseDecision::Stop {
                        force,
                        reason: CloseReason::ExplicitStop,
                    }
                );
            }
        }

        // Row 7: Stop { force: false } on Foreign -> Refused error.
        let err = close_decision(
            StopChoice::Stop { force: false },
            false,
            false,
            Some(RunClassView::Foreign),
            Some(42),
            &ready,
        )
        .expect_err("row 7 foreign without force");
        assert_eq!(err.kind(), ErrorKind::Refused);
        assert_eq!(
            err.message(),
            "run 42 belongs to another user; pass --force to stop it"
        );

        // Row 8: Stop { force: true } on Foreign -> Stop(true, ExplicitStop).
        assert_eq!(
            close_decision(
                StopChoice::Stop { force: true },
                false,
                false,
                Some(RunClassView::Foreign),
                Some(42),
                &ready,
            )
            .expect("row 8 foreign with force"),
            CloseDecision::Stop {
                force: true,
                reason: CloseReason::ExplicitStop,
            }
        );

        // Extra rule: Stop with no run ID -> Leave(NotRunning).
        assert_eq!(
            close_decision(
                StopChoice::Stop { force: false },
                true,
                false,
                Some(RunClassView::Foreign),
                None,
                &ready,
            )
            .expect("explicit stop without run id"),
            CloseDecision::Leave(CloseReason::NotRunning)
        );
        assert_eq!(
            close_decision(
                StopChoice::Default,
                true,
                false,
                Some(RunClassView::Owned),
                None,
                &ready,
            )
            .expect("default stop without run id"),
            CloseDecision::Leave(CloseReason::NotRunning)
        );
    }

    #[test]
    fn run_times_before_at_and_after_limit() {
        let start = UNIX_EPOCH + Duration::from_secs(1_000);

        let before_start = run_times(start, start - Duration::from_secs(10), 600);
        assert_eq!(before_start.runtime_secs, 0);
        assert_eq!(before_start.remaining_secs, 600);
        assert_eq!(before_start.cost_usd, 0.0);

        let before_limit = run_times(start, start + Duration::from_secs(120), 600);
        assert_eq!(before_limit.runtime_secs, 120);
        assert_eq!(before_limit.remaining_secs, 480);
        assert_eq!(before_limit.cost_usd, cost_usd(Duration::from_secs(120)));

        let at_limit = run_times(start, start + Duration::from_secs(600), 600);
        assert_eq!(at_limit.runtime_secs, 600);
        assert_eq!(at_limit.remaining_secs, 0);
        assert_eq!(at_limit.cost_usd, cost_usd(Duration::from_secs(600)));

        let after_limit = run_times(start, start + Duration::from_secs(900), 600);
        assert_eq!(after_limit.runtime_secs, 900);
        assert_eq!(after_limit.remaining_secs, 0);
        assert_eq!(after_limit.cost_usd, cost_usd(Duration::from_secs(900)));

        let negative_limit = run_times(start, start + Duration::from_secs(30), -5);
        assert_eq!(negative_limit.runtime_secs, 30);
        assert_eq!(negative_limit.remaining_secs, 0);
    }

    #[test]
    fn warning_time_clamps_to_run_start() {
        let start = UNIX_EPOCH + Duration::from_secs(2_000);
        let lead = Duration::from_secs(300);

        assert_eq!(
            warning_time(start, 1_800, lead),
            start + Duration::from_secs(1_500)
        );
        assert_eq!(warning_time(start, 300, lead), start);
        assert_eq!(warning_time(start, 120, lead), start);
        assert_eq!(warning_time(start, -10, lead), start);
    }

    #[test]
    fn attach_run_start_uses_valid_timestamp_or_fallback() {
        let fallback = UNIX_EPOCH + Duration::from_secs(9_999);
        let expected = UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        assert_eq!(
            attach_run_start(Some("2023-11-14T22:13:20Z"), fallback),
            expected
        );
        assert_eq!(attach_run_start(None, fallback), fallback);
        assert_eq!(
            attach_run_start(Some("not-a-timestamp"), fallback),
            fallback
        );
    }
}
