//! Supertasks (SPEC-071, ADR-0054): a task that waits for the running work of its project, then
//! runs alone while every other task of the project waits for it.
//!
//! The rule is applied where every run starts ([`App::start_run`]): a task it holds stays (or
//! becomes) `queued`, and the queue offers it a slot again on its next pass. Live runs are never
//! touched. A supertask is **pending** from the moment it waits to start until it is Done or its
//! run ended; a task is **working** while it has a live run and is not Done (SES-101).
//!
//! A held task says why it waits ([`hold_reason`], SPEC-689): each task that holds it by number,
//! with what that task is doing, and what ends the hold. The rule itself is as SPEC-071 made it.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use yulius_domain::ids::TaskId;
use yulius_domain::task::{Activity, TaskStatus};

use crate::context::App;
use crate::error::AppResult;
use crate::model::TaskRecord;
use crate::parking::Unheld;

/// One other task of the project, as the rule sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Member {
    /// Task number.
    pub number: u32,
    /// Whether it is a supertask.
    pub supertask: bool,
    /// A supertask that waits to start or runs and is not Done.
    pub pending: bool,
    /// A live run that is not Done.
    pub working: bool,
}

/// The task numbers that keep a task from starting a run now, ascending; empty when nothing
/// holds it. Any task waits for the project's pending supertasks — a supertask only for those
/// with a lower number — and a supertask also waits for every working task (SUP-002, SUP-003).
/// `others` excludes the task itself.
pub(crate) fn holders(number: u32, supertask: bool, others: &[Member]) -> Vec<u32> {
    let mut found: Vec<u32> = others
        .iter()
        .filter(|m| {
            let first = m.supertask && m.pending && (!supertask || m.number < number);
            first || (supertask && m.working)
        })
        .map(|m| m.number)
        .collect();
    found.sort_unstable();
    found.dedup();
    found
}

/// The order in which the queue offers free slots (SUP-004): supertasks first, then the rest,
/// each in the queue's own order.
pub(crate) fn start_order(mut queued: Vec<TaskRecord>) -> Vec<TaskRecord> {
    queued.sort_by_key(|task| !task.supertask);
    queued
}

/// Statuses in which a supertask is pending (unless it is Done); a stopping one until its
/// process is reaped.
fn waits_or_runs(status: TaskStatus) -> bool {
    matches!(
        status,
        TaskStatus::Queued
            | TaskStatus::Starting
            | TaskStatus::Running
            | TaskStatus::Switching
            | TaskStatus::WaitingCapacity
            | TaskStatus::Stopping
    )
}

/// What a holder is doing, before names (SPEC-689 QWT-002).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Doing {
    Working,
    Starting,
    Stopping,
    Moving,
    WaitsCapacity,
    NeedsPerson,
    WaitsPerson,
    Paused,
    Queued,
}

/// What a holder in `status` whose agent is in `activity` is doing: `paused` by a person,
/// `goes_on` when something of its ended turn still does. A session whose turn ended with
/// nothing going on waits for its person, paused or not: that is what it says.
fn doing(status: TaskStatus, activity: Option<Activity>, paused: bool, goes_on: bool) -> Doing {
    match status {
        TaskStatus::Queued => Doing::Queued,
        TaskStatus::Starting => Doing::Starting,
        TaskStatus::Stopping => Doing::Stopping,
        TaskStatus::Switching => Doing::Moving,
        TaskStatus::WaitingCapacity => Doing::WaitsCapacity,
        _ => match activity {
            Some(activity) if activity.is_idle() && !goes_on => Doing::WaitsPerson,
            _ if paused => Doing::Paused,
            Some(Activity::NeedsAttention) => Doing::NeedsPerson,
            _ => Doing::Working,
        },
    }
}

