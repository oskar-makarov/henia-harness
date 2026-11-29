//! How many subagents run at once, shared by every session. Each engine has a lane: API
//! providers start at the configured limit and halve it when the provider answers with a
//! rate limit, then win one slot back after a run of successes. CLI agents are separate
//! processes, so their lane is also bounded by the free memory of the computer. Children
//! over the limit wait in the lane's queue, which the clients can see.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use henia_protocol::SubagentLane;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::lock;
use crate::resource::{Budget, Kind, Sampler};

/// The most anyone may set.
pub const MAX_CONCURRENT_CAP: u32 = 50;
/// Successes that win one slot back after a rate limit.
const SUCCESSES_TO_GROW: u32 = 3;
const ADMISSION_WAIT: Duration = Duration::from_secs(20);
/// The lane of CLI agents.
pub const CLI_LANE: &str = "cli";

#[derive(Default)]
struct Lane {
    /// What the lane allows now, at most `max`.
    cap: u32,
    max: u32,
    running: u32,
    /// Titles of the children that wait, oldest first.
    waiting: Vec<(u64, String)>,
    successes: u32,
    /// Rate limits seen since the start.
    throttled: u32,
}

pub struct Pool {
    lanes: Mutex<HashMap<String, Lane>>,
    changed: Notify,
    next_ticket: Mutex<u64>,
    resources: Mutex<Resources>,
    sampler: Mutex<Sampler>,
    monitor_started: AtomicBool,
    closed: CancellationToken,
}

struct Resources {
    budget: Budget,
}

impl Default for Pool {
    fn default() -> Self {
        let mut sampler = Sampler::new();
        let mut budget = Budget::new(crate::resource::unknown_load());
        sampler.refresh(&mut budget);
        Self {
            lanes: Mutex::default(),
            changed: Notify::new(),
            next_ticket: Mutex::new(0),
            resources: Mutex::new(Resources { budget }),
            sampler: Mutex::new(sampler),
            monitor_started: AtomicBool::new(false),
            closed: CancellationToken::new(),
        }
    }
}

/// A running child's slot, given back when dropped.
pub struct Permit {
    pool: Arc<Pool>,
    key: String,
    lease: u64,
}

impl Permit {
    pub(crate) fn start<T>(&self, spawn: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let _resources = lock(&self.pool.resources);
        if self.pool.closed.is_cancelled() {
            return Err("Henia is closing; process startup stopped.".into());
        }
        spawn()
    }

    pub(crate) fn set_pid(&self, pid: u32) {
        lock(&self.pool.resources).budget.pid(self.lease, pid);
    }
    pub(crate) fn settled(&self) {
        lock(&self.pool.resources).budget.settled(self.lease);
        self.pool.changed.notify_waiters();
    }
}

pub(crate) struct Suspended {
    pool: Arc<Pool>,
    owner: String,
}
impl Drop for Suspended {
    fn drop(&mut self) {
        lock(&self.pool.resources).budget.resume(&self.owner);
        self.pool.changed.notify_waiters();
    }
}

struct WaitTicket {
    pool: Arc<Pool>,
    key: String,
    ticket: u64,
}

impl Drop for WaitTicket {
    fn drop(&mut self) {
        if let Some(lane) = lock(&self.pool.lanes).get_mut(&self.key) {
            lane.waiting.retain(|(ticket, _)| *ticket != self.ticket);
        }
        self.pool.changed.notify_waiters();
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(lane) = lock(&self.pool.lanes).get_mut(&self.key) {
            lane.running = lane.running.saturating_sub(1);
        }
        lock(&self.pool.resources).budget.release(self.lease);
        self.pool.changed.notify_waiters();
    }
}

