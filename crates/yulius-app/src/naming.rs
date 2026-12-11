//! English task names (SPEC-709, ADR-0491): every new task but a fork is named in the
//! background by the task namer (a headless Claude Code run), whatever language its request is
//! in. The namer's brief is stored beside the request, which is never rewritten; its title
//! replaces the one derived from the request (and that title's branch, while the task has no
//! worktree), never a title a person or the task's creator gave.
//!
//! Creation never waits for the namer. At most [`MAX_NAMINGS`] runs go at once; later namings
//! wait for a run in creation order, at most [`MAX_WAITING_NAMINGS`] of them and each at most the
//! queue bound (`AppConfig::naming_queue_ms`, 15 s): a naming refused at either bound is "no
//! name", as a failed run is (the task keeps its derived title and has no brief).
//!
//! A start waits for a naming that may retitle its task until [`NAMING_WAIT`] after the task's
//! first naming began (a newer naming of a replaced request is followed, not a fresh wait), before
//! it takes the launch lock, so other starts go on meanwhile. Under the lock, before the worktree
//! is created, a naming still running is abandoned: a late namer then sets the title and brief
//! but never the branch, so the branch read there stays the task's. A newer naming of the same
//! task supersedes an older one, which then writes nothing; writes are serialized, so the newest
//! request's brief is the one kept.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;
use yulius_domain::harness::Provider;
use yulius_domain::ids::TaskId;
use yulius_domain::intake::{TaskName, check_name};
use yulius_domain::usage::ModelFamily;

use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::model::TaskRecord;
use crate::ports::store::TaskNaming;
use crate::supervisor::branch_for;

/// How long a start waits for its task's naming, counted from when the task's first naming began:
/// past the namer's own bound (30 s), its reaping and a short wait for a run.
pub const NAMING_WAIT: Duration = Duration::from_secs(45);
/// Namer runs at once (each one `claude -p` process), as many as split proposals.
pub const MAX_NAMINGS: usize = 2;
/// Namings that may wait for a run; a naming past them is "no name".
pub const MAX_WAITING_NAMINGS: usize = 8;

/// The namings of this process, by task.
pub struct Namings {
    slots: Mutex<HashMap<TaskId, Arc<Slot>>>,
    /// Bounds the headless runs; a naming waits for a permit.
    permits: Arc<tokio::sync::Semaphore>,
    /// Namings waiting for a permit (at most [`MAX_WAITING_NAMINGS`]).
    waiting: AtomicUsize,
    /// Serializes the namers' check-and-write, so a superseded naming never writes after a newer one.
    writes: tokio::sync::Mutex<()>,
}

impl Default for Namings {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            permits: Arc::new(tokio::sync::Semaphore::new(MAX_NAMINGS)),
            waiting: AtomicUsize::new(0),
            writes: tokio::sync::Mutex::new(()),
        }
    }
}

struct Slot {
    /// The title derived from the request, which this naming may replace; `None` for a brief only.
    derived_title: Option<String>,
    /// When the task's first naming still running began: a start's wait counts from it.
    since: Instant,
    /// `true` once the naming ended (applied, failed, superseded or abandoned).
    done: tokio::sync::watch::Sender<bool>,
    /// Held while the namer writes; a start that stopped waiting sets it, so the branch stays.
    abandoned: tokio::sync::Mutex<bool>,
}

impl Namings {
    fn slot(&self, task: &TaskId) -> Option<Arc<Slot>> {
        self.slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(task)
            .cloned()
    }

