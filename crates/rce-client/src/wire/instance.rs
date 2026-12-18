//! Wire types for the RCE Instance API.

use serde::Deserialize;

/// The input readiness answer from `/api/v0/input/ready`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct InputReady {
    /// True when the instance accepts input commands.
    pub ready: bool,
}
