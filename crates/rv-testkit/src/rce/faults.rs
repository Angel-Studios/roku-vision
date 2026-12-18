//! Fault table for the RCE stand-in.

use std::time::Duration;

use serde_json::Value;

#[derive(Debug, Clone)]
pub(crate) enum FaultOutcome {
    Fail { status: u16, body: Value },
    Redirect { location: String },
}

#[derive(Debug, Clone)]
struct DelayEntry {
    method: String,
    path: String,
    delay: Duration,
    remaining: u32,
}

#[derive(Debug, Clone)]
struct OutcomeEntry {
    method: String,
    path: String,
    outcome: FaultOutcome,
    remaining: u32,
}

#[derive(Debug, Default)]
pub(crate) struct FaultTable {
    delays: Vec<DelayEntry>,
    outcomes: Vec<OutcomeEntry>,
}

impl FaultTable {
    pub(crate) fn add_delay(&mut self, method: &str, path: &str, delay: Duration, times: u32) {
        if times == 0 {
            return;
        }
        self.delays.push(DelayEntry {
            method: method.to_owned(),
            path: path.to_owned(),
            delay,
            remaining: times,
        });
    }

    pub(crate) fn add_fail(
        &mut self,
        method: &str,
        path: &str,
        status: u16,
        body: Value,
        times: u32,
    ) {
        if times == 0 {
            return;
        }
        self.outcomes.push(OutcomeEntry {
            method: method.to_owned(),
            path: path.to_owned(),
            outcome: FaultOutcome::Fail { status, body },
            remaining: times,
        });
    }

    pub(crate) fn add_redirect(&mut self, method: &str, path: &str, location: &str, times: u32) {
        if times == 0 {
            return;
        }
        self.outcomes.push(OutcomeEntry {
            method: method.to_owned(),
            path: path.to_owned(),
            outcome: FaultOutcome::Redirect {
                location: location.to_owned(),
            },
            remaining: times,
        });
    }

    /// Consume at most one delay and at most one outcome for the given method and path.
    pub(crate) fn take(
        &mut self,
        method: &str,
        path: &str,
    ) -> (Option<Duration>, Option<FaultOutcome>) {
        let mut delay = None;
        if let Some(pos) = self
            .delays
            .iter()
            .position(|entry| entry.method.eq_ignore_ascii_case(method) && entry.path == path)
        {
            delay = Some(self.delays[pos].delay);
            self.delays[pos].remaining -= 1;
            if self.delays[pos].remaining == 0 {
                self.delays.remove(pos);
            }
        }

        let mut outcome = None;
        if let Some(pos) = self
            .outcomes
            .iter()
            .position(|entry| entry.method.eq_ignore_ascii_case(method) && entry.path == path)
        {
            outcome = Some(self.outcomes[pos].outcome.clone());
            self.outcomes[pos].remaining -= 1;
            if self.outcomes[pos].remaining == 0 {
                self.outcomes.remove(pos);
            }
        }

        (delay, outcome)
    }
}
