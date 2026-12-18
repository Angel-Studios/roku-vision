//! Audio mix functions and sound controls for the window output.

mod control;
mod mix;
mod output;
mod view;

pub use control::AudioControl;
pub use mix::{Resampler, gain, map_channels};
pub use output::{AudioOutput, OutputProbe, OutputState, OutputStats, probe_output};
pub use view::{SoundRow, sound_row};
