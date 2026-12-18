//! The `VideoDecoder` trait, backend selection, and host decoder probe.

use crate::error::{DecodeError, DecodeErrorKind};
use crate::frame::Frame;

const FIX_LINUX: &str = "Install the FFmpeg libraries: libavcodec 60, 61, or 62 (for example the package libavcodec62 or libavcodec60).";
const FIX_WINDOWS: &str = "Install the Media Feature Pack of Windows.";
const FIX_OTHER: &str = "This system has no supported video decoder.";

/// The host decoder backend kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackendKind {
    /// FFmpeg `libavcodec` on Linux.
    Libavcodec,
    /// Apple VideoToolbox on macOS.
    VideoToolbox,
    /// Microsoft Media Foundation on Windows.
    MediaFoundation,
}

impl BackendKind {
    /// Return the lowercase name of this backend.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Libavcodec => "libavcodec",
            Self::VideoToolbox => "videotoolbox",
            Self::MediaFoundation => "mediafoundation",
        }
    }
}

/// Information about an open [`VideoDecoder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderInfo {
    /// The backend kind.
    pub backend: BackendKind,
    /// The decoder display name, for example `"libavcodec 62.11.100"`.
    pub name: String,
    /// The decoder version, or `None` when the system gives no version.
    pub version: Option<String>,
    /// Whether the decoder uses hardware acceleration, or `None` when not known.
    pub hardware: Option<bool>,
}

/// A host H.264 decoder.
///
/// The type is not `Send`: the decoder thread opens it and keeps it.
/// Each call to [`VideoDecoder::decode`] takes one Annex-B access unit and gives zero or more
/// frames in output order. [`VideoDecoder::reset`] drops the held frames and the reference state.
pub trait VideoDecoder {
    /// Return metadata for this open decoder.
    fn info(&self) -> DecoderInfo;

    /// Decode one Annex-B access unit. Give zero or more frames in output order.
    ///
    /// # Errors
    ///
    /// Return an error if the decoder refuses the input or fails to output a frame.
    fn decode(&mut self, unit: &[u8]) -> Result<Vec<Frame>, DecodeError>;

    /// Give the frames that the decoder still holds at the end of a stream.
    ///
    /// # Errors
    ///
    /// Return an error if the decoder fails to flush its held frames.
    fn flush(&mut self) -> Result<Vec<Frame>, DecodeError>;

    /// Drop the held frames and the reference state. The next unit must be a keyframe.
    ///
    /// # Errors
    ///
    /// Return an error if the decoder cannot reset its state.
    fn reset(&mut self) -> Result<(), DecodeError>;
}

/// Return the decoder backend for this system, selected by target OS.
#[must_use]
pub fn host_backend() -> Option<BackendKind> {
    if cfg!(target_os = "linux") {
        Some(BackendKind::Libavcodec)
    } else if cfg!(target_os = "macos") {
        Some(BackendKind::VideoToolbox)
    } else if cfg!(target_os = "windows") {
        Some(BackendKind::MediaFoundation)
    } else {
        None
    }
}

/// Open the decoder backend of `kind`.
///
/// # Errors
///
/// Return [`DecodeErrorKind::Unavailable`] if the backend is not for this system or cannot load.
/// Return [`DecodeErrorKind::Backend`] if decoder setup fails.
pub fn open(kind: BackendKind) -> Result<Box<dyn VideoDecoder>, DecodeError> {
    #[cfg(target_os = "linux")]
    if kind == BackendKind::Libavcodec {
        let decoder = crate::ffmpeg::FfmpegDecoder::open()?;
        return Ok(Box::new(decoder));
    }

    #[cfg(target_os = "macos")]
    if kind == BackendKind::VideoToolbox {
        return Ok(Box::new(crate::vt::VtDecoder::new()));
    }

    #[cfg(target_os = "windows")]
    if kind == BackendKind::MediaFoundation {
        let decoder = crate::mf::MfDecoder::open()?;
        return Ok(Box::new(decoder));
    }

    let message = if host_backend() == Some(kind) {
        format!("The {} backend is not built yet.", kind.as_str())
    } else {
        format!(
            "The {} decoder is not available on this system.",
            kind.as_str()
        )
    };
    Err(DecodeError::new(DecodeErrorKind::Unavailable, message).with_backend(kind))
}

/// Open the decoder backend of this system.
///
/// # Errors
///
/// Return [`DecodeErrorKind::Unavailable`] if this system has no backend or it cannot load.
pub fn open_host() -> Result<Box<dyn VideoDecoder>, DecodeError> {
    match host_backend() {
        Some(kind) => open(kind),
        None => Err(DecodeError::new(DecodeErrorKind::Unavailable, FIX_OTHER)),
    }
}

/// The result of [`probe_host`].
#[derive(Debug, Clone)]
pub struct HostReport {
    /// The expected backend for this system, or `None` on an unsupported system.
    pub backend: Option<BackendKind>,
    /// The decoder info when open succeeded.
    pub info: Option<DecoderInfo>,
    /// The error when open failed.
    pub error: Option<DecodeError>,
    /// Short fix text when the decoder is not available.
    pub fix: Option<&'static str>,
}