/// What a task that holds another is doing, in Yulius's words (SPEC-689 QWT-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HolderState {
    /// A turn runs, or its ended turn left something going on.
    Working,
    /// Its session starts.
    Starting,
    /// Its session is being stopped.
    Stopping,
    /// Its session moves to another subscription.
    Moving,
    /// Paused: no subscription has capacity.
    WaitsCapacity,
    /// It asks in its terminal (a turn is open): it needs its person, by login.
    NeedsPerson(String),
    /// Its turn ended and nothing of it goes on: it waits for its person, by login.
    WaitsPerson(String),
    /// A person paused it in a turn.
    Paused,
    /// A queued supertask that nothing holds: an update holds every start.
    WaitsUpdate,
    /// The same at the session limit.
    WaitsSession,
    /// The same while a start of the queue has not returned.
    WaitsStart,
    /// The same with nothing to wait for: it starts at the queue's next pass.
    Next,
    /// A queued supertask that waits for these tasks itself.
    WaitsFor(Vec<u32>),
}

/// A task that keeps another from starting, and what it is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Holder {
    /// Its number.
    pub number: u32,
    /// What it is doing.
    pub state: HolderState,
}

impl Holder {
    /// "#7 is working".
    fn says(&self) -> String {
        let n = self.number;
        match &self.state {
            HolderState::Working => format!("#{n} is working"),
            HolderState::Starting => format!("#{n} is starting"),
            HolderState::Stopping => format!("#{n} is being stopped"),
            HolderState::Moving => format!("#{n} is moving to another subscription"),
            HolderState::WaitsCapacity => {
                format!("#{n} waits for a subscription with capacity")
            }
            HolderState::NeedsPerson(login) => format!("#{n} needs its person, @{login}"),
            HolderState::WaitsPerson(login) => format!("#{n} waits for its person, @{login}"),
            HolderState::Paused => format!("#{n} is paused by a person"),
            HolderState::WaitsUpdate => format!("#{n} waits for the Yulius update to finish"),
            HolderState::WaitsSession => format!("#{n} waits for a free session"),
            HolderState::WaitsStart => format!("#{n} {}", crate::queue_starts::SLOW_START_HELD),
            HolderState::Next => format!("#{n} is next to start"),
            HolderState::WaitsFor(numbers) => {
                format!("#{n} itself waits for {}", numbers_text(numbers))
            }
        }
    }
}

/// What one read of a project already worked out of the hold rule (SPEC-689 QWT-002): a queued
/// supertask's own holders are the same for every task it holds, so a list of the project's
/// tasks or a pass of the queue works them out once (bounded by the project's supertasks).
#[derive(Default)]
pub(crate) struct HoldMemo(Mutex<HashMap<TaskId, Vec<u32>>>);

impl HoldMemo {
    fn known(&self, supertask: &TaskId) -> Option<Vec<u32>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(supertask)
            .cloned()
    }

    fn keep(&self, supertask: &TaskId, holders: &[u32]) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(supertask.clone(), holders.to_vec());
    }
}

/// Holders spelled out in a reason; the rest are counted.
const HOLDERS_SAID: usize = 4;

/// How a hold ends, for both kinds of holder: a working task stops holding a supertask, and a
/// supertask its project, once it is Done, its idle session was parked, or its run ended.
const HOLD_ENDS: &str = "done, parked, stopped or closed";

/// "#3", "#3 and #5", "#3, #5 and #8"; past four, "#3, #5, #8 and 2 more" (as the web's list).
fn numbers_text(list: &[u32]) -> String {
    let said = if list.len() > HOLDERS_SAID {
        HOLDERS_SAID - 1
    } else {
        list.len()
    };
    let named: Vec<String> = list.iter().take(said).map(|n| format!("#{n}")).collect();
    let rest = list.len() - named.len();
    match (named.split_last(), rest) {
        (None, _) => String::new(),
        (Some(_), rest) if rest > 0 => format!("{} and {rest} more", named.join(", ")),
        (Some((last, [])), _) => last.clone(),
        (Some((last, first)), _) => format!("{} and {last}", first.join(", ")),
    }
}

