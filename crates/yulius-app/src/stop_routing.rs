//! Who repairs a red after-merge gate that stops the merge queue (SPEC-688 GRR-001 to GRR-006,
//! refining ADR-0482): while the queue is stopped, the repair is the breaker's or a person's,
//! never another working task's.
//!
//! Contract, per project and staging tick (`App::route_merge_stop`):
//! - each task the stop attributes a failure to (a breaker) gets one message in its running
//!   session, also when its own work is finished; told once per task and failing revisions,
//!   kept in [`ROUTES_FILE`] beside the database across restarts;
//! - a breaker that cannot repair asks its person with one keyed notice that waits for a
//!   decision: at once when it is parked, ended, archived or gone; after
//!   [`GATE_GRACE_TICKS`] ticks when it is not running yet, paused, waiting for a person or its
//!   session does not take the message; and [`STOPPED_TICKS`] ticks after its turn ended with
//!   no pull request of the repair open, once it was told;
//! - a failure no task is named for asks the project's owner the same way, after the same
//!   grace (the attribution may still be narrowing);
//! - when the stop ends, `App::end_stop_routing` removes every such notice and forgets what
//!   was told, so a later stop is routed afresh.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use yulius_domain::delivery::DeliveryStage;
use yulius_domain::ids::{SandboxId, UserId};
use yulius_domain::merge_queue::MergeStop;
use yulius_domain::notice::{NoticeKey, NoticeTone};
use yulius_domain::notify::NoticeKind;
use yulius_domain::task::{Activity, TaskStatus};

use crate::context::App;
use crate::delivery::delivery_profile;
use crate::error::AppResult;
use crate::model::{AttemptRecord, SandboxRecord, TaskRecord};
use crate::notice_producers::GATE_GRACE_TICKS;
use crate::notices::NewNotice;
use crate::task_message::{Sender, Typed};

/// The file in the data directory that keeps what each project's stop was told.
pub const ROUTES_FILE: &str = "gate-routes.json";
/// The key prefix of the notices this routing posts: nothing else uses it.
pub const STOP_NOTICE_PREFIX: &str = "merge-stop:";
/// Ticks in a row a told breaker is idle with no pull request of its repair open before its
/// person is asked: the turn its message starts begins within seconds, far inside one tick.
pub const STOPPED_TICKS: u32 = 2;

/// What one project's stop was told, as saved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Route {
    /// The breakers told, by task number: the failing revisions each was told of.
    #[serde(default)]
    pub(crate) told: BTreeMap<u32, String>,
}

/// Whom a route goes to: a breaker by its task number, or nobody named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Who {
    Task(u32),
    Unnamed,
}

/// The routing's state: what was told (read from [`ROUTES_FILE`] once, written whole at each
/// change), and for how many ticks in a row a route could not be taken (not kept: a restart
/// starts the grace again).
#[derive(Default)]
pub struct StopRoutes {
    routes: Mutex<Option<BTreeMap<String, Route>>>,
    waited: Mutex<HashMap<(SandboxId, Who), u32>>,
}

/// Whether a breaker can take the repair message now.
enum Breaker {
    /// Its session runs and nothing of a person's holds it.
    Able(TaskRecord, Box<AttemptRecord>),
    /// Not now, but it may by itself: after the grace its person is asked.
    Later(TaskRecord, &'static str),
    /// Only a person changes that (SPEC-612 GF-006): asked at once. No task when it is gone.
    Never(Option<TaskRecord>, &'static str),
}

/// An armed merge the stop holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HeldMerge {
    /// Its task's number.
    pub(crate) task: u32,
    /// Its pull request.
    pub(crate) pull_request: Option<u64>,
}

/// The key of the notice for `who`.
fn notice_key(who: Who) -> NoticeKey {
    match who {
        Who::Task(number) => NoticeKey::lossy(STOP_NOTICE_PREFIX, &format!("task-{number}")),
        Who::Unnamed => NoticeKey::lossy(STOP_NOTICE_PREFIX, "unnamed"),
    }
}

impl App {
    fn with_routes<T>(&self, change: impl FnOnce(&mut BTreeMap<String, Route>) -> T) -> T {
        let mut routes = self
            .stop_routes
            .routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        change(routes.get_or_insert_with(|| {
            std::fs::read(self.config.data_dir.join(ROUTES_FILE))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default()
        }))
    }

