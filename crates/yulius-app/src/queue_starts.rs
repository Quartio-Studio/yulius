//! The start the queue's pass is in, and what a queued task says while it does not return
//! (SPEC-689 QWT-006).
//!
//! The queue starts its tasks one after the other, one pass at a time (`App::drain_queue`). A
//! queued task that nothing holds, with a session free and no update, starts at the next pass
//! and says "Starting: a session is free". While a start of the pass does not return, no queued
//! task is started: that one and the tasks behind it have nothing else to wait for, and after
//! five minutes they say which start keeps them.
//!
//! Contract:
//! - owner: the queue's pass, which notes each start before it begins it and forgets it when it
//!   returned (a pass that died leaves its note: the queue stands until a restart, and says so);
//! - read by every queued task's summary (`App::queue_reason_of`) and by what a task held by a
//!   queued supertask says of it (`App::unheld`), after a hold, an update and the session limit;
//! - the queued tasks' pages are told when that changes: once when a start became slow, by the
//!   next call for a pass (`App::drain_queue`, every minute), and once when none is slow any
//!   more, by the pass. A slow start that returned counts as said, told or not: any publish may
//!   have drawn its line on a page. One telling at a time, each decided when its turn comes, so
//!   the last one told is the last one decided;
//! - bounded by the passes that run (one).

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use yulius_domain::ids::{SandboxId, TaskId};

/// How long a start of the queue may run before the queued tasks say that they wait for it: five
/// minutes. A launch takes seconds; the first install of a provider's CLI can take a minute.
pub const SLOW_START_MS: i64 = 5 * 60 * 1000;

/// A start the queue's pass began and that has not returned.
#[derive(Debug, Clone)]
struct InFlight {
    sandbox: SandboxId,
    number: u32,
    /// When the pass began it, in milliseconds.
    since: i64,
}

impl InFlight {
    fn slow(&self, now: i64) -> bool {
        now.saturating_sub(self.since) >= SLOW_START_MS
    }
}

/// Which start has not returned, as a queued task says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlowStart {
    /// The task's own.
    Own,
    /// That of another task of its project, by number.
    Of(u32),
    /// That of a task of another project: its number means nothing here.
    Elsewhere,
}

/// What a queued task that nothing holds says of a start that has not returned (QWT-006): what
/// keeps it, and what lets the queue go on.
#[must_use]
pub fn slow_start_reason(slow: SlowStart) -> String {
    let kept_by = match slow {
        SlowStart::Own => "this task's start has not returned for over 5 min".to_owned(),
        SlowStart::Of(number) => format!(
            "the queue has been starting #{number} for over 5 min and has not come to this task"
        ),
        SlowStart::Elsewhere => "the queue has been starting a task of another project for over \
                                 5 min and has not come to this task"
            .to_owned(),
    };
    format!(
        "A session is free, but {kept_by}. The queue goes on when that start returns or Yulius \
         is restarted; Yulius's log may say what it waits for."
    )
}

/// What a task held by a queued supertask says of it while that supertask, which nothing holds,
/// waits for such a start: "#7 waits for …" (QWT-002).
pub(crate) const SLOW_START_HELD: &str =
    "waits for a start of the queue that has not returned for over 5 min";

/// The starts the queue's passes are in, and what the queued tasks' pages were told of them.
#[derive(Default)]
pub(crate) struct QueueStarts {
    starts: Mutex<HashMap<TaskId, InFlight>>,
    /// Whether the pages may say that a start is slow: they were last told so, or a slow start
    /// returned since the last telling.
    said_slow: AtomicBool,
    /// Held while the pages are told.
    telling: tokio::sync::Mutex<()>,
}

impl QueueStarts {
    fn starts(&self) -> std::sync::MutexGuard<'_, HashMap<TaskId, InFlight>> {
        self.starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn any_slow(&self, now: i64) -> bool {
        self.starts().values().any(|start| start.slow(now))
    }

