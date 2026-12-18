//! The `cpal` audio output thread, configuration selection, and device probe.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig,
    SupportedStreamConfigRange,
};
use rv_engine::AudioSlot;
use serde::Serialize;

use super::control::AudioControl;
use super::mix::{self, Resampler, map_channels};

const PREFERRED_RATE: u32 = 48_000;
const STEREO_CHANNELS: usize = 2;
const INITIAL_SCRATCH_FRAMES: usize = 2_048;

/// State of the audio output thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OutputState {
    /// No audio slot is active.
    Off,
    /// The output thread opens the default device.
    Starting,
    /// The output stream runs on the selected device.
    Playing {
        /// Audio host identifier text.
        host: String,
        /// Audio output device name.
        device: String,
        /// Output sample rate in hertz.
        rate: u32,
        /// Output channel count.
        channels: u16,
        /// Output sample format name.
        format: String,
    },
    /// No usable audio output device exists.
    NoDevice,
    /// The output device or stream failed.
    Failed {
        /// Error text from the output thread.
        message: String,
    },
}

impl OutputState {
    /// Return the snake_case name of this state.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Starting => "starting",
            Self::Playing { .. } => "playing",
            Self::NoDevice => "no_device",
            Self::Failed { .. } => "failed",
        }
    }
}

/// Counters of the output callback.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct OutputStats {
    /// Total callback calls.
    pub callbacks: u64,
    /// Total output frames that the callback filled.
    pub frames: u64,
    /// Output frames that the callback filled while muted.
    pub muted_frames: u64,
    /// Counted stream errors.
    pub stream_errors: u64,
}

#[derive(Default)]
struct AtomicStats {
    callbacks: AtomicU64,
    frames: AtomicU64,
    muted_frames: AtomicU64,
    stream_errors: AtomicU64,
}

impl AtomicStats {
    fn snapshot(&self) -> OutputStats {
        OutputStats {
            callbacks: self.callbacks.load(Ordering::Relaxed),
            frames: self.frames.load(Ordering::Relaxed),
            muted_frames: self.muted_frames.load(Ordering::Relaxed),
            stream_errors: self.stream_errors.load(Ordering::Relaxed),
        }
    }
}

/// Result of [`probe_output`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputProbe {
    /// A usable default output device and configuration.
    Device {
        /// Audio host identifier text.
        host: String,
        /// Audio output device name.
        device: String,
        /// Output sample rate in hertz.
        rate: u32,
        /// Output channel count.
        channels: u16,
        /// Output sample format name.
        format: String,
    },
    /// No usable audio output device exists.
    NoDevice,
    /// The probe failed to read or select a configuration.
    Failed {
        /// Error text from the probe.
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    F32,
    I16,
    U16,
    Other,
}

impl Format {
    fn from_cpal(format: SampleFormat) -> Self {
        match format {
            SampleFormat::F32 => Self::F32,
            SampleFormat::I16 => Self::I16,
            SampleFormat::U16 => Self::U16,
            _ => Self::Other,
        }
    }

    fn is_usable(self) -> bool {
        !matches!(self, Self::Other)
    }

