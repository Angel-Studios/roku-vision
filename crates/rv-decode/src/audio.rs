//! The stereo PCM buffer and the shared audio slot.
//!
//! The buffer holds interleaved `f32` samples at 48 kHz with 2 channels. It has a
//! start level of 80 ms ([`TARGET_FRAMES`]) and a maximum level of 200 ms
//! ([`MAX_FRAMES`]). These values come from `docs/architecture.md` section 3.6.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The sample rate of the Opus stream and of the audio buffer.
pub const AUDIO_RATE: u32 = 48_000;
/// The channel count of the Opus stream and of the audio buffer.
pub const AUDIO_CHANNELS: usize = 2;
/// The buffer level at which the output starts or starts again (80 ms).
pub const TARGET_FRAMES: usize = 3_840;
/// The buffer level above which the buffer drops the oldest frames (200 ms).
pub const MAX_FRAMES: usize = 9_600;

/// Counters of one audio buffer.
///
/// The feed and the output add to these counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AudioStats {
    /// Opus packets that the feed got.
    pub packets: u64,
    /// Packets that the decoder refused.
    pub decode_errors: u64,
    /// Frames that the loss concealment made.
    pub concealed_frames: u64,
    /// Frames that went into the buffer before any overflow drop.
    pub pushed_frames: u64,
    /// Frames that the output took from the buffer.
    pub pulled_frames: u64,
    /// Frames of silence that the output got.
    pub silent_frames: u64,
    /// Times that the buffer became empty during play.
    pub underruns: u64,
    /// Oldest frames that an overflow dropped.
    pub dropped_frames: u64,
    /// Frames in the buffer now.
    pub level_frames: u64,
}

/// Interleaved stereo `f32` frames with a start level and a maximum level.
#[derive(Debug)]
pub struct PcmBuffer {
    samples: VecDeque<f32>,
    target_frames: usize,
    max_frames: usize,
    playing: bool,
    stats: AudioStats,
}

impl Default for PcmBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl PcmBuffer {
    /// Make a buffer with [`TARGET_FRAMES`] and [`MAX_FRAMES`].
    pub fn new() -> Self {
        Self::with_levels(TARGET_FRAMES, MAX_FRAMES)
    }

    /// Make a buffer with the given start level and maximum level, in frames.
    ///
    /// # Panics
    ///
    /// Panics if `target_frames` is 0 or if `target_frames` is more than `max_frames`.
    pub fn with_levels(target_frames: usize, max_frames: usize) -> Self {
        assert!(target_frames > 0, "target_frames must be more than zero");
        assert!(
            target_frames <= max_frames,
            "target_frames must not be more than max_frames"
        );
        let initial_frames = max_frames.min(MAX_FRAMES);
        Self {
            samples: VecDeque::with_capacity(initial_frames * AUDIO_CHANNELS),
            target_frames,
            max_frames,
            playing: false,
            stats: AudioStats::default(),
        }
    }

    /// Add interleaved stereo samples to the buffer.
    ///
    /// This method ignores a last half frame when `samples` has an odd length.
    /// When the level goes above the maximum level, it drops the oldest frames down
    /// to the start level.
    pub fn push(&mut self, samples: &[f32]) {
        let frames = samples.len() / AUDIO_CHANNELS;
        if frames == 0 {
            return;
        }
        let usable = frames * AUDIO_CHANNELS;
        self.samples.extend(&samples[..usable]);
        self.stats.pushed_frames += frames as u64;

        let level = self.level_frames();
        if level > self.max_frames {
            let drop_frames = level - self.target_frames;
            self.samples.drain(..drop_frames * AUDIO_CHANNELS);
            self.stats.dropped_frames += drop_frames as u64;
        }
    }

    /// Read interleaved stereo samples into `out`.
    ///
    /// This method always fills all of `out`. When `out` has an odd length, it writes
    /// `0.0` in the last sample. In the fill state, it writes silence until the level
    /// reaches the start level. When the buffer becomes empty during a `pull`, it fills
    /// the rest of `out` with silence. It then adds one to `underruns` and goes back to
    /// the fill state.
    pub fn pull(&mut self, out: &mut [f32]) {
        let want_frames = out.len() / AUDIO_CHANNELS;
        let usable = want_frames * AUDIO_CHANNELS;
        if usable < out.len() {
            out[usable..].fill(0.0);
        }
        if want_frames == 0 {
            return;
        }

        if !self.playing {
            if self.level_frames() < self.target_frames {
                out[..usable].fill(0.0);
                self.stats.silent_frames += want_frames as u64;
                return;
            }
            self.playing = true;
        }

        let available_frames = self.level_frames();
        let take_frames = want_frames.min(available_frames);
        let take_samples = take_frames * AUDIO_CHANNELS;
        pop_samples(&mut self.samples, &mut out[..take_samples]);
        self.stats.pulled_frames += take_frames as u64;

        if take_frames < want_frames {
            out[take_samples..usable].fill(0.0);
            self.stats.silent_frames += (want_frames - take_frames) as u64;
            self.stats.underruns += 1;
            self.playing = false;
        }
    }