    /// Registers a naming of `task`, superseding a running one: a title that one could still
    /// replace stays replaceable by this one, and a start's wait still counts from its beginning.
    fn insert(&self, task: &TaskId, derived_title: Option<String>) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let older = slots.get(task).cloned();
        let slot = Arc::new(Slot {
            derived_title: derived_title
                .or_else(|| older.as_ref().and_then(|older| older.derived_title.clone())),
            since: older
                .as_ref()
                .map_or_else(Instant::now, |older| older.since),
            done: tokio::sync::watch::channel(false).0,
            abandoned: tokio::sync::Mutex::new(false),
        });
        if let Some(older) = slots.insert(task.clone(), Arc::clone(&slot)) {
            older.done.send_replace(true);
        }
        slot
    }

    /// Ends a running naming of `task` without a newer one (its request changed, but this naming
    /// was refused).
    fn supersede(&self, task: &TaskId) {
        if let Some(older) = self
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(task)
        {
            older.done.send_replace(true);
        }
    }

    fn is_current(&self, task: &TaskId, slot: &Arc<Slot>) -> bool {
        self.slot(task)
            .is_some_and(|current| Arc::ptr_eq(&current, slot))
    }

    /// Removes `slot` if it is still the task's, never a newer one.
    fn remove(&self, task: &TaskId, slot: &Arc<Slot>) {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if slots
            .get(task)
            .is_some_and(|current| Arc::ptr_eq(current, slot))
        {
            slots.remove(task);
        }
    }

    /// Takes a place in the line for a run, `false` when [`MAX_WAITING_NAMINGS`] already wait.
    fn queue(&self) -> bool {
        self.waiting
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |waiting| {
                (waiting < MAX_WAITING_NAMINGS).then_some(waiting + 1)
            })
            .is_ok()
    }

    fn unqueue(&self) {
        self.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Ends a naming however its task ends, a panic too: marks it done, lets its slot go (never a
/// newer one) and reaches [`crate::race::Point::NamingEnded`].
struct Ending {
    app: Arc<App>,
    id: TaskId,
    slot: Arc<Slot>,
}

impl Drop for Ending {
    fn drop(&mut self) {
        // Gone from the map before it reads as done, so a waiter that wakes finds the next one.
        if let Some(services) = self.app.intake.get() {
            services.namings.remove(&self.id, &self.slot);
        }
        self.slot.done.send_replace(true);
        crate::race::reached(
            crate::race::Point::NamingEnded,
            std::path::Path::new(self.id.as_str()),
        );
    }
}

impl App {
    /// Starts naming a task in the background (SPEC-709 ENG-002, ENG-007) when a namer is
    /// configured: `derived` says its title was derived from the request, so the English title
    /// may replace it. The slot is registered before this returns, so a start that follows waits
    /// for it; with [`MAX_WAITING_NAMINGS`] already waiting, the task is not named (and an older
    /// naming of its earlier request ends unwritten).
    pub(crate) fn begin_naming(self: &Arc<Self>, task: &TaskRecord, derived: bool) {
        let Some(services) = self.intake.get() else {
            return;
        };
        let Some(namer) = services.namer.clone() else {
            return;
        };
        let request = yulius_domain::request::Request::parse(&task.prompt).text;
        if request.trim().is_empty() {
            return;
        }
        if !services.namings.queue() {
            services.namings.supersede(&task.id);
            tracing::info!(task = %task.id, "too many namings wait: the task keeps its title");
            return;
        }
        let slot = services
            .namings
            .insert(&task.id, derived.then(|| task.title.clone()));
        let permits = Arc::clone(&services.namings.permits);
        let queue_bound = Duration::from_millis(self.config.naming_queue_ms);
        let ending = Ending {
            app: Arc::clone(self),
            id: task.id.clone(),
            slot: Arc::clone(&slot),
        };
        let number = task.number;
        tokio::spawn(async move {
            let app = Arc::clone(&ending.app);
            let id = ending.id.clone();
            let permit = tokio::time::timeout(queue_bound, permits.acquire_owned()).await;
            if let Some(services) = app.intake.get() {
                services.namings.unqueue();
            }
            let name = match permit {
                // A superseded naming does not run at all.
                Ok(Ok(_permit)) if !*slot.done.borrow() => {
                    app.ask_name(namer.as_ref(), &request).await
                }
                Ok(_) => None,
                Err(_) => {
                    tracing::info!(task = %id, "no namer run came in time: the task keeps its title");
                    None
                }
            };
            let mut wrote = false;
            if let (Some(name), Some(services)) = (name, app.intake.get()) {
                let _writing = services.namings.writes.lock().await;
                let abandoned = slot.abandoned.lock().await;
                if services.namings.is_current(&id, &slot) {
                    let naming = TaskNaming {
                        derived_title: slot.derived_title.clone(),
                        branch: (!*abandoned).then(|| branch_for(number, &name.title)),
                        title: name.title,
                        brief: name.brief,
                    };
                    match app
                        .deps
                        .store
                        .apply_task_naming(&id, &naming, app.now())
                        .await
                    {
                        Ok(_) => wrote = true,
                        Err(err) => {
                            tracing::warn!(task = %id, error = %err, "storing the task's English name failed");
                        }
                    }
                }
            }
            // Announced once the locks are free, so a launch under its lock never waits for it.
            if wrote {
                app.publish_task(&id).await;
            }
            drop(ending);
        });
    }

    /// The namer's checked answer for `request` on a Claude subscription of the pool; `None`
    /// for no subscription, a failed run or an unusable answer (the task keeps its title).
    async fn ask_name(
        &self,
        namer: &dyn crate::ports::intake::TaskNamer,
        request: &str,
    ) -> Option<TaskName> {
        let credential = match self
            .pool_account(Provider::Anthropic, ModelFamily::Any)
            .await
        {
            Ok(account) => self.open_credential(&account),
            Err(err) => Err(err),
        };
        let credential = match credential {
            Ok(credential) => credential,
            Err(err) => {
                tracing::info!(error = %err, "no Claude subscription names the task");
                return None;
            }
        };
        match namer.name(&credential, request).await {
            Ok((title, brief)) => {
                let checked = check_name(&title, &brief);
                if checked.is_none() {
                    tracing::info!("the task namer's answer was not usable");
                }
                checked
            }
            Err(failure) => {
                tracing::info!(%failure, "the task namer gave no name");
                None
            }
        }
    }

    /// Waits for the naming that may retitle `task` (ENG-003), following a newer one of a
    /// replaced request, until `wait` after the task's first naming began. A start calls it
    /// before the launch lock; a naming that only briefs is not waited for.
    pub async fn wait_for_naming(&self, task: &TaskId, wait: Duration) {
        while let Some(slot) = self
            .intake
            .get()
            .and_then(|services| services.namings.slot(task))
            .filter(|slot| slot.derived_title.is_some())
        {
            if !wait_done(&slot, slot.since + wait).await {
                tracing::info!(task = %task, "the start stopped waiting for the task's name");
                return;
            }
        }
    }

    /// Waits, at most `wait` from now, for every running naming of `task`, one that only briefs
    /// too.
    pub async fn wait_for_any_naming(&self, task: &TaskId, wait: Duration) {
        let deadline = Instant::now() + wait;
        while let Some(slot) = self
            .intake
            .get()
            .and_then(|services| services.namings.slot(task))
        {
            if !wait_done(&slot, deadline).await {
                return;
            }
        }
    }

    /// The task as it stands now, its naming abandoned if it still runs: a late namer no longer
    /// moves the branch read here (ENG-003). The launch calls it, under the launch lock, before
    /// it names the worktree's branch.
    ///
    /// # Errors
    /// Store failures; `NotFound` for a task deleted meanwhile.
    pub async fn after_naming(&self, task: &TaskId) -> AppResult<TaskRecord> {
        // No namer is between its check and its write (a superseded one too) while this reads.
        let _writing = match self.intake.get() {
            Some(services) => Some(services.namings.writes.lock().await),
            None => None,
        };
        if let Some(slot) = self
            .intake
            .get()
            .and_then(|services| services.namings.slot(task))
        {
            let mut abandoned = slot.abandoned.lock().await;
            if !*slot.done.borrow() {
                *abandoned = true;
                if slot.derived_title.is_some() {
                    tracing::info!(task = %task, "the launch names the branch before the task's name came");
                }
            }
        }
        self.deps.store.task(task).await?.ok_or(AppError::NotFound)
    }
}

/// Whether `slot`'s naming ended by `deadline`.
async fn wait_done(slot: &Slot, deadline: Instant) -> bool {
    let mut done = slot.done.subscribe();
    tokio::time::timeout_at(deadline, done.wait_for(|done| *done))
        .await
        .is_ok()
}