    /// The pass begins the start of `task`, number `number` of `sandbox`, at `now`.
    pub(crate) fn begin(&self, task: &TaskId, sandbox: &SandboxId, number: u32, now: i64) {
        self.starts().insert(
            task.clone(),
            InFlight {
                sandbox: sandbox.clone(),
                number,
                since: now,
            },
        );
    }

    /// The start of `task` returned at `now`. A slow one may be on a page that any publish drew
    /// since, whether a telling said so or not: it counts as said, so the next telling says
    /// what is next.
    pub(crate) fn end(&self, task: &TaskId, now: i64) {
        if self
            .starts()
            .remove(task)
            .is_some_and(|start| start.slow(now))
        {
            self.said_slow.store(true, Ordering::SeqCst);
        }
    }

    /// Whether what the pages were last told differs from what is so at `now`: a start became
    /// slow, or none is slow any more.
    pub(crate) fn untold(&self, now: i64) -> bool {
        self.any_slow(now) != self.said_slow.load(Ordering::SeqCst)
    }

    /// Waits for its turn to tell the pages; [`Self::tell`] is asked while it is held.
    pub(crate) async fn telling(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.telling.lock().await
    }

    /// Decides one telling at `now`: true, once, when [`Self::untold`]; what is so then is what
    /// the pages are told.
    pub(crate) fn tell(&self, now: i64) -> bool {
        let slow = self.any_slow(now);
        self.said_slow.swap(slow, Ordering::SeqCst) != slow
    }

