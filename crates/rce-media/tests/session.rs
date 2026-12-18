//! End-to-end session tests against `rv-testkit` TURN and Janus stand-ins.

use std::fs;
use std::time::Duration;

use rce_media::{
    AccessUnit, AssemblerConfig, FallbackReason, IceServerConfig, MediaErrorKind, MediaOptions,
    MediaParams, MediaSecret, MediaSink, MediaState, OpusPacket, Stage, Timeouts, TlsRoots,
    TurnPolicy, TurnTransport, assemble_clip, read_clip, run,
};
use rustls::pki_types::CertificateDer;
use rv_testkit::media::{
    DropRule, JanusStandIn, JanusStandInConfig, SyntheticSpec, TurnStandIn, TurnStandInConfig,
    synthetic_clip,
};
use tempfile::tempdir;
use tokio_util::sync::CancellationToken;

const BEARER: &str = "test-bearer";
const API_SECRET: &str = "test-api-secret";
const PIN: &str = "1234";
const MOUNTPOINT: u64 = 10;

struct TestSink {
    units: Vec<AccessUnit>,
    audio: Vec<OpusPacket>,
    states: Vec<MediaState>,
    stop_at_units: Option<usize>,
    stop_at_live: bool,
    cancel: CancellationToken,
}

impl TestSink {
    fn new(cancel: CancellationToken, stop_at_units: Option<usize>) -> Self {
        Self {
            units: Vec::new(),
            audio: Vec::new(),
            states: Vec::new(),
            stop_at_units,
            stop_at_live: false,
            cancel,
        }
    }

    fn stop_on_live(cancel: CancellationToken) -> Self {
        Self {
            units: Vec::new(),
            audio: Vec::new(),
            states: Vec::new(),
            stop_at_units: None,
            stop_at_live: true,
            cancel,
        }
    }
}

impl MediaSink for TestSink {
    fn video(&mut self, unit: AccessUnit) {
        self.units.push(unit);
        if self
            .stop_at_units
            .is_some_and(|target| self.units.len() >= target)
        {
            self.cancel.cancel();
        }
    }

    fn audio(&mut self, packet: OpusPacket) {
        self.audio.push(packet);
    }

    fn state(&mut self, state: MediaState) {
        let is_live = matches!(state, MediaState::Live { .. });
        self.states.push(state);
        if is_live && self.stop_at_live {
            self.cancel.cancel();
        }
    }
}

fn short_timeouts() -> Timeouts {
    Timeouts {
        turn: Duration::from_secs(2),
        signaling: Duration::from_secs(5),
        offer: Duration::from_secs(5),
        ice: Duration::from_secs(5),
        first_media: Duration::from_secs(8),
        media_gap: Duration::from_secs(3),
    }
}

fn make_clip(seconds: u32) -> Vec<rv_testkit::media::ReplayPacket> {
    synthetic_clip(&SyntheticSpec {
        seconds,
        ..Default::default()
    })
}

fn make_params(turn: &TurnStandIn, janus: &JanusStandIn) -> MediaParams {
    MediaParams {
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
    }
}

fn make_options(turn: &TurnStandIn, policy: TurnPolicy) -> MediaOptions {
    MediaOptions {
        turn: policy,
        tls_roots: TlsRoots::Custom(vec![CertificateDer::from(turn.certificate_der())]),
        record_dir: None,
        clip: None,
        timeouts: short_timeouts(),
        assembler: AssemblerConfig::default(),
    }
}

async fn start_stand_ins(seconds: u32, speed: f64, repeat: bool) -> (TurnStandIn, JanusStandIn) {
    let turn = TurnStandIn::start(TurnStandInConfig::default()).await;
    let janus = JanusStandIn::start(JanusStandInConfig {
        api_secret: API_SECRET.to_owned(),
        pin: Some(PIN.to_owned()),
        mountpoint: MOUNTPOINT,
        bearer: BEARER.to_owned(),
        clip: make_clip(seconds),
        speed,
        repeat,
        rtx: true,
    })
    .await;
    (turn, janus)
}

