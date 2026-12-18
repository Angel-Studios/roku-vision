//! Session video receiver task with retry loop and decoder feed.

use std::sync::Arc;

use rce_client::DeviceId;
use rce_media::{
    AccessUnit, AssemblerConfig, MediaOptions, MediaSink, MediaState, OpusPacket, Timeouts,
    TlsRoots, TurnTransport,
};
#[cfg(feature = "audio")]
use rv_decode::AudioFeed;
use rv_decode::{AudioSlot, EncodedUnit, UnitSender};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::account::Account;
use crate::error::{Error, ErrorKind};
use crate::media::TurnChoice;
use crate::session::clock::Clock;
use crate::session::options::SessionTimers;
use crate::session::rules;
use crate::session::view::VideoState;
use crate::views::TargetView;

pub(crate) struct VideoConfig {
    pub(crate) account: Arc<Account>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) device_id: DeviceId,
    pub(crate) run_id: i64,
    pub(crate) target: TargetView,
    pub(crate) turn: TurnChoice,
    pub(crate) sender: UnitSender,
    pub(crate) audio: Option<AudioSlot>,
    pub(crate) timers: SessionTimers,
    pub(crate) cancel: CancellationToken,
    pub(crate) state_tx: mpsc::UnboundedSender<VideoState>,
}

#[cfg(feature = "audio")]
struct AudioSink {
    feed: Option<AudioFeed>,
}

#[cfg(feature = "audio")]
impl AudioSink {
    fn new(slot: Option<&AudioSlot>) -> Self {
        let feed = slot.and_then(|slot| {
            slot.clear();
            AudioFeed::new(slot.clone()).ok()
        });
        Self { feed }
    }

    fn push(&mut self, packet: OpusPacket) {
        if let Some(feed) = &mut self.feed {
            feed.push_packet(&packet.data, packet.after_loss);
        }
    }
}

#[cfg(not(feature = "audio"))]
struct AudioSink;

#[cfg(not(feature = "audio"))]
impl AudioSink {
    fn new(slot: Option<&AudioSlot>) -> Self {
        if let Some(slot) = slot {
            slot.clear();
        }
        Self
    }

    fn push(&mut self, _packet: OpusPacket) {}
}

struct SessionSink {
    sender: UnitSender,
    state_tx: mpsc::UnboundedSender<VideoState>,
    audio: AudioSink,
    first_unit: bool,
    went_live: bool,
}

impl SessionSink {
    fn new(
        sender: UnitSender,
        state_tx: mpsc::UnboundedSender<VideoState>,
        audio: AudioSink,
    ) -> Self {
        Self {
            sender,
            state_tx,
            audio,
            first_unit: true,
            went_live: false,
        }
    }
}

impl MediaSink for SessionSink {
    fn video(&mut self, unit: AccessUnit) {
        let after_loss = unit.after_loss || self.first_unit;
        self.first_unit = false;
        let _ = self.sender.push(EncodedUnit {
            data: unit.data,
            timestamp: unit.timestamp,
            keyframe: unit.keyframe,
            after_loss,
            arrival: unit.arrival,
        });
    }

    fn audio(&mut self, packet: OpusPacket) {
        self.audio.push(packet);
    }

    fn state(&mut self, state: MediaState) {
        if let MediaState::Live { transport } = state {
            self.went_live = true;
            let name = match transport {
                TurnTransport::Udp => "udp",
                TurnTransport::Tls => "tls",
            };
            let _ = self.state_tx.send(VideoState::Live {
                transport: name.to_owned(),
            });
        }
    }
}

/// Run the media receiver retry loop until the session cancels or a permanent error occurs.
pub(crate) async fn run(config: VideoConfig) {
    let mut attempt: u32 = 1;

    loop {
        if config.cancel.is_cancelled() {
            return;
        }
        let _ = config.state_tx.send(VideoState::Connecting { attempt });

        let media_target = tokio::select! {
            biased;
            () = config.cancel.cancelled() => return,
            res = config.account.media_for(config.device_id, config.run_id, config.target.clone()) => res,
        };

        let target = match media_target {
            Ok(target) => target,
            Err(err) if err.kind() == ErrorKind::Busy => return,
            Err(err) if err.kind() == ErrorKind::Unavailable => {
                if !wait_retry(&config, attempt, err.message().to_owned()).await {
                    return;
                }
                attempt = attempt.saturating_add(1);
                continue;
            }
            Err(err) => {
                if !config.cancel.is_cancelled() {
                    let _ = config.state_tx.send(VideoState::Failed {
                        message: err.message().to_owned(),
                    });
                }
                return;
            }
        };

        let (_target_view, params, record_dir) = target.into_parts();
        let media_options = MediaOptions {
            turn: config.turn.into_policy(),
            tls_roots: TlsRoots::Platform,
            record_dir,
            clip: None,
            timeouts: Timeouts::default(),
            assembler: AssemblerConfig::default(),
        };
        let run_cancel = config.cancel.child_token();
        let audio = AudioSink::new(config.audio.as_ref());
        let mut sink = SessionSink::new(config.sender.clone(), config.state_tx.clone(), audio);

        let result = rce_media::run(&params, &media_options, &mut sink, run_cancel).await;
        if config.cancel.is_cancelled() {
            return;
        }
        if sink.went_live {
            attempt = 1;
        }

        match result {
            Ok(_) => return,
            Err(err) if err.is_retryable() => {
                if !wait_retry(&config, attempt, err.to_string()).await {
                    return;
                }
                attempt = attempt.saturating_add(1);
            }
            Err(err) => {
                let mapped = Error::from(err);
                let _ = config.state_tx.send(VideoState::Failed {
                    message: mapped.message().to_owned(),
                });
                return;
            }
        }
    }
}

async fn wait_retry(config: &VideoConfig, attempt: u32, message: String) -> bool {
    let delay = rules::retry_delay(attempt, config.timers.retry_first, config.timers.retry_max);
    let delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
    let _ = config.state_tx.send(VideoState::Retry {
        attempt,
        delay_ms,
        message,
    });
    let deadline = config.clock.now() + delay;
    tokio::select! {
        biased;
        () = config.cancel.cancelled() => false,
        () = config.clock.sleep_until(deadline) => !config.cancel.is_cancelled(),
    }
}
