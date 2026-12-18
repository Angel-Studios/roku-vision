//! Handler for the `doctor` command.

use rv_engine::{CheckStatus, CheckView, Result};
#[cfg(feature = "gui")]
use rv_gui::audio::{OutputProbe, probe_output};

use crate::output::Output;

/// Run the local diagnostic checks and write the result.
pub(crate) fn run(output: &Output) -> Result<()> {
    let mut view = rv_engine::doctor::doctor();
    view.checks.push(audio_check());
    view.ok = view
        .checks
        .iter()
        .all(|check| check.status != CheckStatus::Fail);
    output.result(&view)
}

#[cfg(feature = "gui")]
fn audio_check() -> CheckView {
    audio_check_from_probe(probe_output())
}

#[cfg(feature = "gui")]
fn audio_check_from_probe(probe: OutputProbe) -> CheckView {
    match probe {
        OutputProbe::Device {
            host,
            device,
            rate,
            channels,
            format,
        } => CheckView {
            name: String::from("audio"),
            status: CheckStatus::Ok,
            detail: format!("{host}: {device} ({rate} Hz, {channels} channels, {format})"),
            fix: None,
            decoder: None,
        },
        OutputProbe::NoDevice => CheckView {
            name: String::from("audio"),
            status: CheckStatus::Warn,
            detail: String::from("No audio output device. The video and the keys still work."),
            fix: Some(String::from("Connect or turn on an audio output device.")),
            decoder: None,
        },
        OutputProbe::Failed { message } => CheckView {
            name: String::from("audio"),
            status: CheckStatus::Warn,
            detail: message,
            fix: None,
            decoder: None,
        },
    }
}

#[cfg(not(feature = "gui"))]
fn audio_check() -> CheckView {
    CheckView {
        name: String::from("audio"),
        status: CheckStatus::Ok,
        detail: String::from("This build has no window and no audio output."),
        fix: None,
        decoder: None,
    }
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    use super::*;

    #[test]
    fn audio_check_maps_device_probe() {
        let check = audio_check_from_probe(OutputProbe::Device {
            host: String::from("Alsa"),
            device: String::from("default"),
            rate: 48_000,
            channels: 2,
            format: String::from("f32"),
        });
        assert_eq!(check.name, "audio");
        assert_eq!(check.status, CheckStatus::Ok);
        assert_eq!(check.detail, "Alsa: default (48000 Hz, 2 channels, f32)");
        assert_eq!(check.fix, None);
        assert!(check.decoder.is_none());
    }

    #[test]
    fn audio_check_maps_no_device_probe() {
        let check = audio_check_from_probe(OutputProbe::NoDevice);
        assert_eq!(check.name, "audio");
        assert_eq!(check.status, CheckStatus::Warn);
        assert_eq!(
            check.detail,
            "No audio output device. The video and the keys still work."
        );
        assert_eq!(
            check.fix.as_deref(),
            Some("Connect or turn on an audio output device.")
        );
        assert!(check.decoder.is_none());
    }

    #[test]
    fn audio_check_maps_failed_probe() {
        let check = audio_check_from_probe(OutputProbe::Failed {
            message: String::from("unsupported format"),
        });
        assert_eq!(check.name, "audio");
        assert_eq!(check.status, CheckStatus::Warn);
        assert_eq!(check.detail, "unsupported format");
        assert_eq!(check.fix, None);
        assert!(check.decoder.is_none());
    }
}
