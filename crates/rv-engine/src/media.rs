//! Media target and diagnostic video probe built on `rce-media`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use rce_media::{
    AccessUnit, AssemblerConfig, FallbackReason, MediaOptions, MediaParams, MediaSink, NAL_SPS,
    OpusPacket, SpsInfo, Timeouts, TlsRoots, TurnPolicy, TurnTransport, nal_type, parse_sps,
};
use serde::Serialize;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::views::{
    AudioProbeView, ClipProbeView, IntervalView, ProbeView, TargetView, VideoProbeView,
};
use crate::{Error, ErrorKind, Result};

/// Minimum allowed probe duration (1 second).
pub const MIN_PROBE: Duration = Duration::from_secs(1);

/// Maximum allowed probe duration (10 minutes).
pub const MAX_PROBE: Duration = Duration::from_secs(10 * 60);

/// Maximum wait from probe start until the first keyframe arrives (45 seconds).
pub const PROBE_CONNECT_LIMIT: Duration = Duration::from_secs(45);

const VIDEO_CLOCK_HZ: f64 = 90_000.0;
const VIDEO_CLOCK_U64: u64 = 90_000;

/// Requested TURN transport choice for a media probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnChoice {
    /// Try UDP first, and switch to TLS on fallback.
    #[default]
    Auto,
    /// Try UDP only.
    Udp,
    /// Try TLS only.
    Tls,
}

impl TurnChoice {
    pub(crate) fn into_policy(self) -> TurnPolicy {
        match self {
            Self::Auto => TurnPolicy::Auto,
            Self::Udp => TurnPolicy::UdpOnly,
            Self::Tls => TurnPolicy::TlsOnly,
        }
    }
}

/// Options for [`MediaTarget::probe`].
#[derive(Debug, Clone)]
pub struct ProbeOptions {
    /// How long to measure after the first keyframe unit arrives.
    pub duration: Duration,
    /// Requested TURN transport choice.
    pub turn: TurnChoice,
    /// Optional `.rvclip` file path; must not exist.
    pub clip: Option<PathBuf>,
}

/// A validated target device run ready for a media probe.
#[derive(Debug)]
pub struct MediaTarget {
    target: TargetView,
    params: MediaParams,
    record_dir: Option<PathBuf>,
}

impl MediaTarget {
    pub(crate) fn new(
        target: TargetView,
        params: MediaParams,
        record_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            target,
            params,
            record_dir,
        }
    }

    /// Return the selected target device and run view.
    pub fn target(&self) -> &TargetView {
        &self.target
    }

    pub(crate) fn into_parts(self) -> (TargetView, MediaParams, Option<PathBuf>) {
        (self.target, self.params, self.record_dir)
    }

    /// Run one diagnostic media probe and return a [`ProbeView`].
    pub async fn probe(
        self,
        options: ProbeOptions,
        cancel: CancellationToken,
    ) -> Result<ProbeView> {
        if !(MIN_PROBE..=MAX_PROBE).contains(&options.duration) {
            return Err(Error::new(
                ErrorKind::Usage,
                "probe duration must be between 1s and 10m",
            ));
        }
        if let Some(path) = &options.clip
            && path.exists()
        {
            return Err(Error::new(ErrorKind::Usage, "the clip file already exists"));
        }

        let media_options = MediaOptions {
            turn: options.turn.into_policy(),
            tls_roots: TlsRoots::Platform,
            record_dir: self.record_dir,
            clip: options.clip.clone(),
            timeouts: Timeouts::default(),
            assembler: AssemblerConfig::default(),
        };

        let (kf_tx, kf_rx) = oneshot::channel::<Instant>();
        let mut sink = ProbeSink::new(kf_tx);
        let run_cancel = CancellationToken::new();

        let (report_result, complete) = {
            let run_fut =
                rce_media::run(&self.params, &media_options, &mut sink, run_cancel.clone());
            tokio::pin!(run_fut);

            let connect_sleep = tokio::time::sleep(PROBE_CONNECT_LIMIT);
            tokio::pin!(connect_sleep);
            tokio::pin!(kf_rx);

            enum Phase1 {
                Done(Box<std::result::Result<rce_media::MediaReport, rce_media::MediaError>>),
                Cancelled,
                TimedOut,
                Keyframe,
            }

            let phase1 = tokio::select! {
                res = &mut run_fut => Phase1::Done(Box::new(res)),
                _ = cancel.cancelled() => Phase1::Cancelled,
                _ = &mut connect_sleep => Phase1::TimedOut,
                res = &mut kf_rx => match res {
                    Ok(_) => Phase1::Keyframe,
                    Err(_) => Phase1::Done(Box::new(run_fut.as_mut().await)),
                },
            };

            match phase1 {
                Phase1::Done(res) => (*res, false),
                Phase1::Cancelled => {
                    run_cancel.cancel();
                    (run_fut.await, false)
                }
                Phase1::TimedOut => {
                    run_cancel.cancel();
                    let _ = run_fut.await;
                    return Err(Error::new(
                        ErrorKind::TimeLimit,
                        "no keyframe arrived within the probe connect limit",
                    ));
                }
                Phase1::Keyframe => {
                    let probe_sleep = tokio::time::sleep(options.duration);
                    tokio::pin!(probe_sleep);
                    tokio::select! {
                        res = &mut run_fut => (res, false),
                        _ = cancel.cancelled() => {
                            run_cancel.cancel();
                            (run_fut.await, false)
                        }
                        _ = &mut probe_sleep => {
                            run_cancel.cancel();
                            (run_fut.await, true)
                        }
                    }
                }
            }
        };

        let report = report_result.map_err(Error::from)?;
        let ended = Instant::now();
        let elapsed = sink.first_keyframe_at.map_or(Duration::ZERO, |start| {
            ended.saturating_duration_since(start)
        });

        let frames_per_second = match (sink.first_ts, sink.last_ts) {
            (Some(first), Some(last)) if sink.units >= 2 && last > first => {
                (sink.units - 1) as f64 / ((last - first) as f64 / VIDEO_CLOCK_HZ)
            }
            _ => 0.0,
        };
        let packets_per_second = if elapsed > Duration::ZERO {
            report.stats.audio_packets as f64 / elapsed.as_secs_f64()
        } else {
            0.0
        };

        let transport = match report.transport {
            TurnTransport::Udp => "udp",
            TurnTransport::Tls => "tls",
        }
        .to_owned();
        let fallback = report.fallback.map(|reason| {
            match reason {
                FallbackReason::UdpTurnFailed => "udp_turn_failed",
                FallbackReason::UdpIceTimeout => "udp_ice_timeout",
            }
            .to_owned()
        });
        let clip = options
            .clip
            .zip(report.clip_records)
            .map(|(path, records)| ClipProbeView {
                path: path.to_string_lossy().into_owned(),
                records,
            });

        Ok(ProbeView {
            device_id: self.target.device_id,
            run_id: self.target.run_id,
            transport,
            requested: options.turn,
            fallback,
            complete,
            duration_ms: duration_to_ms(elapsed),
            first_packet_ms: report.stats.first_packet.map(duration_to_ms),
            first_keyframe_ms: report.stats.first_keyframe.map(duration_to_ms),
            video: VideoProbeView {
                packets: report.stats.video.packets,
                bytes: report.stats.video_bytes,
                units: sink.units,
                keyframes: sink.keyframes,
                keyframes_with_parameter_sets: sink.keyframes_with_parameter_sets,
                frames_per_second,
                keyframe_interval_units: summarize_intervals(&sink.kf_interval_units),
                keyframe_interval_ms: summarize_intervals(&sink.kf_interval_ms),
                width: sink.first_sps.map(|sps| sps.width),
                height: sink.first_sps.map(|sps| sps.height),
                profile_idc: sink.first_sps.map(|sps| sps.profile_idc),
                level_idc: sink.first_sps.map(|sps| sps.level_idc),
                nacks_sent: report.stats.nacks_sent,
                recovered_packets: report.stats.video.recovered_packets,
                lost_packets: report.stats.video.lost_packets,
                dropped_units: report.stats.video.dropped_units,
                late_packets: report.stats.video.late_packets,
                units_after_loss: sink.units_after_loss,
            },
            audio: AudioProbeView {
                packets: report.stats.audio_packets,
                bytes: report.stats.audio_bytes,
                lost_packets: report.stats.audio_lost,
                packets_per_second,
            },
            clip,
        })
    }
}