    fn rank(self) -> u8 {
        match self {
            Self::F32 => 0,
            Self::I16 => 1,
            Self::U16 => 2,
            Self::Other => 3,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::I16 => "i16",
            Self::U16 => "u16",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ConfigRange {
    pub(crate) min_rate: u32,
    pub(crate) max_rate: u32,
    pub(crate) channels: u16,
    pub(crate) format: Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ConfigChoice {
    pub(crate) rate: u32,
    pub(crate) channels: u16,
    pub(crate) format: Format,
}

fn choice_from_cpal(config: &SupportedStreamConfig) -> ConfigChoice {
    ConfigChoice {
        rate: config.sample_rate(),
        channels: config.channels(),
        format: Format::from_cpal(config.sample_format()),
    }
}

fn range_from_cpal(range: &SupportedStreamConfigRange) -> ConfigRange {
    ConfigRange {
        min_rate: range.min_sample_rate(),
        max_rate: range.max_sample_rate(),
        channels: range.channels(),
        format: Format::from_cpal(range.sample_format()),
    }
}

/// Select the output configuration from the default and the supported ranges.
pub(crate) fn select_config(default: ConfigChoice, ranges: &[ConfigRange]) -> Option<ConfigChoice> {
    if default.channels > 0 && default.rate == PREFERRED_RATE && default.format.is_usable() {
        return Some(default);
    }

    let best = ranges
        .iter()
        .filter(|range| {
            range.channels > 0
                && range.min_rate <= PREFERRED_RATE
                && PREFERRED_RATE <= range.max_rate
                && range.format.is_usable()
        })
        .min_by_key(|range| {
            (
                range.channels != default.channels,
                range.channels != 2,
                range.format != default.format,
                range.format.rank(),
            )
        });

    if let Some(range) = best {
        return Some(ConfigChoice {
            rate: PREFERRED_RATE,
            channels: range.channels,
            format: range.format,
        });
    }

    if default.channels > 0 && default.rate > 0 && default.format.is_usable() {
        Some(default)
    } else {
        None
    }
}

enum OpenChoice {
    Device {
        host: String,
        device: cpal::Device,
        device_name: String,
        choice: ConfigChoice,
    },
    NoDevice,
    Failed(String),
}

fn pick_default_output() -> OpenChoice {
    let host = cpal::default_host();
    let host_name = format!("{:?}", host.id());
    let Some(device) = host.default_output_device() else {
        return OpenChoice::NoDevice;
    };
    let device_name = device.to_string();
    let default_config = match device.default_output_config() {
        Ok(config) => config,
        Err(err)
            if matches!(
                err.kind(),
                cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::HostUnavailable
            ) =>
        {
            return OpenChoice::NoDevice;
        }
        Err(err) => {
            return OpenChoice::Failed(format!("cannot read the audio output config: {err}"));
        }
    };
    let default_choice = choice_from_cpal(&default_config);
    let ranges: Vec<ConfigRange> = match device.supported_output_configs() {
        Ok(iter) => iter.map(|range| range_from_cpal(&range)).collect(),
        Err(_) => Vec::new(),
    };
    let Some(choice) = select_config(default_choice, &ranges) else {
        return OpenChoice::Failed(String::from(
            "the audio output device has no supported f32, i16, or u16 format",
        ));
    };
    OpenChoice::Device {
        host: host_name,
        device,
        device_name,
        choice,
    }
}

/// Probe the default output device and its configuration with no open stream.
pub fn probe_output() -> OutputProbe {
    match pick_default_output() {
        OpenChoice::Device {
            host,
            device_name,
            choice,
            ..
        } => OutputProbe::Device {
            host,
            device: device_name,
            rate: choice.rate,
            channels: choice.channels,
            format: choice.format.as_str().to_owned(),
        },
        OpenChoice::NoDevice => OutputProbe::NoDevice,
        OpenChoice::Failed(message) => OutputProbe::Failed { message },
    }
}

struct CallbackContext {
    slot: AudioSlot,
    control: Arc<AudioControl>,
    stats: Arc<AtomicStats>,
    channels: usize,
    resampler: Resampler,
    pull_scratch: Vec<f32>,
    stereo_scratch: Vec<f32>,
    mixed_scratch: Vec<f32>,
}

impl CallbackContext {
    fn new(
        slot: AudioSlot,
        control: Arc<AudioControl>,
        stats: Arc<AtomicStats>,
        rate: u32,
        channels: usize,
    ) -> Self {
        Self {
            slot,
            control,
            stats,
            channels,
            resampler: Resampler::new(rate),
            pull_scratch: Vec::with_capacity(INITIAL_SCRATCH_FRAMES * STEREO_CHANNELS),
            stereo_scratch: Vec::with_capacity(INITIAL_SCRATCH_FRAMES * STEREO_CHANNELS),
            mixed_scratch: Vec::with_capacity(
                INITIAL_SCRATCH_FRAMES * channels.max(STEREO_CHANNELS),
            ),
        }
    }
}

fn fill_block<T>(out: &mut [T], ctx: &mut CallbackContext)
where
    T: SizedSample + FromSample<f32>,
{
    if ctx.channels == 0 {
        return;
    }
    let frames = out.len() / ctx.channels;
    let stereo_len = frames * STEREO_CHANNELS;

    if ctx.stereo_scratch.len() < stereo_len {
        ctx.stereo_scratch.resize(stereo_len, 0.0);
    }

    if ctx.resampler.is_identity() {
        ctx.slot.pull(&mut ctx.stereo_scratch[..stereo_len]);
    } else {
        let needed = ctx.resampler.input_needed(frames);
        let pull_len = needed * STEREO_CHANNELS;
        if ctx.pull_scratch.len() < pull_len {
            ctx.pull_scratch.resize(pull_len, 0.0);
        }
        if pull_len > 0 {
            ctx.slot.pull(&mut ctx.pull_scratch[..pull_len]);
            ctx.resampler.feed(&ctx.pull_scratch[..pull_len]);
        }
        ctx.resampler.render(&mut ctx.stereo_scratch[..stereo_len]);
    }

    let muted = ctx.control.muted();
    let gain = if muted {
        0.0
    } else {
        mix::gain(ctx.control.volume(), false)
    };

    if ctx.mixed_scratch.len() < out.len() {
        ctx.mixed_scratch.resize(out.len(), 0.0);
    }
    map_channels(
        &ctx.stereo_scratch[..stereo_len],
        &mut ctx.mixed_scratch[..out.len()],
        ctx.channels,
        gain,
    );

    let out_len = out.len();
    for (dst, &src) in out.iter_mut().zip(ctx.mixed_scratch[..out_len].iter()) {
        *dst = T::from_sample(src);
    }

    ctx.stats.callbacks.fetch_add(1, Ordering::Relaxed);
    ctx.stats.frames.fetch_add(frames as u64, Ordering::Relaxed);
    if muted {
        ctx.stats
            .muted_frames
            .fetch_add(frames as u64, Ordering::Relaxed);
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    choice: ConfigChoice,
    slot: AudioSlot,
    control: Arc<AudioControl>,
    stats: Arc<AtomicStats>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let config = StreamConfig {
        channels: choice.channels,
        sample_rate: choice.rate,
        buffer_size: BufferSize::Default,
    };
    let mut ctx = CallbackContext::new(
        slot,
        control,
        Arc::clone(&stats),
        choice.rate,
        usize::from(choice.channels),
    );
    device.build_output_stream(
        config,
        move |out: &mut [T], _| fill_block(out, &mut ctx),
        move |err| {
            if err.kind() == cpal::ErrorKind::DeviceChanged {
                return;
            }
            let prev = stats.stream_errors.fetch_add(1, Ordering::Relaxed);
            if prev == 0 {
                eprintln!("window: audio error {err}");
            }
        },
        None,
    )
}

fn set_state(slot: &Mutex<OutputState>, next: OutputState) {
    *slot.lock().unwrap_or_else(PoisonError::into_inner) = next;
}

fn run_thread(
    slot: AudioSlot,
    control: Arc<AudioControl>,
    state: Arc<Mutex<OutputState>>,
    stats: Arc<AtomicStats>,
    stop_rx: &mpsc::Receiver<()>,
) {
    let (host, device, device_name, choice) = match pick_default_output() {
        OpenChoice::Device {
            host,
            device,
            device_name,
            choice,
        } => (host, device, device_name, choice),
        OpenChoice::NoDevice => {
            set_state(&state, OutputState::NoDevice);
            return;
        }
        OpenChoice::Failed(message) => {
            set_state(&state, OutputState::Failed { message });
            return;
        }
    };

    let stream = match choice.format {
        Format::F32 => build_stream::<f32>(&device, choice, slot, control, stats),
        Format::I16 => build_stream::<i16>(&device, choice, slot, control, stats),
        Format::U16 => build_stream::<u16>(&device, choice, slot, control, stats),
        Format::Other => {
            set_state(
                &state,
                OutputState::Failed {
                    message: String::from("unsupported audio sample format"),
                },
            );
            return;
        }
    };

    let stream = match stream {
        Ok(stream) => stream,
        Err(err) => {
            set_state(
                &state,
                OutputState::Failed {
                    message: format!("cannot build the audio output stream: {err}"),
                },
            );
            return;
        }
    };

    if let Err(err) = stream.play() {
        set_state(
            &state,
            OutputState::Failed {
                message: format!("cannot start the audio output stream: {err}"),
            },
        );
        return;
    }

    set_state(
        &state,
        OutputState::Playing {
            host,
            device: device_name,
            rate: choice.rate,
            channels: choice.channels,
            format: choice.format.as_str().to_owned(),
        },
    );

    let _ = stop_rx.recv();
    drop(stream);
}

/// The audio output of one session: one thread that holds one `cpal` stream.
pub struct AudioOutput {
    stop_tx: Option<mpsc::Sender<()>>,
    handle: Option<JoinHandle<()>>,
    state: Arc<Mutex<OutputState>>,
    stats: Arc<AtomicStats>,
}

impl AudioOutput {
    /// Start the `rv-audio` thread and return at once.
    pub fn start(slot: AudioSlot, control: Arc<AudioControl>) -> Self {
        let state = Arc::new(Mutex::new(OutputState::Starting));
        let stats = Arc::new(AtomicStats::default());
        let (stop_tx, stop_rx) = mpsc::channel();
        let thread_state = Arc::clone(&state);
        let thread_stats = Arc::clone(&stats);

        let handle = match thread::Builder::new()
            .name(String::from("rv-audio"))
            .spawn(move || {
                run_thread(slot, control, thread_state, thread_stats, &stop_rx);
            }) {
            Ok(handle) => Some(handle),
            Err(err) => {
                set_state(
                    &state,
                    OutputState::Failed {
                        message: format!("cannot start the audio thread: {err}"),
                    },
                );
                None
            }
        };

        Self {
            stop_tx: Some(stop_tx),
            handle,
            state,
            stats,
        }
    }

    /// Return the current state of the output thread.
    pub fn state(&self) -> OutputState {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Return a snapshot of the output callback counters.
    pub fn stats(&self) -> OutputStats {
        self.stats.snapshot()
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl fmt::Debug for AudioOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AudioOutput")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use cpal::Sample;

    use super::*;

    fn range(min_rate: u32, max_rate: u32, channels: u16, format: Format) -> ConfigRange {
        ConfigRange {
            min_rate,
            max_rate,
            channels,
            format,
        }
    }

    fn filled_slot(left: f32, right: f32) -> AudioSlot {
        let slot = AudioSlot::new();
        // Push enough frames to exceed the 80 ms start level (3840 frames).
        let frames: Vec<f32> = [left, right]
            .into_iter()
            .cycle()
            .take(4_000 * STEREO_CHANNELS)
            .collect();
        slot.push(&frames);
        slot
    }

    #[test]
    fn select_config_prefers_default_at_48k() {
        let default = ConfigChoice {
            rate: 48_000,
            channels: 2,
            format: Format::F32,
        };
        let ranges = [range(44_100, 96_000, 6, Format::I16)];
        assert_eq!(select_config(default, &ranges), Some(default));
    }

    #[test]
    fn select_config_picks_48k_range_over_44k1_default() {
        let default = ConfigChoice {
            rate: 44_100,
            channels: 2,
            format: Format::F32,
        };
        let ranges = [range(44_100, 48_000, 2, Format::I16)];
        assert_eq!(
            select_config(default, &ranges),
            Some(ConfigChoice {
                rate: 48_000,
                channels: 2,
                format: Format::I16,
            })
        );
    }

    #[test]
    fn select_config_respects_priority_order() {
        let default = ConfigChoice {
            rate: 44_100,
            channels: 6,
            format: Format::I16,
        };

        // Default channel count (6) beats 2 channels even with a lower format rank.
        let ranges = [
            range(48_000, 48_000, 2, Format::F32),
            range(48_000, 48_000, 6, Format::U16),
        ];
        assert_eq!(
            select_config(default, &ranges),
            Some(ConfigChoice {
                rate: 48_000,
                channels: 6,
                format: Format::U16,
            })
        );

        // When default channel count is absent, 2 channels beat 1 or 4.
        let ranges = [
            range(48_000, 48_000, 4, Format::F32),
            range(48_000, 48_000, 2, Format::U16),
        ];
        assert_eq!(
            select_config(default, &ranges),
            Some(ConfigChoice {
                rate: 48_000,
                channels: 2,
                format: Format::U16,
            })
        );

        // Default format (I16) beats F32 when channels tie.
        let ranges = [
            range(48_000, 48_000, 2, Format::F32),
            range(48_000, 48_000, 2, Format::I16),
        ];
        assert_eq!(
            select_config(default, &ranges),
            Some(ConfigChoice {
                rate: 48_000,
                channels: 2,
                format: Format::I16,
            })
        );

        // F32 beats I16 beats U16 when neither matches the default format.
        let default_other = ConfigChoice {
            rate: 44_100,
            channels: 2,
            format: Format::Other,
        };
        let ranges = [
            range(48_000, 48_000, 2, Format::U16),
            range(48_000, 48_000, 2, Format::I16),
            range(48_000, 48_000, 2, Format::F32),
        ];
        assert_eq!(
            select_config(default_other, &ranges),
            Some(ConfigChoice {
                rate: 48_000,
                channels: 2,
                format: Format::F32,
            })
        );
    }

    #[test]
    fn select_config_falls_back_to_default_or_none() {
        let default = ConfigChoice {
            rate: 44_100,
            channels: 2,
            format: Format::F32,
        };
        let ranges = [range(44_100, 44_100, 2, Format::F32)];
        assert_eq!(select_config(default, &ranges), Some(default));

        let unusable = ConfigChoice {
            rate: 44_100,
            channels: 2,
            format: Format::Other,
        };
        assert_eq!(select_config(unusable, &ranges), None);
        assert_eq!(select_config(unusable, &[]), None);
    }

    #[test]
    fn output_state_names_and_json_tag() {
        assert_eq!(OutputState::Off.name(), "off");
        assert_eq!(OutputState::Starting.name(), "starting");
        assert_eq!(OutputState::NoDevice.name(), "no_device");
        assert_eq!(
            OutputState::Failed {
                message: String::from("err"),
            }
            .name(),
            "failed"
        );

        let playing = OutputState::Playing {
            host: String::from("Alsa"),
            device: String::from("default"),
            rate: 48_000,
            channels: 2,
            format: String::from("f32"),
        };
        assert_eq!(playing.name(), "playing");

        let off_json = serde_json::to_value(&OutputState::Off).expect("serialize off");
        assert_eq!(off_json, serde_json::json!({ "state": "off" }));

        let playing_json = serde_json::to_value(&playing).expect("serialize playing");
        assert_eq!(
            playing_json,
            serde_json::json!({
                "state": "playing",
                "host": "Alsa",
                "device": "default",
                "rate": 48_000,
                "channels": 2,
                "format": "f32",
            })
        );
    }

    #[test]
    fn fill_block_applies_gain_mute_and_sample_formats() {
        let slot = filled_slot(0.8, -0.4);
        let control = Arc::new(AudioControl::new(false));
        control.set_volume(50); // gain = 0.25
        let stats = Arc::new(AtomicStats::default());
        let mut ctx = CallbackContext::new(
            slot.clone(),
            Arc::clone(&control),
            Arc::clone(&stats),
            48_000,
            2,
        );

        let mut f32_out = [0.0_f32; 4];
        fill_block(&mut f32_out, &mut ctx);
        assert!((f32_out[0] - 0.2).abs() < 1e-6);
        assert!((f32_out[1] + 0.1).abs() < 1e-6);
        assert_eq!(stats.snapshot().callbacks, 1);
        assert_eq!(stats.snapshot().frames, 2);
        assert_eq!(stats.snapshot().muted_frames, 0);

        control.set_muted(true);
        let mut muted_i16 = [123_i16; 4];
        fill_block(&mut muted_i16, &mut ctx);
        assert_eq!(muted_i16, [0, 0, 0, 0]);
        assert_eq!(stats.snapshot().muted_frames, 2);

        let mut muted_u16 = [0_u16; 4];
        fill_block(&mut muted_u16, &mut ctx);
        assert_eq!(muted_u16, [32_768, 32_768, 32_768, 32_768]);
        assert_eq!(stats.snapshot().muted_frames, 4);

        control.set_muted(false);
        control.set_volume(100);
        let mut i16_out = [0_i16; 2];
        fill_block(&mut i16_out, &mut ctx);
        assert_eq!(i16_out[0], i16::from_sample(0.8));
        assert_eq!(i16_out[1], i16::from_sample(-0.4));

        let mut u16_out = [0_u16; 2];
        fill_block(&mut u16_out, &mut ctx);
        assert_eq!(u16_out[0], u16::from_sample(0.8));
        assert_eq!(u16_out[1], u16::from_sample(-0.4));
        assert_eq!(slot.stats().pulled_frames, 8);
    }
}
