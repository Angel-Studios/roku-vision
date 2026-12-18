//! Live and clip still capture, decode sink, render, and still naming helpers.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rce_media::{
    AccessUnit, AssemblerConfig, MediaError, MediaOptions, MediaReport, MediaSink, OpusPacket,
    Timeouts, TlsRoots, TurnTransport,
};
use rv_decode::{
    DecodedFrame, DecoderConfig, DecoderInfo, DecoderStats, DecoderThread, EncodedUnit, FrameSlot,
    Pipeline, Rect, UnitSender, detect_active_area, downscale, encode_jpeg, encode_png,
    i420_to_rgba,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

use crate::media::{MediaTarget, TurnChoice};
use crate::views::{
    AreaView, ColorView, DecodeStatsView, DecoderView, FrameView, ImageView, RectView,
    ScreenshotView, StillTimesView, TargetView, round_ms_3,
};
use crate::{Error, ErrorKind, Result};

/// Maximum wait from capture start until the first decoded frame arrives (45 seconds).
pub const CAPTURE_CONNECT_LIMIT: Duration = Duration::from_secs(45);

/// Maximum permitted post-connect capture delay (30 seconds).
pub const MAX_STILL_DELAY: Duration = Duration::from_secs(30);

/// Minimum permitted rendered still width in pixels.
pub const MIN_STILL_WIDTH: u32 = 16;

/// Default JPEG quality (1 to 100).
pub const DEFAULT_JPEG_QUALITY: u8 = 90;

const VIDEO_CLOCK_U128: u128 = 90_000;
const NANOS_PER_SEC: u128 = 1_000_000_000;

/// Encoded image format for a still.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StillFormat {
    /// 8-bit RGB PNG with a `roku-vision` metadata chunk.
    #[default]
    Png,
    /// Baseline JPEG with no metadata.
    Jpeg,
}

/// Crop selection for [`Capture::render`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StillArea {
    /// Detected active picture area.
    #[default]
    Active,
    /// Full decoded frame.
    Full,
}

/// Render options for [`Capture::render`].
#[derive(Debug, Clone)]
pub struct StillOptions {
    /// Output image format.
    pub format: StillFormat,
    /// JPEG quality in `1..=100` (ignored for PNG).
    pub quality: u8,
    /// Active area or full frame crop.
    pub area: StillArea,
    /// Optional target output width in pixels.
    pub width: Option<u32>,
}

impl Default for StillOptions {
    fn default() -> Self {
        Self {
            format: StillFormat::Png,
            quality: DEFAULT_JPEG_QUALITY,
            area: StillArea::Active,
            width: None,
        }
    }
}

/// Options for [`MediaTarget::capture`].
#[derive(Debug, Clone)]
pub struct CaptureOptions {
    /// Requested TURN transport choice.
    pub turn: TurnChoice,
    /// Extra wait after the first decoded frame arrives.
    pub delay: Duration,
}

/// One captured decoded frame with its source, transport, decoder info, and stats.
pub struct Capture {
    frame: Arc<DecodedFrame>,
    source: &'static str,
    target: Option<TargetView>,
    transport: Option<String>,
    first_packet_ms: Option<u64>,
    first_keyframe_ms: Option<u64>,
    first_frame_ms: Option<u64>,
    capture_ms: u64,
    decoder_info: DecoderInfo,
    decode_stats: DecoderStats,
}

impl Capture {
    /// Build a live capture directly from one decoded session frame.
    pub(crate) fn from_frame(
        frame: Arc<DecodedFrame>,
        target: TargetView,
        transport: Option<String>,
        decoder_info: DecoderInfo,
        decode_stats: DecoderStats,
    ) -> Self {
        Self {
            frame,
            source: "live",
            target: Some(target),
            transport,
            first_packet_ms: None,
            first_keyframe_ms: None,
            first_frame_ms: None,
            capture_ms: 0,
            decoder_info,
            decode_stats,
        }
    }

    /// Return the width and height of the captured frame in pixels.
    #[must_use]
    pub fn frame_size(&self) -> (u32, u32) {
        (self.frame.frame.width, self.frame.frame.height)
    }

    /// Return `"live"` or `"clip"`.
    #[must_use]
    pub fn source(&self) -> &str {
        self.source
    }

