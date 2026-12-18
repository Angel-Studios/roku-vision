//! `str0m` WebRTC configuration, SDP offer accept, relay candidate, and NACK control.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::change::SdpOffer;
use str0m::crypto::from_feature_flags;
use str0m::format::{Codec, FormatParams};
use str0m::media::{Frequency, MediaAdded, MediaKind, Mid, Pt};
use str0m::net::Protocol;
use str0m::rtp::{RtpPacket, Ssrc};
use str0m::{Candidate, Input, Output, RtcConfig};

use crate::error::{MediaError, MediaErrorKind, Stage};

/// H.264 `profile-level-id` configured for RCE video (`42e028`).
pub(crate) const H264_PROFILE_LEVEL_ID: u32 = 0x42e028;

const PT_OPUS: u8 = 97;
const PT_H264: u8 = 126;
const PT_H264_RTX: u8 = 127;
const STATS_INTERVAL: Duration = Duration::from_secs(1);

/// Wrapper around `str0m::Rtc` configured for RTP mode over one TURN relay.
pub(crate) struct Rtc {
    inner: str0m::Rtc,
    video_mid: Option<Mid>,
    audio_mid: Option<Mid>,
    first_mid: Option<String>,
    remote_candidates: Vec<SocketAddr>,
    nack_enabled_ssrcs: HashSet<Ssrc>,
}

impl Rtc {
    /// Build a new `str0m` instance in RTP mode with Opus and H.264 (`42e028`) plus RTX.
    pub(crate) fn new(now: Instant) -> Self {
        let provider = Arc::new(from_feature_flags());
        let mut config = RtcConfig::new()
            .set_crypto_provider(provider)
            .set_rtp_mode(true)
            .set_stats_interval(Some(STATS_INTERVAL))
            .clear_codecs();

        config.codec_config().add_config(
            Pt::from(PT_OPUS),
            None,
            Codec::Opus,
            Frequency::FORTY_EIGHT_KHZ,
            Some(2),
            FormatParams {
                min_p_time: Some(10),
                use_inband_fec: Some(true),
                ..Default::default()
            },
        );
        config.codec_config().add_h264(
            Pt::from(PT_H264),
            Some(Pt::from(PT_H264_RTX)),
            true,
            H264_PROFILE_LEVEL_ID,
        );

        Self {
            inner: config.build(now),
            video_mid: None,
            audio_mid: None,
            first_mid: None,
            remote_candidates: Vec::new(),
            nack_enabled_ssrcs: HashSet::new(),
        }
    }

    /// Add the TURN relay candidate as the sole local candidate and return its SDP line.
    pub(crate) fn add_relay_candidate(
        &mut self,
        relay: SocketAddr,
        base: SocketAddr,
    ) -> Result<String, MediaError> {
        let candidate = Candidate::relayed(relay, base, Protocol::Udp).map_err(|err| {
            MediaError::new(
                MediaErrorKind::Protocol,
                Stage::Offer,
                "relay candidate is not valid",
            )
            .with_source(err)
        })?;
        let raw = candidate.to_sdp_string();
        let trimmed = raw.trim();
        let line = trimmed.strip_prefix("a=").unwrap_or(trimmed).to_owned();
        self.inner.add_local_candidate(candidate);
        Ok(line)
    }

    /// Accept the remote SDP offer and return the validated SDP answer.
    pub(crate) fn accept_offer(&mut self, offer: &str) -> Result<String, MediaError> {
        let normalized = normalize_crlf(offer);
        let sdp_offer = SdpOffer::from_sdp_string(&normalized).map_err(|err| {
            MediaError::new(
                MediaErrorKind::Protocol,
                Stage::Offer,
                "SDP offer parse failed",
            )
            .with_source(err)
        })?;

        self.parse_offer_metadata(&normalized);

        let answer = self
            .inner
            .sdp_api()
            .accept_offer(sdp_offer)
            .map_err(|err| {
                MediaError::new(
                    MediaErrorKind::Protocol,
                    Stage::Offer,
                    "SDP offer accept failed",
                )
                .with_source(err)
            })?;
        let answer_sdp = answer.to_sdp_string();
        validate_answer(&answer_sdp)?;
        self.enable_video_nack();
        Ok(answer_sdp)
    }

    /// Add one remote trickle candidate and return its UDP IPv4 address, if any.
    pub(crate) fn add_remote_candidate(&mut self, line: &str) -> Option<SocketAddr> {
        let trimmed = line.trim();
        let stripped = trimmed.strip_prefix("a=").unwrap_or(trimmed);
        let candidate = Candidate::from_sdp_string(stripped).ok()?;
        let addr = (candidate.proto() == Protocol::Udp && candidate.addr().is_ipv4())
            .then_some(candidate.addr());
        self.inner.add_remote_candidate(candidate);
        addr
    }

