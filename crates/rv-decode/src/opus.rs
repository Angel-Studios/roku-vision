//! The Opus decoder and the audio feed backed by `libopus`.
//!
//! This module is active only when the `opus` feature is on. It decodes 48 kHz
//! stereo Opus packets into interleaved `f32` samples with no `unsafe` code.

use std::fmt;

use ::opus::{Channels, Decoder};

use crate::audio::{AUDIO_CHANNELS, AUDIO_RATE, AudioSlot};
use crate::error::{DecodeError, DecodeErrorKind};

/// The largest Opus frame: 120 ms at 48 kHz.
pub const MAX_OPUS_FRAMES: usize = 5_760;

/// A `libopus` decoder for 48 kHz stereo with `f32` output.
pub struct OpusDecoder {
    inner: Decoder,
    scratch: Vec<f32>,
}

impl OpusDecoder {
    /// Make a new stereo decoder at 48 kHz.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::Unavailable`] if `libopus` fails to make the decoder.
    pub fn new() -> Result<Self, DecodeError> {
        let inner = Decoder::new(AUDIO_RATE, Channels::Stereo)
            .map_err(|err| DecodeError::new(DecodeErrorKind::Unavailable, err.to_string()))?;
        Ok(Self {
            inner,
            scratch: vec![0.0; MAX_OPUS_FRAMES * AUDIO_CHANNELS],
        })
    }

    /// Decode one Opus packet into interleaved stereo `f32` samples.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::InvalidData`] if `packet` is empty or if `libopus`
    /// refuses the packet.
    pub fn decode(&mut self, packet: &[u8]) -> Result<&[f32], DecodeError> {
        if packet.is_empty() {
            return Err(DecodeError::new(
                DecodeErrorKind::InvalidData,
                "empty Opus packet",
            ));
        }
        let frames = self
            .inner
            .decode_float(packet, &mut self.scratch, false)
            .map_err(|err| DecodeError::new(DecodeErrorKind::InvalidData, err.to_string()))?;
        Ok(&self.scratch[..frames * AUDIO_CHANNELS])
    }

    /// Make `frames` frames of loss concealment with an empty packet.
    ///
    /// This method clamps `frames` to the range `1..=MAX_OPUS_FRAMES`.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::InvalidData`] if `libopus` refuses the concealment
    /// frame count.
    pub fn conceal(&mut self, frames: usize) -> Result<&[f32], DecodeError> {
        let clamped = frames.clamp(1, MAX_OPUS_FRAMES);
        let out_len = clamped * AUDIO_CHANNELS;
        let decoded = self
            .inner
            .decode_float(&[], &mut self.scratch[..out_len], false)
            .map_err(|err| DecodeError::new(DecodeErrorKind::InvalidData, err.to_string()))?;
        Ok(&self.scratch[..decoded * AUDIO_CHANNELS])
    }

    /// Return the `libopus` version text, for example `"libopus 1.6.1"`.
    pub fn version() -> &'static str {
        ::opus::version()
    }
}

impl fmt::Debug for OpusDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpusDecoder")
            .field("scratch_samples", &self.scratch.len())
            .finish_non_exhaustive()
    }
}

/// One Opus decoder that writes into one [`AudioSlot`].
pub struct AudioFeed {
    decoder: OpusDecoder,
    slot: AudioSlot,
    last_frames: usize,
}

impl AudioFeed {
    /// Make a new feed that writes decoded frames into `slot`.
    ///
    /// # Errors
    ///
    /// Returns [`DecodeErrorKind::Unavailable`] if the decoder fails to start.
    pub fn new(slot: AudioSlot) -> Result<Self, DecodeError> {
        Ok(Self {
            decoder: OpusDecoder::new()?,
            slot,
            last_frames: 0,
        })
    }

    /// Decode one packet into the slot.
    ///
    /// When `after_loss` is `true` and the feed already decoded one good packet,
    /// this method first writes one concealment frame with the last good frame count.
    /// A decode error adds no samples and does not stop the feed.
    pub fn push_packet(&mut self, data: &[u8], after_loss: bool) {
        let mut concealed_frames = 0;
        if after_loss
            && self.last_frames > 0
            && let Ok(samples) = self.decoder.conceal(self.last_frames)
        {
            self.slot.push(samples);
            concealed_frames = (samples.len() / AUDIO_CHANNELS) as u64;
        }

        let decode_error = match self.decoder.decode(data) {
            Ok(samples) => {
                self.last_frames = samples.len() / AUDIO_CHANNELS;
                self.slot.push(samples);
                false
            }
            Err(_) => true,
        };

        self.slot.add_packet(decode_error, concealed_frames);
    }
}

