//! The parked reads' time standing still until a test passes a deadline (SPEC-687 PLD-002, #1591).
//!
//! A held read lasts until its batch's share of the budget passes. On the real clock a starved
//! runtime then also cuts off the healthy reads of that batch. On this clock no read time passes
//! until the test says so: [`HeldReadClock::pass_when_waiting`] waits until only the held reads'
//! deadlines are pending, then moves the clock to the earliest of them.

use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::watch;
use tokio::time::Instant;
use yulius_app::ports::Clock;
use yulius_domain::time::Timestamp;

use super::TestClock;

/// Read time that moves only when the test passes a deadline.
pub struct HeldReadClock {
    origin: Instant,
    /// How far the read time moved from `origin`.
    moved: watch::Sender<Duration>,
    /// The deadlines waited on now, one entry per pending wait: a read whose follow-up lookup
    /// waits on a deadline of its own has two.
    pending: watch::Sender<Vec<Instant>>,
}

impl HeldReadClock {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            origin: Instant::now(),
            moved: watch::Sender::new(Duration::ZERO),
            pending: watch::Sender::new(Vec::new()),
        })
    }

    /// How far the read time moved since the clock was made.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        *self.moved.borrow()
    }

    fn now(&self) -> Instant {
        self.origin + self.elapsed()
    }

    /// Waits until exactly `waiting` deadlines are pending, then moves the read time to the
    /// earliest of them. The test decides when (every other read finished); the code under test
    /// decides where. It waits for ever when that count never comes: the caller bounds it.
    pub async fn pass_when_waiting(&self, waiting: usize) {
        let mut pending = self.pending.subscribe();
        let earliest = match pending
            .wait_for(|deadlines| deadlines.len() == waiting)
            .await
        {
            Ok(deadlines) => deadlines.iter().min().copied(),
            Err(_) => None,
        };
        if let Some(at) = earliest {
            let to = at.saturating_duration_since(self.origin);
            self.moved.send_modify(|moved| *moved = (*moved).max(to));
        }
    }

    fn deadline(self: Arc<Self>, at: Instant) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            if self.now() >= at {
                return;
            }
            self.pending.send_modify(|deadlines| deadlines.push(at));
            let _waiting = Waiting { clock: &self, at };
            let mut moved = self.moved.subscribe();
            let _ = moved.wait_for(|moved| self.origin + *moved >= at).await;
        })
    }
}

/// One read's entry in [`HeldReadClock::pending`], removed when the read stops waiting (its
/// deadline passed, or it finished and dropped the wait).
struct Waiting<'a> {
    clock: &'a HeldReadClock,
    at: Instant,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.clock.pending.send_modify(|deadlines| {
            if let Some(index) = deadlines.iter().position(|at| *at == self.at) {
                deadlines.swap_remove(index);
            }
        });
    }
}

/// The harness's wall clock with the parked reads on a [`HeldReadClock`].
pub(super) struct WithHeldReads {
    pub(super) wall: Arc<TestClock>,
    pub(super) reads: Arc<HeldReadClock>,
}

impl Clock for WithHeldReads {
    fn now(&self) -> Timestamp {
        self.wall.now()
    }

    fn of_wall(&self, wall: Timestamp) -> Timestamp {
        self.wall.of_wall(wall)
    }

    fn read_instant(&self) -> Instant {
        self.reads.now()
    }

    fn read_deadline(&self, deadline: Instant) -> BoxFuture<'static, ()> {
        Arc::clone(&self.reads).deadline(deadline)
    }
}