    /// What `task` of `sandbox`, queued with nothing to wait for, says at `now` of a start that
    /// has not returned for [`SLOW_START_MS`]: its own, else the oldest of another task. `None`
    /// while every start returns in time.
    pub(crate) fn not_started(
        &self,
        task: &TaskId,
        sandbox: &SandboxId,
        now: i64,
    ) -> Option<String> {
        let starts = self.starts();
        if starts.get(task).is_some_and(|own| own.slow(now)) {
            return Some(slow_start_reason(SlowStart::Own));
        }
        let other = starts
            .values()
            .filter(|start| start.slow(now))
            .min_by_key(|start| start.since)?;
        Some(slow_start_reason(if other.sandbox == *sandbox {
            SlowStart::Of(other.number)
        } else {
            SlowStart::Elsewhere
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> TaskId {
        TaskId::parse(text).unwrap_or_else(|_| unreachable!())
    }

    fn sandbox(text: &str) -> SandboxId {
        SandboxId::parse(text).unwrap_or_else(|_| unreachable!())
    }

    /// QWT-006: a start says nothing for five minutes; after that the task it belongs to says
    /// that its own start has not returned, a task of the same project names it by number, and a
    /// task of another project learns no number. Once it returned, nobody waits for it.
    #[test]
    fn a_start_that_does_not_return_is_what_the_queued_tasks_wait_for() {
        let starts = QueueStarts::default();
        let (one, two) = (sandbox("s-one"), sandbox("s-two"));
        let (first, behind, elsewhere) = (id("t-first"), id("t-behind"), id("t-elsewhere"));
        assert_eq!(
            starts.not_started(&first, &one, i64::MAX),
            None,
            "no start runs"
        );
        starts.begin(&first, &one, 7, 1_000);
        for (waits, of) in [(&first, &one), (&behind, &one), (&elsewhere, &two)] {
            assert_eq!(starts.not_started(waits, of, 300_999), None, "in time");
        }
        assert_eq!(
            starts.not_started(&first, &one, 301_000),
            Some(slow_start_reason(SlowStart::Own))
        );
        assert_eq!(
            starts.not_started(&behind, &one, 301_000),
            Some(slow_start_reason(SlowStart::Of(7)))
        );
        assert_eq!(
            starts.not_started(&elsewhere, &two, 301_000),
            Some(slow_start_reason(SlowStart::Elsewhere))
        );
        // A clock that went back is no five minutes.
        assert_eq!(starts.not_started(&behind, &one, -1), None);
        // It returned: nobody waits for it, and a start begun again counts from then.
        starts.end(&first, 301_000);
        assert_eq!(starts.not_started(&behind, &one, i64::MAX), None);
        starts.begin(&first, &one, 7, 400_000);
        assert_eq!(starts.not_started(&first, &one, 699_999), None);
        assert!(starts.not_started(&first, &one, 700_000).is_some());
    }

    /// QWT-006: the pages are told when what they say changed, once each way: when a start
    /// became slow, and when none is slow any more.
    #[test]
    fn the_pages_are_told_once_each_way() {
        let starts = QueueStarts::default();
        let (one, first) = (sandbox("s-one"), id("t-first"));
        assert!(
            !starts.untold(i64::MAX) && !starts.tell(i64::MAX),
            "none runs"
        );
        starts.begin(&first, &one, 7, 0);
        assert!(!starts.untold(299_999) && !starts.tell(299_999), "in time");
        assert!(starts.untold(300_000));
        assert!(starts.tell(300_000));
        assert!(
            !starts.untold(360_000) && !starts.tell(360_000),
            "told once"
        );
        // It returned: the pages are told once more.
        starts.end(&first, 360_000);
        assert!(starts.untold(360_000));
        assert!(starts.tell(360_000));
        assert!(
            !starts.untold(420_000) && !starts.tell(420_000),
            "told once"
        );
        // A start that returned in time is told to nobody; the next slow one is told afresh.
        starts.begin(&first, &one, 7, 400_000);
        starts.end(&first, 699_999);
        assert!(!starts.untold(i64::MAX) && !starts.tell(i64::MAX));
        starts.begin(&first, &one, 7, 400_000);
        assert!(starts.tell(700_000));
    }

    /// QWT-006 (review round 4): a slow start that no telling spoke of may still be on a page
    /// some other publish drew. When it returns, the pages are told what is next, once.
    #[test]
    fn a_slow_start_that_returns_untold_is_still_told_of() {
        let starts = QueueStarts::default();
        let (one, first) = (sandbox("s-one"), id("t-first"));
        starts.begin(&first, &one, 7, 0);
        assert!(starts.untold(300_000), "slow, and nobody told");
        starts.end(&first, 300_000);
        assert!(starts.untold(300_000));
        assert!(starts.tell(300_000), "the pages say what is next");
        assert!(!starts.untold(300_000) && !starts.tell(300_000), "once");
    }

    /// QWT-006: when two starts are slow, a task waits for the older one, and for its own first.
    #[test]
    fn the_oldest_slow_start_is_named() {
        let starts = QueueStarts::default();
        let one = sandbox("s-one");
        let (first, second, behind) = (id("t-first"), id("t-second"), id("t-behind"));
        starts.begin(&second, &one, 8, 2_000);
        starts.begin(&first, &one, 7, 1_000);
        assert_eq!(
            starts.not_started(&behind, &one, 400_000),
            Some(slow_start_reason(SlowStart::Of(7)))
        );
        assert_eq!(
            starts.not_started(&second, &one, 400_000),
            Some(slow_start_reason(SlowStart::Own))
        );
    }

    #[test]
    fn a_slow_start_is_said_in_these_words() {
        assert_eq!(
            slow_start_reason(SlowStart::Own),
            "A session is free, but this task's start has not returned for over 5 min. The queue \
             goes on when that start returns or Yulius is restarted; Yulius's log may say what it \
             waits for."
        );
        assert_eq!(
            slow_start_reason(SlowStart::Of(12)),
            "A session is free, but the queue has been starting #12 for over 5 min and has not \
             come to this task. The queue goes on when that start returns or Yulius is \
             restarted; Yulius's log may say what it waits for."
        );
        assert_eq!(
            slow_start_reason(SlowStart::Elsewhere),
            "A session is free, but the queue has been starting a task of another project for \
             over 5 min and has not come to this task. The queue goes on when that start returns \
             or Yulius is restarted; Yulius's log may say what it waits for."
        );
    }
}