struct ProbeSink {
    first_keyframe_tx: Option<oneshot::Sender<Instant>>,
    first_keyframe_at: Option<Instant>,
    units: u64,
    keyframes: u64,
    keyframes_with_parameter_sets: u64,
    units_after_loss: u64,
    first_ts: Option<u64>,
    last_ts: Option<u64>,
    last_keyframe_unit: Option<u64>,
    last_keyframe_ts: Option<u64>,
    kf_interval_units: Vec<u64>,
    kf_interval_ms: Vec<u64>,
    first_sps: Option<SpsInfo>,
}

impl ProbeSink {
    fn new(first_keyframe_tx: oneshot::Sender<Instant>) -> Self {
        Self {
            first_keyframe_tx: Some(first_keyframe_tx),
            first_keyframe_at: None,
            units: 0,
            keyframes: 0,
            keyframes_with_parameter_sets: 0,
            units_after_loss: 0,
            first_ts: None,
            last_ts: None,
            last_keyframe_unit: None,
            last_keyframe_ts: None,
            kf_interval_units: Vec::new(),
            kf_interval_ms: Vec::new(),
            first_sps: None,
        }
    }
}

impl MediaSink for ProbeSink {
    fn video(&mut self, unit: AccessUnit) {
        let index = self.units;
        self.units += 1;
        if self.first_ts.is_none() {
            self.first_ts = Some(unit.timestamp);
        }
        self.last_ts = Some(unit.timestamp);
        if unit.after_loss {
            self.units_after_loss += 1;
        }
        if unit.keyframe {
            self.keyframes += 1;
            if unit.has_sps() && unit.has_pps() {
                self.keyframes_with_parameter_sets += 1;
            }
            if let Some(prev) = self.last_keyframe_unit {
                self.kf_interval_units.push(index - prev);
            }
            if let Some(prev_ts) = self.last_keyframe_ts {
                let delta_ms = unit.timestamp.saturating_sub(prev_ts) * 1000 / VIDEO_CLOCK_U64;
                self.kf_interval_ms.push(delta_ms);
            }
            self.last_keyframe_unit = Some(index);
            self.last_keyframe_ts = Some(unit.timestamp);
            if self.first_keyframe_at.is_none() {
                self.first_keyframe_at = Some(unit.arrival);
            }
            if let Some(tx) = self.first_keyframe_tx.take() {
                let _ = tx.send(unit.arrival);
            }
        }
        if self.first_sps.is_none() {
            for nal in unit.nals() {
                if nal_type(nal) == NAL_SPS
                    && let Some(info) = parse_sps(nal)
                {
                    self.first_sps = Some(info);
                    break;
                }
            }
        }
    }

    fn audio(&mut self, _packet: OpusPacket) {}
}

fn duration_to_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn summarize_intervals(values: &[u64]) -> Option<IntervalView> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    let len = sorted.len();
    let min = sorted[0];
    let max = sorted[len - 1];
    let median = (sorted[(len - 1) / 2] + sorted[len / 2]) / 2;
    Some(IntervalView { min, median, max })
}
