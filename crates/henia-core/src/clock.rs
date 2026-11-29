//! The time waits and schedules run on. It follows the system clock; tests move it
//! forward to skip a wait without sleeping.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::Notify;

#[derive(Default)]
pub struct Clock {
    /// Added to the system time, in milliseconds.
    offset_ms: AtomicU64,
    moved: Notify,
}

impl Clock {
    pub fn now_ms(&self) -> u64 {
        crate::now_ms() + self.offset_ms.load(Ordering::Relaxed)
    }

    /// Moves the clock forward and wakes everything waiting on it.
    pub fn advance(&self, by: Duration) {
        self.offset_ms
            .fetch_add(by.as_millis() as u64, Ordering::Relaxed);
        self.moved.notify_waiters();
    }

    /// Resolves once the clock reaches `at` (Unix time in milliseconds).
    pub async fn sleep_until(&self, at: u64) {
        loop {
            let moved = self.moved.notified();
            tokio::pin!(moved);
            moved.as_mut().enable();
            let now = self.now_ms();
            if now >= at {
                return;
            }
            // Checked at least once a minute, so a system clock change is noticed too.
            let wait = Duration::from_millis((at - now).min(60_000));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = moved => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn moving_the_clock_ends_a_long_sleep() {
        let clock = std::sync::Arc::new(Clock::default());
        let until = clock.now_ms() + 3_600_000;
        let sleeper = tokio::spawn({
            let clock = clock.clone();
            async move { clock.sleep_until(until).await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!sleeper.is_finished());
        clock.advance(Duration::from_secs(3_601));
        tokio::time::timeout(Duration::from_secs(5), sleeper)
            .await
            .unwrap()
            .unwrap();
    }
}
