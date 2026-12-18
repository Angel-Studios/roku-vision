//! Pure view model for the sound row of the remote panel.

use super::output::OutputState;

/// Display text and enabled state for the sound controls of the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundRow {
    /// Text of the sound toggle button.
    pub label: &'static str,
    /// Hover hint text for the sound controls.
    pub hint: String,
    /// `true` when the sound button and slider accept input.
    pub enabled: bool,
}

/// Build the [`SoundRow`] for the given output state and mute flag.
pub fn sound_row(state: &OutputState, muted: bool) -> SoundRow {
    let label = if muted { "Sound off" } else { "Sound on" };
    let (enabled, hint) = match state {
        OutputState::Playing { device, .. } => (true, format!("Audio device: {device}")),
        OutputState::Starting => (true, String::from("The audio device opens.")),
        OutputState::NoDevice => (false, String::from("No audio device")),
        OutputState::Off => (false, String::from("No sound")),
        OutputState::Failed { message } => (false, message.clone()),
    };
    SoundRow {
        label,
        hint,
        enabled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_row_label_follows_mute() {
        let on = sound_row(&OutputState::Off, false);
        assert_eq!(on.label, "Sound on");

        let off = sound_row(&OutputState::Off, true);
        assert_eq!(off.label, "Sound off");
    }

    #[test]
    fn sound_row_maps_each_output_state() {
        let playing = sound_row(
            &OutputState::Playing {
                host: String::from("Alsa"),
                device: String::from("default"),
                rate: 48_000,
                channels: 2,
                format: String::from("f32"),
            },
            false,
        );
        assert!(playing.enabled);
        assert_eq!(playing.hint, "Audio device: default");

        let starting = sound_row(&OutputState::Starting, false);
        assert!(starting.enabled);
        assert_eq!(starting.hint, "The audio device opens.");

        let no_device = sound_row(&OutputState::NoDevice, false);
        assert!(!no_device.enabled);
        assert_eq!(no_device.hint, "No audio device");

        let off = sound_row(&OutputState::Off, true);
        assert!(!off.enabled);
        assert_eq!(off.hint, "No sound");

        let failed = sound_row(
            &OutputState::Failed {
                message: String::from("device busy"),
            },
            false,
        );
        assert!(!failed.enabled);
        assert_eq!(failed.hint, "device busy");
    }
}
