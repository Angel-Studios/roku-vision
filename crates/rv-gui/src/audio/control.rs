//! The sound settings of the window.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use super::mix;

/// The sound settings of the window.
///
/// The output callback reads these values with no lock.
#[derive(Debug)]
pub struct AudioControl {
    muted: AtomicBool,
    volume: AtomicU8,
}

impl Default for AudioControl {
    fn default() -> Self {
        Self::new(false)
    }
}

impl AudioControl {
    /// Make a new sound control with the given mute state and a volume of 100 percent.
    pub fn new(muted: bool) -> Self {
        Self {
            muted: AtomicBool::new(muted),
            volume: AtomicU8::new(100),
        }
    }

    /// Return `true` when the output is muted.
    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    /// Set the mute state.
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    /// Flip the mute state and return the new state.
    pub fn toggle_muted(&self) -> bool {
        !self.muted.fetch_xor(true, Ordering::Relaxed)
    }

    /// Return the volume from 0 to 100 percent.
    pub fn volume(&self) -> u8 {
        self.volume.load(Ordering::Relaxed)
    }

    /// Set the volume in percent. Values above 100 become 100.
    pub fn set_volume(&self, percent: u8) {
        self.volume.store(percent.min(100), Ordering::Relaxed);
    }

    /// Return the current output gain from `0.0` to `1.0`.
    pub fn gain(&self) -> f32 {
        mix::gain(self.volume(), self.muted())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_muted_returns_new_state() {
        let control = AudioControl::default();
        assert!(!control.muted());
        assert!(control.toggle_muted());
        assert!(control.muted());
        assert!(!control.toggle_muted());
        assert!(!control.muted());

        control.set_muted(true);
        assert!(control.muted());
    }

    #[test]
    fn volume_clamps_and_updates_gain() {
        let control = AudioControl::new(false);
        assert_eq!(control.volume(), 100);
        assert_eq!(control.gain(), 1.0);

        control.set_volume(50);
        assert_eq!(control.volume(), 50);
        assert_eq!(control.gain(), 0.25);

        control.set_volume(200);
        assert_eq!(control.volume(), 100);
        assert_eq!(control.gain(), 1.0);

        control.set_muted(true);
        assert_eq!(control.gain(), 0.0);
    }
}
