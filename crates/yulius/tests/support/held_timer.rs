//! The product's timer (`Clock::instant`, `Clock::sleep_until`) standing still until a test
//! passes a deadline.
//!
//! A held parked read lasts until its batch's share of the budget passes. On the real clock a
//! starved runtime then also cuts off the healthy reads of that batch (#1591). On this timer no
//! time passes until the test says so: [`HeldTimer::pass_when_waiting`] waits until only the held
//! reads' deadlines are pending, then moves the timer to the earliest of them;
//! [`HeldTimer::pass_every_wait`] moves it to each deadline as soon as it is waited on, so a wait
//! (the merge train's gap between head polls) takes no real time.

use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use tokio::sync::watch;
use tokio::time::Instant;
use yulius_app::ports::Clock;
use yulius_domain::time::Timestamp;

use super::TestClock;

/// Timer time that moves only when the test passes a deadline.
pub struct HeldTimer {
    origin: Instant,
    /// How far the timer moved from `origin`.
    moved: watch::Sender<Duration>,
    /// The deadlines waited on now, one entry per pending wait: a read whose follow-up lookup
    /// waits on a deadline of its own has two.
    pending: watch::Sender<Vec<Instant>>,
}

impl HeldTimer {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            origin: Instant::now(),
            moved: watch::Sender::new(Duration::ZERO),
            pending: watch::Sender::new(Vec::new()),
        })
    }

    /// How far the timer moved since it was made.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        *self.moved.borrow()
    }

    fn now(&self) -> Instant {
        self.origin + self.elapsed()
    }

    fn move_to(&self, at: Instant) {
        let to = at.saturating_duration_since(self.origin);
        self.moved.send_modify(|moved| *moved = (*moved).max(to));
    }

    /// Waits until exactly `waiting` deadlines are pending, then moves the timer to the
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
            self.move_to(at);
        }
    }

    /// Moves the timer to each deadline once it is waited on, the earliest first, for ever: the
    /// caller spawns it, and it ends with the runtime.
    pub async fn pass_every_wait(&self) {
        let mut pending = self.pending.subscribe();
        loop {
            let ahead = |deadlines: &Vec<Instant>| {
                let now = self.now();
                deadlines.iter().filter(|at| **at > now).min().copied()
            };
            let next = match pending
                .wait_for(|deadlines| ahead(deadlines).is_some())
                .await
            {
                Ok(deadlines) => ahead(&deadlines),
                Err(_) => return,
            };
            if let Some(at) = next {
                self.move_to(at);
            }
        }
    }

    fn deadline(self: Arc<Self>, at: Instant) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            if self.now() >= at {
                return;
            }
            self.pending.send_modify(|deadlines| deadlines.push(at));
            let _waiting = Waiting { timer: &self, at };
            let mut moved = self.moved.subscribe();
            let _ = moved.wait_for(|moved| self.origin + *moved >= at).await;
        })
    }
}

/// One wait's entry in [`HeldTimer::pending`], removed when it stops waiting (its deadline
/// passed, or the waiter finished and dropped the wait).
struct Waiting<'a> {
    timer: &'a HeldTimer,
    at: Instant,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.timer.pending.send_modify(|deadlines| {
            if let Some(index) = deadlines.iter().position(|at| *at == self.at) {
                deadlines.swap_remove(index);
            }
        });
    }
}

/// The harness's wall clock with the product's timer on a [`HeldTimer`].
pub(super) struct WithHeldTimer {
    pub(super) wall: Arc<TestClock>,
    pub(super) timer: Arc<HeldTimer>,
}

impl Clock for WithHeldTimer {
    fn now(&self) -> Timestamp {
        self.wall.now()
    }

    fn of_wall(&self, wall: Timestamp) -> Timestamp {
        self.wall.of_wall(wall)
    }

    fn instant(&self) -> Instant {
        self.timer.now()
    }

    fn sleep_until(&self, deadline: Instant) -> BoxFuture<'static, ()> {
        Arc::clone(&self.timer).deadline(deadline)
    }
}