    /// Return the UDP IPv4 candidate addresses found in the accepted offer.
    pub(crate) fn remote_candidates(&self) -> Vec<SocketAddr> {
        self.remote_candidates.clone()
    }

    /// Return the `mid` text of the first media line in the offer.
    pub(crate) fn first_mid(&self) -> &str {
        self.first_mid.as_deref().unwrap_or("0")
    }

    /// Return the video `Mid` when known.
    pub(crate) fn video_mid(&self) -> Option<Mid> {
        self.video_mid
    }

    /// Record a media line from `Event::MediaAdded` and enable video NACK.
    pub(crate) fn note_media_added(&mut self, added: &MediaAdded) {
        match added.kind {
            MediaKind::Video => {
                self.video_mid = Some(added.mid);
                self.enable_video_nack();
            }
            MediaKind::Audio => {
                self.audio_mid = Some(added.mid);
            }
        }
    }

    /// Ensure NACK is enabled on the current video receive stream.
    pub(crate) fn enable_video_nack(&mut self) {
        if let Some(mid) = self.video_mid
            && let Some(stream) = self.inner.direct_api().stream_rx_by_mid(mid, None)
        {
            stream.suppress_nack(false);
        }
    }

    /// Classify an incoming RTP packet by media kind and enable NACK on new video SSRCs.
    pub(crate) fn classify_rtp(&mut self, packet: &RtpPacket) -> Option<MediaKind> {
        let ssrc = packet.header.ssrc;
        let mid = self
            .inner
            .direct_api()
            .stream_rx(&ssrc)
            .map(|stream| stream.mid())
            .or(packet.header.ext_vals.mid)?;

        let kind = if self.video_mid == Some(mid) {
            Some(MediaKind::Video)
        } else if self.audio_mid == Some(mid) {
            Some(MediaKind::Audio)
        } else {
            self.inner.media(mid).map(|media| media.kind())
        }?;

        if kind == MediaKind::Video
            && self.nack_enabled_ssrcs.insert(ssrc)
            && let Some(stream) = self.inner.direct_api().stream_rx(&ssrc)
        {
            stream.suppress_nack(false);
        }
        Some(kind)
    }

    /// Feed an input event into `str0m`.
    pub(crate) fn handle_input(&mut self, input: Input<'_>) -> Result<(), MediaError> {
        self.inner.handle_input(input).map_err(|err| {
            MediaError::new(
                MediaErrorKind::Protocol,
                Stage::Media,
                "WebRTC input handling failed",
            )
            .with_source(err)
        })
    }

    /// Poll the next output from `str0m`.
    pub(crate) fn poll_output(&mut self) -> Result<Output, MediaError> {
        self.inner.poll_output().map_err(|err| {
            MediaError::new(
                MediaErrorKind::Protocol,
                Stage::Media,
                "WebRTC output poll failed",
            )
            .with_source(err)
        })
    }

    fn parse_offer_metadata(&mut self, offer_crlf: &str) {
        self.remote_candidates.clear();
        self.video_mid = None;
        self.audio_mid = None;
        self.first_mid = None;

        let mut current_kind: Option<MediaKind> = None;
        for line in offer_crlf.lines() {
            if line.starts_with("m=video ") {
                current_kind = Some(MediaKind::Video);
            } else if line.starts_with("m=audio ") {
                current_kind = Some(MediaKind::Audio);
            } else if line.starts_with("m=") {
                current_kind = None;
            } else if let Some(mid_str) = line.strip_prefix("a=mid:") {
                let mid_str = mid_str.trim();
                if self.first_mid.is_none() && !mid_str.is_empty() {
                    self.first_mid = Some(mid_str.to_owned());
                }
                let mid = Mid::from(mid_str);
                match current_kind {
                    Some(MediaKind::Video) => self.video_mid = Some(mid),
                    Some(MediaKind::Audio) => self.audio_mid = Some(mid),
                    None => {}
                }
            } else if line.starts_with("a=candidate:")
                && let Some(stripped) = line.strip_prefix("a=")
                && let Ok(cand) = Candidate::from_sdp_string(stripped.trim())
                && cand.proto() == Protocol::Udp
                && cand.addr().is_ipv4()
                && !self.remote_candidates.contains(&cand.addr())
            {
                self.remote_candidates.push(cand.addr());
            }
        }
    }
}

/// Build an SDP answer for `offer` with a made-up relay candidate (for tests).
#[cfg(test)]
pub(crate) fn answer_for_offer(offer: &str) -> Result<String, MediaError> {
    let mut rtc = Rtc::new(Instant::now());
    let relay: SocketAddr = "192.0.2.1:5000".parse().expect("valid relay");
    let base: SocketAddr = "127.0.0.1:5001".parse().expect("valid base");
    let _ = rtc.add_relay_candidate(relay, base)?;
    rtc.accept_offer(offer)
}

