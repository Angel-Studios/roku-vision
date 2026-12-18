//! Frame counts, frame rate, and time stats for the window.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rv_engine::AudioStats;
use serde::Serialize;

use crate::audio::{OutputState, OutputStats};

const MAX_SERIES_SAMPLES: usize = 18_000;

/// Values in milliseconds.
///
/// It keeps the newest 18 000 values (10 minutes at 30 frames each second) for the p95,
/// and an exact count, sum, and maximum of all values.
#[derive(Debug, Default)]
pub struct Series {
    samples: VecDeque<f64>,
    count: u64,
    sum: f64,
    max: f64,
}

impl Series {
    /// Add one value in milliseconds.
    pub fn push(&mut self, ms: f64) {
        if self.samples.len() == MAX_SERIES_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(ms);
        self.max = if self.count == 0 {
            ms
        } else {
            self.max.max(ms)
        };
        self.count += 1;
        self.sum += ms;
    }

    /// Return the summary of the series.
    pub fn view(&self) -> SeriesView {
        if self.count == 0 {
            return SeriesView::default();
        }
        let mut sorted: Vec<f64> = self.samples.iter().copied().collect();
        sorted.sort_by(f64::total_cmp);
        let index = ((0.95 * sorted.len() as f64).ceil() as usize)
            .saturating_sub(1)
            .min(sorted.len() - 1);
        SeriesView {
            count: self.count,
            mean_ms: self.sum / self.count as f64,
            p95_ms: sorted[index],
            max_ms: self.max,
        }
    }
}

/// Summary of a [`Series`] in milliseconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SeriesView {
    /// Total number of values added to the series.
    pub count: u64,
    /// Arithmetic mean of all values in milliseconds.
    pub mean_ms: f64,
    /// The 95th percentile of the kept values in milliseconds.
    pub p95_ms: f64,
    /// Largest of all values in milliseconds.
    pub max_ms: f64,
}

/// Count of the presented frames and the rate from the first to the last frame.
#[derive(Debug, Default)]
pub struct FrameCounter {
    first: Option<Instant>,
    last: Option<Instant>,
    count: u64,
}

impl FrameCounter {
    /// Record a presented frame at `at`.
    pub fn record(&mut self, at: Instant) {
        if self.first.is_none() {
            self.first = Some(at);
        }
        self.last = Some(at);
        self.count += 1;
    }

    /// Return the number of recorded frames.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Return `(count - 1) / (last - first)` in frames each second, or `0.0` with fewer
    /// than two frames.
    pub fn rate(&self) -> f64 {
        if self.count < 2 {
            return 0.0;
        }
        let Some((first, last)) = self.first.zip(self.last) else {
            return 0.0;
        };
        let elapsed = last.saturating_duration_since(first).as_secs_f64();
        if elapsed <= 0.0 {
            return 0.0;
        }
        (self.count - 1) as f64 / elapsed
    }
}

/// Description of the GPU adapter that draws the window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AdapterView {
    /// Graphics backend name.
    pub backend: String,
    /// Adapter name.
    pub name: String,
}

/// Collected frame stats for one window run.
#[derive(Debug, Default)]
pub struct WindowStats {
    adapter: Option<AdapterView>,
    presented: FrameCounter,
    convert: Series,
    upload: Series,
    dropped: u64,
    opened_at: Option<Instant>,
    first_frame: Option<Duration>,
}

impl WindowStats {
    /// Set the GPU adapter description.
    pub fn set_adapter(&mut self, adapter: AdapterView) {
        self.adapter = Some(adapter);
    }

    /// Record the time when a session opened.
    pub fn session_opened(&mut self, at: Instant) {
        self.opened_at = Some(at);
        self.first_frame = None;
    }

    /// Record a presented frame with its color convert and texture upload times.
    pub fn frame_presented(&mut self, at: Instant, convert: Duration, upload: Duration) {
        self.presented.record(at);
        self.convert.push(convert.as_secs_f64() * 1000.0);
        self.upload.push(upload.as_secs_f64() * 1000.0);
        if self.first_frame.is_none()
            && let Some(opened_at) = self.opened_at
        {
            self.first_frame = Some(at.saturating_duration_since(opened_at));
        }
    }

    /// Record one frame that a newer frame replaced before the UI drew it.
    pub fn frame_dropped(&mut self) {
        self.dropped += 1;
    }

