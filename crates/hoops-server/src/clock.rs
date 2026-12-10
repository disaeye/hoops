//! Live actor time sources. Persisted production deadlines stay Unix wall-clock
//! milliseconds; the manually advanced clock is compiled only for test drivers.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::wal::now_wall_ms;

/// A service clock supplies both the timestamp persisted with a timer and the
/// cancellable wait for its deadline. A wait returns only when that deadline has
/// arrived; implementations must not lose a wake when time advances concurrently.
pub trait ServiceClock: Send + Sync {
    fn now_ms(&self) -> u64;
    fn sleep_until(&self, deadline_ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;

    /// Only explicitly injected test clocks drive the simulated 10 Hz interval.
    #[cfg(any(test, feature = "test-clock"))]
    fn manual_pacing(&self) -> bool {
        false
    }
}

#[derive(Default)]
pub struct WallClock;

impl ServiceClock for WallClock {
    fn now_ms(&self) -> u64 {
        now_wall_ms()
    }

    fn sleep_until(&self, deadline_ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            loop {
                let wait = deadline_ms.saturating_sub(now_wall_ms());
                if wait == 0 {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(wait)).await;
            }
        })
    }
}

pub(crate) fn production_clock() -> Arc<dyn ServiceClock> {
    Arc::new(WallClock)
}

/// Test-only time source. Its clock value is an absolute monotonic millisecond
/// counter and `advance_ms` explicitly wakes all waiting actor timers.
#[cfg(any(test, feature = "test-clock"))]
pub mod manual {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU64, Ordering};

    use tokio::sync::watch;

    use super::ServiceClock;

    pub struct ManualClock {
        now: AtomicU64,
        updates: watch::Sender<u64>,
    }

    impl ManualClock {
        pub fn new(initial_ms: u64) -> Self {
            let (updates, _) = watch::channel(initial_ms);
            Self {
                now: AtomicU64::new(initial_ms),
                updates,
            }
        }

        pub fn advance_ms(&self, milliseconds: u64) -> u64 {
            let previous = self
                .now
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |now| {
                    now.checked_add(milliseconds)
                })
                .expect("manual clock overflow");
            let next = previous + milliseconds;
            // Notify with a fresh version even for advance(0); actors always
            // re-check the atomic time after subscribing.
            self.updates.send_replace(next);
            next
        }
    }

    impl ServiceClock for ManualClock {
        fn manual_pacing(&self) -> bool {
            true
        }

        fn now_ms(&self) -> u64 {
            self.now.load(Ordering::SeqCst)
        }

        fn sleep_until(&self, deadline_ms: u64) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            Box::pin(async move {
                let mut updates = self.updates.subscribe();
                loop {
                    if self.now_ms() >= deadline_ms {
                        return;
                    }
                    if updates.changed().await.is_err() {
                        return;
                    }
                }
            })
        }
    }
}
