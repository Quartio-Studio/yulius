//! Who repairs a red after-merge gate that stops the merge queue (SPEC-688 GRR-001 to GRR-006,
//! refining ADR-0482): while the queue is stopped, the repair is the breaker's or a person's,
//! never another working task's.
//!
//! Contract, per project and staging tick (`App::route_merge_stop`):
//! - each task the stop attributes a failure to (a breaker) gets one message in its running
//!   session, also when its own work is finished; told once per task and failing revisions,
//!   kept in [`ROUTES_FILE`] beside the database across restarts. When a red verdict judges a
//!   repair of its (what it landed since), it is told that the gate is still red; a verdict
//!   that judged nothing of its says nothing again;
//! - a breaker that cannot repair asks its person with one keyed notice that waits for a
//!   decision: at once when it is parked, ended, archived or gone; after
//!   [`GATE_GRACE_TICKS`] ticks when it is not running yet, paused, waiting for a person or its
//!   session does not take the message; and, once it was told, when its turn ended with
//!   nothing of the repair on its way: after [`STOPPED_TICKS`] ticks, after [`BUSY_TICKS`]
//!   when it left background work running, and after [`GATE_GRACE_TICKS`] when a repair of
//!   its merged and no gate run judges it;
//! - a failure no task is named for asks the project's owner the same way, after
//!   [`GATE_GRACE_TICKS`] ticks;
//! - a gate run of the branch that is queued or running decides first: while one is, a repair
//!   that merged is being judged and an attribution narrowed, and the ticks of a told breaker
//!   and of an unnamed failure are not counted;
//! - a request stays as it was posted while its cause holds, also when its ticks are counted
//!   anew after a restart, and is removed when the cause ends;
//! - when the stop ends, `App::end_stop_routing` removes every such notice and forgets what
//!   was told, so a later stop is routed afresh. A stop that cannot be read changes nothing.

use std::collections::{BTreeMap, HashMap, HashSet};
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
/// Those ticks for a told breaker that left background work running (shells, a `yulius wait`)
/// with no pull request of its repair open: the work may be the repair's tests, so it gets an
/// hour, as a background agent is waited for (SPEC-079 BGW-004), and no longer.
pub const BUSY_TICKS: u32 = 60;

/// What a breaker was told, as saved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Told {
    /// The failing revisions it was told of ([`MergeStop::breaker_key`]).
    pub(crate) key: String,
    /// What it had landed then ([`Landed::id`]): a later landing is its repair, which the gate
    /// judges next.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) landed: Option<String>,
    /// The later landing a red verdict judged, while the breaker could not be told so (it had
    /// ended): kept, so that an older verdict read later does not take it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) judged: Option<String>,
}

impl Told {
    /// This record as it is kept now, when it was written while the key still held the red
    /// run (`<revisions>@<run>`, #1870) and `landed` the landed revision of the pull request
    /// its delivery was at: the same failures, told already. `now` is what the breaker has
    /// landed now, `at_open` that its delivery is at a pull request that has not merged.
    fn of_now(self, now: Option<&Landed>, at_open: bool) -> Self {
        let Some((revisions, _)) = self.key.split_once('@') else {
            return self;
        };
        // The landing it was told with, named as landings are now: the one of that revision
        // if it is still its newest; and, for a record without one (its pull request was open
        // then) while that pull request is still open, the newest it has.
        let same = now.is_some_and(|now| match &self.landed {
            Some(_) => now.sha == self.landed,
            None => at_open,
        });
        Self {
            key: revisions.to_owned(),
            landed: if same {
                now.map(|now| now.id.clone())
            } else {
                self.landed
            },
            judged: None,
        }
    }
}

/// What a breaker has landed: its newest merge into the integration branch.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Landed {
    /// Its name in what was told: the pull request (`#N`), or the revision of a landing
    /// recorded without one. The same before and after the landed revision is confirmed.
    id: String,
    /// The landed revision, once it is recorded.
    sha: Option<String>,
}