impl fmt::Debug for AudioFeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioFeed")
            .field("decoder", &self.decoder)
            .field("last_frames", &self.last_frames)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use ::opus::{Application, Bitrate, Encoder};
    use rv_testkit::media::{ReplayKind, ReplayPacket, live_clip_packets};

    use super::*;

    const FRAME_20MS: usize = 960;
    const DAMAGED_PACKET: &[u8] = &[0x03, 0x00];

    fn live_audio_packets() -> Vec<ReplayPacket> {
        live_clip_packets()
            .into_iter()
            .filter(|packet| packet.kind == ReplayKind::Audio)
            .collect()
    }

    fn rms(samples: &[f64]) -> f64 {
        let sum_sq: f64 = samples.iter().map(|sample| sample * sample).sum();
        (sum_sq / samples.len() as f64).sqrt()
    }

    #[test]
    fn live_clip_audio_packets_decode_to_960_stereo_frames() {
        let packets = live_audio_packets();
        assert_eq!(packets.len(), 747);

        let mut decoder = OpusDecoder::new().expect("create Opus decoder");
        assert!(OpusDecoder::version().starts_with("libopus"));

        for packet in &packets {
            let samples = decoder.decode(&packet.payload).expect("decode clip packet");
            assert_eq!(samples.len(), FRAME_20MS * AUDIO_CHANNELS);
            assert!(
                samples
                    .iter()
                    .all(|&sample| sample.is_finite() && (-1.0..=1.0).contains(&sample))
            );
        }
    }

    #[test]
    fn round_trip_440_hz_tone_keeps_level_and_frequency() {
        let total_frames = AUDIO_RATE as usize * 2;
        let amplitude = 10.0_f64.powf(-20.0 / 20.0);
        let freq_hz = 440.0_f64;

        let mut source = Vec::with_capacity(total_frames * AUDIO_CHANNELS);
        for index in 0..total_frames {
            let t = index as f64 / f64::from(AUDIO_RATE);
            let value = (amplitude * (TAU * freq_hz * t).sin()) as f32;
            source.push(value);
            source.push(value);
        }

        let mut encoder = Encoder::new(AUDIO_RATE, Channels::Stereo, Application::Audio)
            .expect("create Opus encoder");
        encoder
            .set_bitrate(Bitrate::Bits(64_000))
            .expect("set bitrate");

        let mut decoder = OpusDecoder::new().expect("create Opus decoder");
        let mut encoded = vec![0u8; 4_000];
        let mut decoded_left = Vec::with_capacity(total_frames);

        const FRAME_20MS_SAMPLES: usize = FRAME_20MS * AUDIO_CHANNELS;
        for chunk in source.as_chunks::<FRAME_20MS_SAMPLES>().0 {
            let len = encoder
                .encode_float(chunk, &mut encoded)
                .expect("encode 20 ms frame");
            let samples = decoder.decode(&encoded[..len]).expect("decode 20 ms frame");
            assert_eq!(samples.len(), FRAME_20MS * AUDIO_CHANNELS);
            decoded_left.extend(
                samples
                    .iter()
                    .step_by(AUDIO_CHANNELS)
                    .map(|&s| f64::from(s)),
            );
        }

        // Skip the first two 20 ms frames for the codec delay.
        let skip = 2 * FRAME_20MS;
        let tail = &decoded_left[skip..];
        let source_left: Vec<f64> = source
            .iter()
            .step_by(AUDIO_CHANNELS)
            .skip(skip)
            .map(|&s| f64::from(s))
            .collect();

        let source_rms = rms(&source_left);
        let decoded_rms = rms(tail);
        let diff_db = 20.0 * (decoded_rms / source_rms).log10();
        assert!(
            diff_db.abs() < 1.0,
            "RMS difference {diff_db:.3} dB exceeds 1 dB"
        );

        let crossings = tail
            .windows(2)
            .filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0)
            .count();
        let duration_s = tail.len() as f64 / f64::from(AUDIO_RATE);
        let measured_hz = crossings as f64 / duration_s;
        assert!(
            (measured_hz - freq_hz).abs() <= 2.0,
            "measured frequency {measured_hz:.2} Hz differs from 440 Hz"
        );
    }

    #[test]
    fn conceal_returns_1920_finite_samples() {
        let packets = live_audio_packets();
        let mut decoder = OpusDecoder::new().expect("create Opus decoder");
        decoder
            .decode(&packets[0].payload)
            .expect("decode first packet");

        let concealed = decoder.conceal(FRAME_20MS).expect("conceal 960 frames");
        assert_eq!(concealed.len(), FRAME_20MS * AUDIO_CHANNELS);
        assert!(concealed.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn empty_and_damaged_packets_fail_and_next_packet_decodes() {
        let packets = live_audio_packets();
        let mut decoder = OpusDecoder::new().expect("create Opus decoder");

        let empty_err = decoder.decode(&[]).expect_err("reject empty packet");
        assert_eq!(empty_err.kind(), DecodeErrorKind::InvalidData);

        let bad_err = decoder
            .decode(DAMAGED_PACKET)
            .expect_err("reject damaged packet");
        assert_eq!(bad_err.kind(), DecodeErrorKind::InvalidData);

        let samples = decoder
            .decode(&packets[0].payload)
            .expect("decode good packet after error");
        assert_eq!(samples.len(), FRAME_20MS * AUDIO_CHANNELS);
    }

    #[test]
    fn audio_feed_decodes_all_live_clip_packets() {
        let packets = live_audio_packets();
        let slot = AudioSlot::new();
        let mut feed = AudioFeed::new(slot.clone()).expect("create audio feed");
        let mut out = [0.0_f32; FRAME_20MS * AUDIO_CHANNELS];

        for packet in &packets {
            feed.push_packet(&packet.payload, false);
            slot.pull(&mut out);
        }

        let stats = slot.stats();
        assert_eq!(stats.packets, 747);
        assert_eq!(stats.decode_errors, 0);
        assert_eq!(stats.pushed_frames, 747 * FRAME_20MS as u64);
        assert_eq!(
            stats.pulled_frames + stats.level_frames + stats.dropped_frames,
            stats.pushed_frames
        );
    }

    #[test]
    fn audio_feed_conceals_after_loss_only_after_first_good_packet() {
        let packets = live_audio_packets();

        let slot = AudioSlot::new();
        let mut feed = AudioFeed::new(slot.clone()).expect("create audio feed");
        feed.push_packet(&packets[0].payload, false);
        feed.push_packet(&packets[1].payload, true);
        let stats = slot.stats();
        assert_eq!(stats.packets, 2);
        assert_eq!(stats.concealed_frames, FRAME_20MS as u64);
        assert_eq!(stats.pushed_frames, 3 * FRAME_20MS as u64);

        feed.push_packet(&packets[2].payload, false);
        let stats = slot.stats();
        assert_eq!(stats.packets, 3);
        assert_eq!(stats.concealed_frames, FRAME_20MS as u64);
        assert_eq!(stats.pushed_frames, 4 * FRAME_20MS as u64);

        let first_loss_slot = AudioSlot::new();
        let mut first_loss_feed =
            AudioFeed::new(first_loss_slot.clone()).expect("create audio feed");
        first_loss_feed.push_packet(&packets[0].payload, true);
        let stats = first_loss_slot.stats();
        assert_eq!(stats.packets, 1);
        assert_eq!(stats.concealed_frames, 0);
        assert_eq!(stats.pushed_frames, FRAME_20MS as u64);
    }

    #[test]
    fn audio_feed_counts_damaged_packet_between_good_packets() {
        let packets = live_audio_packets();
        let slot = AudioSlot::new();
        let mut feed = AudioFeed::new(slot.clone()).expect("create audio feed");

        feed.push_packet(&packets[0].payload, false);
        feed.push_packet(DAMAGED_PACKET, false);
        feed.push_packet(&packets[1].payload, false);

        let stats = slot.stats();
        assert_eq!(stats.packets, 3);
        assert_eq!(stats.decode_errors, 1);
        assert_eq!(stats.pushed_frames, 2 * FRAME_20MS as u64);
        assert_eq!(stats.concealed_frames, 0);

        let debug = format!("{feed:?}");
        assert!(debug.contains("AudioFeed"));
        assert!(debug.contains("OpusDecoder"));
    }
}