    /// Return a snapshot of the window stats.
    pub fn view(&self) -> WindowStatsView {
        WindowStatsView {
            adapter: self.adapter.clone(),
            frames_presented: self.presented.count(),
            frames_dropped: self.dropped,
            fps: self.presented.rate(),
            first_frame_ms: self
                .first_frame
                .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)),
            convert_ms: self.convert.view(),
            upload_ms: self.upload.view(),
            audio: AudioStatsView::default(),
        }
    }
}

/// Serializable copy of [`AudioStats`] from the audio buffer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct BufferStatsView {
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

impl From<AudioStats> for BufferStatsView {
    fn from(stats: AudioStats) -> Self {
        Self {
            packets: stats.packets,
            decode_errors: stats.decode_errors,
            concealed_frames: stats.concealed_frames,
            pushed_frames: stats.pushed_frames,
            pulled_frames: stats.pulled_frames,
            silent_frames: stats.silent_frames,
            underruns: stats.underruns,
            dropped_frames: stats.dropped_frames,
            level_frames: stats.level_frames,
        }
    }
}

/// Snapshot of the audio output state, controls, and counters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AudioStatsView {
    /// Current state of the audio output thread.
    pub output: OutputState,
    /// `true` when the local window sound is muted.
    pub muted: bool,
    /// Local window volume from 0 to 100 percent.
    pub volume: u8,
    /// Audio buffer counters.
    pub buffer: BufferStatsView,
    /// Audio output callback counters.
    pub out: OutputStats,
}

impl Default for AudioStatsView {
    fn default() -> Self {
        Self {
            output: OutputState::Off,
            muted: false,
            volume: 100,
            buffer: BufferStatsView::default(),
            out: OutputStats::default(),
        }
    }
}

/// Snapshot of the window stats for output and reports.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct WindowStatsView {
    /// GPU adapter description, when read.
    pub adapter: Option<AdapterView>,
    /// Number of presented frames.
    pub frames_presented: u64,
    /// Number of dropped frames.
    pub frames_dropped: u64,
    /// Frame rate in frames each second.
    pub fps: f64,
    /// Milliseconds from the session open to the first presented frame.
    pub first_frame_ms: Option<u64>,
    /// Color convert time (I420 to RGBA) on the feeder task.
    pub convert_ms: SeriesView,
    /// Texture upload time (`queue.write_texture`) on the UI thread.
    pub upload_ms: SeriesView,
    /// Audio output state, controls, and counters.
    pub audio: AudioStatsView,
}