    /// Remove all frames from the buffer and go back to the fill state.
    ///
    /// The counters stay the same.
    pub fn clear(&mut self) {
        self.samples.clear();
        self.playing = false;
    }

    /// Return the frame count in the buffer now.
    pub fn level_frames(&self) -> usize {
        self.samples.len() / AUDIO_CHANNELS
    }

    /// Return a copy of the counters with `level_frames` set to the level now.
    pub fn stats(&self) -> AudioStats {
        AudioStats {
            level_frames: self.level_frames() as u64,
            ..self.stats
        }
    }

    fn add_packet(&mut self, decode_error: bool, concealed_frames: u64) {
        self.stats.packets += 1;
        if decode_error {
            self.stats.decode_errors += 1;
        }
        self.stats.concealed_frames += concealed_frames;
    }
}

fn pop_samples(samples: &mut VecDeque<f32>, out: &mut [f32]) {
    let count = out.len();
    if count == 0 {
        return;
    }
    let (front, back) = samples.as_slices();
    let first = count.min(front.len());
    out[..first].copy_from_slice(&front[..first]);
    let rest = count - first;
    if rest > 0 {
        out[first..].copy_from_slice(&back[..rest]);
    }
    samples.drain(..count);
}

/// A shared [`PcmBuffer`] for one feed and one output.
///
/// Clones share the same buffer. Each method holds the lock only for one copy.
/// A poisoned lock does not panic.
#[derive(Debug, Clone)]
pub struct AudioSlot {
    inner: Arc<Mutex<PcmBuffer>>,
}