/// Why a queued task waits because of supertasks, with what clears it (SPEC-689 QWT-002): for a
/// `supertask` the working tasks and earlier supertasks it waits for, for another task the
/// pending supertasks; `None` when nothing holds it. Yulius's own words only: tasks are named by
/// number, their people by login.
#[must_use]
pub(crate) fn hold_reason(supertask: bool, holders: &[Holder]) -> Option<String> {
    if holders.is_empty() {
        return None;
    }
    let numbers: Vec<u32> = holders.iter().map(|holder| holder.number).collect();
    let named = numbers_text(&numbers);
    let one = holders.len() == 1;
    let mut states: Vec<String> = holders
        .iter()
        .take(if holders.len() > HOLDERS_SAID {
            HOLDERS_SAID - 1
        } else {
            holders.len()
        })
        .map(Holder::says)
        .collect();
    if holders.len() > states.len() {
        states.push(format!("{} more hold it too", holders.len() - states.len()));
    }
    let states = states.join("; ");
    Some(if supertask {
        format!(
            "Supertask: it starts once {named} {} {HOLD_ENDS}, then runs alone. {states}.",
            if one { "is" } else { "are" }
        )
    } else if one {
        format!(
            "Queued after supertask {named}, which runs alone in this project. {states}. It \
             starts when {named} is {HOLD_ENDS}."
        )
    } else {
        format!(
            "Queued after supertasks {named}, which run alone in this project, one after the \
             other. {states}. It starts when they are {HOLD_ENDS}."
        )
    })
}

/// The hold last told per held task (its reason, [`hold_reason`]), so a task is published when
/// what it waits for, or what that is doing, changes (SUP-006, SPEC-689 QWT-002) and not on every
/// pass of the queue (bounded by the queued tasks); and the queue's single flight: one pass at a
/// time, and one more when asked during it.
#[derive(Default)]
pub(crate) struct Holds {
    last: Mutex<HashMap<TaskId, String>>,
    draining: AtomicBool,
    again: AtomicBool,
    capacity_held: AtomicBool,
}

impl Holds {
    /// Asks for a queue pass and claims the runner; false when this caller must run the passes,
    /// true when a runner is already there (it sees the request). The request is recorded before
    /// the claim, so no runner can leave without seeing it.
    pub(crate) fn begin_drain(&self) -> bool {
        self.again.store(true, Ordering::SeqCst);
        self.draining.swap(true, Ordering::SeqCst)
    }

    /// Takes the pending request; the runner runs a pass for each true.
    pub(crate) fn take_drain(&self) -> bool {
        self.again.swap(false, Ordering::SeqCst)
    }

    /// Releases the runner; true when a request came in meanwhile and nobody else claimed the
    /// runner, so the caller runs on.
    pub(crate) fn release_drain(&self) -> bool {
        self.draining.store(false, Ordering::SeqCst);
        self.again.load(Ordering::SeqCst) && !self.draining.swap(true, Ordering::SeqCst)
    }

    /// Records that a capacity resume was held, so the next queue pass wakes the resume loop.
    pub(crate) fn capacity_held(&self) {
        self.capacity_held.store(true, Ordering::SeqCst);
    }

    /// Whether a capacity resume was held since the last call.
    pub(crate) fn take_capacity_held(&self) -> bool {
        self.capacity_held.swap(false, Ordering::SeqCst)
    }

    /// Forgets the tasks that are no longer queued.
    pub(crate) fn keep(&self, queued: &HashSet<TaskId>) {
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|task, _| queued.contains(task));
    }

    /// Records the `hold` told for `task` (`None`: nothing holds it); true when it differs from
    /// the last one.
    fn record(&self, task: &TaskId, hold: Option<&str>) -> bool {
        let mut map = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(hold) = hold else {
            return map.remove(task).is_some();
        };
        if map.get(task).is_some_and(|last| last == hold) {
            return false;
        }
        map.insert(task.clone(), hold.to_owned());
        true
    }
}

impl App {
    /// The task numbers that keep `task` from starting a run now (see [`holders`]).
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn supertask_holders(&self, task: &TaskRecord) -> AppResult<Vec<u32>> {
        let project = self.deps.store.tasks(&task.sandbox_id, false).await?;
        self.supertask_holders_among(task, &project).await
    }

