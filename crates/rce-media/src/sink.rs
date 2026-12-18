//! Media sink trait, session state notifications, statistics, and reports.

use std::time::Duration;

use crate::assembler::AssemblerStats;
use crate::h264::AccessUnit;
use crate::opus::OpusPacket;
use crate::params::TurnTransport;
use crate::turn::TurnCounters;

/// Consumer interface called from the media session loop.
///
/// Implementations must not block.
pub trait MediaSink: Send {
    /// Deliver one assembled H.264 access unit.
    fn video(&mut self, unit: AccessUnit);

    /// Deliver one received Opus audio packet.
    fn audio(&mut self, packet: OpusPacket);

    /// Notify the consumer of a session state transition.
    fn state(&mut self, state: MediaState) {
        let _ = state;
    }
}

/// Lifecycle states emitted by [`crate::run`] through [`MediaSink::state`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaState {
    /// A new connection attempt started on `transport`.
    Connecting {
        /// The TURN transport selected for this attempt.
        transport: TurnTransport,
    },
    /// ICE and DTLS reached the connected state.
    Connected {
        /// The active TURN transport.
        transport: TurnTransport,
    },
    /// The first keyframe access unit went to the sink.
    Live {
        /// The active TURN transport.
        transport: TurnTransport,
    },
    /// `TurnPolicy::Auto` switched away from `from` to the next transport.
    Fallback {
        /// The transport that failed or timed out.
        from: TurnTransport,
        /// The reason for the fallback.
        reason: FallbackReason,
    },
}

/// Why `TurnPolicy::Auto` switched from UDP to TLS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackReason {
    /// The UDP TURN connect or allocation failed with `Timeout` or `Unavailable`.
    UdpTurnFailed,
    /// ICE and DTLS did not connect within `Timeouts::ice` on UDP.
    UdpIceTimeout,
}

/// Counters and timing metrics recorded during one media session attempt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaStats {
    /// H.264 assembler counters.
    pub video: AssemblerStats,
    /// Total H.264 RTP payload bytes received.
    pub video_bytes: u64,
    /// Total Opus audio packets delivered to the sink.
    pub audio_packets: u64,
    /// Total Opus RTP payload bytes received.
    pub audio_bytes: u64,
    /// Total absent audio sequence numbers counted by `OpusPath`.
    pub audio_lost: u64,
    /// Total video NACK packets sent, from `str0m` ingress stats.
    pub nacks_sent: u64,
    /// Elapsed time from the start of [`crate::run`] to the first media packet.
    pub first_packet: Option<Duration>,
    /// Elapsed time from the start of [`crate::run`] to the first keyframe unit.
    pub first_keyframe: Option<Duration>,
    /// TURN client counters for the attempt.
    pub turn: TurnCounters,
}

/// Summary returned by [`crate::run`] when cancelled cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaReport {
    /// The TURN transport used by the final attempt.
    pub transport: TurnTransport,
    /// The fallback reason when `TurnPolicy::Auto` switched from UDP to TLS.
    pub fallback: Option<FallbackReason>,
    /// Session statistics for the final attempt.
    pub stats: MediaStats,
    /// Number of RTP records written to the clip file, when enabled.
    pub clip_records: Option<u64>,
}
