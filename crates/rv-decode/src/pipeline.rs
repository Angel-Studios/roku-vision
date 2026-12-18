//! Synchronous decode pipeline with keyframe wait, reset, timestamp FIFO, and stats.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::annexb::parameter_sets;
use crate::backend::{DecoderInfo, VideoDecoder};
use crate::error::{DecodeError, DecodeErrorKind};
use crate::frame::Frame;

/// One Annex-B access unit with its timestamp, flags, and arrival instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedUnit {
    /// Annex-B bytes of one access unit.
    pub data: Vec<u8>,
    /// Extended RTP timestamp in 90 kHz ticks.
    pub timestamp: u64,
    /// Whether an IDR slice is in this unit.
    pub keyframe: bool,
    /// Whether this unit is the first unit after a loss or a dropped unit.
    pub after_loss: bool,
    /// Instant when this unit arrived.
    pub arrival: Instant,
}

/// One decoded frame with sequence number, timestamp, and decode time.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    /// The decoded I420 frame.
    pub frame: Frame,
    /// Sequence number of this output frame, with `1` for the first frame.
    pub sequence: u64,
    /// Timestamp of the unit that gave this frame.
    pub timestamp: u64,
    /// Whether the unit that gave this frame was a keyframe.
    pub keyframe: bool,
    /// Arrival instant of the unit that gave this frame.
    pub arrival: Instant,
    /// Instant when this frame finished decode.
    pub decoded_at: Instant,
    /// Time spent in the backend call that gave this frame.
    pub decode_time: Duration,
}

/// Cumulative counters and last error of a [`Pipeline`] or decoder thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecoderStats {
    /// Total access units pushed into the pipeline.
    pub units_in: u64,
    /// Access units sent to the backend decoder.
    pub units_decoded: u64,
    /// Access units skipped before decode (or after failure).
    pub units_skipped: u64,
    /// Access units dropped at the input queue of the decoder thread.
    pub units_dropped: u64,
    /// Total valid decoded frames produced.
    pub frames_out: u64,
    /// Total decode or flush errors (including zero-size frames).
    pub errors: u64,
    /// Total successful backend resets.
    pub resets: u64,
    /// Sum of backend decode and flush call durations.
    pub decode_time_total: Duration,
    /// Longest single backend decode or flush call duration.
    pub decode_time_max: Duration,
    /// Most recent decode, flush, reset, or panic error.
    pub last_error: Option<DecodeError>,
    /// True after a backend reset failed or the decoder panicked.
    pub failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    WaitKeyframe,
    Decode,
}

#[derive(Debug, Clone, Copy)]
struct UnitMeta {
    timestamp: u64,
    keyframe: bool,
    arrival: Instant,
}

/// Decode pipeline around one [`VideoDecoder`].
///
/// The pipeline starts in keyframe wait state. It absorbs decode errors into [`DecoderStats`],
/// resets the backend after a loss or error, and waits for the next keyframe.
pub struct Pipeline {
    backend: Box<dyn VideoDecoder>,
    state: State,
    needs_reset: bool,
    pending: VecDeque<UnitMeta>,
    last_meta: Option<UnitMeta>,
    stats: DecoderStats,
    next_sequence: u64,
}

impl Pipeline {
    /// Wrap `backend` in a new pipeline.
    #[must_use]
    pub fn new(backend: Box<dyn VideoDecoder>) -> Self {
        Self {
            backend,
            state: State::WaitKeyframe,
            needs_reset: false,
            pending: VecDeque::new(),
            last_meta: None,
            stats: DecoderStats::default(),
            next_sequence: 1,
        }
    }

    /// Return the info of the wrapped backend.
    #[must_use]
    pub fn info(&self) -> DecoderInfo {
        self.backend.info()
    }