    /// [`Self::supertask_holders`] among `project`, the project's unarchived tasks as the caller
    /// read them: a list of the project's tasks reads them once, not once per queued task
    /// (SPEC-483 slice 37).
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn supertask_holders_among(
        &self,
        task: &TaskRecord,
        project: &[TaskRecord],
    ) -> AppResult<Vec<u32>> {
        let store = &self.deps.store;
        // Most projects have no supertask: nothing to read further.
        if !task.supertask && !project.iter().any(|t| t.supertask && t.id != task.id) {
            return Ok(Vec::new());
        }
        let live: HashSet<TaskId> = if task.supertask {
            store
                .live_attempts()
                .await?
                .into_iter()
                .map(|a| a.task_id)
                .collect()
        } else {
            HashSet::new()
        };
        let mut others = Vec::new();
        for other in project.iter().filter(|t| t.id != task.id) {
            let pending = other.supertask && waits_or_runs(other.status);
            let working = live.contains(&other.id);
            if !pending && !working {
                continue;
            }
            let done = self.task_is_done_locally(other).await;
            others.push(Member {
                number: other.number,
                supertask: other.supertask,
                pending: pending && !done,
                working: working && !done,
            });
        }
        Ok(holders(task.number, task.supertask, &others))
    }

    /// Whether a supertask keeps `task` from starting a run now (SUP-002, SUP-003). A queued
    /// task is published when what it waits for changed, so its label follows (SUP-006).
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn held_by_supertask(&self, task: &TaskRecord) -> AppResult<bool> {
        let project = self.deps.store.tasks(&task.sandbox_id, false).await?;
        self.held_by_supertask_among(task, &project, &HoldMemo::default())
            .await
    }

    /// [`Self::held_by_supertask`] among `project`, the project's unarchived tasks as the caller
    /// read them: a pass of the queue reads each project once (SPEC-483 slice 37), and keeps
    /// what that read worked out in `memo`.
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn held_by_supertask_among(
        &self,
        task: &TaskRecord,
        project: &[TaskRecord],
        memo: &HoldMemo,
    ) -> AppResult<bool> {
        let holders = self.supertask_holds_among(task, project, memo).await?;
        let told = hold_reason(task.supertask, &holders);
        if self.supertask_holds.record(&task.id, told.as_deref())
            && task.status == TaskStatus::Queued
        {
            self.publish_task(&task.id).await;
        }
        Ok(!holders.is_empty())
    }

    /// The tasks that keep `task` from starting a run now, each with what it is doing
    /// (SPEC-689 QWT-002).
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn supertask_holds(&self, task: &TaskRecord) -> AppResult<Vec<Holder>> {
        let project = self.deps.store.tasks(&task.sandbox_id, false).await?;
        self.supertask_holds_among(task, &project, &HoldMemo::default())
            .await
    }

    /// [`Self::supertask_holds`] among `project`, the project's unarchived tasks as the caller
    /// read them, with the `memo` of that read.
    ///
    /// # Errors
    /// Store failures.
    pub(crate) async fn supertask_holds_among(
        &self,
        task: &TaskRecord,
        project: &[TaskRecord],
        memo: &HoldMemo,
    ) -> AppResult<Vec<Holder>> {
        let numbers = self.supertask_holders_among(task, project).await?;
        // A queued supertask's own holders, for the tasks it holds in this read.
        if task.supertask && task.status == TaskStatus::Queued {
            memo.keep(&task.id, &numbers);
        }
        let mut holders = Vec::with_capacity(numbers.len());
        for number in numbers {
            let Some(other) = project.iter().find(|other| other.number == number) else {
                continue;
            };
            holders.push(Holder {
                number,
                state: self.hold_state(other, project, memo).await,
            });
        }
        Ok(holders)
    }

