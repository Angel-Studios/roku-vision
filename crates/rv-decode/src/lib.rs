//! The `VideoDecoder` trait, the three host decoder backends, the color convert,
//! PNG and JPEG stills, the audio buffer, and the Opus decoder.
//!
//! This crate is the one crate of the workspace that can hold `unsafe` code, because
//! each host decoder is a C or COM interface. Each `unsafe` block has a `SAFETY` comment.
#![deny(unsafe_op_in_unsafe_fn)]
#![deny(clippy::undocumented_unsafe_blocks)]
#![deny(clippy::multiple_unsafe_ops_per_block)]

mod annexb;
mod area;
mod audio;
mod backend;
mod color;
mod error;
#[cfg(target_os = "linux")]
mod ffmpeg;
mod frame;
#[cfg(target_os = "windows")]
mod mf;
#[cfg(feature = "opus")]
mod opus;
mod pipeline;
mod scale;
mod still;
mod thread;
#[cfg(target_os = "macos")]
mod vt;

pub use annexb::{
    AccessUnitSplitter, NAL_AUD, NAL_IDR, NAL_PPS, NAL_SLICE, NAL_SPS, NalUnits, is_keyframe,
    nal_type, nal_units, parameter_sets, to_avcc,
};
pub use area::{ActiveArea, AreaRule, BLACK_LUMA_MAX, Rect, UI_AREAS, detect_active_area};
pub use audio::{
    AUDIO_CHANNELS, AUDIO_RATE, AudioSlot, AudioStats, MAX_FRAMES, PcmBuffer, TARGET_FRAMES,
};
pub use backend::{
    BackendKind, DecoderInfo, HostReport, VideoDecoder, host_backend, host_fix, open, open_host,
    probe_host,
};
pub use color::{RgbaImage, i420_to_rgba};
pub use error::{DecodeError, DecodeErrorKind};
#[cfg(target_os = "linux")]
pub use ffmpeg::FfmpegDecoder;
pub use frame::{ColorSpec, Frame, Matrix, Range, nv12_to_i420};
#[cfg(target_os = "windows")]
pub use mf::MfDecoder;
#[cfg(feature = "opus")]
pub use opus::{AudioFeed, MAX_OPUS_FRAMES, OpusDecoder};
pub use pipeline::{DecodedFrame, DecoderStats, EncodedUnit, Pipeline};
pub use scale::downscale;
pub use still::{decode_png_rgba, encode_jpeg, encode_png};
pub use thread::{DecoderConfig, DecoderThread, FrameSlot, PushOutcome, UnitSender};
#[cfg(target_os = "macos")]
pub use vt::VtDecoder;
