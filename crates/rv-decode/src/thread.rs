//! Dedicated decoder thread with a bounded queue and a newest-frame slot.

use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

use tokio::sync::watch;

use crate::backend::{BackendKind, DecoderInfo, VideoDecoder, open, open_host};
use crate::error::{DecodeError, DecodeErrorKind};
use crate::pipeline::{DecodedFrame, DecoderStats, EncodedUnit, Pipeline};

/// Configuration for [`DecoderThread`].
#[derive(Debug, Clone, Copy)]
pub struct DecoderConfig {
    /// Bounded queue capacity in access units. A value of `0` becomes `1`.
    pub queue: usize,
    /// Explicit backend to open, or `None` to open the host backend.
    pub backend: Option<BackendKind>,
}

impl Default for DecoderConfig {
    fn default() -> Self {
        Self {
            queue: 8,
            backend: None,
        }
    }
}

/// Result of [`UnitSender::push`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// The unit entered the queue.
    Queued,
    /// The queue was full, so the sender dropped the unit.
    Dropped,
    /// The decoder thread stopped.
    Closed,
}

enum Message {
    Unit(EncodedUnit),
    Stop,
}

/// Non-blocking sender into a [`DecoderThread`].
#[derive(Clone)]
pub struct UnitSender {
    tx: mpsc::SyncSender<Message>,
    dropped: Arc<AtomicBool>,
    stats: Arc<Mutex<DecoderStats>>,
}

impl UnitSender {
    /// Push one [`EncodedUnit`] into the queue without a wait.
    ///
    /// If the queue dropped an earlier unit, set `after_loss = true` on this unit before send.
    /// Clear the dropped flag only after a successful send.
    #[must_use]
    pub fn push(&self, mut unit: EncodedUnit) -> PushOutcome {
        if self.dropped.load(Ordering::Acquire) {
            unit.after_loss = true;
        }
        match self.tx.try_send(Message::Unit(unit)) {
            Ok(()) => {
                self.dropped.store(false, Ordering::Release);
                PushOutcome::Queued
            }
            Err(TrySendError::Full(_)) => {
                self.dropped.store(true, Ordering::Release);
                lock_stats(&self.stats).units_dropped += 1;
                PushOutcome::Dropped
            }
            Err(TrySendError::Disconnected(_)) => PushOutcome::Closed,
        }
    }
}

/// Watch receiver that holds only the newest [`DecodedFrame`].
pub type FrameSlot = watch::Receiver<Option<Arc<DecodedFrame>>>;

/// Background decoder thread named `rv-decode`.
pub struct DecoderThread {
    sender: UnitSender,
    slot: FrameSlot,
    stats: Arc<Mutex<DecoderStats>>,
    info: DecoderInfo,
    handle: Option<JoinHandle<()>>,
}

impl DecoderThread {
    /// Start a decoder thread and open the configured (or host) backend on that thread.
    ///
    /// # Errors
    ///
    /// Return an error if the thread cannot start or if the backend fails to open.
    pub fn spawn(config: DecoderConfig) -> Result<Self, DecodeError> {
        Self::spawn_with(config, move || match config.backend {
            Some(kind) => open(kind),
            None => open_host(),
        })
    }

