//! Synthetic media clips, the H.264 packetizer, and the media stand-ins for tests.

mod clip;
pub(crate) mod janus;
mod packetize;
pub mod stun;
mod synthetic;
mod turn;

pub use clip::{live_clip_packets, read_replay_clip};

pub use janus::{JanusStandIn, JanusStandInConfig, JanusStandInCounters};
pub use packetize::packetize_h264;
pub use synthetic::{ReplayKind, ReplayPacket, SyntheticSpec, synthetic_clip, synthetic_sps};
pub use turn::{DropRule, TurnStandIn, TurnStandInConfig, TurnStandInCounters};
