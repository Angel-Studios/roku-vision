//! Pure audio mix functions: gain, channel map, and linear rate change.

use std::collections::VecDeque;

const SOURCE_RATE: u32 = 48_000;
const STEREO_CHANNELS: usize = 2;
const INITIAL_CAPACITY_FRAMES: usize = SOURCE_RATE as usize / 2;

/// Return the gain for a volume of 0 to 100 percent.
///
/// The gain is `(volume / 100)` squared, clamped at 100 percent, and `0.0` when muted.
pub fn gain(volume_percent: u8, muted: bool) -> f32 {
    if muted {
        return 0.0;
    }
    let normalized = f32::from(volume_percent.min(100)) / 100.0;
    normalized * normalized
}

/// Write interleaved stereo `input` into `out` with `channels` channels and `gain`.
///
/// One channel gets the mean of left and right. More than two channels get left and
/// right in the first two channels and `0.0` in the others. Each value stays in
/// `-1.0..=1.0`. Samples in `out` after the last full frame become `0.0`.
pub fn map_channels(input: &[f32], out: &mut [f32], channels: usize, gain: f32) {
    if channels == 0 {
        return;
    }
    let frames = (input.len() / STEREO_CHANNELS).min(out.len() / channels);
    let written = frames * channels;
    for frame in 0..frames {
        let left = input[frame * STEREO_CHANNELS];
        let right = input[frame * STEREO_CHANNELS + 1];
        let dst = &mut out[frame * channels..(frame + 1) * channels];
        if channels == 1 {
            dst[0] = ((left + right) * 0.5 * gain).clamp(-1.0, 1.0);
        } else {
            dst[0] = (left * gain).clamp(-1.0, 1.0);
            dst[1] = (right * gain).clamp(-1.0, 1.0);
            dst[2..].fill(0.0);
        }
    }
    if written < out.len() {
        out[written..].fill(0.0);
    }
}

/// A linear rate change from 48 kHz to the device rate, for interleaved stereo.
#[derive(Debug)]
pub struct Resampler {
    out_rate: u32,
    phase_num: u64,
    last: [f32; STEREO_CHANNELS],
    queue: VecDeque<[f32; STEREO_CHANNELS]>,
}

impl Resampler {
    /// Make a resampler from 48 kHz to `out_rate`.
    ///
    /// A value of `0` acts as 48 kHz.
    pub fn new(out_rate: u32) -> Self {
        let out_rate = if out_rate == 0 { SOURCE_RATE } else { out_rate };
        Self {
            out_rate,
            phase_num: 0,
            last: [0.0; STEREO_CHANNELS],
            queue: VecDeque::with_capacity(INITIAL_CAPACITY_FRAMES),
        }
    }

    /// Return `true` when the output rate is 48 kHz.
    pub fn is_identity(&self) -> bool {
        self.out_rate == SOURCE_RATE
    }

    /// Return the count of new input frames that `render` needs for `out_frames`.
    ///
    /// This method accounts for the current position and the frames in the queue.
    /// It returns `0` when the queue has enough frames.
    pub fn input_needed(&self, out_frames: usize) -> usize {
        if out_frames == 0 {
            return 0;
        }
        if self.is_identity() {
            return out_frames.saturating_sub(self.queue.len());
        }
        let step = u128::from(SOURCE_RATE);
        let den = u128::from(self.out_rate);
        let last_num = u128::from(self.phase_num) + (out_frames as u128 - 1) * step;
        let last_index = last_num / den;
        let extra = u128::from(!last_num.is_multiple_of(den));
        let needed_total = usize::try_from(last_index + 1 + extra).unwrap_or(usize::MAX);
        needed_total.saturating_sub(self.queue.len())
    }

    /// Add interleaved stereo frames to the internal queue.
    ///
    /// This method ignores a last half frame when `input` has an odd length.
    pub fn feed(&mut self, input: &[f32]) {
        let (frames, _) = input.as_chunks::<STEREO_CHANNELS>();
        self.queue.extend(frames.iter().copied());
    }