    /// Start a decoder thread and run `open_fn` on that thread to open the backend.
    ///
    /// # Errors
    ///
    /// Return an error if the thread cannot start or if `open_fn` fails.
    pub fn spawn_with<F>(config: DecoderConfig, open_fn: F) -> Result<Self, DecodeError>
    where
        F: FnOnce() -> Result<Box<dyn VideoDecoder>, DecodeError> + Send + 'static,
    {
        let capacity = config.queue.max(1);
        let (tx, rx) = mpsc::sync_channel::<Message>(capacity);
        let (slot_tx, slot_rx) = watch::channel(None);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<DecoderInfo, DecodeError>>(1);
        let stats = Arc::new(Mutex::new(DecoderStats::default()));
        let thread_stats = Arc::clone(&stats);

        let handle = thread::Builder::new()
            .name("rv-decode".to_owned())
            .spawn(move || {
                let backend = match open_fn() {
                    Ok(backend) => backend,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                let info = backend.info();
                if ready_tx.send(Ok(info)).is_err() {
                    return;
                }
                run_loop(backend, &rx, &slot_tx, &thread_stats);
            })
            .map_err(|err| {
                DecodeError::new(
                    DecodeErrorKind::Backend,
                    format!("Cannot start decoder thread: {err}."),
                )
            })?;

        let info = match ready_rx.recv() {
            Ok(Ok(info)) => info,
            Ok(Err(err)) => {
                let _ = handle.join();
                return Err(err);
            }
            Err(_) => {
                let _ = handle.join();
                return Err(DecodeError::new(
                    DecodeErrorKind::Closed,
                    "The decoder thread stopped during open.",
                ));
            }
        };

        let sender = UnitSender {
            tx,
            dropped: Arc::new(AtomicBool::new(false)),
            stats: Arc::clone(&stats),
        };

        Ok(Self {
            sender,
            slot: slot_rx,
            stats,
            info,
            handle: Some(handle),
        })
    }

    /// Return the decoder info.
    #[must_use]
    pub fn info(&self) -> &DecoderInfo {
        &self.info
    }

    /// Return a clone of the [`UnitSender`].
    #[must_use]
    pub fn sender(&self) -> UnitSender {
        self.sender.clone()
    }

    /// Return a clone of the [`FrameSlot`].
    #[must_use]
    pub fn frames(&self) -> FrameSlot {
        self.slot.clone()
    }

    /// Return the newest decoded frame, if one is in the slot.
    #[must_use]
    pub fn latest(&self) -> Option<Arc<DecodedFrame>> {
        self.slot.borrow().clone()
    }

    /// Return a snapshot of the current [`DecoderStats`].
    #[must_use]
    pub fn stats(&self) -> DecoderStats {
        lock_stats(&self.stats).clone()
    }

    /// Stop the thread, wait for it to finish, and return the final stats.
    #[must_use]
    pub fn close(mut self) -> DecoderStats {
        self.shutdown();
        self.stats()
    }

    fn shutdown(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = self.sender.tx.send(Message::Stop);
            let _ = handle.join();
        }
    }
}