impl Pool {
    fn refresh_with(
        &self,
        measure: impl FnOnce(&[u32]) -> Option<crate::resource::Sample>,
    ) -> bool {
        if self.closed.is_cancelled() {
            return false;
        }
        let roots = lock(&self.resources).budget.sample_roots();
        let pids: Vec<_> = roots.iter().map(|(_, pid)| *pid).collect();
        let sample = measure(&pids);
        let mut resources = lock(&self.resources);
        if self.closed.is_cancelled() {
            return false;
        }
        if let Some(sample) = sample {
            resources.budget.apply_sample(&roots, sample);
        }
        resources.budget.pressure()
    }
    pub(crate) fn stop(&self) {
        {
            let _resources = lock(&self.resources);
            self.closed.cancel();
        }
        self.changed.notify_waiters();
    }

    #[cfg(test)]
    pub(crate) fn simulate(&self, load: henia_protocol::SystemLoad) {
        lock(&self.resources).budget.load = load;
        self.changed.notify_waiters();
    }
    pub(crate) fn snapshot(&self) -> henia_protocol::SystemLoad {
        lock(&self.resources).budget.snapshot()
    }

    pub(crate) fn suspend_work(self: &Arc<Self>, owner: &str) -> Suspended {
        lock(&self.resources).budget.suspend(owner);
        self.changed.notify_waiters();
        Suspended {
            pool: self.clone(),
            owner: owner.into(),
        }
    }

    pub(crate) fn start_monitor<F, Fut>(self: &Arc<Self>, on_pressure: F)
    where
        F: Fn(u64) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        if self.monitor_started.swap(true, Ordering::Relaxed) {
            return;
        }
        let weak = Arc::downgrade(self);
        let closed = self.closed.clone();
        tokio::spawn(async move {
            let mut tick = 0;
            loop {
                tokio::select! {
                    _ = closed.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
                let Some(pool) = weak.upgrade() else { return };
                let sample = pool.clone();
                let pressure = tokio::task::spawn_blocking(move || {
                    if sample.closed.is_cancelled() {
                        return false;
                    }
                    sample.refresh_with(|roots| lock(&sample.sampler).measure(roots))
                })
                .await
                .unwrap_or(true);
                pool.changed.notify_waiters();
                if pressure && !closed.is_cancelled() {
                    on_pressure(tick).await;
                }
                tick += 1;
            }
        });
    }