    /// What `holder`, a task that keeps another from starting, is doing now.
    async fn hold_state(
        &self,
        holder: &TaskRecord,
        project: &[TaskRecord],
        memo: &HoldMemo,
    ) -> HolderState {
        let running = !matches!(
            holder.status,
            TaskStatus::Queued
                | TaskStatus::Starting
                | TaskStatus::Stopping
                | TaskStatus::Switching
                | TaskStatus::WaitingCapacity
        );
        let idle = running && holder.activity.is_some_and(Activity::is_idle);
        let goes_on = idle && self.goes_on(holder).await;
        let paused = running && self.is_paused_by_person(&holder.id).await;
        match doing(holder.status, holder.activity, paused, goes_on) {
            Doing::Working => HolderState::Working,
            Doing::Starting => HolderState::Starting,
            Doing::Stopping => HolderState::Stopping,
            Doing::Moving => HolderState::Moving,
            Doing::WaitsCapacity => HolderState::WaitsCapacity,
            Doing::Paused => HolderState::Paused,
            Doing::NeedsPerson => HolderState::NeedsPerson(self.login_of(&holder.owner).await),
            Doing::WaitsPerson => HolderState::WaitsPerson(self.login_of(&holder.owner).await),
            // A queued supertask: what it waits for itself, else what its own reason says.
            Doing::Queued => {
                let own = match memo.known(&holder.id) {
                    Some(own) => own,
                    None => {
                        let own = self
                            .supertask_holders_among(holder, project)
                            .await
                            .unwrap_or_default();
                        memo.keep(&holder.id, &own);
                        own
                    }
                };
                if !own.is_empty() {
                    return HolderState::WaitsFor(own);
                }
                match self.unheld(holder).await {
                    Unheld::Update => HolderState::WaitsUpdate,
                    Unheld::Session(..) => HolderState::WaitsSession,
                    Unheld::SlowStart(_) => HolderState::WaitsStart,
                    Unheld::Nothing => HolderState::Next,
                }
            }
        }
    }