fn normalize_crlf(sdp: &str) -> String {
    let unix = sdp.replace("\r\n", "\n");
    let mut out = unix.replace('\n', "\r\n");
    if !out.ends_with("\r\n") {
        out.push_str("\r\n");
    }
    out
}

fn validate_answer(answer: &str) -> Result<(), MediaError> {
    let mut current: Option<&str> = None;
    let mut video_h264 = false;
    let mut video_profile = false;
    let mut video_recvonly = false;
    let mut audio_opus = false;
    let mut audio_recvonly = false;

    for line in answer.lines() {
        if line.starts_with("m=video ") {
            current = Some("video");
        } else if line.starts_with("m=audio ") {
            current = Some("audio");
        } else if line.starts_with("m=") {
            current = None;
        } else {
            let lower = line.to_ascii_lowercase();
            match current {
                Some("video") => {
                    if lower.starts_with("a=rtpmap:") && lower.contains("h264/90000") {
                        video_h264 = true;
                    } else if lower.starts_with("a=fmtp:")
                        && lower.contains("profile-level-id=42e028")
                        && lower.contains("packetization-mode=1")
                    {
                        video_profile = true;
                    } else if lower == "a=recvonly" {
                        video_recvonly = true;
                    }
                }
                Some("audio") => {
                    if lower.starts_with("a=rtpmap:") && lower.contains("opus/48000") {
                        audio_opus = true;
                    } else if lower == "a=recvonly" {
                        audio_recvonly = true;
                    }
                }
                _ => {}
            }
        }
    }

    if !(video_h264 && video_profile && video_recvonly && audio_opus && audio_recvonly) {
        return Err(MediaError::new(
            MediaErrorKind::Protocol,
            Stage::Offer,
            "SDP answer lacks required H.264 42e028 or Opus recvonly stream",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rv_testkit::media::{JanusStandIn, JanusStandInConfig};

    use super::answer_for_offer;
    use crate::janus::JanusClient;
    use crate::params::MediaParams;
    use crate::secret::MediaSecret;
    use crate::tls::{TlsRoots, client_config};

    #[tokio::test]
    async fn answer_for_stand_in_offer_contains_expected_lines() {
        tokio::time::timeout(Duration::from_secs(20), async {
            let stand_in = JanusStandIn::start(JanusStandInConfig {
                api_secret: "sec".to_owned(),
                pin: None,
                mountpoint: 1,
                bearer: "tok".to_owned(),
                clip: Vec::new(),
                speed: 1.0,
                repeat: false,
                rtx: true,
            })
            .await;

            let tls = client_config(&TlsRoots::Platform).expect("TLS config");
            let params = MediaParams {
                janus_url: stand_in.url(),
                bearer: MediaSecret::new("tok"),
                api_secret: MediaSecret::new("sec"),
                mountpoint: 1,
                pin: None,
                ice_servers: Vec::new(),
            };
            let mut client = JanusClient::connect(&params, &tls, None, Duration::from_secs(5))
                .await
                .expect("connect");
            client.create().await.expect("create");
            client.attach().await.expect("attach");
            let offer = client.watch(1, None).await.expect("watch");
            client.close().await;

            let answer = answer_for_offer(&offer).expect("valid answer");
            let lower = answer.to_ascii_lowercase();
            assert!(lower.contains("profile-level-id=42e028"));
            assert!(lower.contains("packetization-mode=1"));
            assert!(lower.contains("nack"));
            assert!(answer.contains("192.0.2.1") && answer.contains("typ relay"));
            let recvonly_count = answer
                .lines()
                .filter(|line| line.trim() == "a=recvonly")
                .count();
            assert_eq!(recvonly_count, 2);
        })
        .await
        .expect("rtc answer test timed out");
    }

    #[test]
    fn answer_for_recorded_live_offer_contains_expected_lines() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../rv-testkit/testdata/janus/live-check-2/007-janus-in-event.json");
        let text = std::fs::read_to_string(path).expect("read recorded offer");
        let value: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
        let offer = value["body"]["jsep"]["sdp"]
            .as_str()
            .expect("offer SDP string");

        let answer = answer_for_offer(offer).expect("valid answer for live offer");
        let lower = answer.to_ascii_lowercase();
        assert!(lower.contains("profile-level-id=42e028"));
        assert!(lower.contains("packetization-mode=1"));
        assert!(lower.contains("nack"));
        assert!(lower.contains("apt="));
        assert!(answer.contains("192.0.2.1") && answer.contains("typ relay"));
        let recvonly_count = answer
            .lines()
            .filter(|line| line.trim() == "a=recvonly")
            .count();
        assert_eq!(recvonly_count, 2);
    }
}