    /// Render the captured frame into PNG or JPEG bytes and a [`ScreenshotView`].
    ///
    /// # Errors
    ///
    /// Return [`ErrorKind::Usage`] if `width` is out of range or JPEG `quality` is outside
    /// `1..=100`. Return [`ErrorKind::Failed`] if color convert, scale, or encode fails.
    pub fn render(&self, options: &StillOptions) -> Result<RenderedStill> {
        if options.format == StillFormat::Jpeg && !(1..=100).contains(&options.quality) {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("JPEG quality {} must be in 1 to 100.", options.quality),
            ));
        }

        let raw_frame = &self.frame.frame;
        let active = detect_active_area(raw_frame);
        let crop = match options.area {
            StillArea::Active => active.rect,
            StillArea::Full => Rect {
                x: 0,
                y: 0,
                width: raw_frame.width,
                height: raw_frame.height,
            },
        };

        if let Some(width) = options.width
            && (width < MIN_STILL_WIDTH || width > crop.width)
        {
            return Err(Error::new(
                ErrorKind::Usage,
                format!(
                    "Still width {width} must be in {MIN_STILL_WIDTH} to {}.",
                    crop.width
                ),
            ));
        }

        let convert_start = Instant::now();
        let rgba = i420_to_rgba(raw_frame, crop)?;
        let image = match options.width {
            Some(width) => downscale(&rgba, width)?,
            None => rgba,
        };
        let convert_ms = round_ms_3(convert_start.elapsed().as_secs_f64() * 1000.0);

        let active_area = AreaView::from(active);
        let crop_view = RectView::from(crop);
        let color_view = ColorView::from(raw_frame.color);

        let encode_start = Instant::now();
        let bytes = match options.format {
            StillFormat::Png => {
                let meta = StillMetadata {
                    version: 1,
                    frame: SizeMeta {
                        width: raw_frame.width,
                        height: raw_frame.height,
                    },
                    active_area: active_area.clone(),
                    crop: crop_view.clone(),
                    image: SizeMeta {
                        width: image.width,
                        height: image.height,
                    },
                    color: color_view.clone(),
                };
                let json = serde_json::to_string(&meta).map_err(|err| {
                    Error::new(
                        ErrorKind::Failed,
                        format!("The still metadata encoder failed: {err}"),
                    )
                    .with_source(err)
                })?;
                encode_png(&image, &[("roku-vision", &json)])?
            }
            StillFormat::Jpeg => encode_jpeg(&image, options.quality)?,
        };
        let encode_ms = round_ms_3(encode_start.elapsed().as_secs_f64() * 1000.0);

        let decode_ms_mean = if self.decode_stats.units_decoded > 0 {
            round_ms_3(
                self.decode_stats.decode_time_total.as_secs_f64() * 1000.0
                    / self.decode_stats.units_decoded as f64,
            )
        } else {
            0.0
        };
        let decode_ms_max = round_ms_3(self.decode_stats.decode_time_max.as_secs_f64() * 1000.0);

        let view = ScreenshotView {
            source: self.source.to_owned(),
            device_id: self.target.as_ref().map(|t| t.device_id),
            run_id: self.target.as_ref().map(|t| t.run_id),
            path: None,
            format: options.format,
            bytes: bytes.len() as u64,
            image: ImageView {
                width: image.width,
                height: image.height,
                rgba_md5: image.md5_hex(),
            },
            frame: FrameView {
                width: raw_frame.width,
                height: raw_frame.height,
                timestamp_90khz: self.frame.timestamp,
                keyframe: self.frame.keyframe,
                sequence: self.frame.sequence,
                yuv_md5: raw_frame.md5_hex(),
            },
            active_area,
            crop: crop_view,
            color: color_view,
            decoder: DecoderView::from(&self.decoder_info),
            decode: DecodeStatsView::from(&self.decode_stats),
            times: StillTimesView {
                first_packet_ms: self.first_packet_ms,
                first_keyframe_ms: self.first_keyframe_ms,
                first_frame_ms: self.first_frame_ms,
                capture_ms: self.capture_ms,
                decode_ms_mean,
                decode_ms_max,
                convert_ms,
                encode_ms,
            },
            transport: self.transport.clone(),
        };

        Ok(RenderedStill { bytes, view })
    }
}

