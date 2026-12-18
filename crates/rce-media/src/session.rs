//! The async IO loop for one WebRTC media session over TURN and Janus.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::ClientConfig;
use str0m::media::MediaKind;
use str0m::net::{Protocol, Receive};
use str0m::{Event, Input, Output};
use tokio_util::sync::CancellationToken;

use crate::assembler::{AssemblerConfig, H264Assembler, RtpIn};
use crate::clip::{ClipHeader, ClipKind, ClipRecord, ClipWriter};
use crate::error::{MediaError, MediaErrorKind, Stage};
use crate::h264::AccessUnit;
use crate::janus::{JanusClient, JanusEvent};
use crate::opus::OpusPath;
use crate::params::{MediaParams, TurnPolicy, TurnServer, TurnTransport, parse_turn_servers};
use crate::record::Recorder;
use crate::rtc::Rtc;
use crate::sink::{FallbackReason, MediaReport, MediaSink, MediaState, MediaStats};
use crate::tls::{self, TlsRoots};
use crate::turn::{TurnClient, TurnConfig, TurnEvent, TurnState};
use crate::turn_io::TurnSocket;

const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);
const TURN_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
const TURN_SOFTWARE: &str = "roku-vision";
const IDLE_SLEEP: Duration = Duration::from_secs(3600);

/// Stage time limits for [`run`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// Maximum wait for one TURN request or allocation.
    pub turn: Duration,
    /// Maximum wait for one Janus WebSocket connect or signaling request.
    pub signaling: Duration,
    /// Maximum wait for the Janus `watch` offer SDP.
    pub offer: Duration,
    /// Maximum wait for ICE and DTLS to connect after `start`.
    pub ice: Duration,
    /// Maximum wait for the first keyframe access unit after `start`.
    pub first_media: Duration,
    /// Maximum silent gap after the first received media packet.
    pub media_gap: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            turn: Duration::from_secs(5),
            signaling: Duration::from_secs(10),
            offer: Duration::from_secs(15),
            ice: Duration::from_secs(10),
            first_media: Duration::from_secs(20),
            media_gap: Duration::from_secs(10),
        }
    }
}

/// Options that control one [`run`] media session.
#[derive(Debug, Clone, Default)]
pub struct MediaOptions {
    /// TURN transport selection rule (`Auto` by default).
    pub turn: TurnPolicy,
    /// Root certificate store for WSS and TURN over TLS.
    pub tls_roots: TlsRoots,
    /// Optional folder for raw Janus signaling records.
    pub record_dir: Option<PathBuf>,
    /// Optional `.rvclip` output path for raw RTP payloads.
    pub clip: Option<PathBuf>,
    /// Stage time limits.
    pub timeouts: Timeouts,
    /// H.264 assembler limits.
    pub assembler: AssemblerConfig,
}

/// Run one media session until `cancel` fires or an unrecoverable error occurs.
///
/// Cancellation is the normal end and returns `Ok(MediaReport)`.
pub async fn run(
    params: &MediaParams,
    options: &MediaOptions,
    sink: &mut dyn MediaSink,
    cancel: CancellationToken,
) -> Result<MediaReport, MediaError> {
    let started = Instant::now();
    let servers = parse_turn_servers(&params.ice_servers)?;
    let tls = tls::client_config(&options.tls_roots)?;
    let mut clip_writer: Option<ClipWriter> = None;

    let udp = servers
        .iter()
        .find(|server| server.transport == TurnTransport::Udp);
    let tls_server = servers
        .iter()
        .find(|server| server.transport == TurnTransport::Tls);

    let outcome = match options.turn {
        TurnPolicy::UdpOnly => {
            let Some(server) = udp else {
                return Err(MediaError::new(
                    MediaErrorKind::Config,
                    Stage::Turn,
                    "no UDP TURN server in configuration",
                ));
            };
            run_attempt(
                params,
                options,
                server,
                &tls,
                sink,
                &cancel,
                started,
                None,
                &mut clip_writer,
            )
            .await
        }
        TurnPolicy::TlsOnly => {
            let Some(server) = tls_server else {
                return Err(MediaError::new(
                    MediaErrorKind::Config,
                    Stage::Turn,
                    "no TLS TURN server in configuration",
                ));
            };
            run_attempt(
                params,
                options,
                server,
                &tls,
                sink,
                &cancel,
                started,
                None,
                &mut clip_writer,
            )
            .await
        }
        TurnPolicy::Auto => match (udp, tls_server) {
            (Some(udp_srv), Some(tls_srv)) => {
                match run_attempt(
                    params,
                    options,
                    udp_srv,
                    &tls,
                    sink,
                    &cancel,
                    started,
                    None,
                    &mut clip_writer,
                )
                .await
                {
                    Ok(report) => Ok(report),
                    Err(err) => {
                        if let Some(reason) = fallback_reason(&err) {
                            sink.state(MediaState::Fallback {
                                from: TurnTransport::Udp,
                                reason,
                            });
                            run_attempt(
                                params,
                                options,
                                tls_srv,
                                &tls,
                                sink,
                                &cancel,
                                started,
                                Some(reason),
                                &mut clip_writer,
                            )
                            .await
                        } else {
                            Err(err)
                        }
                    }
                }
            }
            (Some(udp_srv), None) => {
                run_attempt(
                    params,
                    options,
                    udp_srv,
                    &tls,
                    sink,
                    &cancel,
                    started,
                    None,
                    &mut clip_writer,
                )
                .await
            }
            (None, Some(tls_srv)) => {
                run_attempt(
                    params,
                    options,
                    tls_srv,
                    &tls,
                    sink,
                    &cancel,
                    started,
                    None,
                    &mut clip_writer,
                )
                .await
            }
            (None, None) => Err(MediaError::new(
                MediaErrorKind::Config,
                Stage::Turn,
                "no usable TURN server",
            )),
        },
    };

    match outcome {
        Ok(mut report) => {
            if let Some(writer) = clip_writer.take() {
                report.clip_records = Some(writer.finish()?);
            }
            Ok(report)
        }
        Err(err) => {
            if let Some(writer) = clip_writer.take() {
                let _ = writer.finish();
            }
            Err(err)
        }
    }
}