#[tokio::test]
async fn session_udp_and_tls_receive_all_units_and_states() {
    tokio::time::timeout(Duration::from_secs(30), async {
        for (policy, expected_transport) in [
            (TurnPolicy::UdpOnly, TurnTransport::Udp),
            (TurnPolicy::TlsOnly, TurnTransport::Tls),
        ] {
            let (turn, janus) = start_stand_ins(3, 2.0, true).await;
            let params = make_params(&turn, &janus);
            let options = make_options(&turn, policy);
            let cancel = CancellationToken::new();
            let mut sink = TestSink::new(cancel.clone(), Some(90));

            let report = run(&params, &options, &mut sink, cancel)
                .await
                .expect("session succeeded");

            assert_eq!(report.transport, expected_transport);
            assert_eq!(report.fallback, None);
            assert_eq!(sink.units.len(), 90);
            let keyframes = sink.units.iter().filter(|unit| unit.keyframe).count();
            assert_eq!(keyframes, 3);
            assert!(!sink.audio.is_empty());

            for pair in sink.units.windows(2) {
                assert!(pair[1].timestamp >= pair[0].timestamp);
            }

            assert_eq!(
                sink.states,
                vec![
                    MediaState::Connecting {
                        transport: expected_transport,
                    },
                    MediaState::Connected {
                        transport: expected_transport,
                    },
                    MediaState::Live {
                        transport: expected_transport,
                    },
                ]
            );
            assert_eq!(turn.counters().deallocations, 1);
            assert_eq!(janus.sessions().destroyed, 1);
        }
    })
    .await
    .expect("session UDP/TLS test timed out");
}

#[tokio::test]
async fn session_drop_rule_recovers_packets_via_nack() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (turn, janus) = start_stand_ins(3, 2.0, true).await;
        turn.set_drop_to_client(Some(DropRule { every: 40, max: 5 }));

        let params = make_params(&turn, &janus);
        let options = make_options(&turn, TurnPolicy::UdpOnly);
        let cancel = CancellationToken::new();
        let mut sink = TestSink::new(cancel.clone(), Some(90));

        let report = run(&params, &options, &mut sink, cancel)
            .await
            .expect("session recovered");

        assert!(report.stats.nacks_sent > 0, "expected nacks_sent > 0");
        assert!(
            report.stats.video.recovered_packets > 0,
            "expected recovered_packets > 0"
        );
        assert_eq!(report.stats.video.dropped_units, 0);
    })
    .await
    .expect("drop rule test timed out");
}

#[tokio::test]
async fn session_auto_falls_back_to_tls_and_udp_only_times_out() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (turn, janus) = start_stand_ins(3, 2.0, true).await;
        turn.set_udp_blocked(true);
        let params = make_params(&turn, &janus);

        let cancel = CancellationToken::new();
        let mut sink = TestSink::stop_on_live(cancel.clone());
        let report = run(
            &params,
            &make_options(&turn, TurnPolicy::Auto),
            &mut sink,
            cancel,
        )
        .await
        .expect("fallback succeeded");
        assert_eq!(report.transport, TurnTransport::Tls);
        assert_eq!(report.fallback, Some(FallbackReason::UdpTurnFailed));
        assert!(sink.states.contains(&MediaState::Fallback {
            from: TurnTransport::Udp,
            reason: FallbackReason::UdpTurnFailed,
        }));

        let cancel2 = CancellationToken::new();
        let mut sink2 = TestSink::stop_on_live(cancel2.clone());
        let err = run(
            &params,
            &make_options(&turn, TurnPolicy::UdpOnly),
            &mut sink2,
            cancel2,
        )
        .await
        .expect_err("UdpOnly timed out");
        assert_eq!(err.kind(), MediaErrorKind::Timeout);
        assert_eq!(err.stage(), Stage::Turn);
    })
    .await
    .expect("fallback test timed out");
}