    /// Push one [`EncodedUnit`] into the pipeline and return zero or more decoded frames.
    pub fn push(&mut self, unit: EncodedUnit) -> Vec<DecodedFrame> {
        self.stats.units_in += 1;
        if self.stats.failed {
            self.stats.units_skipped += 1;
            return Vec::new();
        }

        if unit.after_loss {
            self.state = State::WaitKeyframe;
            self.needs_reset = true;
        }

        if self.state == State::WaitKeyframe {
            if !unit.keyframe {
                self.stats.units_skipped += 1;
                return Vec::new();
            }
            if self.stats.frames_out == 0 && parameter_sets(&unit.data).is_none() {
                self.stats.units_skipped += 1;
                return Vec::new();
            }
            if self.needs_reset {
                if let Err(err) = self.backend.reset() {
                    self.stats.failed = true;
                    self.stats.last_error = Some(err);
                    self.pending.clear();
                    self.stats.units_skipped += 1;
                    return Vec::new();
                }
                self.stats.resets += 1;
                self.needs_reset = false;
                self.pending.clear();
            }
            self.state = State::Decode;
        }

        self.stats.units_decoded += 1;
        let meta = UnitMeta {
            timestamp: unit.timestamp,
            keyframe: unit.keyframe,
            arrival: unit.arrival,
        };
        self.pending.push_back(meta);
        self.last_meta = Some(meta);

        let start = Instant::now();
        let result = self.backend.decode(&unit.data);
        let elapsed = start.elapsed();
        self.record_time(elapsed);

        self.finish_call(result, elapsed, meta)
    }

    /// Flush the wrapped backend and return any held frames.
    pub fn flush(&mut self) -> Vec<DecodedFrame> {
        if self.stats.failed {
            return Vec::new();
        }
        let start = Instant::now();
        let result = self.backend.flush();
        let elapsed = start.elapsed();
        self.record_time(elapsed);

        let fallback = self.last_meta.unwrap_or(UnitMeta {
            timestamp: 0,
            keyframe: false,
            arrival: start,
        });
        self.finish_call(result, elapsed, fallback)
    }

    /// Return the current cumulative statistics.
    #[must_use]
    pub fn stats(&self) -> &DecoderStats {
        &self.stats
    }

    fn record_time(&mut self, elapsed: Duration) {
        self.stats.decode_time_total += elapsed;
        if elapsed > self.stats.decode_time_max {
            self.stats.decode_time_max = elapsed;
        }
    }

    fn record_error(&mut self, err: DecodeError) {
        self.stats.errors += 1;
        self.stats.last_error = Some(err);
        self.pending.clear();
        self.state = State::WaitKeyframe;
        self.needs_reset = true;
    }