/// Rendered image bytes and metadata view.
#[derive(Debug, Clone)]
pub struct RenderedStill {
    /// Encoded PNG or JPEG bytes.
    pub bytes: Vec<u8>,
    /// Summary view with `path` set to `None`.
    pub view: ScreenshotView,
}

#[derive(Serialize)]
struct SizeMeta {
    width: u32,
    height: u32,
}

#[derive(Serialize)]
struct StillMetadata {
    version: u32,
    frame: SizeMeta,
    active_area: AreaView,
    crop: RectView,
    image: SizeMeta,
    color: ColorView,
}

struct DecodeSink {
    sender: UnitSender,
}

impl MediaSink for DecodeSink {
    fn video(&mut self, unit: AccessUnit) {
        let _ = self.sender.push(EncodedUnit {
            data: unit.data,
            timestamp: unit.timestamp,
            keyframe: unit.keyframe,
            after_loss: unit.after_loss,
            arrival: unit.arrival,
        });
    }

    fn audio(&mut self, _packet: OpusPacket) {}
}

enum CaptureOutcome {
    Frame {
        frame: Arc<DecodedFrame>,
        first_frame_ms: u64,
        report: std::result::Result<MediaReport, MediaError>,
    },
    EndedNoFrame(std::result::Result<MediaReport, MediaError>),
    TimedOut,
    CancelledNoFrame,
}

async fn wait_first_frame(slot: &mut FrameSlot) -> Option<Arc<DecodedFrame>> {
    loop {
        if let Some(frame) = slot.borrow_and_update().clone() {
            return Some(frame);
        }
        if slot.changed().await.is_err() {
            return slot.borrow().clone();
        }
    }
}

impl MediaTarget {
    /// Connect to the target media run, decode at least one frame, and return a [`Capture`].
    ///
    /// # Errors
    ///
    /// Return [`ErrorKind::Usage`] if `delay` is above [`MAX_STILL_DELAY`], [`ErrorKind::Failed`]
    /// if the host decoder cannot start, [`ErrorKind::TimeLimit`] if no frame arrives before
    /// [`CAPTURE_CONNECT_LIMIT`] or cancellation, or [`ErrorKind::Unavailable`] if the run ends
    /// with no error and no frame.
    pub async fn capture(
        self,
        options: CaptureOptions,
        cancel: CancellationToken,
    ) -> Result<Capture> {
        if options.delay > MAX_STILL_DELAY {
            return Err(Error::new(
                ErrorKind::Usage,
                "Capture delay must be at most 30s.",
            ));
        }

        let decoder = DecoderThread::spawn(DecoderConfig::default())?;
        let decoder_info = decoder.info().clone();
        let mut slot = decoder.frames();
        let mut sink = DecodeSink {
            sender: decoder.sender(),
        };

        let (target, params, record_dir) = self.into_parts();
        let media_options = MediaOptions {
            turn: options.turn.into_policy(),
            tls_roots: TlsRoots::Platform,
            record_dir,
            clip: None,
            timeouts: Timeouts::default(),
            assembler: AssemblerConfig::default(),
        };

        let capture_start = Instant::now();
        let run_cancel = CancellationToken::new();

        let outcome = {
            let run_fut = rce_media::run(&params, &media_options, &mut sink, run_cancel.clone());
            tokio::pin!(run_fut);

            let connect_sleep = tokio::time::sleep(CAPTURE_CONNECT_LIMIT);
            tokio::pin!(connect_sleep);

            enum Phase1 {
                Cancelled,
                Done(Box<std::result::Result<MediaReport, MediaError>>),
                TimedOut,
                Frame(Option<Arc<DecodedFrame>>),
            }

            let phase1 = {
                let first_fut = wait_first_frame(&mut slot);
                tokio::pin!(first_fut);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Phase1::Cancelled,
                    res = &mut first_fut => Phase1::Frame(res),
                    res = &mut run_fut => Phase1::Done(Box::new(res)),
                    _ = &mut connect_sleep => Phase1::TimedOut,
                }
            };

            match phase1 {
                Phase1::TimedOut => {
                    run_cancel.cancel();
                    let _ = run_fut.await;
                    CaptureOutcome::TimedOut
                }
                Phase1::Done(res) => CaptureOutcome::EndedNoFrame(*res),
                Phase1::Cancelled => {
                    run_cancel.cancel();
                    let report = run_fut.await;
                    if let Some(frame) = slot.borrow().clone() {
                        CaptureOutcome::Frame {
                            frame,
                            first_frame_ms: duration_to_ms(capture_start.elapsed()),
                            report,
                        }
                    } else {
                        CaptureOutcome::CancelledNoFrame
                    }
                }
                Phase1::Frame(None) => {
                    run_cancel.cancel();
                    CaptureOutcome::EndedNoFrame(run_fut.await)
                }
                Phase1::Frame(Some(first_frame)) => {
                    let first_frame_ms = duration_to_ms(capture_start.elapsed());
                    let report = if options.delay > Duration::ZERO {
                        let delay_sleep = tokio::time::sleep(options.delay);
                        tokio::pin!(delay_sleep);
                        tokio::select! {
                            res = &mut run_fut => res,
                            _ = cancel.cancelled() => {
                                run_cancel.cancel();
                                run_fut.await
                            }
                            _ = &mut delay_sleep => {
                                run_cancel.cancel();
                                run_fut.await
                            }
                        }
                    } else {
                        run_cancel.cancel();
                        run_fut.await
                    };
                    let frame = slot.borrow().clone().unwrap_or(first_frame);
                    CaptureOutcome::Frame {
                        frame,
                        first_frame_ms,
                        report,
                    }
                }
            }
        };