#[tokio::test]
async fn session_auth_and_hangup_errors() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (turn, janus) = start_stand_ins(3, 2.0, true).await;
        let options = make_options(&turn, TurnPolicy::UdpOnly);

        // Wrong API secret -> Refused.
        let mut bad_secret = make_params(&turn, &janus);
        bad_secret.api_secret = MediaSecret::new("wrong");
        let err = run(
            &bad_secret,
            &options,
            &mut TestSink::stop_on_live(CancellationToken::new()),
            CancellationToken::new(),
        )
        .await
        .expect_err("wrong secret");
        assert_eq!(err.kind(), MediaErrorKind::Refused);

        // Wrong bearer -> Unauthorized.
        let mut bad_bearer = make_params(&turn, &janus);
        bad_bearer.bearer = MediaSecret::new("wrong");
        let err = run(
            &bad_bearer,
            &options,
            &mut TestSink::stop_on_live(CancellationToken::new()),
            CancellationToken::new(),
        )
        .await
        .expect_err("wrong bearer");
        assert_eq!(err.kind(), MediaErrorKind::Unauthorized);

        // Wrong pin -> Refused.
        let mut bad_pin = make_params(&turn, &janus);
        bad_pin.pin = Some(MediaSecret::new("9999"));
        let err = run(
            &bad_pin,
            &options,
            &mut TestSink::stop_on_live(CancellationToken::new()),
            CancellationToken::new(),
        )
        .await
        .expect_err("wrong pin");
        assert_eq!(err.kind(), MediaErrorKind::Refused);

        // Refused TURN credentials -> TurnAuth.
        turn.set_refuse_credentials(true);
        let err = run(
            &make_params(&turn, &janus),
            &options,
            &mut TestSink::stop_on_live(CancellationToken::new()),
            CancellationToken::new(),
        )
        .await
        .expect_err("refused TURN creds");
        assert_eq!(err.kind(), MediaErrorKind::TurnAuth);
        turn.set_refuse_credentials(false);

        // Hangup -> Unavailable at Stage::Media.
        janus.set_hangup_after(Some(Duration::from_millis(200)));
        let err = run(
            &make_params(&turn, &janus),
            &options,
            &mut TestSink::new(CancellationToken::new(), None),
            CancellationToken::new(),
        )
        .await
        .expect_err("hangup");
        assert_eq!(err.kind(), MediaErrorKind::Unavailable);
        assert_eq!(err.stage(), Stage::Media);
    })
    .await
    .expect("error cases test timed out");
}

#[tokio::test]
async fn session_writes_clip_and_signaling_records() {
    tokio::time::timeout(Duration::from_secs(30), async {
        let (turn, janus) = start_stand_ins(3, 2.0, true).await;
        let dir = tempdir().expect("tempdir");
        let clip_path = dir.path().join("capture.rvclip");
        let record_dir = dir.path().join("records");

        let mut options = make_options(&turn, TurnPolicy::UdpOnly);
        options.clip = Some(clip_path.clone());
        options.record_dir = Some(record_dir.clone());

        let cancel = CancellationToken::new();
        let mut sink = TestSink::new(cancel.clone(), Some(30));
        let report = run(&make_params(&turn, &janus), &options, &mut sink, cancel)
            .await
            .expect("session succeeded");

        let (_header, records) = read_clip(&clip_path).expect("read clip");
        assert_eq!(report.clip_records, Some(records.len() as u64));
        assert_eq!(
            records.len() as u64,
            report.stats.video.packets + report.stats.audio_packets
        );

        let (units, _audio, _stats) = assemble_clip(&records, AssemblerConfig::default());
        assert_eq!(units.len(), sink.units.len());

        let rec_count = fs::read_dir(&record_dir).expect("read records").count();
        assert!(rec_count > 0);
    })
    .await
    .expect("clip and record test timed out");
}