    /// Whether something of `task`'s session goes on by itself after its turn ended, as this
    /// server last knew it: a background shell or subagent, a `yulius wait`, an armed merge, a
    /// staging outcome or pull request news its agent is still to be told. It decides only what
    /// a holder is said to be doing ("is working", not "waits for its person"), never the hold.
    async fn goes_on(&self, task: &TaskRecord) -> bool {
        self.background_shells_of(&task.id)
            .is_some_and(|shells| shells > 0)
            || self.agent_waits_on_yulius(&task.id)
            || self.delivery_will_wake_task(&task.id).await
            || self.pr_news_due(task).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(number: u32, supertask: bool, pending: bool, working: bool) -> Member {
        Member {
            number,
            supertask,
            pending,
            working,
        }
    }

    #[test]
    fn a_plain_task_waits_only_for_pending_supertasks() {
        let others = [
            member(1, false, false, true),
            member(2, true, true, false),
            member(3, true, false, false),
            member(4, true, true, true),
        ];
        assert_eq!(holders(9, false, &others), vec![2, 4]);
        assert!(holders(9, false, &[member(1, false, false, true)]).is_empty());
    }

    #[test]
    fn a_supertask_waits_for_working_tasks_and_earlier_supertasks() {
        let others = [
            member(1, false, false, true),
            member(2, false, false, false),
            member(3, true, true, false),
            member(8, true, true, false),
            member(9, true, true, true),
        ];
        // #8 is later and not working: it waits for #5, not the other way round.
        assert_eq!(holders(5, true, &others), vec![1, 3, 9]);
        assert!(holders(5, true, &[member(2, false, false, false)]).is_empty());
    }

    #[test]
    fn done_or_ended_tasks_hold_nothing() {
        // A Done or ended task is neither pending nor working.
        let others = [
            member(1, true, false, false),
            member(2, false, false, false),
        ];
        assert!(holders(3, true, &others).is_empty());
        assert!(holders(3, false, &others).is_empty());
    }

    fn id(text: &str) -> TaskId {
        TaskId::parse(text).unwrap_or_else(|_| unreachable!())
    }

    fn task(text: &str, supertask: bool) -> TaskRecord {
        use yulius_domain::ids::{SandboxId, UserId};
        use yulius_domain::time::Timestamp;
        TaskRecord {
            resume_attempt_id: None,
            id: id(text),
            sandbox_id: SandboxId::parse("s1").unwrap_or_else(|_| unreachable!()),
            number: 1,
            title: text.into(),
            prompt: text.into(),
            harness: yulius_domain::harness::Harness::ClaudeCode,
            model: None,
            effort: None,
            workflow_id: None,
            status: TaskStatus::Queued,
            activity: None,
            branch: None,
            worktree_path: None,
            spec_path: None,
            origin: crate::model::TaskOrigin::Ui,
            automation_run: None,
            created_by: UserId::parse("u1").unwrap_or_else(|_| unreachable!()),
            owner: UserId::parse("u1").unwrap_or_else(|_| unreachable!()),
            created_at: Timestamp(1),
            updated_at: Timestamp(1),
            closed_at: None,
            archived_at: None,
            queued_at: None,
            gate_blocks: 0,
            wake_enabled: true,
            mode: crate::model::TaskMode::Goal,
            supertask,
        }
    }

    #[test]
    fn supertasks_are_offered_slots_first() {
        let order: Vec<String> = start_order(vec![
            task("t-a", false),
            task("t-b", true),
            task("t-c", false),
            task("t-d", true),
        ])
        .into_iter()
        .map(|t| t.id.to_string())
        .collect();
        assert_eq!(order, ["t-b", "t-d", "t-a", "t-c"]);
    }

    #[test]
    fn holds_report_changes_only() {
        let holds = Holds::default();
        let a = id("t-a");
        assert!(holds.record(&a, Some("after #1, working")));
        assert!(!holds.record(&a, Some("after #1, working")));
        // The same holder doing something else is a change too (SPEC-689 QWT-002).
        assert!(holds.record(&a, Some("after #1, waits for its person")));
        assert!(holds.record(&a, Some("after #1 and #2")));
        assert!(holds.record(&a, None));
        assert!(!holds.record(&a, None));
    }

    fn holder(number: u32, state: HolderState) -> Holder {
        Holder { number, state }
    }

    /// SPEC-689 QWT-002: the sentence of a task held by supertasks names each with what it is
    /// doing and says what clears the wait.
    #[test]
    fn a_task_held_by_supertasks_says_what_they_do_and_what_clears_it() {
        assert_eq!(hold_reason(false, &[]), None);
        assert_eq!(hold_reason(true, &[]), None);
        assert_eq!(
            hold_reason(false, &[holder(7, HolderState::Working)]).as_deref(),
            Some(
                "Queued after supertask #7, which runs alone in this project. #7 is working. It \
                 starts when #7 is done, parked, stopped or closed."
            )
        );
        assert_eq!(
            hold_reason(
                false,
                &[
                    holder(7, HolderState::WaitsPerson("carol".into())),
                    holder(9, HolderState::WaitsFor(vec![3, 7])),
                ]
            )
            .as_deref(),
            Some(
                "Queued after supertasks #7 and #9, which run alone in this project, one after \
                 the other. #7 waits for its person, @carol; #9 itself waits for #3 and #7. It \
                 starts when they are done, parked, stopped or closed."
            )
        );
    }

    /// QWT-002: a supertask's sentence names the tasks it waits for, with what each is doing and
    /// what ends their hold. A task that waits for its person holds it like any other.
    #[test]
    fn a_held_supertask_says_what_it_waits_for() {
        assert_eq!(
            hold_reason(true, &[holder(3, HolderState::Working)]).as_deref(),
            Some(
                "Supertask: it starts once #3 is done, parked, stopped or closed, then runs \
                 alone. #3 is working."
            )
        );
        assert_eq!(
            hold_reason(
                true,
                &[
                    holder(3, HolderState::WaitsCapacity),
                    holder(5, HolderState::WaitsPerson("bob".into())),
                ]
            )
            .as_deref(),
            Some(
                "Supertask: it starts once #3 and #5 are done, parked, stopped or closed, then \
                 runs alone. #3 waits for a subscription with capacity; #5 waits for its \
                 person, @bob."
            )
        );
    }

    /// QWT-002: every state has its words, and past four holders the rest are counted.
    #[test]
    fn holders_are_spelled_out_up_to_four() {
        let said: Vec<String> = [
            HolderState::Working,
            HolderState::Starting,
            HolderState::Stopping,
            HolderState::Moving,
            HolderState::WaitsCapacity,
            HolderState::NeedsPerson("carol".into()),
            HolderState::WaitsPerson("carol".into()),
            HolderState::Paused,
            HolderState::WaitsUpdate,
            HolderState::WaitsSession,
            HolderState::WaitsStart,
            HolderState::Next,
            HolderState::WaitsFor(vec![1, 2, 3, 4, 5]),
        ]
        .into_iter()
        .map(|state| holder(7, state).says())
        .collect();
        assert_eq!(
            said,
            [
                "#7 is working",
                "#7 is starting",
                "#7 is being stopped",
                "#7 is moving to another subscription",
                "#7 waits for a subscription with capacity",
                "#7 needs its person, @carol",
                "#7 waits for its person, @carol",
                "#7 is paused by a person",
                "#7 waits for the Yulius update to finish",
                "#7 waits for a free session",
                "#7 waits for a start of the queue that has not returned for over 5 min",
                "#7 is next to start",
                "#7 itself waits for #1, #2, #3 and 2 more",
            ]
        );
        assert_eq!(numbers_text(&[]), "");
        assert_eq!(numbers_text(&[3]), "#3");
        assert_eq!(numbers_text(&[3, 5]), "#3 and #5");
        assert_eq!(numbers_text(&[3, 5, 8, 9]), "#3, #5, #8 and #9");
        let six: Vec<Holder> = (1..=6).map(|n| holder(n, HolderState::Working)).collect();
        assert_eq!(
            hold_reason(true, &six).as_deref(),
            Some(
                "Supertask: it starts once #1, #2, #3 and 3 more are done, parked, stopped or \
                 closed, then runs alone. #1 is working; #2 is working; #3 is working; 3 more \
                 hold it too."
            )
        );
    }

    /// QWT-002: what a holder is doing, by its status, activity, a person's pause and what its
    /// ended turn left going on.
    #[test]
    fn what_a_holder_is_doing() {
        use Activity as A;
        use TaskStatus as S;
        for (status, doing_it) in [
            (S::Queued, Doing::Queued),
            (S::Starting, Doing::Starting),
            (S::Stopping, Doing::Stopping),
            (S::Switching, Doing::Moving),
            (S::WaitingCapacity, Doing::WaitsCapacity),
        ] {
            // Whatever else is said of it.
            assert_eq!(doing(status, Some(A::Waiting), true, false), doing_it);
            assert_eq!(doing(status, None, false, true), doing_it);
        }
        let running = |activity, paused, goes_on| doing(S::Running, activity, paused, goes_on);
        assert_eq!(running(Some(A::Working), false, false), Doing::Working);
        assert_eq!(running(None, false, false), Doing::Working);
        assert_eq!(
            running(Some(A::NeedsAttention), false, false),
            Doing::NeedsPerson
        );
        // Its turn ended: it waits for its person, unless something still goes on.
        assert_eq!(running(Some(A::Waiting), false, false), Doing::WaitsPerson);
        assert_eq!(running(Some(A::Done), false, false), Doing::WaitsPerson);
        assert_eq!(running(Some(A::Waiting), false, true), Doing::Working);
        // A person's pause: of a turn it says so; of a session that only waits for its person
        // it changes nothing.
        assert_eq!(running(Some(A::Working), true, false), Doing::Paused);
        assert_eq!(running(Some(A::NeedsAttention), true, false), Doing::Paused);
        assert_eq!(running(Some(A::Waiting), true, true), Doing::Paused);
        assert_eq!(running(Some(A::Waiting), true, false), Doing::WaitsPerson);
    }

    #[test]
    fn one_queue_pass_at_a_time_and_one_more_when_asked() {
        let holds = Holds::default();
        assert!(!holds.begin_drain(), "the first caller runs the passes");
        assert!(holds.take_drain(), "its own request");
        assert!(holds.begin_drain(), "a second caller asks for another pass");
        assert!(holds.begin_drain());
        assert!(holds.take_drain(), "one more pass, however many asked");
        assert!(!holds.take_drain());
        assert!(!holds.release_drain(), "then the runner is released");
        assert!(!holds.begin_drain(), "and the next caller runs");
        assert!(holds.take_drain());
        // A request that lands while the runner is leaving is not lost.
        holds.again.store(true, Ordering::SeqCst);
        assert!(holds.release_drain(), "the runner runs on");
        assert!(holds.take_drain());
        assert!(!holds.release_drain());
    }
}