        drop(sink);
        let decode_stats = decoder.close();

        match outcome {
            CaptureOutcome::TimedOut => Err(Error::new(
                ErrorKind::TimeLimit,
                "No decoded frame came in 45 s.",
            )),
            CaptureOutcome::CancelledNoFrame => Err(Error::new(
                ErrorKind::TimeLimit,
                "The capture was cancelled.",
            )),
            CaptureOutcome::EndedNoFrame(Ok(_)) => Err(Error::new(
                ErrorKind::Unavailable,
                "The media session ended with no decoded frame.",
            )),
            CaptureOutcome::EndedNoFrame(Err(err)) => Err(Error::from(err)),
            CaptureOutcome::Frame {
                frame,
                first_frame_ms,
                report,
            } => {
                // A frame came, so a media failure after it does not cancel the still.
                // Then the stats of the media run are not known.
                let report = report.ok();
                let transport = report.as_ref().map(|report| {
                    match report.transport {
                        TurnTransport::Udp => "udp",
                        TurnTransport::Tls => "tls",
                    }
                    .to_owned()
                });
                let stats = report.as_ref().map(|report| &report.stats);
                Ok(Capture {
                    frame,
                    source: "live",
                    target: Some(target),
                    transport,
                    first_packet_ms: stats
                        .and_then(|stats| stats.first_packet)
                        .map(duration_to_ms),
                    first_keyframe_ms: stats
                        .and_then(|stats| stats.first_keyframe)
                        .map(duration_to_ms),
                    first_frame_ms: Some(first_frame_ms),
                    capture_ms: duration_to_ms(capture_start.elapsed()),
                    decoder_info,
                    decode_stats,
                })
            }
        }
    }
}

fn is_not_found(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur = Some(err);
    while let Some(source) = cur {
        if let Some(io_err) = source.downcast_ref::<io::Error>()
            && io_err.kind() == io::ErrorKind::NotFound
        {
            return true;
        }
        cur = source.source();
    }
    false
}