    /// Write interleaved stereo frames into `out`.
    ///
    /// When the queue has too few frames, this method holds the last frame (or `0.0`
    /// before the first frame). When `out` has an odd length, it writes `0.0` in the
    /// last sample.
    pub fn render(&mut self, out: &mut [f32]) {
        let (frames, tail) = out.as_chunks_mut::<STEREO_CHANNELS>();
        tail.fill(0.0);

        if self.is_identity() {
            for dst in frames {
                let sample = self.queue.pop_front().unwrap_or(self.last);
                self.last = sample;
                *dst = sample;
            }
            return;
        }

        let step = u64::from(SOURCE_RATE);
        let den = u64::from(self.out_rate);
        let den_f64 = f64::from(self.out_rate);

        for dst in frames {
            let a = self.queue.front().copied().unwrap_or(self.last);
            *dst = if self.phase_num == 0 {
                a
            } else {
                let b = self.queue.get(1).copied().unwrap_or(a);
                let frac = (self.phase_num as f64 / den_f64) as f32;
                [a[0] + (b[0] - a[0]) * frac, a[1] + (b[1] - a[1]) * frac]
            };

            self.phase_num += step;
            let advance = (self.phase_num / den) as usize;
            self.phase_num %= den;
            for _ in 0..advance {
                if let Some(frame) = self.queue.pop_front() {
                    self.last = frame;
                } else {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;

    fn sine_stereo(frames: usize, freq_hz: f64) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames * STEREO_CHANNELS);
        for index in 0..frames {
            let t = index as f64 / f64::from(SOURCE_RATE);
            let value = (TAU * freq_hz * t).sin() as f32;
            out.push(value);
            out.push(value);
        }
        out
    }

    #[test]
    fn gain_curve_and_mute() {
        assert_eq!(gain(0, false), 0.0);
        assert_eq!(gain(50, false), 0.25);
        assert_eq!(gain(100, false), 1.0);
        assert_eq!(gain(150, false), 1.0);
        assert_eq!(gain(100, true), 0.0);
        assert_eq!(gain(50, true), 0.0);
    }

    #[test]
    fn map_channels_handles_mono_stereo_surround_gain_clamp_and_sizes() {
        let input = [0.2, 0.6, -0.4, 0.8];

        let mut mono = [9.0; 2];
        map_channels(&input, &mut mono, 1, 1.0);
        assert!((mono[0] - 0.4).abs() < 1e-6);
        assert!((mono[1] - 0.2).abs() < 1e-6);

        let mut stereo = [9.0; 4];
        map_channels(&input, &mut stereo, 2, 0.5);
        assert!((stereo[0] - 0.1).abs() < 1e-6);
        assert!((stereo[1] - 0.3).abs() < 1e-6);
        assert!((stereo[2] + 0.2).abs() < 1e-6);
        assert!((stereo[3] - 0.4).abs() < 1e-6);

        let mut surround = [9.0; 12];
        map_channels(&input, &mut surround, 6, 1.0);
        assert_eq!(&surround[0..6], &[0.2, 0.6, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(&surround[6..12], &[-0.4, 0.8, 0.0, 0.0, 0.0, 0.0]);

        let mut clamped = [0.0; 2];
        map_channels(&[2.0, -3.0], &mut clamped, 2, 1.0);
        assert_eq!(clamped, [1.0, -1.0]);

        let mut short = [7.0; 3];
        map_channels(&input, &mut short, 2, 1.0);
        assert_eq!(short, [0.2, 0.6, 0.0]);

        let mut long = [7.0; 6];
        map_channels(&[0.5, -0.5], &mut long, 2, 1.0);
        assert_eq!(long, [0.5, -0.5, 0.0, 0.0, 0.0, 0.0]);

        let mut zero_ch = [7.0; 2];
        map_channels(&input, &mut zero_ch, 0, 1.0);
        assert_eq!(zero_ch, [7.0, 7.0]);
    }

    #[test]
    fn resampler_identity_copies_input() {
        let mut resampler = Resampler::new(48_000);
        assert!(resampler.is_identity());
        assert!(Resampler::new(0).is_identity());

        let input = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        assert_eq!(resampler.input_needed(3), 3);
        resampler.feed(&input);
        assert_eq!(resampler.input_needed(3), 0);

        let mut out = [0.0; 6];
        resampler.render(&mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn resampler_48k_to_44k1_input_count_and_constant() {
        let mut resampler = Resampler::new(44_100);
        assert!(!resampler.is_identity());

        let needed = resampler.input_needed(4_410);
        assert!(
            needed.abs_diff(4_800) <= 2,
            "needed {needed} differs from 4800"
        );

        let constant: Vec<f32> = [0.25, -0.75]
            .into_iter()
            .cycle()
            .take(needed * STEREO_CHANNELS)
            .collect();
        resampler.feed(&constant);
        assert_eq!(resampler.input_needed(4_410), 0);

        let mut out = vec![0.0; 4_410 * STEREO_CHANNELS];
        resampler.render(&mut out);
        for frame in out.as_chunks::<STEREO_CHANNELS>().0 {
            assert!((frame[0] - 0.25).abs() < 1e-6);
            assert!((frame[1] + 0.75).abs() < 1e-6);
        }
    }

    #[test]
    fn resampler_48k_to_44k1_keeps_1khz_sine_frequency() {
        let out_rate = 44_100;
        let mut resampler = Resampler::new(out_rate);
        let out_frames = out_rate as usize;
        let needed = resampler.input_needed(out_frames);
        resampler.feed(&sine_stereo(needed, 1_000.0));

        let mut out = vec![0.0; out_frames * STEREO_CHANNELS];
        resampler.render(&mut out);

        let left: Vec<f32> = out.iter().step_by(STEREO_CHANNELS).copied().collect();
        let crossings = left
            .windows(2)
            .filter(|pair| pair[0] <= 0.0 && pair[1] > 0.0)
            .count();
        let measured = crossings as f64;
        assert!(
            (measured - 1_000.0).abs() <= 2.0,
            "measured frequency {measured} Hz differs from 1000 Hz"
        );
    }

    #[test]
    fn resampler_two_calls_equal_one_double_call() {
        let n = 257;
        let input = sine_stereo(4_000, 440.0);

        let mut whole = Resampler::new(44_100);
        whole.feed(&input);
        let mut out_whole = vec![0.0; 2 * n * STEREO_CHANNELS];
        whole.render(&mut out_whole);

        let mut split = Resampler::new(44_100);
        split.feed(&input);
        let mut out_a = vec![0.0; n * STEREO_CHANNELS];
        let mut out_b = vec![0.0; n * STEREO_CHANNELS];
        split.render(&mut out_a);
        split.render(&mut out_b);

        assert_eq!(&out_whole[..n * STEREO_CHANNELS], out_a.as_slice());
        assert_eq!(&out_whole[n * STEREO_CHANNELS..], out_b.as_slice());
    }

    #[test]
    fn resampler_48k_to_96k_doubles_frame_count() {
        let mut resampler = Resampler::new(96_000);
        let first_needed = resampler.input_needed(960);
        assert!(first_needed.abs_diff(480) <= 1);
        resampler.feed(&sine_stereo(first_needed, 1_000.0));

        let mut out = vec![0.0; 960 * STEREO_CHANNELS];
        resampler.render(&mut out);

        let second_needed = resampler.input_needed(960);
        assert_eq!(second_needed, 480);
    }
}