    fn finish_call(
        &mut self,
        result: Result<Vec<Frame>, DecodeError>,
        decode_time: Duration,
        fallback: UnitMeta,
    ) -> Vec<DecodedFrame> {
        let frames = match result {
            Ok(frames) => frames,
            Err(err) => {
                self.record_error(err);
                return Vec::new();
            }
        };

        if frames
            .iter()
            .any(|frame| frame.width == 0 || frame.height == 0)
        {
            self.record_error(DecodeError::new(
                DecodeErrorKind::Unsupported,
                "The decoder gave a frame with zero width or height.",
            ));
            return Vec::new();
        }

        let decoded_at = Instant::now();
        let mut out = Vec::with_capacity(frames.len());
        for frame in frames {
            let meta = self.pending.pop_front().unwrap_or(fallback);
            let sequence = self.next_sequence;
            self.next_sequence += 1;
            self.stats.frames_out += 1;
            out.push(DecodedFrame {
                frame,
                sequence,
                timestamp: meta.timestamp,
                keyframe: meta.keyframe,
                arrival: meta.arrival,
                decoded_at,
                decode_time,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annexb::{NAL_AUD, NAL_IDR, NAL_PPS, NAL_SLICE, NAL_SPS, nal_type, nal_units};
    use crate::backend::BackendKind;
    use crate::frame::ColorSpec;

    const CMD_OK: u8 = 0;
    const CMD_ERR: u8 = 1;
    const CMD_ZERO: u8 = 2;
    const CMD_TWO: u8 = 3;
    const CMD_HOLD: u8 = 4;

    struct FakeDecoder {
        fail_reset: bool,
        reset_calls: usize,
        decoded_cmds: Vec<u8>,
        flush_frames: usize,
    }

    impl FakeDecoder {
        fn new() -> Self {
            Self {
                fail_reset: false,
                reset_calls: 0,
                decoded_cmds: Vec::new(),
                flush_frames: 0,
            }
        }
    }

    fn make_frame(width: u32, height: u32, fill: u8) -> Frame {
        Frame {
            width,
            height,
            y: vec![fill; (width * height) as usize],
            u: vec![fill; (width.div_ceil(2) * height.div_ceil(2)) as usize],
            v: vec![fill; (width.div_ceil(2) * height.div_ceil(2)) as usize],
            color: ColorSpec::default(),
        }
    }

    fn make_unit(keyframe: bool, with_ps: bool, cmd: u8, ts: u64, after_loss: bool) -> EncodedUnit {
        let mut data = Vec::new();
        data.extend_from_slice(&[0, 0, 0, 1, NAL_AUD, 0xf0]);
        if with_ps {
            data.extend_from_slice(&[0, 0, 0, 1, 0x60 | NAL_SPS, 0x42, 0xc0]);
            data.extend_from_slice(&[0, 0, 0, 1, 0x60 | NAL_PPS, 0xce, 0x3c]);
        }
        let slice_type = if keyframe { NAL_IDR } else { NAL_SLICE };
        data.extend_from_slice(&[0, 0, 0, 1, slice_type, cmd]);
        EncodedUnit {
            data,
            timestamp: ts,
            keyframe,
            after_loss,
            arrival: Instant::now(),
        }
    }

    fn extract_cmd(unit: &[u8]) -> u8 {
        nal_units(unit)
            .find(|nal| matches!(nal_type(nal), NAL_SLICE | NAL_IDR))
            .and_then(|nal| nal.get(1).copied())
            .unwrap_or(CMD_OK)
    }

    impl VideoDecoder for FakeDecoder {
        fn info(&self) -> DecoderInfo {
            DecoderInfo {
                backend: BackendKind::Libavcodec,
                name: "fake".to_owned(),
                version: None,
                hardware: Some(false),
            }
        }

        fn decode(&mut self, unit: &[u8]) -> Result<Vec<Frame>, DecodeError> {
            let cmd = extract_cmd(unit);
            self.decoded_cmds.push(cmd);
            match cmd {
                CMD_ERR => Err(DecodeError::new(DecodeErrorKind::InvalidData, "bad unit")),
                CMD_ZERO => Ok(vec![make_frame(2, 2, 1), make_frame(0, 2, 2)]),
                CMD_TWO => Ok(vec![make_frame(2, 2, 1), make_frame(2, 2, 2)]),
                CMD_HOLD => Ok(Vec::new()),
                _ => Ok(vec![make_frame(2, 2, cmd)]),
            }
        }

        fn flush(&mut self) -> Result<Vec<Frame>, DecodeError> {
            let count = self.flush_frames;
            self.flush_frames = 0;
            Ok((0..count).map(|i| make_frame(2, 2, i as u8)).collect())
        }

        fn reset(&mut self) -> Result<(), DecodeError> {
            self.reset_calls += 1;
            if self.fail_reset {
                Err(DecodeError::new(DecodeErrorKind::Backend, "reset failed"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn waits_for_keyframe_and_parameter_sets() {
        let mut pipeline = Pipeline::new(Box::new(FakeDecoder::new()));
        assert!(
            pipeline
                .push(make_unit(false, false, CMD_OK, 1, false))
                .is_empty()
        );
        assert!(
            pipeline
                .push(make_unit(true, false, CMD_OK, 2, false))
                .is_empty()
        );

        let out = pipeline.push(make_unit(true, true, CMD_OK, 3, false));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].sequence, 1);
        assert_eq!(out[0].timestamp, 3);
        assert!(out[0].keyframe);

        let stats = pipeline.stats();
        assert_eq!(stats.units_in, 3);
        assert_eq!(stats.units_decoded, 1);
        assert_eq!(stats.units_skipped, 2);
        assert_eq!(stats.frames_out, 1);
    }

    #[test]
    fn after_loss_resets_before_next_keyframe() {
        let mut pipeline = Pipeline::new(Box::new(FakeDecoder::new()));
        assert_eq!(
            pipeline
                .push(make_unit(true, true, CMD_OK, 10, false))
                .len(),
            1
        );

        // A P unit with after_loss sets wait and skips itself.
        assert!(
            pipeline
                .push(make_unit(false, false, CMD_OK, 20, true))
                .is_empty()
        );
        // The next keyframe triggers reset and decodes (parameter sets already seen).
        let out = pipeline.push(make_unit(true, false, CMD_OK, 30, false));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].timestamp, 30);
        assert_eq!(pipeline.stats().resets, 1);

        // A keyframe with after_loss triggers reset and decodes immediately.
        let out = pipeline.push(make_unit(true, true, CMD_OK, 40, true));
        assert_eq!(out.len(), 1);
        assert_eq!(pipeline.stats().resets, 2);
        assert_eq!(pipeline.stats().units_decoded, 3);
        assert_eq!(pipeline.stats().units_skipped, 1);
    }

    #[test]
    fn error_sets_wait_clears_fifo_and_skips_p_unit() {
        let mut pipeline = Pipeline::new(Box::new(FakeDecoder::new()));
        assert!(
            pipeline
                .push(make_unit(true, true, CMD_OK, 10, false))
                .len()
                == 1
        );
        // Hold one timestamp in FIFO.
        assert!(
            pipeline
                .push(make_unit(false, false, CMD_HOLD, 20, false))
                .is_empty()
        );
        // Next unit errors: clears FIFO and sets wait.
        assert!(
            pipeline
                .push(make_unit(false, false, CMD_ERR, 30, false))
                .is_empty()
        );
        // Next P unit is skipped.
        assert!(
            pipeline
                .push(make_unit(false, false, CMD_OK, 40, false))
                .is_empty()
        );
        // Next keyframe gets its own timestamp (20 was cleared).
        let out = pipeline.push(make_unit(true, true, CMD_OK, 50, false));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].timestamp, 50);

        let stats = pipeline.stats();
        assert_eq!(stats.errors, 1);
        assert_eq!(stats.resets, 1);
        assert_eq!(stats.units_skipped, 1);
        assert!(stats.last_error.is_some());
    }

    #[test]
    fn two_frames_from_one_unit_take_two_fifo_entries() {
        let mut pipeline = Pipeline::new(Box::new(FakeDecoder::new()));
        assert!(
            pipeline
                .push(make_unit(true, true, CMD_HOLD, 100, false))
                .is_empty()
        );
        let out = pipeline.push(make_unit(false, false, CMD_TWO, 200, false));
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].timestamp, 100);
        assert!(out[0].keyframe);
        assert_eq!(out[0].sequence, 1);
        assert_eq!(out[1].timestamp, 200);
        assert!(!out[1].keyframe);
        assert_eq!(out[1].sequence, 2);
    }

    #[test]
    fn failed_reset_sets_failed_and_skips_later_units() {
        let mut fake = FakeDecoder::new();
        fake.fail_reset = true;
        fake.flush_frames = 1;
        let mut pipeline = Pipeline::new(Box::new(fake));
        assert_eq!(
            pipeline.push(make_unit(true, true, CMD_OK, 1, false)).len(),
            1
        );

        assert!(
            pipeline
                .push(make_unit(true, true, CMD_OK, 2, true))
                .is_empty()
        );
        assert!(pipeline.stats().failed);
        assert!(pipeline.stats().last_error.is_some());

        assert!(
            pipeline
                .push(make_unit(true, true, CMD_OK, 3, false))
                .is_empty()
        );
        assert!(pipeline.flush().is_empty());

        let stats = pipeline.stats();
        assert_eq!(stats.units_in, 3);
        assert_eq!(stats.units_decoded, 1);
        assert_eq!(stats.units_skipped, 2);
    }

    #[test]
    fn zero_size_frame_is_error_and_drops_call_frames() {
        let mut pipeline = Pipeline::new(Box::new(FakeDecoder::new()));
        assert_eq!(
            pipeline.push(make_unit(true, true, CMD_OK, 1, false)).len(),
            1
        );
        assert!(
            pipeline
                .push(make_unit(false, false, CMD_ZERO, 2, false))
                .is_empty()
        );
        assert_eq!(pipeline.stats().errors, 1);
        assert_eq!(
            pipeline.stats().last_error.as_ref().map(DecodeError::kind),
            Some(DecodeErrorKind::Unsupported)
        );
        assert!(
            pipeline
                .push(make_unit(false, false, CMD_OK, 3, false))
                .is_empty()
        );
        assert_eq!(pipeline.stats().frames_out, 1);
    }

    #[test]
    fn flush_returns_held_frames_with_fifo_metadata() {
        let mut fake = FakeDecoder::new();
        fake.flush_frames = 1;
        let mut pipeline = Pipeline::new(Box::new(fake));
        assert!(
            pipeline
                .push(make_unit(true, true, CMD_HOLD, 999, false))
                .is_empty()
        );
        let out = pipeline.flush();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].timestamp, 999);
        assert_eq!(out[0].sequence, 1);
    }
}