/// Return the short fix text for this system when its decoder is not available.
#[must_use]
pub fn host_fix() -> Option<&'static str> {
    fix_for(host_backend())
}

/// Open and close the host decoder without decode of any unit.
#[must_use]
pub fn probe_host() -> HostReport {
    let backend = host_backend();
    match open_host() {
        Ok(decoder) => HostReport {
            backend,
            info: Some(decoder.info()),
            error: None,
            fix: None,
        },
        Err(error) => {
            let fix = if error.kind() == DecodeErrorKind::Unavailable {
                host_fix()
            } else {
                None
            };
            HostReport {
                backend,
                info: None,
                error: Some(error),
                fix,
            }
        }
    }
}

fn fix_for(backend: Option<BackendKind>) -> Option<&'static str> {
    match backend {
        Some(BackendKind::Libavcodec) => Some(FIX_LINUX),
        Some(BackendKind::MediaFoundation) => Some(FIX_WINDOWS),
        Some(BackendKind::VideoToolbox) => None,
        None => Some(FIX_OTHER),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_backend_matches_target_os() {
        #[cfg(target_os = "linux")]
        assert_eq!(host_backend(), Some(BackendKind::Libavcodec));
        #[cfg(target_os = "macos")]
        assert_eq!(host_backend(), Some(BackendKind::VideoToolbox));
        #[cfg(target_os = "windows")]
        assert_eq!(host_backend(), Some(BackendKind::MediaFoundation));
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        assert_eq!(host_backend(), None);
    }

    #[test]
    fn open_matches_host_support() {
        let host = host_backend();
        for kind in [
            BackendKind::Libavcodec,
            BackendKind::VideoToolbox,
            BackendKind::MediaFoundation,
        ] {
            #[cfg(target_os = "linux")]
            if kind == BackendKind::Libavcodec {
                let decoder = open(kind).expect("open libavcodec on Linux");
                let info = decoder.info();
                assert_eq!(info.backend, BackendKind::Libavcodec);
                assert!(info.version.is_some());
                assert_eq!(info.hardware, Some(false));
                continue;
            }

            #[cfg(target_os = "macos")]
            if kind == BackendKind::VideoToolbox {
                let decoder = open(kind).expect("open VideoToolbox on macOS");
                let info = decoder.info();
                assert_eq!(info.backend, BackendKind::VideoToolbox);
                assert_eq!(info.name, "VideoToolbox");
                assert_eq!(info.version, None);
                assert!(info.hardware.is_some());
                continue;
            }

            #[cfg(target_os = "windows")]
            if kind == BackendKind::MediaFoundation {
                let decoder = open(kind).expect("open Media Foundation on Windows");
                let info = decoder.info();
                assert_eq!(info.backend, BackendKind::MediaFoundation);
                assert!(!info.name.is_empty());
                assert_eq!(info.version, None);
                assert_eq!(info.hardware, Some(false));
                continue;
            }

            let err = match open(kind) {
                Ok(_) => panic!("expected Unavailable for {}", kind.as_str()),
                Err(err) => err,
            };
            assert_eq!(err.kind(), DecodeErrorKind::Unavailable);
            assert_eq!(err.backend(), Some(kind));
            if host == Some(kind) {
                assert_eq!(
                    err.message(),
                    format!("The {} backend is not built yet.", kind.as_str())
                );
            } else {
                assert_eq!(
                    err.message(),
                    format!(
                        "The {} decoder is not available on this system.",
                        kind.as_str()
                    )
                );
            }
        }
    }

    #[test]
    fn probe_host_reports_host_status() {
        let report = probe_host();
        assert_eq!(report.backend, host_backend());
        #[cfg(target_os = "linux")]
        {
            let info = report.info.expect("Linux probe info");
            assert_eq!(info.backend, BackendKind::Libavcodec);
            assert!(info.version.is_some());
            assert!(report.error.is_none());
            assert!(report.fix.is_none());
        }
        #[cfg(target_os = "macos")]
        {
            let info = report.info.expect("macOS probe info");
            assert_eq!(info.backend, BackendKind::VideoToolbox);
            assert_eq!(info.name, "VideoToolbox");
            assert_eq!(info.version, None);
            assert!(info.hardware.is_some());
            assert!(report.error.is_none());
            assert!(report.fix.is_none());
        }
        #[cfg(target_os = "windows")]
        {
            let info = report.info.expect("Windows probe info");
            assert_eq!(info.backend, BackendKind::MediaFoundation);
            assert!(!info.name.is_empty());
            assert_eq!(info.version, None);
            assert_eq!(info.hardware, Some(false));
            assert!(report.error.is_none());
            assert!(report.fix.is_none());
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            assert!(report.info.is_none());
            assert!(report.error.is_some());
        }
        assert_eq!(fix_for(Some(BackendKind::Libavcodec)), Some(FIX_LINUX));
        assert_eq!(
            fix_for(Some(BackendKind::MediaFoundation)),
            Some(FIX_WINDOWS)
        );
        assert_eq!(fix_for(Some(BackendKind::VideoToolbox)), None);
        assert_eq!(fix_for(None), Some(FIX_OTHER));
    }
}