/// What one project's stop was told, as saved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Route {
    /// The breakers told, by task number.
    #[serde(default)]
    pub(crate) told: BTreeMap<u32, Told>,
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
    /// The projects whose requests were looked for once since this start, routed or not: a
    /// route that was not saved before a restart leaves its requests behind.
    swept: Mutex<HashSet<SandboxId>>,
}

/// What a told breaker does about the repair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopped {
    /// It works, a pull request of its is open or a merge of its is armed.
    No,
    /// A pull request of its landed since it was told: its repair, which the gate judges next,
    /// whatever became of the task since.
    Merged,
    /// Nothing of the repair is on its way, and background work it left is still running.
    Busy,
    /// Nothing of the repair is on its way.
    Idle,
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

/// Whether landing `now` is a later one than `told`, what a breaker was told with: another
/// one, and not an earlier pull request. A merge told while its landed revision was not
/// confirmed can drop behind the newest recorded landing again (its task opened its next pull
/// request first), and that older landing is no repair.
fn is_later(now: &str, told: Option<&str>) -> bool {
    let pull = |id: &str| id.strip_prefix('#').and_then(|n| n.parse::<u64>().ok());
    match (pull(now), told.and_then(pull)) {
        (Some(now), Some(told)) => now > told,
        _ => Some(now) != told,
    }
}