    /// Writes [`ROUTES_FILE`] whole and renames it into place; a failure is logged, and what
    /// was told is then told once more after a restart.
    fn save_routes(&self) {
        let routes = self.with_routes(|routes| routes.clone());
        let path = self.config.data_dir.join(ROUTES_FILE);
        let tmp = path.with_extension("json.tmp");
        let written = serde_json::to_vec(&routes)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(&tmp, bytes))
            .and_then(|()| std::fs::rename(&tmp, &path));
        if let Err(err) = written {
            tracing::warn!(error = %err, "the merge stops' routes were not saved");
        }
    }

    /// What `sandbox`'s stop was told, while it is routed.
    pub(crate) fn stop_route(&self, sandbox: &SandboxId) -> Option<Route> {
        self.with_routes(|routes| routes.get(sandbox.as_str()).cloned())
    }

    /// One more tick `who` could not take its route; how many in a row now.
    fn route_waited(&self, sandbox: &SandboxId, who: Who) -> u32 {
        let mut waited = self
            .stop_routes
            .waited
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = waited.entry((sandbox.clone(), who)).or_default();
        *count = count.saturating_add(1);
        *count
    }

    fn route_taken(&self, sandbox: &SandboxId, who: Who) {
        self.stop_routes
            .waited
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(sandbox.clone(), who));
    }

    /// The armed merges `stop` holds in `sandbox` ([`App::held_by_gate`]), in the order they
    /// were armed.
    pub(crate) async fn held_merges(
        &self,
        sandbox: &SandboxRecord,
        stop: &MergeStop,
    ) -> AppResult<Vec<HeldMerge>> {
        let mut held = Vec::new();
        for task in self.deps.store.tasks(&sandbox.id, false).await? {
            // A task without a runtime has no armed merge (a restored one has its runtime).
            if self.existing_runtime(&task.id).is_none()
                || !self.held_by_gate(sandbox, &task, stop).await
            {
                continue;
            }
            let armed_at = self
                .armed_or_deciding(&task.id)
                .map_or(0, |merge| merge.armed_at);
            let pull_request = self
                .deps
                .store
                .delivery(&task.id)
                .await?
                .and_then(|record| record.pr_number);
            held.push((
                (armed_at, task.number),
                HeldMerge {
                    task: task.number,
                    pull_request,
                },
            ));
        }
        held.sort_by_key(|(order, _)| *order);
        Ok(held.into_iter().map(|(_, merge)| merge).collect())
    }

    /// Whether `task`, a breaker by its number, can take the repair message now.
    async fn breaker_state(&self, task: Option<TaskRecord>) -> AppResult<Breaker> {
        let store = &self.deps.store;
        let Some(task) = task else {
            return Ok(Breaker::Never(None, "no longer exists"));
        };
        if task.archived_at.is_some() {
            return Ok(Breaker::Never(Some(task), "is archived"));
        }
        if task.status == TaskStatus::Parked {
            return Ok(Breaker::Never(Some(task), "is parked"));
        }
        if task.status.is_resting() {
            return Ok(Breaker::Never(Some(task), "has ended"));
        }
        if task.status != TaskStatus::Running {
            return Ok(Breaker::Later(task, "is not running yet"));
        }
        if task.activity == Some(Activity::NeedsAttention)
            || store.task_needs_you(&task.id).await?.is_some()
        {
            return Ok(Breaker::Later(task, "waits for a person itself"));
        }
        if self.is_paused(&task).await {
            return Ok(Breaker::Later(task, "is paused"));
        }
        if store.pending_hold(&task.id).await?.is_some() {
            return Ok(Breaker::Later(task, "holds a typed prompt for a decision"));
        }
        match store.live_attempt(&task.id).await? {
            Some(attempt) if self.existing_runtime(&task.id).is_some() => {
                Ok(Breaker::Able(task, Box::new(attempt)))
            }
            _ => Ok(Breaker::Later(task, "has no live session")),
        }
    }

    /// Whether a told breaker's turn ended with no repair on its way (GRR-003): its agent is
    /// idle and nothing wakes it, no pull request of its is open and no merge of its is armed.
    async fn stopped_without_repair(&self, task: &TaskRecord) -> AppResult<bool> {
        if !task.activity.is_some_and(Activity::is_idle)
            || self.agent_goes_on_by_itself(task).await
            || self.merge_is_armed(&task.id)
        {
            return Ok(false);
        }
        let open = self
            .deps
            .store
            .delivery(&task.id)
            .await?
            .is_some_and(|record| record.stage == DeliveryStage::PrOpen);
        Ok(!open)
    }

    /// Types the repair message of `stop` into breaker `task`'s session (GRR-001); whether it
    /// went in. A finished task takes it as the news of its own merged work, as its staging
    /// outcome (SPEC-631): a machine notice is refused there otherwise.
    async fn tell_breaker(
        &self,
        sandbox: &SandboxRecord,
        stop: &MergeStop,
        (task, attempt): (&TaskRecord, &AttemptRecord),
        waiting: &[(u32, Option<u64>)],
    ) -> bool {
        let integration = delivery_profile(sandbox).integration_branch;
        let text = format!(
            "Yulius: {}",
            stop.breaker_message(task.number, &integration, waiting)
        );
        let text = self.redact_for_sandbox(&sandbox.id, &text).await;
        let paste = format!(
            "\x1b[200~{}\x1b[201~",
            crate::task_message::clean_message(&text)
        );
        let finished = matches!(self.accepts_machine_notice(&task.id).await, Ok(false));
        let sender = if finished {
            Sender::YuliusAwaited
        } else {
            Sender::Yulius
        };
        // Its holds are read again right before the paste.
        let admit = async {
            let current = self.deps.store.task(&task.id).await.ok().flatten();
            !self.update_holds_starts()
                && matches!(self.breaker_state(current).await, Ok(Breaker::Able(..)))
        };
        match self
            .type_into_session_if(
                task,
                paste.as_bytes(),
                Typed::Notice(&attempt.id),
                sender,
                Some(admit),
            )
            .await
        {
            Ok(()) => {
                tracing::info!(sandbox = %sandbox.slug, task = task.number, "told the task whose merge turned the gate red to repair it");
                true
            }
            Err(err) => {
                tracing::debug!(sandbox = %sandbox.slug, task = task.number, error = %err, "the gate's repair message waits");
                false
            }
        }
    }

    /// Routes the repair of `stop`, the merge queue's stop in `sandbox` (GRR-001 to GRR-004):
    /// tells each breaker that can take it, asks a person for each that cannot and for a
    /// failure no task is named for; returns how many breakers were told now.
    ///
    /// # Errors
    /// Store failures; the next tick routes again.
    pub(crate) async fn route_merge_stop(
        &self,
        sandbox: &SandboxRecord,
        stop: &MergeStop,
    ) -> AppResult<usize> {
        let store = &self.deps.store;
        let waiting: Vec<(u32, Option<u64>)> = self
            .held_merges(sandbox, stop)
            .await?
            .into_iter()
            .map(|merge| (merge.task, merge.pull_request))
            .collect();
        let breakers = stop.breakers();
        // The stop is routed from now on: its end finds what to remove (GRR-005). A task no
        // longer named is forgotten, so a later attribution tells it again.
        let mut changed = self.with_routes(|routes| {
            let before = routes.get(sandbox.id.as_str()).cloned();
            let route = routes.entry(sandbox.id.as_str().to_owned()).or_default();
            route.told.retain(|number, _| breakers.contains(number));
            before.as_ref() != Some(&*route)
        });
        let mut asked = Vec::new();
        let mut told = 0;
        for number in breakers {
            let who = Who::Task(number);
            let key = stop.breaker_key(number);
            let was_told = self
                .stop_route(&sandbox.id)
                .is_some_and(|route| route.told.get(&number) == Some(&key));
            let task = store.task_by_number(&sandbox.id, number).await?;
            let (task, why, grace) = match self.breaker_state(task).await? {
                Breaker::Never(task, why) => (task, why, 0),
                Breaker::Later(task, why) => (Some(task), why, GATE_GRACE_TICKS),
                Breaker::Able(task, _) if was_told => {
                    if !self.stopped_without_repair(&task).await? {
                        // It works on the repair, or its pull request is on its way.
                        self.route_taken(&sandbox.id, who);
                        continue;
                    }
                    (
                        Some(task),
                        "was told and stopped without a repair",
                        STOPPED_TICKS,
                    )
                }
                Breaker::Able(task, attempt) => {
                    if self
                        .tell_breaker(sandbox, stop, (&task, &*attempt), &waiting)
                        .await
                    {
                        self.with_routes(|routes| {
                            routes
                                .entry(sandbox.id.as_str().to_owned())
                                .or_default()
                                .told
                                .insert(number, key.clone());
                        });
                        self.route_taken(&sandbox.id, who);
                        changed = true;
                        told += 1;
                        continue;
                    }
                    (Some(task), "does not take a message now", GATE_GRACE_TICKS)
                }
            };
            if grace == 0 || self.route_waited(&sandbox.id, who) >= grace {
                asked.push(
                    self.breaker_notice(sandbox, stop, number, task.as_ref(), why, &waiting)
                        .await,
                );
            }
        }
        if stop
            .failures
            .iter()
            .any(|failure| failure.merge_task.is_none())
        {
            if self.route_waited(&sandbox.id, Who::Unnamed) >= GATE_GRACE_TICKS {
                asked.push(self.unnamed_notice(sandbox, stop, &waiting).await);
            }
        } else {
            self.route_taken(&sandbox.id, Who::Unnamed);
        }
        if changed {
            self.save_routes();
        }
        self.sync_stop_notices(sandbox, asked).await?;
        Ok(told)
    }

    /// The person the project is whose: who added it, while they are a person of the instance
    /// and enabled; `None` otherwise, and the notice then goes to the project's people.
    async fn project_owner(&self, sandbox: &SandboxRecord) -> Option<UserId> {
        match self.deps.store.user(&sandbox.created_by).await {
            Ok(Some(user)) if user.disabled_at.is_none() => Some(user.id),
            _ => None,
        }
    }

    /// The request to the person of breaker `number`, which `why` cannot repair now (GRR-003):
    /// its owner's, or the project's owner's when the task is gone.
    async fn breaker_notice(
        &self,
        sandbox: &SandboxRecord,
        stop: &MergeStop,
        number: u32,
        task: Option<&TaskRecord>,
        why: &str,
        waiting: &[(u32, Option<u64>)],
    ) -> NewNotice {
        let integration = delivery_profile(sandbox).integration_branch;
        let to = match task {
            Some(task) => Some(task.owner.clone()),
            None => self.project_owner(sandbox).await,
        };
        let (title, detail) = stop.breaker_request(number, why, &integration, waiting);
        NewNotice {
            to,
            detail: Some(detail),
            link: Some(match task {
                Some(task) => format!("/s/{}/t/{}", sandbox.slug, task.number),
                None => format!("/s/{}/ci", sandbox.slug),
            }),
            decision: true,
            ..NewNotice::new(
                Some(sandbox.id.clone()),
                notice_key(Who::Task(number)),
                NoticeKind::NeedsYou,
                NoticeTone::Warn,
                title,
            )
        }
    }

    /// The request to the project's owner for failures no task is named for (GRR-004).
    async fn unnamed_notice(
        &self,
        sandbox: &SandboxRecord,
        stop: &MergeStop,
        waiting: &[(u32, Option<u64>)],
    ) -> NewNotice {
        let integration = delivery_profile(sandbox).integration_branch;
        let (title, detail) = stop.unnamed_request(&integration, waiting);
        NewNotice {
            to: self.project_owner(sandbox).await,
            detail: Some(detail),
            link: Some(format!("/s/{}/ci", sandbox.slug)),
            decision: true,
            ..NewNotice::new(
                Some(sandbox.id.clone()),
                notice_key(Who::Unnamed),
                NoticeKind::NeedsYou,
                NoticeTone::Warn,
                title,
            )
        }
    }

    /// Posts each of `asked` once (a notice already there for that key and person stays as it
    /// is, whatever changed in its words since), and removes the routing's notices that are no
    /// longer asked: the breaker was told or works again, is no longer named, or a task is
    /// named now.
    async fn sync_stop_notices(
        &self,
        sandbox: &SandboxRecord,
        asked: Vec<NewNotice>,
    ) -> AppResult<()> {
        let stored = self
            .deps
            .store
            .notices_by_prefix(Some(&sandbox.id), STOP_NOTICE_PREFIX, self.now())
            .await?;
        for old in &stored {
            if !asked
                .iter()
                .any(|new| new.key == old.key && new.to == old.user)
            {
                self.remove_notice(Some(&sandbox.id), old.user.as_ref(), &old.key)
                    .await?;
            }
        }
        for new in asked {
            if !stored
                .iter()
                .any(|old| old.key == new.key && old.user == new.to)
            {
                self.post_notice(new).await?;
            }
        }
        Ok(())
    }

    /// The stop of `sandbox` ended, or none is in force (GRR-005): every notice of its routing
    /// is removed and what was told forgotten. Nothing to do for a project that was not routed.
    pub(crate) async fn end_stop_routing(&self, sandbox: &SandboxRecord) {
        if self.stop_route(&sandbox.id).is_none() {
            return;
        }
        if let Err(err) = self.sync_stop_notices(sandbox, Vec::new()).await {
            // Kept routed: the next tick tries again.
            tracing::warn!(sandbox = %sandbox.slug, error = %err, "the merge stop's requests could not be removed");
            return;
        }
        self.with_routes(|routes| routes.remove(sandbox.id.as_str()));
        self.stop_routes
            .waited
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(routed, _), _| routed != &sandbox.id);
        self.save_routes();
        tracing::info!(sandbox = %sandbox.slug, "the merge queue's stop ended: its requests are gone");
    }

    /// Who repairs `sandbox`'s stop, as `merge_queue` says it (GRR-006): the breakers told, and
    /// the people asked with the task each request is about.
    pub(crate) async fn stop_routing_view(
        &self,
        sandbox: &SandboxRecord,
    ) -> AppResult<serde_json::Value> {
        let told: Vec<u32> = self
            .stop_route(&sandbox.id)
            .map(|route| route.told.into_keys().collect())
            .unwrap_or_default();
        let mut asked = Vec::new();
        for notice in self
            .deps
            .store
            .notices_by_prefix(Some(&sandbox.id), STOP_NOTICE_PREFIX, self.now())
            .await?
        {
            let person = match &notice.user {
                Some(user) => Some(self.login_of(user).await),
                None => None,
            };
            asked.push(serde_json::json!({"person": person, "request": notice.title}));
        }
        Ok(serde_json::json!({"told": told, "asked": asked}))
    }
}