    pub(crate) async fn acquire_resource(
        self: &Arc<Self>,
        owner: &str,
        kind: Kind,
        cancel: &CancellationToken,
    ) -> Result<Permit, String> {
        let key = match kind {
            Kind::Cli => "resource:cli",
            Kind::Work => "resource:work",
            Kind::Child => "resource:child",
        };
        self.acquire_inner(
            key,
            MAX_CONCURRENT_CAP,
            owner,
            owner,
            kind,
            cancel,
            ADMISSION_WAIT,
            |_| {},
        )
        .await
    }
    /// Waits for a slot in `key`'s lane; `max` is the configured limit for it. `title` is
    /// what the queue shows; `on_wait` hears how many are ahead while it waits.
    pub async fn acquire(
        self: &Arc<Self>,
        key: &str,
        max: u32,
        title: &str,
        on_wait: impl FnMut(usize),
    ) -> Result<Permit, String> {
        self.acquire_inner(
            key,
            max,
            title,
            title,
            Kind::Child,
            &CancellationToken::new(),
            ADMISSION_WAIT,
            on_wait,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn acquire_inner(
        self: &Arc<Self>,
        key: &str,
        max: u32,
        title: &str,
        owner: &str,
        kind: Kind,
        cancel: &CancellationToken,
        timeout: Duration,
        mut on_wait: impl FnMut(usize),
    ) -> Result<Permit, String> {
        let max = max.clamp(1, MAX_CONCURRENT_CAP);
        let deadline = tokio::time::Instant::now() + timeout;
        let ticket = {
            let mut next = lock(&self.next_ticket);
            *next += 1;
            *next
        };
        // A cancelled acquire must not leave a dead ticket at the head of the queue.
        let _waiting = WaitTicket {
            pool: self.clone(),
            key: key.into(),
            ticket,
        };
        let mut told = None;
        loop {
            if self.closed.is_cancelled() {
                return Err("Henia is closing; resource admission stopped.".into());
            }
            if cancel.is_cancelled() {
                return Err("Resource admission cancelled.".into());
            }
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let ahead = {
                let mut lanes = lock(&self.lanes);
                let lane = lanes.entry(key.to_string()).or_insert_with(|| Lane {
                    cap: max,
                    max,
                    ..Default::default()
                });
                // The setting may have changed since the lane was made.
                if lane.max != max {
                    lane.cap = lane.cap.min(max).max(1);
                    if lane.throttled == 0 {
                        lane.cap = max;
                    }
                    lane.max = max;
                }
                if !lane.waiting.iter().any(|(t, _)| *t == ticket) {
                    lane.waiting.push((ticket, title.to_string()));
                }
                let ahead = lane
                    .waiting
                    .iter()
                    .position(|(t, _)| *t == ticket)
                    .unwrap_or(0);
                let mut resources = lock(&self.resources);
                if self.closed.is_cancelled() {
                    return Err("Henia is closing; resource admission stopped.".into());
                }
                let reason = resources.budget.reason(kind);
                if ahead == 0 && lane.running < lane.cap && reason.is_none() {
                    lane.waiting.remove(0);
                    lane.running += 1;
                    resources.budget.reserve(ticket, owner, kind);
                    drop(resources);
                    drop(lanes);
                    self.changed.notify_waiters();
                    return Ok(Permit {
                        pool: self.clone(),
                        key: key.to_string(),
                        lease: ticket,
                    });
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(format!("Resource admission timed out: {}. Retry after current work or idle agents release resources.", reason.unwrap_or_else(|| "the engine lane is full".into())));
                }
                drop(resources);
                ahead + usize::from(ahead == 0)
            };
            // Outside the lock: the callback may call back into the pool.
            if told != Some(ahead) {
                told = Some(ahead);
                on_wait(ahead);
            }
            tokio::select! {
                _ = self.closed.cancelled() => return Err("Henia is closing; resource admission stopped.".into()),
                _ = cancel.cancelled() => return Err("Resource admission cancelled.".into()),
                _ = tokio::time::sleep_until(deadline) => {},
                _ = notified => {},
            }
        }
    }

    /// The provider answered with a rate limit: half the parallelism, one at least.
    pub fn throttle(&self, key: &str) {
        if let Some(lane) = lock(&self.lanes).get_mut(key) {
            lane.cap = (lane.cap / 2).max(1);
            lane.successes = 0;
            lane.throttled += 1;
        }
    }

    /// A child finished without a limit: after a few, one slot more, up to the setting.
    pub fn success(&self, key: &str) {
        let grew = match lock(&self.lanes).get_mut(key) {
            Some(lane) if lane.cap < lane.max => {
                lane.successes += 1;
                if lane.successes >= SUCCESSES_TO_GROW {
                    lane.successes = 0;
                    lane.cap += 1;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if grew {
            self.changed.notify_waiters();
        }
    }

    /// The lanes as the clients show them.
    pub fn lanes(&self) -> Vec<SubagentLane> {
        let mut lanes: Vec<SubagentLane> = lock(&self.lanes)
            .iter()
            .map(|(key, lane)| SubagentLane {
                key: key.clone(),
                allowed: lane.cap,
                max: lane.max,
                running: lane.running,
                waiting: lane.waiting.iter().map(|(_, t)| t.clone()).collect(),
                throttled: lane.throttled,
            })
            .collect();
        lanes.sort_by(|a, b| a.key.cmp(&b.key));
        lanes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slow_system_scan_does_not_hold_cached_budget_or_shutdown() {
        let pool = Arc::new(Pool::default());
        pool.simulate(crate::resource::tests::load(8, 4096, 0.0, 4));
        let permit = pool
            .acquire_resource("test", Kind::Cli, &CancellationToken::new())
            .await
            .unwrap();
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let sample_pool = pool.clone();
        let sample = tokio::task::spawn_blocking(move || {
            sample_pool.refresh_with(|_| {
                let _ = entered.send(());
                let _ = wait.recv();
                None
            })
        });
        started.await.unwrap();
        let cached_pool = pool.clone();
        let cached = tokio::task::spawn_blocking(move || cached_pool.snapshot());
        let dropped = tokio::task::spawn_blocking(move || drop(permit));
        let stopped_pool = pool.clone();
        let stopped = tokio::task::spawn_blocking(move || stopped_pool.stop());
        let cancelled_pool = pool.clone();
        let cancelled = tokio::spawn(async move {
            let cancel = CancellationToken::new();
            cancel.cancel();
            cancelled_pool
                .acquire_resource("cancelled", Kind::Work, &cancel)
                .await
                .is_err()
        });
        let ready = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(cached, dropped, stopped, cancelled)
        })
        .await;
        let _ = release.send(());
        sample.await.unwrap();
        assert!(ready.is_ok(), "OS sampling blocked the budget mutex");
        assert_eq!(pool.snapshot().reserved_memory_bytes, 0);
        assert!(ready.unwrap().3.unwrap());
    }

    #[test]
    fn the_wait_callback_may_look_at_the_lanes() {
        let pool = Arc::new(Pool::default());
        pool.simulate(crate::resource::tests::load(8, 4096, 10.0, 4));
        let (tx, rx) = std::sync::mpsc::channel();
        let inner = pool.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async {
                let _held = inner.acquire("provider:p", 1, "a", |_| {}).await.unwrap();
                let looker = inner.clone();
                let second = inner.acquire("provider:p", 1, "b", move |_| {
                    // A client refresh while the child waits.
                    let _ = looker.lanes();
                });
                let _ = tokio::time::timeout(Duration::from_millis(200), second).await;
            });
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the wait callback ran under the lanes lock");
    }

    #[tokio::test]
    async fn limits_adapt_and_extra_children_wait() {
        let pool = Arc::new(Pool::default());
        pool.simulate(crate::resource::tests::load(8, 4096, 10.0, 4));
        let a = pool.acquire("provider:p", 2, "a", |_| {}).await.unwrap();
        let _b = pool.acquire("provider:p", 2, "b", |_| {}).await.unwrap();
        let waiter = {
            let pool = pool.clone();
            tokio::spawn(async move {
                let mut ahead = Vec::new();
                let permit = pool
                    .acquire("provider:p", 2, "c", |n| ahead.push(n))
                    .await
                    .unwrap();
                (permit, ahead)
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let lane = &pool.lanes()[0];
        assert_eq!(
            (lane.running, lane.waiting.clone()),
            (2, vec!["c".to_string()])
        );

        // A rate limit halves the lane: freeing one slot is not enough for the third.
        pool.throttle("provider:p");
        assert_eq!(pool.lanes()[0].allowed, 1);
        drop(a);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiter.is_finished());
        // Successes win the slot back.
        for _ in 0..SUCCESSES_TO_GROW {
            pool.success("provider:p");
        }
        let (_c, ahead) = tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ahead, vec![1]);
        let lane = &pool.lanes()[0];
        assert_eq!((lane.allowed, lane.running, lane.throttled), (2, 2, 1));
        assert!(lane.waiting.is_empty());
    }

    #[tokio::test]
    async fn resource_policy_burst_leases_are_per_pool_and_release_on_error_or_shutdown() {
        let pool = Arc::new(Pool::default());
        let other = Arc::new(Pool::default());
        let load = crate::resource::tests::load(8, 3000, 10.0, 8);
        pool.simulate(load.clone());
        other.simulate(load);
        let cancel = CancellationToken::new();
        let first = pool
            .acquire_resource("root", Kind::Cli, &cancel)
            .await
            .unwrap();
        first.settled();
        assert!(pool.snapshot().reserved_memory_bytes > 0);
        assert_eq!(other.snapshot().reserved_memory_bytes, 0);
        let blocked = pool
            .acquire_inner(
                "resource:cli",
                50,
                "burst",
                "burst",
                Kind::Cli,
                &cancel,
                Duration::from_millis(15),
                |_| {},
            )
            .await;
        assert!(blocked.err().unwrap().contains("RAM"));
        drop(first); // startup error, explicit shutdown and idle all release this same RAII slot.
        let reconnect = pool
            .acquire_resource("root", Kind::Cli, &cancel)
            .await
            .unwrap();
        assert_eq!(pool.snapshot().reserved_memory_bytes, 1024 * 1024 * 1024);
        drop(reconnect);
        assert_eq!(pool.snapshot().reserved_memory_bytes, 0);
    }

    #[tokio::test]
    async fn resource_policy_cancelled_queue_removes_ticket_and_parent_wait_can_admit_child() {
        let pool = Arc::new(Pool::default());
        pool.simulate(crate::resource::tests::load(8, 4096, 10.0, 2));
        let cancel = CancellationToken::new();
        let parent = pool
            .acquire_resource("parent", Kind::Work, &cancel)
            .await
            .unwrap();
        let suspension = pool.suspend_work("parent");
        let child = pool
            .acquire_resource("child", Kind::Work, &cancel)
            .await
            .unwrap();
        drop(child);
        drop(suspension);
        let child_cancel = CancellationToken::new();
        child_cancel.cancel();
        assert!(pool
            .acquire_resource("cancelled", Kind::Work, &child_cancel)
            .await
            .err()
            .unwrap()
            .contains("cancelled"));
        assert!(pool.lanes().iter().all(|l| l.waiting.is_empty()));
        drop(parent);
    }

    #[tokio::test]
    async fn resource_policy_closing_wakes_waiters_and_prevents_reserved_process_start() {
        let pool = Arc::new(Pool::default());
        pool.simulate(crate::resource::tests::load(8, 4096, 10.0, 4));
        let cancel = CancellationToken::new();
        let lease = pool
            .acquire_resource("reserved", Kind::Cli, &cancel)
            .await
            .unwrap();
        pool.simulate(crate::resource::tests::load(8, 0, 10.0, 4));
        let waiting = tokio::spawn({
            let pool = pool.clone();
            async move {
                pool.acquire_resource("waiting", Kind::Work, &CancellationToken::new())
                    .await
            }
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while !pool.lanes().iter().any(|lane| !lane.waiting.is_empty()) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        pool.stop();
        let error = tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .unwrap()
            .err()
            .unwrap();
        assert!(error.contains("closing"));
        let mut spawned = false;
        assert!(lease
            .start(|| {
                spawned = true;
                Ok(())
            })
            .is_err());
        assert!(!spawned);
        drop(lease);
        assert_eq!(pool.snapshot().reserved_memory_bytes, 0);
        assert!(pool.lanes().iter().all(|lane| lane.waiting.is_empty()));
    }

    #[tokio::test]
    async fn cancelled_waiter_does_not_block_later_children() {
        let pool = Arc::new(Pool::default());
        pool.simulate(crate::resource::tests::load(8, 4096, 10.0, 4));
        let first = pool.acquire("cli#1", 1, "first", |_| {}).await.unwrap();
        let waiting = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.acquire("cli#1", 1, "cancelled", |_| {}).await })
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            while pool.lanes()[0].waiting.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        waiting.abort();
        assert!(matches!(waiting.await, Err(error) if error.is_cancelled()));
        assert!(pool.lanes()[0].waiting.is_empty());
        drop(first);
        let _next = tokio::time::timeout(
            Duration::from_secs(2),
            pool.acquire("cli#1", 1, "next", |_| {}),
        )
        .await
        .unwrap();
    }
}
