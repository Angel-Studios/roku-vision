//! The media stack for RCE video and audio: Janus signaling, the TURN client,
//! WebRTC in RTP mode, the H.264 access unit assembler, Opus packets, and the
//! clip format.
//!
//! This crate depends on no workspace crate. It takes a [`MediaParams`] value
//! and knows no RCE API, engine, or surface.
//!
//! - [`MediaSecret`] holds secret text with no readable `Debug` output.
//! - [`MediaError`], [`MediaErrorKind`], and [`Stage`] describe failures.
//! - [`MediaParams`], [`IceServerConfig`], [`TurnServer`], [`TurnTransport`],
//!   [`TurnPolicy`], and [`parse_turn_servers`] describe session inputs and
//!   TURN server selection.
//! - [`stun`] holds the STUN and TURN message codec, `ChannelData`, and
//!   `StreamFramer`.
//! - [`TurnClient`], [`TurnConfig`], [`TurnState`], [`TurnEvent`], and
//!   [`TurnCounters`] implement the sans-IO TURN client state machine.
//! - [`TlsRoots`] selects the trust store for WSS and TURN over TLS.
//! - [`Incoming`], [`Jsep`], [`TrickleCandidate`], and [`parse_incoming`] parse
//!   incoming Janus signaling messages.
//! - [`run`], [`MediaOptions`], [`Timeouts`], [`MediaSink`], [`MediaState`],
//!   [`FallbackReason`], [`MediaStats`], and [`MediaReport`] run one WebRTC
//!   media session over TURN and Janus.
#![forbid(unsafe_code)]

mod assembler;
mod clip;
mod error;
mod h264;
mod janus;
mod opus;
mod params;
mod record;
mod rtc;
mod secret;
mod session;
mod sink;
pub mod stun;
mod tls;
mod turn;
mod turn_io;

pub use assembler::{
    AssemblerConfig, AssemblerStats, H264Assembler, RtpIn, SeqExtender, TimestampExtender,
};
pub use clip::{
    ClipAudioHeader, ClipHeader, ClipKind, ClipReader, ClipRecord, ClipStats, ClipVideoHeader,
    ClipWriter, IntervalStats, SpsStats, assemble_clip, clip_stats, read_clip, trim, write_clip,
    write_ogg_opus,
};
pub use error::{MediaError, MediaErrorKind, Stage};
pub use h264::{
    AccessUnit, NAL_AUD, NAL_IDR, NAL_PPS, NAL_SEI, NAL_SLICE, NAL_SPS, SpsInfo, nal_type,
    parse_sps,
};
pub use janus::{Incoming, Jsep, TrickleCandidate, parse_incoming};
pub use opus::{OpusPacket, OpusPath};
pub use params::{
    IceServerConfig, MediaParams, TurnPolicy, TurnServer, TurnTransport, parse_turn_servers,
};
pub use secret::MediaSecret;
pub use session::{MediaOptions, Timeouts, run};
pub use sink::{FallbackReason, MediaReport, MediaSink, MediaState, MediaStats};
pub use tls::TlsRoots;
pub use turn::{TurnClient, TurnConfig, TurnCounters, TurnEvent, TurnState};