impl Drop for DecoderThread {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn lock_stats(stats: &Mutex<DecoderStats>) -> MutexGuard<'_, DecoderStats> {
    stats
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn run_loop(
    backend: Box<dyn VideoDecoder>,
    rx: &mpsc::Receiver<Message>,
    slot_tx: &watch::Sender<Option<Arc<DecodedFrame>>>,
    stats: &Mutex<DecoderStats>,
) {
    let mut pipeline = Pipeline::new(backend);
    while let Ok(message) = rx.recv() {
        let unit = match message {
            Message::Unit(unit) => unit,
            Message::Stop => break,
        };
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| pipeline.push(unit)));
        match outcome {
            Ok(frames) => {
                if let Some(last) = frames.into_iter().last() {
                    let _ = slot_tx.send_replace(Some(Arc::new(last)));
                }
                let mut guard = lock_stats(stats);
                let dropped = guard.units_dropped;
                *guard = pipeline.stats().clone();
                guard.units_dropped = dropped;
            }
            Err(_) => {
                let mut guard = lock_stats(stats);
                let dropped = guard.units_dropped;
                *guard = pipeline.stats().clone();
                guard.units_dropped = dropped;
                guard.failed = true;
                guard.last_error = Some(DecodeError::new(
                    DecodeErrorKind::Backend,
                    "The decoder panicked.",
                ));
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::annexb::{NAL_AUD, NAL_IDR, NAL_PPS, NAL_SLICE, NAL_SPS, nal_type, nal_units};
    use crate::frame::{ColorSpec, Frame};

    const CMD_OK: u8 = 0;
    const CMD_SLEEP: u8 = 1;
    const CMD_PANIC: u8 = 2;

    struct FakeDecoder;

    fn make_unit(keyframe: bool, cmd: u8, ts: u64) -> EncodedUnit {
        let mut data = Vec::new();
        data.extend_from_slice(&[0, 0, 0, 1, NAL_AUD, 0xf0]);
        if keyframe {
            data.extend_from_slice(&[0, 0, 0, 1, 0x60 | NAL_SPS, 0x42, 0xc0]);
            data.extend_from_slice(&[0, 0, 0, 1, 0x60 | NAL_PPS, 0xce, 0x3c]);
        }
        let slice_type = if keyframe { NAL_IDR } else { NAL_SLICE };
        data.extend_from_slice(&[0, 0, 0, 1, slice_type, cmd]);
        EncodedUnit {
            data,
            timestamp: ts,
            keyframe,
            after_loss: false,
            arrival: Instant::now(),
        }
    }

    fn extract_cmd(unit: &[u8]) -> u8 {
        nal_units(unit)
            .find(|nal| matches!(nal_type(nal), NAL_SLICE | NAL_IDR))
            .and_then(|nal| nal.get(1).copied())
            .unwrap_or(CMD_OK)
    }

    impl VideoDecoder for FakeDecoder {
        fn info(&self) -> DecoderInfo {
            DecoderInfo {
                backend: BackendKind::Libavcodec,
                name: "fake-thread".to_owned(),
                version: None,
                hardware: Some(false),
            }
        }

        fn decode(&mut self, unit: &[u8]) -> Result<Vec<Frame>, DecodeError> {
            match extract_cmd(unit) {
                CMD_SLEEP => thread::sleep(Duration::from_millis(20)),
                CMD_PANIC => panic!("boom"),
                _ => {}
            }
            Ok(vec![Frame {
                width: 2,
                height: 2,
                y: vec![0; 4],
                u: vec![0; 1],
                v: vec![0; 1],
                color: ColorSpec::default(),
            }])
        }

        fn flush(&mut self) -> Result<Vec<Frame>, DecodeError> {
            Ok(Vec::new())
        }

        fn reset(&mut self) -> Result<(), DecodeError> {
            Ok(())
        }
    }

    #[test]
    fn spawn_with_returns_open_error() {
        let res = DecoderThread::spawn_with(DecoderConfig::default(), || {
            Err(DecodeError::new(DecodeErrorKind::Unavailable, "no backend"))
        });
        let err = match res {
            Ok(_) => panic!("expected open error"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), DecodeErrorKind::Unavailable);
        assert_eq!(err.message(), "no backend");
    }

    #[test]
    fn slot_holds_newest_frame_and_push_after_close_is_closed() {
        let thread =
            DecoderThread::spawn_with(DecoderConfig::default(), || Ok(Box::new(FakeDecoder)))
                .expect("spawn");
        assert_eq!(thread.info().name, "fake-thread");
        let sender = thread.sender();
        let slot = thread.frames();

        assert_eq!(
            sender.push(make_unit(true, CMD_OK, 10)),
            PushOutcome::Queued
        );
        assert_eq!(
            sender.push(make_unit(false, CMD_OK, 20)),
            PushOutcome::Queued
        );
        assert_eq!(
            sender.push(make_unit(false, CMD_OK, 30)),
            PushOutcome::Queued
        );

        let stats = thread.close();
        assert_eq!(stats.frames_out, 3);
        let latest = slot.borrow().clone().expect("frame in slot");
        assert_eq!(latest.timestamp, 30);
        assert_eq!(latest.sequence, 3);

        assert_eq!(
            sender.push(make_unit(false, CMD_OK, 40)),
            PushOutcome::Closed
        );
    }

    #[test]
    fn full_queue_drops_and_marks_next_unit_after_loss() {
        let config = DecoderConfig {
            queue: 1,
            backend: None,
        };
        let thread =
            DecoderThread::spawn_with(config, || Ok(Box::new(FakeDecoder))).expect("spawn");
        let sender = thread.sender();

        let mut dropped = 0u64;
        for i in 0..20u64 {
            let outcome = sender.push(make_unit(i == 0, CMD_SLEEP, i * 10));
            if outcome == PushOutcome::Dropped {
                dropped += 1;
            }
        }
        assert!(dropped > 0, "expected at least one dropped unit");

        // Wait for the slow units to drain, then push a keyframe that must trigger a reset.
        let deadline = Instant::now() + Duration::from_secs(5);
        while sender.push(make_unit(true, CMD_OK, 1000)) == PushOutcome::Dropped {
            assert!(Instant::now() < deadline, "timed out after drop");
            dropped += 1;
            thread::sleep(Duration::from_millis(5));
        }

        let stats = thread.close();
        assert_eq!(stats.units_dropped, dropped);
        assert!(stats.resets >= 1, "expected at least one reset");
    }

    #[test]
    fn backend_panic_sets_failed_and_closes_sender() {
        let thread =
            DecoderThread::spawn_with(DecoderConfig::default(), || Ok(Box::new(FakeDecoder)))
                .expect("spawn");
        let sender = thread.sender();

        assert_eq!(
            sender.push(make_unit(true, CMD_PANIC, 1)),
            PushOutcome::Queued
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if sender.push(make_unit(false, CMD_OK, 2)) == PushOutcome::Closed {
                break;
            }
            assert!(Instant::now() < deadline, "expected Closed after panic");
            thread::sleep(Duration::from_millis(5));
        }

        let stats = thread.close();
        assert!(stats.failed);
        assert_eq!(
            stats.last_error.as_ref().map(DecodeError::message),
            Some("The decoder panicked.")
        );
    }
}
