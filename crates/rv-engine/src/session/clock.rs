//! Clock trait and implementations for session timers.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime};

use tokio::sync::watch;

/// Time source and sleep interface for session timers.
pub trait Clock: Send + Sync + fmt::Debug + 'static {
    /// Return the current monotonic instant.
    fn now(&self) -> Instant;

    /// Return the current wall-clock time.
    fn system_now(&self) -> SystemTime;

    /// Return a future that completes when the clock reaches `deadline`.
    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>>;
}

/// Clock backed by the system time and `tokio::time`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn system_now(&self) -> SystemTime {
        SystemTime::now()
    }

    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(tokio::time::sleep_until(deadline.into()))
    }
}

#[derive(Debug)]
struct ManualClockState {
    base_instant: Instant,
    system_base: SystemTime,
    offset_tx: watch::Sender<Duration>,
    sleepers: AtomicUsize,
}

struct SleeperGuard {
    state: Arc<ManualClockState>,
}

impl SleeperGuard {
    fn new(state: Arc<ManualClockState>) -> Self {
        state.sleepers.fetch_add(1, Ordering::SeqCst);
        Self { state }
    }
}

impl Drop for SleeperGuard {
    fn drop(&mut self) {
        self.state.sleepers.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Deterministic clock that moves only when a caller calls [`ManualClock::advance`].
#[derive(Debug, Clone)]
pub struct ManualClock {
    state: Arc<ManualClockState>,
}

impl ManualClock {
    /// Create a manual clock anchored at `system_base` with an offset of zero.
    pub fn new(system_base: SystemTime) -> Self {
        let (offset_tx, _) = watch::channel(Duration::ZERO);
        Self {
            state: Arc::new(ManualClockState {
                base_instant: Instant::now(),
                system_base,
                offset_tx,
                sleepers: AtomicUsize::new(0),
            }),
        }
    }

    /// Move the clock forward by `by` and wake each waiter.
    pub fn advance(&self, by: Duration) {
        self.state
            .offset_tx
            .send_modify(|offset| *offset = offset.saturating_add(by));
    }

    /// Return the count of sleep futures that currently wait on this clock.
    pub fn sleepers(&self) -> usize {
        self.state.sleepers.load(Ordering::SeqCst)
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        self.state.base_instant + *self.state.offset_tx.borrow()
    }

    fn system_now(&self) -> SystemTime {
        self.state.system_base + *self.state.offset_tx.borrow()
    }

    fn sleep_until(&self, deadline: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let mut rx = state.offset_tx.subscribe();
            let mut guard: Option<SleeperGuard> = None;
            loop {
                let current = state.base_instant + *rx.borrow_and_update();
                if current >= deadline {
                    break;
                }
                if guard.is_none() {
                    guard = Some(SleeperGuard::new(Arc::clone(&state)));
                }
                if rx.changed().await.is_err() {
                    break;
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, UNIX_EPOCH};

    use tokio::time::timeout;

    use super::{Clock, ManualClock, SystemClock};

    const TEST_LIMIT: Duration = Duration::from_secs(60);

    async fn wait_for_sleepers(clock: &ManualClock, expected: usize) {
        let wait = async {
            while clock.sleepers() != expected {
                tokio::task::yield_now().await;
            }
        };
        timeout(Duration::from_secs(5), wait)
            .await
            .expect("sleepers count did not reach expected value");
    }

    #[tokio::test]
    async fn manual_clock_waits_until_advance() {
        timeout(TEST_LIMIT, async {
            let base = UNIX_EPOCH + Duration::from_secs(1_000);
            let clock = ManualClock::new(base);
            let deadline = clock.now() + Duration::from_secs(10);

            let mut sleep = clock.sleep_until(deadline);
            assert_eq!(clock.sleepers(), 0);
            assert!(
                timeout(Duration::from_millis(50), &mut sleep)
                    .await
                    .is_err()
            );
            assert_eq!(clock.sleepers(), 1);

            clock.advance(Duration::from_secs(9));
            assert!(
                timeout(Duration::from_millis(50), &mut sleep)
                    .await
                    .is_err()
            );
            assert_eq!(clock.sleepers(), 1);

            clock.advance(Duration::from_secs(2));
            timeout(Duration::from_secs(1), sleep)
                .await
                .expect("sleep must complete after advance");
            assert_eq!(clock.sleepers(), 0);
        })
        .await
        .expect("test time limit");
    }

    #[tokio::test]
    async fn manual_clock_wakes_sleepers_in_deadline_order() {
        timeout(TEST_LIMIT, async {
            let clock = ManualClock::new(UNIX_EPOCH);
            let start = clock.now();
            let order = Arc::new(Mutex::new(Vec::new()));

            let c_late = clock.clone();
            let o_late = Arc::clone(&order);
            let late = tokio::spawn(async move {
                c_late.sleep_until(start + Duration::from_secs(20)).await;
                o_late.lock().expect("lock").push("second");
            });

            let c_early = clock.clone();
            let o_early = Arc::clone(&order);
            let early = tokio::spawn(async move {
                c_early.sleep_until(start + Duration::from_secs(5)).await;
                o_early.lock().expect("lock").push("first");
            });

            wait_for_sleepers(&clock, 2).await;

            clock.advance(Duration::from_secs(10));
            early.await.expect("early task");
            wait_for_sleepers(&clock, 1).await;

            clock.advance(Duration::from_secs(10));
            late.await.expect("late task");
            assert_eq!(clock.sleepers(), 0);

            assert_eq!(*order.lock().expect("lock"), vec!["first", "second"]);
        })
        .await
        .expect("test time limit");
    }

    #[tokio::test]
    async fn manual_clock_decrements_sleepers_on_drop() {
        timeout(TEST_LIMIT, async {
            let clock = ManualClock::new(UNIX_EPOCH);
            let mut sleep = clock.sleep_until(clock.now() + Duration::from_secs(30));
            assert!(
                timeout(Duration::from_millis(50), &mut sleep)
                    .await
                    .is_err()
            );
            assert_eq!(clock.sleepers(), 1);
            drop(sleep);
            assert_eq!(clock.sleepers(), 0);
        })
        .await
        .expect("test time limit");
    }

    #[test]
    fn manual_clock_system_now_moves_with_advance() {
        let base = UNIX_EPOCH + Duration::from_secs(500);
        let clock = ManualClock::new(base);
        assert_eq!(clock.system_now(), base);
        clock.advance(Duration::from_secs(42));
        assert_eq!(clock.system_now(), base + Duration::from_secs(42));
    }

    #[tokio::test]
    async fn system_clock_sleep_completes() {
        timeout(TEST_LIMIT, async {
            let clock = SystemClock;
            let start = clock.now();
            clock.sleep_until(start + Duration::from_millis(10)).await;
            assert!(clock.now() >= start + Duration::from_millis(10));
        })
        .await
        .expect("test time limit");
    }
}