/// Decode a `.rvclip` file with the host decoder and return the frame at or before `at`.
///
/// # Errors
///
/// Return [`ErrorKind::NotFound`] if `path` does not exist, [`ErrorKind::Usage`] if the clip
/// reader refuses the file, or [`ErrorKind::Failed`] if the decoder cannot open or gives no frame.
pub fn capture_from_clip(path: &Path, at: Duration) -> Result<Capture> {
    let (_header, records) = rce_media::read_clip(path).map_err(|err| {
        let kind = if is_not_found(&err) {
            ErrorKind::NotFound
        } else {
            ErrorKind::Usage
        };
        let message = err.to_string();
        Error::new(kind, message).with_source(err)
    })?;

    let capture_start = Instant::now();
    let (units, _audio, _stats) = rce_media::assemble_clip(&records, AssemblerConfig::default());
    let mut pipeline = Pipeline::new(rv_decode::open_host()?);
    let decoder_info = pipeline.info();

    let delta_ticks = u64::try_from(at.as_nanos().saturating_mul(VIDEO_CLOCK_U128) / NANOS_PER_SEC)
        .unwrap_or(u64::MAX);

    let mut first_frame: Option<DecodedFrame> = None;
    let mut first_ts: Option<u64> = None;
    let mut chosen: Option<DecodedFrame> = None;

    let mut consider = |decoded: DecodedFrame| {
        let base = *first_ts.get_or_insert(decoded.timestamp);
        if first_frame.is_none() {
            first_frame = Some(decoded.clone());
        }
        if decoded.timestamp <= base.saturating_add(delta_ticks) {
            chosen = Some(decoded);
        }
    };

    for unit in units {
        for decoded in pipeline.push(EncodedUnit {
            data: unit.data,
            timestamp: unit.timestamp,
            keyframe: unit.keyframe,
            after_loss: unit.after_loss,
            arrival: unit.arrival,
        }) {
            consider(decoded);
        }
    }
    for decoded in pipeline.flush() {
        consider(decoded);
    }

    let selected = chosen.or(first_frame).ok_or_else(|| {
        Error::new(
            ErrorKind::Failed,
            "The clip has no frame that the decoder can use.",
        )
    })?;

    let decode_stats = pipeline.stats().clone();
    Ok(Capture {
        frame: Arc::new(selected),
        source: "clip",
        target: None,
        transport: None,
        first_packet_ms: None,
        first_keyframe_ms: None,
        first_frame_ms: None,
        capture_ms: duration_to_ms(capture_start.elapsed()),
        decoder_info,
        decode_stats,
    })
}

/// Infer a [`StillFormat`] from the file extension of `path` (`.png`, `.jpg`, `.jpeg`, any case).
#[must_use]
pub fn format_for_path(path: &Path) -> Option<StillFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some(StillFormat::Png),
        "jpg" | "jpeg" => Some(StillFormat::Jpeg),
        _ => None,
    }
}

/// Build the default UTC file name `roku-vision-YYYYMMDD-HHMMSSZ.png` (or `.jpg`).
#[must_use]
pub fn default_still_name(format: StillFormat, at: SystemTime) -> String {
    let seconds = at
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok());
    let dt = seconds
        .and_then(|whole| OffsetDateTime::from_unix_timestamp(whole).ok())
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let ext = match format {
        StillFormat::Png => "png",
        StillFormat::Jpeg => "jpg",
    };
    format!(
        "roku-vision-{:04}{:02}{:02}-{:02}{:02}{:02}Z.{ext}",
        dt.year(),
        u8::from(dt.month()),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
    )
}

fn duration_to_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, UNIX_EPOCH};

    use super::{StillFormat, default_still_name, format_for_path};

    #[test]
    fn format_for_path_matches_case_insensitive_extensions() {
        assert_eq!(format_for_path(Path::new("a.png")), Some(StillFormat::Png));
        assert_eq!(format_for_path(Path::new("A.PNG")), Some(StillFormat::Png));
        assert_eq!(format_for_path(Path::new("a.jpg")), Some(StillFormat::Jpeg));
        assert_eq!(
            format_for_path(Path::new("a.JPEG")),
            Some(StillFormat::Jpeg)
        );
        assert_eq!(format_for_path(Path::new("a.webp")), None);
        assert_eq!(format_for_path(Path::new("noext")), None);
    }

    #[test]
    fn default_still_name_formats_utc_and_falls_back() {
        let at = UNIX_EPOCH + Duration::from_secs(1_767_225_600 + 3661);
        assert_eq!(
            default_still_name(StillFormat::Png, at),
            "roku-vision-20260101-010101Z.png"
        );
        assert_eq!(
            default_still_name(StillFormat::Jpeg, at),
            "roku-vision-20260101-010101Z.jpg"
        );
        let before = UNIX_EPOCH - Duration::from_secs(1);
        assert_eq!(
            default_still_name(StillFormat::Png, before),
            "roku-vision-19700101-000000Z.png"
        );
    }
}