/// Format one status line for `view`.
///
/// Example: `window: frames 300 (30.0 each second), dropped 0, convert mean 4.10 ms
/// p95 5.00 ms max 7.00 ms, upload mean 0.90 ms p95 1.20 ms max 2.00 ms`.
pub fn stats_line(view: &WindowStatsView) -> String {
    format!(
        "window: frames {} ({:.1} each second), dropped {}, convert mean {:.2} ms p95 {:.2} ms max {:.2} ms, upload mean {:.2} ms p95 {:.2} ms max {:.2} ms",
        view.frames_presented,
        view.fps,
        view.frames_dropped,
        view.convert_ms.mean_ms,
        view.convert_ms.p95_ms,
        view.convert_ms.max_ms,
        view.upload_ms.mean_ms,
        view.upload_ms.p95_ms,
        view.upload_ms.max_ms,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn series_mean_p95_max() {
        let mut series = Series::default();
        for value in 1..=100 {
            series.push(f64::from(value));
        }
        let view = series.view();
        assert_eq!(view.count, 100);
        assert!((view.mean_ms - 50.5).abs() < 1e-9);
        assert_eq!(view.p95_ms, 95.0);
        assert_eq!(view.max_ms, 100.0);
    }

    #[test]
    fn series_keeps_exact_count_after_limit() {
        let mut series = Series::default();
        for _ in 0..2_000 {
            series.push(999.0);
        }
        for _ in 2_000..20_000 {
            series.push(1.0);
        }
        let view = series.view();
        assert_eq!(view.count, 20_000);
        assert_eq!(view.max_ms, 999.0);
        assert_eq!(view.p95_ms, 1.0);
        let expected_mean = (2_000.0 * 999.0 + 18_000.0) / 20_000.0;
        assert!((view.mean_ms - expected_mean).abs() < 1e-9);
    }

    #[test]
    fn series_empty_view() {
        let view = Series::default().view();
        assert_eq!(view.count, 0);
        assert_eq!(view.mean_ms, 0.0);
        assert_eq!(view.p95_ms, 0.0);
        assert_eq!(view.max_ms, 0.0);
    }

    #[test]
    fn frame_counter_rate() {
        let start = Instant::now();
        let mut counter = FrameCounter::default();
        assert_eq!(counter.count(), 0);
        assert_eq!(counter.rate(), 0.0);

        counter.record(start);
        assert_eq!(counter.count(), 1);
        assert_eq!(counter.rate(), 0.0);

        for index in 1..=30 {
            let offset = Duration::from_secs_f64(f64::from(index) / 30.0);
            counter.record(start + offset);
        }
        assert_eq!(counter.count(), 31);
        assert!((counter.rate() - 30.0).abs() < 1e-6);
    }

    #[test]
    fn window_stats_first_frame() {
        let start = Instant::now();
        let mut stats = WindowStats::default();
        stats.set_adapter(AdapterView {
            backend: "Vulkan".to_owned(),
            name: "test".to_owned(),
        });
        stats.session_opened(start);
        stats.frame_presented(
            start + Duration::from_millis(1500),
            Duration::from_millis(4),
            Duration::from_millis(1),
        );
        stats.frame_presented(
            start + Duration::from_millis(1550),
            Duration::from_millis(6),
            Duration::from_millis(2),
        );
        stats.frame_dropped();

        let view = stats.view();
        assert_eq!(view.first_frame_ms, Some(1500));
        assert_eq!(view.frames_presented, 2);
        assert_eq!(view.frames_dropped, 1);
        assert_eq!(
            view.adapter,
            Some(AdapterView {
                backend: "Vulkan".to_owned(),
                name: "test".to_owned(),
            })
        );
    }

    #[test]
    fn stats_line_text() {
        let view = WindowStatsView {
            adapter: None,
            frames_presented: 300,
            frames_dropped: 0,
            fps: 30.0,
            first_frame_ms: None,
            convert_ms: SeriesView {
                count: 300,
                mean_ms: 4.1,
                p95_ms: 5.0,
                max_ms: 7.0,
            },
            upload_ms: SeriesView {
                count: 300,
                mean_ms: 0.9,
                p95_ms: 1.2,
                max_ms: 2.0,
            },
            audio: AudioStatsView::default(),
        };
        assert_eq!(
            stats_line(&view),
            "window: frames 300 (30.0 each second), dropped 0, convert mean 4.10 ms p95 5.00 ms max 7.00 ms, upload mean 0.90 ms p95 1.20 ms max 2.00 ms"
        );
    }

    #[test]
    fn audio_stats_default_and_conversion() {
        let default = AudioStatsView::default();
        assert_eq!(default.output, OutputState::Off);
        assert!(!default.muted);
        assert_eq!(default.volume, 100);
        assert_eq!(default.buffer, BufferStatsView::default());
        assert_eq!(default.out, OutputStats::default());

        let raw = AudioStats {
            packets: 10,
            decode_errors: 1,
            concealed_frames: 960,
            pushed_frames: 9_600,
            pulled_frames: 4_800,
            silent_frames: 3_840,
            underruns: 2,
            dropped_frames: 1_920,
            level_frames: 2_880,
        };
        let converted = BufferStatsView::from(raw);
        assert_eq!(converted.packets, 10);
        assert_eq!(converted.decode_errors, 1);
        assert_eq!(converted.concealed_frames, 960);
        assert_eq!(converted.pushed_frames, 9_600);
        assert_eq!(converted.pulled_frames, 4_800);
        assert_eq!(converted.silent_frames, 3_840);
        assert_eq!(converted.underruns, 2);
        assert_eq!(converted.dropped_frames, 1_920);
        assert_eq!(converted.level_frames, 2_880);

        let value = serde_json::to_value(WindowStatsView::default()).expect("serialize stats");
        assert_eq!(value["audio"]["output"]["state"], "off");
        assert_eq!(value["audio"]["muted"], false);
        assert_eq!(value["audio"]["volume"], 100);
    }
}
