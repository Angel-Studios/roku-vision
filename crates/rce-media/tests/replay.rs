//! Replay tests against the recorded 15 s live clip from live check 2.
#![forbid(unsafe_code)]

use std::fs;
use std::time::Duration;

use rce_media::{
    AccessUnit, AssemblerConfig, ClipKind, ClipRecord, IceServerConfig, MediaOptions, MediaParams,
    MediaSecret, MediaSink, NAL_SPS, OpusPacket, Timeouts, TlsRoots, TurnPolicy, assemble_clip,
    clip_stats, nal_type, parse_sps, read_clip, run,
};
use rustls::pki_types::CertificateDer;
use rv_testkit::media::{
    DropRule, JanusStandIn, JanusStandInConfig, ReplayKind, ReplayPacket, TurnStandIn,
    TurnStandInConfig,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

const BEARER: &str = "replay-bearer";
const API_SECRET: &str = "replay-api-secret";
const PIN: &str = "replay-pin";
const MOUNTPOINT: u64 = 7;

fn load_expected_stats() -> Value {
    let path = rv_testkit::media_clip_path()
        .parent()
        .expect("clip parent")
        .join("clip-stats.json");
    let text = fs::read_to_string(path).expect("read clip-stats.json");
    serde_json::from_str(&text).expect("valid clip-stats.json")
}

fn to_replay_packet(record: &ClipRecord) -> ReplayPacket {
    ReplayPacket {
        offset: record.offset,
        kind: match record.kind {
            ClipKind::Video => ReplayKind::Video,
            ClipKind::Audio => ReplayKind::Audio,
        },
        marker: record.marker,
        seq: record.seq,
        timestamp: record.timestamp,
        payload: record.payload.clone(),
    }
}

#[test]
fn live_clip_assemble_and_stats_match_recorded_json() {
    let expected = load_expected_stats();
    let (header, records) = read_clip(&rv_testkit::media_clip_path()).expect("read live clip");

    let actual_stats = serde_json::to_value(clip_stats(&header, &records)).expect("serialize");
    assert_eq!(actual_stats, expected);

    let (units, _audio, stats) = assemble_clip(&records, AssemblerConfig::default());
    assert_eq!(units.len() as u64, expected["units"].as_u64().unwrap());
    assert_eq!(stats.dropped_units, 0);

    let mut keyframes = 0u64;
    let mut keyframes_with_ps = 0u64;
    for unit in &units {
        assert!(!unit.after_loss);
        if unit.keyframe {
            keyframes += 1;
            assert!(unit.has_sps());
            assert!(unit.has_pps());
            keyframes_with_ps += 1;
        }
    }
    assert_eq!(keyframes, expected["keyframes"].as_u64().unwrap());
    assert_eq!(
        keyframes_with_ps,
        expected["keyframes_with_parameter_sets"].as_u64().unwrap()
    );

    let sps = units
        .iter()
        .flat_map(AccessUnit::nals)
        .find(|nal| nal_type(nal) == NAL_SPS)
        .expect("SPS in live clip");
    let info = parse_sps(sps).expect("valid SPS");
    assert_eq!(info.width, 1920);
    assert_eq!(info.height, 1080);
    assert_eq!(info.profile_idc, 66);
    assert_eq!(info.level_idc, 40);
}

#[test]
fn live_clip_assemble_matches_annexb_file() {
    let (_header, records) = read_clip(&rv_testkit::media_clip_path()).expect("read live clip");
    let (units, _audio, _stats) = assemble_clip(&records, AssemblerConfig::default());

    let mut assembled = Vec::new();
    for unit in units {
        assembled.extend_from_slice(&unit.data);
    }

    let expected = fs::read(rv_testkit::media_annexb_path()).expect("read clip.h264");
    assert_eq!(assembled, expected);
}

struct ReplaySink {
    units: usize,
    audio: usize,
    target_units: usize,
    target_audio: Option<usize>,
    cancel: CancellationToken,
}

impl ReplaySink {
    fn maybe_stop(&self) {
        let video_ok = self.units >= self.target_units;
        let audio_ok = self.target_audio.is_none_or(|target| self.audio >= target);
        if video_ok && audio_ok {
            self.cancel.cancel();
        }
    }
}

impl MediaSink for ReplaySink {
    fn video(&mut self, _unit: AccessUnit) {
        self.units += 1;
        self.maybe_stop();
    }

    fn audio(&mut self, _packet: OpusPacket) {
        self.audio += 1;
        self.maybe_stop();
    }
}

async fn run_replay(policy: TurnPolicy, drop_rule: Option<DropRule>) {
    let expected = load_expected_stats();
    let expected_units = expected["units"].as_u64().unwrap() as usize;
    let expected_audio = expected["audio_records"].as_u64().unwrap() as usize;

    let (_header, records) = read_clip(&rv_testkit::media_clip_path()).expect("read live clip");
    let clip: Vec<ReplayPacket> = records.iter().map(to_replay_packet).collect();

    let turn = TurnStandIn::start(TurnStandInConfig::default()).await;
    if let Some(rule) = drop_rule {
        turn.set_drop_to_client(Some(rule));
    }
    let janus = JanusStandIn::start(JanusStandInConfig {
        api_secret: API_SECRET.to_owned(),
        pin: Some(PIN.to_owned()),
        mountpoint: MOUNTPOINT,
        bearer: BEARER.to_owned(),
        clip,
        speed: 4.0,
        repeat: false,
        rtx: true,
    })
    .await;

    let params = MediaParams {
        janus_url: janus.url(),
        bearer: MediaSecret::new(BEARER),
        api_secret: MediaSecret::new(API_SECRET),
        mountpoint: MOUNTPOINT,
        pin: Some(MediaSecret::new(PIN)),
        ice_servers: vec![IceServerConfig {
            urls: vec![turn.udp_url(), turn.tls_url()],
            username: Some(MediaSecret::new(turn.username())),
            credential: Some(MediaSecret::new(turn.password())),
        }],
    };
    let options = MediaOptions {
        turn: policy,
        tls_roots: TlsRoots::Custom(vec![CertificateDer::from(turn.certificate_der())]),
        record_dir: None,
        clip: None,
        timeouts: Timeouts {
            turn: Duration::from_secs(3),
            signaling: Duration::from_secs(5),
            offer: Duration::from_secs(5),
            ice: Duration::from_secs(8),
            first_media: Duration::from_secs(10),
            media_gap: Duration::from_secs(5),
        },
        assembler: AssemblerConfig::default(),
    };

    let cancel = CancellationToken::new();
    let watchdog_cancel = cancel.clone();
    let watchdog = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        watchdog_cancel.cancel();
    });

    let mut sink = ReplaySink {
        units: 0,
        audio: 0,
        target_units: expected_units,
        target_audio: drop_rule.is_none().then_some(expected_audio),
        cancel: cancel.clone(),
    };

    let report = run(&params, &options, &mut sink, cancel)
        .await
        .expect("replay session succeeded");
    watchdog.abort();

    assert_eq!(sink.units, expected_units, "policy {policy:?}");
    if drop_rule.is_none() {
        assert_eq!(sink.audio, expected_audio, "policy {policy:?}");
    } else {
        assert!(report.stats.nacks_sent > 0, "expected nacks_sent > 0");
    }
}

#[tokio::test]
async fn live_clip_replay_udp() {
    tokio::time::timeout(
        Duration::from_secs(40),
        run_replay(TurnPolicy::UdpOnly, None),
    )
    .await
    .expect("UDP replay timed out");
}

#[tokio::test]
async fn live_clip_replay_tls() {
    tokio::time::timeout(
        Duration::from_secs(40),
        run_replay(TurnPolicy::TlsOnly, None),
    )
    .await
    .expect("TLS replay timed out");
}

#[tokio::test]
async fn live_clip_replay_with_packet_drops() {
    tokio::time::timeout(
        Duration::from_secs(40),
        run_replay(TurnPolicy::UdpOnly, Some(DropRule { every: 50, max: 10 })),
    )
    .await
    .expect("drop replay timed out");
}