fn fallback_reason(err: &MediaError) -> Option<FallbackReason> {
    if err.stage() == Stage::Turn
        && matches!(
            err.kind(),
            MediaErrorKind::Timeout | MediaErrorKind::Unavailable
        )
    {
        return Some(FallbackReason::UdpTurnFailed);
    }
    if err.stage() == Stage::Ice && err.kind() == MediaErrorKind::Timeout {
        return Some(FallbackReason::UdpIceTimeout);
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn run_attempt(
    params: &MediaParams,
    options: &MediaOptions,
    server: &TurnServer,
    tls: &Arc<ClientConfig>,
    sink: &mut dyn MediaSink,
    cancel: &CancellationToken,
    started: Instant,
    fallback: Option<FallbackReason>,
    clip_writer: &mut Option<ClipWriter>,
) -> Result<MediaReport, MediaError> {
    sink.state(MediaState::Connecting {
        transport: server.transport,
    });

    if cancel.is_cancelled() {
        return Ok(MediaReport {
            transport: server.transport,
            fallback,
            stats: MediaStats::default(),
            clip_records: None,
        });
    }

    let mut socket = TurnSocket::connect(server, tls).await?;
    let base_addr = socket.local_addr();
    let mut turn = TurnClient::new(
        TurnConfig {
            transport: server.transport,
            username: server.username.expose().to_owned(),
            password: server.credential.clone(),
            software: TURN_SOFTWARE,
            request_timeout: options.timeouts.turn,
        },
        Instant::now(),
    );

    let relay = match allocate_turn(&mut socket, &mut turn, cancel).await {
        Ok(Some(relay)) => relay,
        Ok(None) => {
            close_turn(&mut socket, &mut turn).await;
            return Ok(MediaReport {
                transport: server.transport,
                fallback,
                stats: MediaStats {
                    turn: turn.counters(),
                    ..Default::default()
                },
                clip_records: None,
            });
        }
        Err(err) => {
            close_turn(&mut socket, &mut turn).await;
            return Err(err);
        }
    };

    let recorder = options
        .record_dir
        .clone()
        .map(|dir| Arc::new(Recorder::new(dir)));
    let mut janus =
        match JanusClient::connect(params, tls, recorder, options.timeouts.signaling).await {
            Ok(client) => client,
            Err(err) => {
                close_turn(&mut socket, &mut turn).await;
                return Err(err);
            }
        };

    if let Err(err) = janus.create().await {
        close_turn(&mut socket, &mut turn).await;
        janus.close().await;
        return Err(err);
    }
    if let Err(err) = janus.attach().await {
        close_turn(&mut socket, &mut turn).await;
        janus.close().await;
        return Err(err);
    }

    let offer_sdp = match tokio::time::timeout(
        options.timeouts.offer,
        janus.watch(params.mountpoint, params.pin.as_ref()),
    )
    .await
    {
        Ok(Ok(sdp)) => sdp,
        Ok(Err(err)) => {
            close_turn(&mut socket, &mut turn).await;
            janus.close().await;
            return Err(err);
        }
        Err(_) => {
            close_turn(&mut socket, &mut turn).await;
            janus.close().await;
            return Err(MediaError::new(
                MediaErrorKind::Timeout,
                Stage::Offer,
                "Janus watch offer reached its time limit",
            ));
        }
    };

    let mut rtc = Rtc::new(Instant::now());
    let candidate_line = match rtc.add_relay_candidate(relay, base_addr) {
        Ok(line) => line,
        Err(err) => {
            close_turn(&mut socket, &mut turn).await;
            janus.close().await;
            return Err(err);
        }
    };
    let answer_sdp = match rtc.accept_offer(&offer_sdp) {
        Ok(sdp) => sdp,
        Err(err) => {
            close_turn(&mut socket, &mut turn).await;
            janus.close().await;
            return Err(err);
        }
    };

    let now = Instant::now();
    for peer in rtc.remote_candidates() {
        turn.add_peer(peer, now);
    }

    if clip_writer.is_none()
        && let Some(path) = &options.clip
    {
        match ClipWriter::create(path, &ClipHeader::rce()) {
            Ok(writer) => *clip_writer = Some(writer),
            Err(err) => {
                close_turn(&mut socket, &mut turn).await;
                janus.close().await;
                return Err(err);
            }
        }
    }

    if let Err(err) = flush_turn(&mut socket, &mut turn).await {
        close_turn(&mut socket, &mut turn).await;
        janus.close().await;
        return Err(err);
    }

    let mid_str = rtc.first_mid().to_owned();
    if let Err(err) = janus.start(&answer_sdp).await {
        close_turn(&mut socket, &mut turn).await;
        janus.close().await;
        return Err(err);
    }
    if let Err(err) = janus.trickle(&candidate_line, &mid_str, 0).await {
        close_turn(&mut socket, &mut turn).await;
        janus.close().await;
        return Err(err);
    }
    if let Err(err) = janus.trickle_completed().await {
        close_turn(&mut socket, &mut turn).await;
        janus.close().await;
        return Err(err);
    }

    let mut loop_state = LoopState {
        transport: server.transport,
        relay,
        started,
        ice_deadline: Some(Instant::now() + options.timeouts.ice),
        first_media_deadline: Some(Instant::now() + options.timeouts.first_media),
        media_gap_deadline: None,
        next_keepalive: Instant::now() + KEEPALIVE_INTERVAL,
        rtc_timeout: None,
        assembler: H264Assembler::new(options.assembler),
        opus: OpusPath::new(),
        stats: MediaStats::default(),
        first_packet_at: None,
        saw_keyframe: false,
    };

    let loop_result = run_media_loop(
        options,
        &mut socket,
        &mut turn,
        &mut janus,
        &mut rtc,
        sink,
        cancel,
        clip_writer,
        &mut loop_state,
    )
    .await;

    close_turn(&mut socket, &mut turn).await;
    janus.close().await;

    loop_state.stats.video = loop_state.assembler.stats();
    loop_state.stats.audio_lost = loop_state.opus.lost();
    loop_state.stats.turn = turn.counters();

    match loop_result {
        Ok(()) => Ok(MediaReport {
            transport: server.transport,
            fallback,
            stats: loop_state.stats,
            clip_records: None,
        }),
        Err(err) => {
            if loop_state.first_packet_at.is_some() {
                Err(err.with_stats(loop_state.stats))
            } else {
                Err(err)
            }
        }
    }
}

struct LoopState {
    transport: TurnTransport,
    relay: SocketAddr,
    started: Instant,
    ice_deadline: Option<Instant>,
    first_media_deadline: Option<Instant>,
    media_gap_deadline: Option<Instant>,
    next_keepalive: Instant,
    rtc_timeout: Option<Instant>,
    assembler: H264Assembler,
    opus: OpusPath,
    stats: MediaStats,
    first_packet_at: Option<Instant>,
    saw_keyframe: bool,
}

#[allow(clippy::too_many_arguments)]
async fn run_media_loop(
    options: &MediaOptions,
    socket: &mut TurnSocket,
    turn: &mut TurnClient,
    janus: &mut JanusClient,
    rtc: &mut Rtc,
    sink: &mut dyn MediaSink,
    cancel: &CancellationToken,
    clip_writer: &mut Option<ClipWriter>,
    state: &mut LoopState,
) -> Result<(), MediaError> {
    drain_rtc(options, rtc, turn, sink, clip_writer, state)?;
    flush_turn(socket, turn).await?;

    loop {
        let earliest = [
            state.rtc_timeout,
            turn.poll_timeout(),
            state.assembler.poll_timeout(),
            Some(state.next_keepalive),
            state.ice_deadline,
            state.first_media_deadline,
            state.media_gap_deadline,
        ]
        .into_iter()
        .flatten()
        .min();

        let sleep_at = earliest.map_or_else(
            || tokio::time::Instant::now() + IDLE_SLEEP,
            tokio::time::Instant::from_std,
        );

        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            recv = socket.recv() => {
                let raw = recv?;
                let now = Instant::now();
                let events = turn.handle_input(&raw, now)?;
                for event in events {
                    if let TurnEvent::Data { peer, data } = event
                        && let Ok(packet) = Receive::new(Protocol::Udp, peer, state.relay, data.as_slice())
                    {
                        rtc.handle_input(Input::Receive(now, packet))?;
                    }
                }
            }
            event = janus.next_event() => {
                match event? {
                    JanusEvent::Candidate(cand) => {
                        if let Some(addr) = rtc.add_remote_candidate(&cand.candidate) {
                            turn.add_peer(addr, Instant::now());
                        }
                    }
                    JanusEvent::CandidatesDone | JanusEvent::WebrtcUp => {}
                    JanusEvent::Hangup(_) | JanusEvent::Ended => {
                        return Err(MediaError::new(
                            MediaErrorKind::Unavailable,
                            Stage::Media,
                            "Janus session ended",
                        ));
                    }
                }
            }
            _ = tokio::time::sleep_until(sleep_at) => {
                let now = Instant::now();
                if state.rtc_timeout.is_some_and(|when| now >= when) {
                    state.rtc_timeout = None;
                    rtc.handle_input(Input::Timeout(now))?;
                }
                if turn.poll_timeout().is_some_and(|when| now >= when) {
                    turn.handle_timeout(now)?;
                }
                if state.assembler.poll_timeout().is_some_and(|when| now >= when) {
                    let units = state.assembler.handle_timeout(now);
                    emit_units(units, sink, state, now);
                }
                if now >= state.next_keepalive {
                    state.next_keepalive = now + KEEPALIVE_INTERVAL;
                    janus.keepalive().await?;
                }
                if state.ice_deadline.is_some_and(|when| now >= when) {
                    return Err(MediaError::new(
                        MediaErrorKind::Timeout,
                        Stage::Ice,
                        "ICE and DTLS reached the time limit",
                    ));
                }
                if state.first_media_deadline.is_some_and(|when| now >= when) {
                    return Err(MediaError::new(
                        MediaErrorKind::Timeout,
                        Stage::FirstMedia,
                        "no keyframe arrived in time",
                    ));
                }
                if state.media_gap_deadline.is_some_and(|when| now >= when) {
                    return Err(MediaError::new(
                        MediaErrorKind::Timeout,
                        Stage::Media,
                        "media stream stopped",
                    ));
                }
            }
        }

        drain_rtc(options, rtc, turn, sink, clip_writer, state)?;
        flush_turn(socket, turn).await?;
    }
}

fn drain_rtc(
    options: &MediaOptions,
    rtc: &mut Rtc,
    turn: &mut TurnClient,
    sink: &mut dyn MediaSink,
    clip_writer: &mut Option<ClipWriter>,
    state: &mut LoopState,
) -> Result<(), MediaError> {
    loop {
        match rtc.poll_output()? {
            Output::Timeout(when) => {
                state.rtc_timeout = Some(when);
                return Ok(());
            }
            Output::Transmit(tx) => {
                if tx.source == state.relay {
                    turn.send_to(tx.destination, &tx.contents);
                }
            }
            Output::Event(Event::Connected) => {
                state.ice_deadline = None;
                sink.state(MediaState::Connected {
                    transport: state.transport,
                });
            }
            Output::Event(Event::MediaAdded(added)) => {
                rtc.note_media_added(&added);
            }
            Output::Event(Event::MediaIngressStats(ingress)) => {
                if rtc.video_mid() == Some(ingress.mid) {
                    state.stats.nacks_sent = ingress.nacks;
                }
            }
            Output::Event(Event::RtpPacket(pkt)) => {
                let Some(kind) = rtc.classify_rtp(&pkt) else {
                    continue;
                };
                let now = Instant::now();
                let first = *state.first_packet_at.get_or_insert(now);
                if state.stats.first_packet.is_none() {
                    state.stats.first_packet = Some(now.saturating_duration_since(state.started));
                }
                state.media_gap_deadline = Some(now + options.timeouts.media_gap);

                if !pkt.payload.is_empty()
                    && let Some(writer) = clip_writer.as_mut()
                {
                    let clip_kind = match kind {
                        MediaKind::Video => ClipKind::Video,
                        MediaKind::Audio => ClipKind::Audio,
                    };
                    writer
                        .write(&ClipRecord {
                            offset: now.saturating_duration_since(first),
                            kind: clip_kind,
                            marker: pkt.header.marker,
                            seq: pkt.header.sequence_number,
                            timestamp: pkt.header.timestamp,
                            payload: pkt.payload.to_vec(),
                        })
                        .map_err(|err| {
                            MediaError::new(
                                MediaErrorKind::Io,
                                Stage::Media,
                                "clip record write failed",
                            )
                            .with_source(err)
                        })?;
                }

                match kind {
                    MediaKind::Video => {
                        state.stats.video_bytes += pkt.payload.len() as u64;
                        let units = state.assembler.push(RtpIn {
                            seq: *pkt.seq_no,
                            timestamp: pkt.time.numer(),
                            marker: pkt.header.marker,
                            payload: &pkt.payload,
                            arrival: now,
                        });
                        emit_units(units, sink, state, now);
                    }
                    MediaKind::Audio => {
                        state.stats.audio_bytes += pkt.payload.len() as u64;
                        if let Some(audio) =
                            state
                                .opus
                                .push(*pkt.seq_no, pkt.time.numer(), &pkt.payload, now)
                        {
                            state.stats.audio_packets += 1;
                            sink.audio(audio);
                        }
                        state.stats.audio_lost = state.opus.lost();
                    }
                }
            }
            Output::Event(_) => {}
        }
    }
}

fn emit_units(
    units: Vec<AccessUnit>,
    sink: &mut dyn MediaSink,
    state: &mut LoopState,
    now: Instant,
) {
    for unit in units {
        let is_keyframe = unit.keyframe;
        sink.video(unit);
        if is_keyframe && !state.saw_keyframe {
            state.saw_keyframe = true;
            state.first_media_deadline = None;
            state.stats.first_keyframe = Some(now.saturating_duration_since(state.started));
            sink.state(MediaState::Live {
                transport: state.transport,
            });
        }
    }
}

async fn allocate_turn(
    socket: &mut TurnSocket,
    turn: &mut TurnClient,
    cancel: &CancellationToken,
) -> Result<Option<SocketAddr>, MediaError> {
    flush_turn(socket, turn).await?;
    loop {
        let sleep_at = turn.poll_timeout().map_or_else(
            || tokio::time::Instant::now() + IDLE_SLEEP,
            tokio::time::Instant::from_std,
        );
        tokio::select! {
            _ = cancel.cancelled() => return Ok(None),
            recv = socket.recv() => {
                let raw = recv?;
                let events = turn.handle_input(&raw, Instant::now())?;
                flush_turn(socket, turn).await?;
                for event in events {
                    if let TurnEvent::Allocated { relay, .. } = event {
                        return Ok(Some(relay));
                    }
                }
            }
            _ = tokio::time::sleep_until(sleep_at) => {
                turn.handle_timeout(Instant::now())?;
                flush_turn(socket, turn).await?;
            }
        }
    }
}

async fn flush_turn(socket: &mut TurnSocket, turn: &mut TurnClient) -> Result<(), MediaError> {
    while let Some(bytes) = turn.poll_transmit() {
        socket.send(&bytes).await?;
    }
    Ok(())
}

async fn close_turn(socket: &mut TurnSocket, turn: &mut TurnClient) {
    turn.close(Instant::now());
    let _ = flush_turn(socket, turn).await;
    let deadline = tokio::time::Instant::now() + TURN_CLOSE_TIMEOUT;
    while !matches!(turn.state(), TurnState::Closed | TurnState::Failed) {
        let wake = turn
            .poll_timeout()
            .map(tokio::time::Instant::from_std)
            .map_or(deadline, |when| when.min(deadline));
        tokio::select! {
            recv = socket.recv() => {
                let Ok(raw) = recv else { break; };
                let _ = turn.handle_input(&raw, Instant::now());
                let _ = flush_turn(socket, turn).await;
            }
            _ = tokio::time::sleep_until(wake) => {
                let _ = turn.handle_timeout(Instant::now());
                let _ = flush_turn(socket, turn).await;
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
            }
        }
    }
}