impl Default for AudioSlot {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioSlot {
    /// Make a new slot with [`TARGET_FRAMES`] and [`MAX_FRAMES`].
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(PcmBuffer::new())),
        }
    }

    #[cfg(test)]
    fn with_levels(target_frames: usize, max_frames: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(PcmBuffer::with_levels(
                target_frames,
                max_frames,
            ))),
        }
    }

    fn lock(&self) -> MutexGuard<'_, PcmBuffer> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Add interleaved stereo samples to the shared buffer.
    pub fn push(&self, samples: &[f32]) {
        self.lock().push(samples);
    }

    /// Read interleaved stereo samples from the shared buffer into `out`.
    pub fn pull(&self, out: &mut [f32]) {
        self.lock().pull(out);
    }

    /// Record one Opus packet in the counters.
    ///
    /// This method adds one to `packets`. When `decode_error` is `true`, it adds one
    /// to `decode_errors`. It always adds `concealed_frames` to `concealed_frames`.
    pub fn add_packet(&self, decode_error: bool, concealed_frames: u64) {
        self.lock().add_packet(decode_error, concealed_frames);
    }

    /// Remove all frames from the shared buffer and go back to the fill state.
    pub fn clear(&self) {
        self.lock().clear();
    }

    /// Return a copy of the counters of the shared buffer.
    pub fn stats(&self) -> AudioStats {
        self.lock().stats()
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    fn ramp_samples(frames: usize) -> Vec<f32> {
        (1..=frames * AUDIO_CHANNELS).map(|n| n as f32).collect()
    }

    #[test]
    fn new_buffer_writes_silence_and_counts_silent_frames() {
        let mut buf = PcmBuffer::new();
        let mut out = [9.0_f32; 8];
        buf.pull(&mut out);

        assert_eq!(out, [0.0; 8]);
        assert_eq!(buf.level_frames(), 0);
        let stats = buf.stats();
        assert_eq!(stats.silent_frames, 4);
        assert_eq!(stats.pulled_frames, 0);
        assert_eq!(stats.underruns, 0);
        assert_eq!(stats.level_frames, 0);
    }

    #[test]
    fn play_state_starts_only_at_target_level() {
        let mut buf = PcmBuffer::with_levels(4, 8);
        buf.push(&ramp_samples(3));

        let mut out = [5.0_f32; 4];
        buf.pull(&mut out);
        assert_eq!(out, [0.0; 4]);
        assert_eq!(buf.level_frames(), 3);
        assert_eq!(buf.stats().silent_frames, 2);
        assert_eq!(buf.stats().pulled_frames, 0);
        assert_eq!(buf.stats().underruns, 0);

        // One more frame reaches the target level of 4.
        buf.push(&[7.0, 8.0]);
        buf.pull(&mut out);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(buf.level_frames(), 2);
        assert_eq!(buf.stats().pulled_frames, 2);
        assert_eq!(buf.stats().silent_frames, 2);
    }

    #[test]
    fn frames_come_out_in_order() {
        let mut buf = PcmBuffer::with_levels(2, 6);
        buf.push(&[1.0, 2.0, 3.0, 4.0]);

        let mut out = [0.0_f32; 4];
        buf.pull(&mut out);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);

        // Wrap around the ring buffer across several pushes and pulls.
        buf.push(&[5.0, 6.0, 7.0, 8.0, 9.0, 10.0]);
        let mut first = [0.0_f32; 2];
        buf.pull(&mut first);
        assert_eq!(first, [5.0, 6.0]);

        buf.push(&[11.0, 12.0]);
        let mut rest = [0.0_f32; 6];
        buf.pull(&mut rest);
        assert_eq!(rest, [7.0, 8.0, 9.0, 10.0, 11.0, 12.0]);
    }

    #[test]
    fn underrun_pads_with_silence_counts_one_and_returns_to_fill_state() {
        let mut buf = PcmBuffer::with_levels(3, 6);
        buf.push(&ramp_samples(3));

        let mut out = [9.0_f32; 10];
        buf.pull(&mut out);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 0.0, 0.0, 0.0, 0.0]);
        let stats = buf.stats();
        assert_eq!(stats.pulled_frames, 3);
        assert_eq!(stats.silent_frames, 2);
        assert_eq!(stats.underruns, 1);
        assert_eq!(stats.level_frames, 0);

        // Push below the target level: the buffer must stay in the fill state.
        buf.push(&[20.0, 21.0, 22.0, 23.0]);
        let mut next = [9.0_f32; 4];
        buf.pull(&mut next);
        assert_eq!(next, [0.0; 4]);
        let stats = buf.stats();
        assert_eq!(stats.pulled_frames, 3);
        assert_eq!(stats.silent_frames, 4);
        assert_eq!(stats.underruns, 1);
        assert_eq!(stats.level_frames, 2);
    }

    #[test]
    fn exact_empty_at_end_of_pull_is_not_an_underrun() {
        let mut buf = PcmBuffer::with_levels(2, 6);
        buf.push(&ramp_samples(2));

        let mut out = [9.0_f32; 4];
        buf.pull(&mut out);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(buf.level_frames(), 0);
        let stats = buf.stats();
        assert_eq!(stats.pulled_frames, 2);
        assert_eq!(stats.silent_frames, 0);
        assert_eq!(stats.underruns, 0);
    }

    #[test]
    fn overflow_drops_oldest_frames_down_to_target_level() {
        let mut buf = PcmBuffer::with_levels(2, 4);
        buf.push(&ramp_samples(4));
        assert_eq!(buf.stats().dropped_frames, 0);
        assert_eq!(buf.level_frames(), 4);

        // Push 2 more frames (total 6 > max 4): drop 4 oldest, keep newest 2.
        buf.push(&[9.0, 10.0, 11.0, 12.0]);
        let stats = buf.stats();
        assert_eq!(stats.pushed_frames, 6);
        assert_eq!(stats.dropped_frames, 4);
        assert_eq!(stats.level_frames, 2);

        let mut out = [0.0_f32; 4];
        buf.pull(&mut out);
        assert_eq!(out, [9.0, 10.0, 11.0, 12.0]);
    }

    #[test]
    fn odd_sample_count_in_push_and_pull() {
        let mut buf = PcmBuffer::with_levels(2, 6);
        // 1 sample is a half frame; ignore it.
        buf.push(&[99.0]);
        assert_eq!(buf.level_frames(), 0);
        assert_eq!(buf.stats().pushed_frames, 0);

        // 5 samples hold 2 full frames and 1 last half frame.
        buf.push(&[1.0, 2.0, 3.0, 4.0, 99.0]);
        assert_eq!(buf.level_frames(), 2);
        assert_eq!(buf.stats().pushed_frames, 2);

        // 5 output samples get 2 full frames and 0.0 in the last sample.
        let mut out = [7.0_f32; 5];
        buf.pull(&mut out);
        assert_eq!(out, [1.0, 2.0, 3.0, 4.0, 0.0]);
        assert_eq!(buf.stats().pulled_frames, 2);
        assert_eq!(buf.stats().underruns, 0);

        // 1 output sample gets 0.0 and counts no frame.
        let mut single = [7.0_f32; 1];
        buf.pull(&mut single);
        assert_eq!(single, [0.0]);
        assert_eq!(buf.stats().silent_frames, 0);
        assert_eq!(buf.stats().underruns, 0);
    }

    #[test]
    fn clear_empties_buffer_returns_to_fill_state_and_keeps_counters() {
        let mut buf = PcmBuffer::with_levels(2, 4);
        buf.push(&ramp_samples(5));
        let mut out = [0.0_f32; 2];
        buf.pull(&mut out);
        let before = buf.stats();
        assert_eq!(before.level_frames, 1);

        buf.clear();
        let after = buf.stats();
        assert_eq!(after.level_frames, 0);
        assert_eq!(after.pushed_frames, before.pushed_frames);
        assert_eq!(after.pulled_frames, before.pulled_frames);
        assert_eq!(after.dropped_frames, before.dropped_frames);
        assert_eq!(after.silent_frames, before.silent_frames);
        assert_eq!(after.underruns, before.underruns);

        // Push 1 frame (below target 2): pull must write silence.
        buf.push(&[42.0, 43.0]);
        let mut next = [8.0_f32; 2];
        buf.pull(&mut next);
        assert_eq!(next, [0.0, 0.0]);
        assert_eq!(buf.stats().silent_frames, before.silent_frames + 1);
    }

    #[test]
    #[should_panic(expected = "target_frames must be more than zero")]
    fn with_levels_panics_on_zero_target() {
        let _ = PcmBuffer::with_levels(0, 4);
    }

    #[test]
    #[should_panic(expected = "target_frames must not be more than max_frames")]
    fn with_levels_panics_when_target_exceeds_max() {
        let _ = PcmBuffer::with_levels(5, 4);
    }

    #[test]
    fn audio_slot_shares_buffer_counts_packets_and_handles_two_threads() {
        let slot = AudioSlot::new();
        let producer = slot.clone();
        let consumer = slot.clone();

        producer.add_packet(false, 0);
        producer.add_packet(true, 960);
        producer.add_packet(false, 480);

        let stats = consumer.stats();
        assert_eq!(stats.packets, 3);
        assert_eq!(stats.decode_errors, 1);
        assert_eq!(stats.concealed_frames, 1_440);

        // 1000 blocks of 8 frames equal 8000 frames, which is below MAX_FRAMES (9600).
        const BLOCKS: usize = 1_000;
        const BLOCK_FRAMES: usize = 8;
        let block = ramp_samples(BLOCK_FRAMES);

        let push_thread = thread::spawn(move || {
            for _ in 0..BLOCKS {
                producer.push(&block);
                thread::yield_now();
            }
        });
        let pull_thread = thread::spawn(move || {
            let mut out = [0.0_f32; BLOCK_FRAMES * AUDIO_CHANNELS];
            for _ in 0..BLOCKS {
                consumer.pull(&mut out);
                thread::yield_now();
            }
        });

        push_thread.join().expect("push thread panicked");
        pull_thread.join().expect("pull thread panicked");

        let stats = slot.stats();
        assert_eq!(stats.pushed_frames, (BLOCKS * BLOCK_FRAMES) as u64);
        assert_eq!(stats.dropped_frames, 0);
        assert_eq!(
            stats.pushed_frames,
            stats.pulled_frames + stats.level_frames + stats.dropped_frames
        );

        slot.clear();
        assert_eq!(slot.stats().level_frames, 0);
    }

    #[test]
    fn audio_slot_keeps_frame_sum_with_small_max_on_two_threads() {
        let slot = AudioSlot::with_levels(4, 16);
        let producer = slot.clone();
        let consumer = slot.clone();

        const BLOCKS: usize = 1_000;
        const BLOCK_FRAMES: usize = 8;
        let block = ramp_samples(BLOCK_FRAMES);

        let push_thread = thread::spawn(move || {
            for _ in 0..BLOCKS {
                producer.push(&block);
                thread::yield_now();
            }
        });
        let pull_thread = thread::spawn(move || {
            let mut out = [0.0_f32; BLOCK_FRAMES * AUDIO_CHANNELS];
            for _ in 0..BLOCKS {
                consumer.pull(&mut out);
                thread::yield_now();
            }
        });

        push_thread.join().expect("push thread panicked");
        pull_thread.join().expect("pull thread panicked");

        let stats = slot.stats();
        assert_eq!(stats.pushed_frames, (BLOCKS * BLOCK_FRAMES) as u64);
        assert_eq!(
            stats.pushed_frames,
            stats.pulled_frames + stats.level_frames + stats.dropped_frames
        );
    }
}