/// Whether a told breaker's person is asked, and after how many ticks in a row (GRR-003):
/// `None` while nobody is. `awaited` says a gate run of the branch is queued or running, whose
/// verdict decides first; `was_asked` that the request is posted already, and stays while its
/// cause holds.
fn told_route(stopped: Stopped, awaited: bool, was_asked: bool) -> Option<(&'static str, u32)> {
    match stopped {
        // It works on the repair, or its pull request is on its way.
        Stopped::No => None,
        // Its repair is being judged.
        Stopped::Merged if awaited => None,
        Stopped::Merged => Some((
            "merged a repair, and no verdict of the gate on it is known",
            GATE_GRACE_TICKS,
        )),
        // The verdict on its way may end the stop: nobody is asked before it.
        Stopped::Busy | Stopped::Idle if awaited && !was_asked => None,
        Stopped::Busy => Some((
            "was told and left background work running with no repair on its way",
            BUSY_TICKS,
        )),
        Stopped::Idle => Some(("was told and stopped without a repair", STOPPED_TICKS)),
    }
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
            let path = self.config.data_dir.join(ROUTES_FILE);
            let read = std::fs::read(&path)
                .map_err(|err| (err.kind() != std::io::ErrorKind::NotFound).then_some(err.to_string()))
                .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|err| Some(err.to_string())));
            match read {
                Ok(routes) => routes,
                // No file: nothing was routed.
                Err(None) => BTreeMap::new(),
                Err(Some(err)) => {
                    tracing::warn!(error = %err, file = %path.display(), "the merge stops' routes could not be read: each breaker is told once more");
                    BTreeMap::new()
                }
            }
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
        if store.task_needs_you(&task.id).await?.is_some() {
            return Ok(Breaker::Later(task, "waits for a person itself"));
        }
        if task.activity == Some(Activity::NeedsAttention) {
            // The flag Yulius set when a person's text held one of its messages is no wait of
            // the task's own: once the box is empty the message is typed, as the pull request
            // watch retries its news (SPEC-480 DRF-007).
            let own_flag = matches!(
                store.task_attention(&task.id).await?,
                Some((reason, _)) if crate::task_message::draft_flag(&reason)
            );
            if !own_flag {
                return Ok(Breaker::Later(task, "waits for a person itself"));
            }
            if !self.held_draft_box_cleared(&task) {
                return Ok(Breaker::Later(
                    task,
                    "has its person's unsent text in its prompt box",
                ));
            }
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

    /// What `task` has landed: the newest of its landings, whatever pull request its delivery
    /// is at since (its next one may be open already). A merge its delivery shows and no
    /// landing confirms yet is the newest, without a revision so far.
    async fn landed_of(&self, task: &TaskRecord) -> AppResult<Option<Landed>> {
        let store = &self.deps.store;
        let newest = store.latest_landing(&task.id).await?;
        let unconfirmed = store.delivery(&task.id).await?.filter(|record| {
            !matches!(record.stage, DeliveryStage::None | DeliveryStage::PrOpen)
                && !newest
                    .as_ref()
                    .is_some_and(|(pull, _)| *pull == record.pr_number)
        });
        Ok(match (unconfirmed, newest) {
            (Some(record), _) => Some(Landed {
                id: record
                    .pr_number
                    .map_or_else(|| "merged".to_owned(), |pull| format!("#{pull}")),
                sha: None,
            }),
            (None, Some((pull, sha))) => Some(Landed {
                id: pull.map_or_else(|| sha.clone(), |pull| format!("#{pull}")),
                sha: Some(sha),
            }),
            (None, None) => None,
        })
    }

    /// What a told breaker that landed nothing since does about the repair now (GRR-003):
    /// whether its turn ended with nothing of it on its way.
    async fn told_breaker_stopped(&self, task: &TaskRecord) -> AppResult<Stopped> {
        if !task.activity.is_some_and(Activity::is_idle) || self.merge_is_armed(&task.id) {
            return Ok(Stopped::No);
        }
        let open = self
            .deps
            .store
            .delivery(&task.id)
            .await?
            .is_some_and(|record| record.stage == DeliveryStage::PrOpen);
        if open {
            return Ok(Stopped::No);
        }
        Ok(if self.agent_goes_on_by_itself(task).await {
            Stopped::Busy
        } else {
            Stopped::Idle
        })
    }

    /// Whether the red verdict `stop` reads now judged the repair `landed`: its run's revision
    /// is the one the repair landed as, or a later one. `None` while that cannot be told (the
    /// landed revision is not confirmed yet, the run's record or the revision is not at hand):
    /// asked again at the next tick.
    async fn repair_judged(
        &self,
        sandbox: &SandboxRecord,
        stop: &MergeStop,
        landed: &Landed,
    ) -> AppResult<Option<bool>> {
        let store = &self.deps.store;
        let Some(revision) = &landed.sha else {
            return Ok(None);
        };
        let run = match store.ci_run(&stop.run).await? {
            Some(run) => Some(run),
            None => store.archived_gate_run(&sandbox.id, &stop.run).await?,
        };
        let Some(run) = run else {
            return Ok(None);
        };
        Ok(self
            .deps
            .git
            .is_ancestor(&self.sandbox_repo(&sandbox.id), revision, &run.sha)
            .await
            .ok())
    }

    /// Keeps what breaker `number` of `sandbox` was told, at once: a restart must not tell it
    /// again because a later step of the tick failed.
    fn keep_told(&self, sandbox: &SandboxId, number: u32, told: Told) {
        self.with_routes(|routes| {
            routes
                .entry(sandbox.as_str().to_owned())
                .or_default()
                .told
                .insert(number, told);
        });
        self.save_routes();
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
        again: bool,
    ) -> bool {
        let integration = delivery_profile(sandbox).integration_branch;
        let text = format!(
            "Yulius: {}",
            stop.breaker_message(task.number, &integration, waiting, again)
        );
        let text = self.redact_for_sandbox(&sandbox.id, &text).await;
        let paste = format!(
            "\x1b[200~{}\x1b[201~",
            crate::task_message::clean_message(&text)
        );
        // A task waiting for its provider hears it after its wake (SPEC-712 PWT-004).
        if self.provider_waiting(&task.id) {
            return false;
        }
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
        // A verdict on its way decides first: a repair that merged is being judged, an
        // attribution narrowed. No tick of a told breaker or an unnamed failure counts then.
        let awaited = self.gate_verdict_awaited(sandbox).await?;
        // The requests posted so far: one whose cause still holds stays as it is, also when
        // its ticks are counted anew after a restart (GRR-003).
        let posted: Vec<NoticeKey> = store
            .notices_by_prefix(Some(&sandbox.id), STOP_NOTICE_PREFIX, self.now())
            .await?
            .into_iter()
            .map(|notice| notice.key)
            .collect();
        // The stop is routed from now on: its end finds what to remove (GRR-005). A task no
        // longer named is forgotten, so a later attribution tells it again.
        let changed = self.with_routes(|routes| {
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
            let before = self
                .stop_route(&sandbox.id)
                .and_then(|route| route.told.get(&number).cloned());
            let was_asked = posted.contains(&notice_key(who));
            let task = store.task_by_number(&sandbox.id, number).await?;
            let landed = match &task {
                Some(task) => self.landed_of(task).await?,
                None => None,
            };
            let landed_id = landed.as_ref().map(|landed| landed.id.clone());
            // A record of the first form is read as what it says, and kept as of now.
            let before = match (before, &task) {
                (Some(was), Some(task)) if was.key.contains('@') => {
                    let at_open = store
                        .delivery(&task.id)
                        .await?
                        .is_some_and(|record| record.stage == DeliveryStage::PrOpen);
                    let now = was.of_now(landed.as_ref(), at_open);
                    self.keep_told(&sandbox.id, number, now.clone());
                    Some(now)
                }
                (before, _) => before,
            };
            // What it was told of these failures, and its repair: what it landed since.
            let told_of = before.as_ref().filter(|was| was.key == key);
            let repair = told_of.and_then(|was| {
                landed
                    .as_ref()
                    .filter(|landed| is_later(&landed.id, was.landed.as_deref()))
            });
            // Whether the red verdict the stop reads now judged that repair. Asked at each
            // tick, of the stop as it is: a verdict of another task's revision, an older one
            // or a narrowing run says nothing of it. Once it was judged it stays judged, also
            // for a breaker that could not be told so.
            let mut judged = false;
            if let (Some(was), Some(repair)) = (told_of, repair) {
                judged = was.judged.as_ref() == Some(&repair.id);
                if !judged && self.repair_judged(sandbox, stop, repair).await? == Some(true) {
                    judged = true;
                    self.keep_told(
                        &sandbox.id,
                        number,
                        Told {
                            judged: Some(repair.id.clone()),
                            ..was.clone()
                        },
                    );
                }
            }
            let repaired = repair.is_some();
            // Told for the first time, or that its repair left the gate red.
            let tell = told_of.is_none() || judged;
            let (task, why, grace) = if repaired && !judged {
                // Its repair merged and no verdict judged it yet, whatever became of the task
                // (parked, closed): the gate judges it next.
                let Some((why, grace)) = told_route(Stopped::Merged, awaited, was_asked) else {
                    self.route_taken(&sandbox.id, who);
                    continue;
                };
                (task, why, grace)
            } else {
                match self.breaker_state(task).await? {
                    Breaker::Never(task, why) => (task, why, 0),
                    Breaker::Later(task, why) => (Some(task), why, GATE_GRACE_TICKS),
                    Breaker::Able(task, attempt) if tell => {
                        // Told of an earlier verdict of this stop: the gate is still red.
                        let again = before.is_some();
                        if self
                            .tell_breaker(sandbox, stop, (&task, &*attempt), &waiting, again)
                            .await
                        {
                            self.keep_told(
                                &sandbox.id,
                                number,
                                Told {
                                    key: key.clone(),
                                    landed: landed_id,
                                    judged: None,
                                },
                            );
                            self.route_taken(&sandbox.id, who);
                            told += 1;
                            continue;
                        }
                        (Some(task), "does not take a message now", GATE_GRACE_TICKS)
                    }
                    Breaker::Able(task, _) => {
                        let stopped = self.told_breaker_stopped(&task).await?;
                        let Some((why, grace)) = told_route(stopped, awaited, was_asked) else {
                            self.route_taken(&sandbox.id, who);
                            continue;
                        };
                        (Some(task), why, grace)
                    }
                }
            };
            if grace == 0 || was_asked || self.route_waited(&sandbox.id, who) >= grace {
                asked.push(
                    self.breaker_notice(sandbox, stop, number, task.as_ref(), why, &waiting)
                        .await,
                );
            }
        }
        let who = Who::Unnamed;
        if stop
            .failures
            .iter()
            .any(|failure| failure.merge_task.is_none())
        {
            if posted.contains(&notice_key(who)) {
                asked.push(self.unnamed_notice(sandbox, stop, &waiting).await);
            } else if awaited {
                // Its attribution may be narrowing: the run's verdict decides (GRR-004).
                self.route_taken(&sandbox.id, who);
            } else if self.route_waited(&sandbox.id, who) >= GATE_GRACE_TICKS {
                asked.push(self.unnamed_notice(sandbox, stop, &waiting).await);
            }
        } else {
            self.route_taken(&sandbox.id, who);
        }
        if changed {
            self.save_routes();
        }
        self.sync_stop_notices(sandbox, asked).await?;
        Ok(told)
    }

    /// `user`, while they are a person of the instance and enabled.
    async fn enabled(&self, user: &UserId) -> Option<UserId> {
        match self.deps.store.user(user).await {
            Ok(Some(user)) if user.disabled_at.is_none() => Some(user.id),
            _ => None,
        }
    }

    /// The person the project is whose: who added it, while they are a person of the instance
    /// and enabled; `None` otherwise, and the notice then goes to the project's people.
    async fn project_owner(&self, sandbox: &SandboxRecord) -> Option<UserId> {
        self.enabled(&sandbox.created_by).await
    }

    /// The request to the person of breaker `number`, which `why` cannot repair now (GRR-003):
    /// its owner's, or the project's owner's when the task is gone or its owner disabled.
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
        let owner = match task {
            Some(task) => self.enabled(&task.owner).await,
            None => None,
        };
        let to = match owner {
            Some(owner) => Some(owner),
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
    /// is removed and what was told forgotten. A project that is not routed is looked at once
    /// per start: a route that was not saved before a restart leaves its requests behind, and
    /// they never expire.
    pub(crate) async fn end_stop_routing(&self, sandbox: &SandboxRecord) {
        let routed = self.stop_route(&sandbox.id).is_some();
        let swept = |change: &dyn Fn(&mut HashSet<SandboxId>) -> bool| {
            change(
                &mut self
                    .stop_routes
                    .swept
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
        };
        let first_look = swept(&|swept| swept.insert(sandbox.id.clone()));
        if !routed && !first_look {
            return;
        }
        if let Err(err) = self.sync_stop_notices(sandbox, Vec::new()).await {
            // Kept routed, and looked at again: the next tick tries again.
            tracing::warn!(sandbox = %sandbox.slug, error = %err, "the merge stop's requests could not be removed");
            swept(&|swept| swept.remove(&sandbox.id));
            return;
        }
        if !routed {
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
    /// the people asked, each with the task the request is about (none for a failure no task
    /// is named for).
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
            let task = notice
                .key
                .as_str()
                .strip_prefix(STOP_NOTICE_PREFIX)
                .and_then(|rest| rest.strip_prefix("task-"))
                .and_then(|number| number.parse::<u32>().ok());
            asked
                .push(serde_json::json!({"person": person, "task": task, "request": notice.title}));
        }
        Ok(serde_json::json!({"told": told, "asked": asked}))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BUSY_TICKS, GATE_GRACE_TICKS, Landed, STOPPED_TICKS, Stopped, Told, is_later, told_route,
    };

    /// SPEC-688 GRR-001 (reviews of #1873): a repair is a later landing than the one a breaker
    /// was told with, never an earlier pull request; and a record of the first form (the run
    /// in its key, the landed revision beside it) reads as told with the landing it names, or,
    /// without one, with the newest while its pull request is still open.
    #[test]
    fn a_repair_is_a_later_landing_and_a_first_form_record_reads_as_told() {
        assert!(is_later("#10", Some("#9")));
        assert!(!is_later("#9", Some("#10")), "an earlier pull request");
        assert!(!is_later("#9", Some("#9")));
        assert!(is_later("#9", None), "told before anything landed");
        assert!(
            is_later("#10", Some("0123abcd")),
            "told with a bare revision"
        );
        assert!(!is_later("0123abcd", Some("0123abcd")));

        let now = Landed {
            id: "#9".into(),
            sha: Some("aaaa".into()),
        };
        let first = |landed: Option<&str>| Told {
            key: "rev1,rev2@ci_7".into(),
            landed: landed.map(str::to_owned),
            judged: None,
        };
        let told = |landed: Option<&str>| Told {
            key: "rev1,rev2".into(),
            landed: landed.map(str::to_owned),
            judged: None,
        };
        assert_eq!(
            first(Some("aaaa")).of_now(Some(&now), false),
            told(Some("#9"))
        );
        assert_eq!(
            first(Some("bbbb")).of_now(Some(&now), false),
            told(Some("bbbb")),
            "it landed something since: its repair"
        );
        assert_eq!(first(None).of_now(Some(&now), true), told(Some("#9")));
        assert_eq!(
            first(None).of_now(Some(&now), false),
            told(None),
            "its pull request merged since: its repair"
        );
        assert_eq!(first(None).of_now(None, true), told(None));
        let kept = told(Some("#9"));
        assert_eq!(
            kept.clone().of_now(Some(&now), true),
            kept,
            "of now already"
        );
    }

    /// SPEC-688 GRR-003 (review round 1 of slice 2): a told breaker's person is asked only when
    /// nothing of the repair is on its way, and a gate run on its way decides first. A repair
    /// that merged is being judged while a run is queued or running, and asks after the grace
    /// only when none judges it; background work the breaker left gets an hour; a request
    /// already posted stays when a run starts, except the one a run's start answers.
    #[test]
    fn a_told_breaker_asks_only_with_nothing_on_its_way() {
        for (awaited, was_asked) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(told_route(Stopped::No, awaited, was_asked), None);
        }
        for was_asked in [false, true] {
            assert_eq!(
                told_route(Stopped::Merged, true, was_asked),
                None,
                "its repair is being judged"
            );
            assert_eq!(
                told_route(Stopped::Merged, false, was_asked),
                Some((
                    "merged a repair, and no verdict of the gate on it is known",
                    GATE_GRACE_TICKS
                ))
            );
        }
        let idle = Some(("was told and stopped without a repair", STOPPED_TICKS));
        let busy = Some((
            "was told and left background work running with no repair on its way",
            BUSY_TICKS,
        ));
        assert_eq!(told_route(Stopped::Idle, false, false), idle);
        assert_eq!(told_route(Stopped::Busy, false, false), busy);
        assert_eq!(
            told_route(Stopped::Idle, true, false),
            None,
            "a verdict comes"
        );
        assert_eq!(
            told_route(Stopped::Busy, true, false),
            None,
            "a verdict comes"
        );
        assert_eq!(
            told_route(Stopped::Idle, true, true),
            idle,
            "asked: it stays"
        );
        assert_eq!(
            told_route(Stopped::Busy, true, true),
            busy,
            "asked: it stays"
        );
        const { assert!(STOPPED_TICKS < GATE_GRACE_TICKS && GATE_GRACE_TICKS < BUSY_TICKS) };
    }
}
