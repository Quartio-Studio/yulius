//! Task records, views, archive/restore, feedback (SPEC-001 §5.4, ANL-002,
//! UI-006). Process lifecycle lives in the supervisor.

use std::sync::Arc;

use yulius_contracts::api::common::UserRef;
use yulius_contracts::api::tasks::{
    AttemptView, FeedbackView, Metrics, StepProgress, StepView, SwitchView, TaskDetail, TaskSummary,
};
use yulius_domain::agent_cli::Version;
use yulius_domain::harness::{DEFAULT_CLAUDE_MODEL, claude_effort};
use yulius_domain::ids::{SandboxId, TaskId, UserId};
use yulius_domain::permission::{AccessLevel, Action};
use yulius_domain::task::{Activity, TaskStatus};
use yulius_domain::task_access::{self, TaskAction, TaskRefusal};
use yulius_domain::time::Timestamp;

use crate::auth::{AuthContext, rfc3339};
use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::model::{FeedbackRecord, MetricsRecord, StepRecord, TaskOrigin, TaskRecord};
use crate::ports::store::TaskFieldUpdate;

/// Maximum title length derived from a prompt.
const TITLE_MAX: usize = 80;

/// Derives a task title from its prompt: first non-empty line of its text (its attached files
/// left out, SPEC-124), trimmed to 80 characters.
#[must_use]
pub fn title_from_prompt(prompt: &str) -> String {
    let text = yulius_domain::request::Request::parse(prompt).text;
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("Untitled task");
    let mut title: String = line.chars().take(TITLE_MAX).collect();
    if line.chars().count() > TITLE_MAX {
        title.push('…');
    }
    title
}

/// What an idle task's background work says about its working stretch (SPEC-087 TIM-002): the
/// task reads Working while background work it left will wake it, so the stretch goes on
/// (`Some(true)`); with none left it waits for a person or is done, so the stretch ends
/// (`Some(false)`). Not known yet (its turn just ended, or Yulius restarted) decides nothing
/// (`None`), and neither does a task that is not idle: its status and activity do (the store).
#[must_use]
pub fn idle_stretch(
    status: TaskStatus,
    activity: Option<Activity>,
    background: Option<u32>,
) -> Option<bool> {
    if status != TaskStatus::Running || !activity.is_some_and(Activity::is_idle) {
        return None;
    }
    background.map(|count| count > 0)
}

/// A working stretch that ended because its idle task had no background work left (SPEC-309):
/// its start, and the task's state time when it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndedStretch {
    /// The start of the stretch.
    pub since: Timestamp,
    /// The task's state time (TIM-001) when the stretch ended.
    pub state_at: Timestamp,
}

/// The start of the stretch a task continues when it goes on by itself (its own background work
/// woke it, or its session went on without a prompt) from the state that began at `state_at`:
/// the `ended` stretch's, when the task stayed in the state that stretch ended in (WSW-001).
/// After any change of its status or activity in between it starts a new one (WSW-002).
#[must_use]
pub fn continued_stretch(ended: Option<EndedStretch>, state_at: Timestamp) -> Option<Timestamp> {
    ended.filter(|e| e.state_at == state_at).map(|e| e.since)
}

impl crate::supervisor::TaskRuntime {
    /// The ended stretch this task continues from the state that began at `state_at`
    /// ([`continued_stretch`]). It stays remembered until its start is recorded
    /// ([`Self::forget_ended_stretch`]): a write the task's change refused leaves it for the
    /// turn the task goes on with (SPEC-315).
    pub(crate) fn ended_stretch_from(&self, state_at: Timestamp) -> Option<EndedStretch> {
        let ended = *self.ended_stretch.lock().ok()?;
        ended.filter(|e| e.state_at == state_at)
    }

    /// Forgets `used` once its start is recorded, unless another stretch ended since.
    pub(crate) fn forget_ended_stretch(&self, used: EndedStretch) {
        if let Ok(mut ended) = self.ended_stretch.lock()
            && *ended == Some(used)
        {
            *ended = None;
        }
    }
}

/// Sums known metrics; a field stays unknown only when every run left it unknown.
#[must_use]
pub fn sum_metrics(records: &[MetricsRecord]) -> Metrics {
    fn add(a: Option<u64>, b: Option<u64>) -> Option<u64> {
        match (a, b) {
            (None, None) => None,
            (x, y) => Some(x.unwrap_or(0).saturating_add(y.unwrap_or(0))),
        }
    }
    let mut out = Metrics::default();
    for r in records {
        out.input_tokens = add(out.input_tokens, r.input_tokens);
        out.output_tokens = add(out.output_tokens, r.output_tokens);
        out.cache_read_tokens = add(out.cache_read_tokens, r.cache_read);
        out.cache_write_tokens = add(out.cache_write_tokens, r.cache_write);
        out.active_ms = add(out.active_ms, r.active_ms);
        out.turns = match (out.turns, r.turns) {
            (None, None) => None,
            (x, y) => Some(x.unwrap_or(0).saturating_add(y.unwrap_or(0))),
        };
        if let Some(model) = &r.model
            && !out.models.contains(model)
        {
            out.models.push(model.clone());
        }
    }
    out
}

fn step_view(s: &StepRecord) -> StepView {
    StepView {
        id: s.id.to_string(),
        ordinal: s.ordinal,
        title: s.title.clone(),
        status: s.status.clone(),
        note: s.note.clone(),
        updated_by: s.updated_by.clone(),
        updated_at: s.updated_at.map(rfc3339),
        effort: s.effort,
    }
}

/// Step progress from a step list (effort-weighted, STP-006), without the plan's first size
/// (`App::step_progress` adds it for what people and agents read).
#[must_use]
pub fn progress(steps: &[StepRecord]) -> StepProgress {
    crate::discipline::progress_view(steps, None)
}

/// A tool that tidies a task for a person, as its audit names it (SPEC-490 OWN-005): the
/// caller's actor and its audit detail.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ToolAudit<'a> {
    /// Who the audit names, as the tool's other entries do.
    pub actor: &'a str,
    /// The caller's audit detail (a JSON object).
    pub detail: &'a serde_json::Value,
}

/// Whether `user` owns `task`: the one comparison of a task's owner in the application
/// (SPEC-490 OWN-001). What follows from it is [`yulius_domain::task_access::decide`]'s.
#[must_use]
pub(crate) fn owns(task: &TaskRecord, user: &UserId) -> bool {
    task.owner == *user
}

impl App {
    /// Login to show for a user id ([`UserRecord::label`]: the GitHub login, `superadmin`, or a
    /// playground guest's name).
    ///
    /// [`UserRecord::label`]: crate::model::UserRecord::label
    pub(crate) async fn login_of(&self, user: &yulius_domain::ids::UserId) -> String {
        match self.deps.store.user(user).await {
            Ok(Some(u)) => u.label(),
            _ => "unknown".into(),
        }
    }

    /// Summary view of a task.
    ///
    /// # Errors
    /// Store failures.
    pub async fn task_summary(&self, task: &TaskRecord) -> AppResult<TaskSummary> {
        let steps = self.deps.store.steps(&task.id).await?;
        self.task_summary_with(task, None, &steps, None, task.archived_at.is_none())
            .await
    }

    async fn task_summary_with(
        &self,
        task: &TaskRecord,
        project: Option<(&[TaskRecord], &crate::supertask::HoldMemo)>,
        steps: &[StepRecord],
        requested: Option<&std::collections::HashSet<String>>,
        sync_wait: bool,
    ) -> AppResult<TaskSummary> {
        let store = &self.deps.store;
        // A removed subscription is no task's (SPEC-447): neither its name nor its id is shown.
        let (account_id, account_label) = match store.live_attempt(&task.id).await? {
            Some(attempt) => match attempt.account_id {
                Some(id) => match store.account(&id).await? {
                    Some(account) => (Some(id.to_string()), Some(account.label)),
                    None => (None, None),
                },
                None => (None, None),
            },
            None => (None, None),
        };
        let (after, next) = self.chain_links(task).await;
        let (forked_from, forks) = self.fork_links(task).await;
        let times = store.task_times(&task.id).await?;
        let not_started =
            task.status == TaskStatus::Closed && !store.has_attempts(&task.id).await?;
        let awaits_start_onboarding = not_started && self.is_awaited_onboarding(task).await?;
        // Whether the agent was drawn (SPEC-505 RND-001); a failed read says chosen.
        let drawn = store.harness_drawn(&task.id).await.unwrap_or_else(|err| {
            tracing::warn!(error = %err, task = %task.id, "harness draw not read");
            false
        });
        // What keeps a queued task from starting, each with what it is doing (SPEC-689 QWT-002).
        let holders = if task.status == TaskStatus::Queued {
            match project {
                Some((project, memo)) => self.supertask_holds_among(task, project, memo).await,
                None => self.supertask_holds(task).await,
            }
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        let held_by: Vec<u32> = holders.iter().map(|holder| holder.number).collect();
        let idle_run = matches!(task.status, TaskStatus::Running | TaskStatus::Parked)
            && task.activity.is_some_and(Activity::is_idle);
        let owned_requested;
        let requested = match requested {
            Some(set) => set,
            None => {
                owned_requested = self.browser_requests(&task.sandbox_id).await;
                &owned_requested
            }
        };
        let facts = self.task_attention_facts(task, requested).await?;
        let needs_you_notice = self.resolve_needs_you_notice(task, &facts).await;
        if sync_wait {
            self.sync_wait_message(task, needs_you_notice.as_ref())
                .await;
        }
        let yulius_wait = facts.yulius_wait
            || (task.status == TaskStatus::Running
                && task.activity == Some(Activity::Waiting)
                && !facts.plan_open
                && !facts.spec_unfinished
                && !facts.goal_unfinished
                && self.pr_ci_progressing(task).await);
        Ok(TaskSummary {
            candidate_pending: facts.candidate_pending,
            github_display_paused: false,
            parked_pr: None,
            parked_needs_you: None,
            id: task.id.to_string(),
            sandbox_id: task.sandbox_id.to_string(),
            number: task.number,
            title: task.title.clone(),
            harness: task.harness.as_str().to_owned(),
            harness_choice: if drawn { "random" } else { "chosen" }.into(),
            status: task.status.as_str().to_owned(),
            activity: task.activity.map(|a| a.as_str().to_owned()),
            branch: task.branch.clone(),
            origin: task.origin.as_str().to_owned(),
            created_by: UserRef {
                login: self.login_of(&task.created_by).await,
            },
            owner: UserRef {
                login: self.login_of(&task.owner).await,
            },
            control_request: match store.control_request(&task.id).await? {
                Some(request) => Some(yulius_contracts::api::tasks::ControlRequestView {
                    by: UserRef {
                        login: self.login_of(&request.by).await,
                    },
                    at: rfc3339(request.at),
                }),
                None => None,
            },
            control_from: match store.control_from(&task.id).await? {
                Some(giver) => Some(UserRef {
                    login: self.login_of(&giver).await,
                }),
                None => None,
            },
            owner_asks_first: store.control_ask_first(&task.owner).await?,
            created_at: rfc3339(task.created_at),
            updated_at: rfc3339(task.updated_at),
            state_since: times.map(|t| rfc3339(t.state_at)),
            working_since: times.and_then(|t| t.working_since).map(rfc3339),
            steps: self.step_progress(&task.id, steps).await?,
            archived: task.archived_at.is_some(),
            account_label,
            account_id,
            // The sign-in email is for administrators (UI-022), and summaries go to everyone who
            // sees the task: only `task_detail` adds it, for an administrator (SPEC-244).
            account_email: None,
            mode: task.mode.as_str().to_owned(),
            resumes_at: self.capacity_returns_at(task).await.map(rfc3339),
            waits_for_account: task.status == TaskStatus::WaitingCapacity
                && self
                    .agent_accounts(task.harness.provider())
                    .await
                    .is_ok_and(|a| a != crate::account_gate::AgentAccounts::Usable),
            after,
            next,
            forked_from,
            forks,
            held_prompt: self.held_prompt_view(&task.id).await,
            // An ended task waits for nobody (ADR-0111).
            needs_you: if task.status.is_resting() {
                None
            } else {
                self.needs_you_view(task).await
            },
            needs_you_notice,
            attention: self.attention_view(task).await,
            auto: self.auto_choice_view(&task.id).await,
            supertask: task.supertask,
            start_at: self.prepared_start_at(task).await.map(rfc3339),
            queue_reason: self.queue_reason_of(task, &holders).await,
            held_by,
            background_shells: (task.status == TaskStatus::Running
                && task.activity.is_some_and(Activity::is_idle))
            .then(|| self.background_shells_of(&task.id))
            .flatten(),
            background_shells_since: self
                .background_shells_since(&task.id)
                .map(|ms| rfc3339(yulius_domain::time::Timestamp(ms))),
            yulius_wait,
            staging_outcome: store
                .latest_task_staging(&task.id)
                .await?
                .and_then(|r| r.outcome_label()),
            staging_wait: facts
                .staging_wait
                .map(|state| state.task_wait_label().to_owned()),
            merge_armed: task.status == TaskStatus::Running
                && task.activity.is_some_and(Activity::is_idle)
                && self.merge_is_armed(&task.id),
            // A parked task's facts are its idle run's (SPEC-512 PRK-004): the web reads it as
            // that run.
            goal_unfinished: idle_run && self.goal_unfinished_of(task).await,
            spec_unfinished: idle_run && self.spec_unfinished(&task.id).await,
            not_started,
            awaits_start_onboarding,
            pause: self.pause_view(task).await,
            pr_stalled: (task.status == TaskStatus::Running)
                .then(|| self.pr_stalled(&task.id))
                .flatten(),
            overlaps: if task.status.holds_claims() {
                self.claim_overlaps(task, project.map(|(tasks, _)| tasks))
                    .await
            } else {
                Vec::new()
            },
            gate_wait: (task.status == TaskStatus::Running)
                .then(|| self.pr_gate_hold(&task.id))
                .flatten()
                .map(|hold| yulius_contracts::api::tasks::GateWait {
                    tasks: hold.tasks,
                    text: hold.note,
                }),
        })
    }

    /// Publishes a task update to the UI.
    pub async fn publish_task(&self, task_id: &TaskId) {
        if crate::hooks::defer_task_update(task_id, false) {
            return;
        }
        let Ok(Some(task)) = self.deps.store.task(task_id).await else {
            return;
        };
        if task.status.is_resting() {
            self.clear_task_browser_actions(&task.sandbox_id, &task.id, None)
                .await;
        }
        self.follow_working_stretch(&task).await;
        if let Ok(summary) = self.task_summary(&task).await {
            self.events.publish(
                Some(task.sandbox_id.clone()),
                false,
                yulius_contracts::events::UiEvent::TaskUpdated {
                    task: Box::new(summary),
                },
            );
        }
    }

    /// Ends an idle task's working stretch once no background work is left, or keeps it while
    /// some is (SPEC-087 TIM-002). Every change of what the task shows is published, so this
    /// follows what people see. The write applies only while the task is still in the state it
    /// read (SPEC-315 FWS-001).
    async fn follow_working_stretch(&self, task: &TaskRecord) {
        let background = self.background_shells_of(&task.id);
        let Some(working) = idle_stretch(task.status, task.activity, background) else {
            return;
        };
        let Ok(Some(times)) = self.deps.store.task_times(&task.id).await else {
            return;
        };
        let mut continued = None;
        let next = match (working, times.working_since) {
            (false, Some(since)) => {
                // The shell's end wakes the agent a moment later: that turn continues it.
                if let Ok(mut ended) = self.runtime(&task.id).ended_stretch.lock() {
                    *ended = Some(EndedStretch {
                        since,
                        state_at: times.state_at,
                    });
                }
                None
            }
            (true, None) => {
                continued = self
                    .existing_runtime(&task.id)
                    .and_then(|runtime| runtime.ended_stretch_from(times.state_at));
                Some(continued.map_or_else(|| self.now(), |ended| ended.since))
            }
            _ => return,
        };
        // Only the state this was decided on: a turn that started since keeps its stretch.
        match self
            .deps
            .store
            .set_working_since_from(&task.id, (task.activity, times), next)
            .await
        {
            Ok(true) => {
                if let (Some(used), Some(runtime)) = (continued, self.existing_runtime(&task.id)) {
                    runtime.forget_ended_stretch(used);
                }
            }
            Ok(false) => {
                tracing::debug!(task = %task.id, "the task changed since it was read; its working stretch stays");
            }
            Err(err) => {
                tracing::warn!(task = %task.id, error = %err, "could not record the working stretch");
            }
        }
    }

    /// The start of the stretch the task continues from the state that began at `state_at`
    /// ([`continued_stretch`]); the remembered stretch is used up either way.
    fn take_ended_stretch(&self, task_id: &TaskId, state_at: Timestamp) -> Option<Timestamp> {
        let ended = self
            .existing_runtime(task_id)?
            .ended_stretch
            .lock()
            .ok()?
            .take();
        continued_stretch(ended, state_at)
    }

    /// The task goes on by itself, not at a person's prompt: Claude Code's own wake-up (its
    /// background work ended), or its session went on after a stop. Called before it is made
    /// Working, it continues the stretch its lack of background work ended, when nothing changed
    /// since (SPEC-309 WSW-001), and returns that start for [`App::keep_working_stretch`]; the
    /// store keeps it when the task turns Working.
    pub(crate) async fn continue_working_stretch(&self, task_id: &TaskId) -> Option<Timestamp> {
        let times = self.deps.store.task_times(task_id).await.ok().flatten()?;
        if times.working_since.is_some() {
            return None;
        }
        let since = self.take_ended_stretch(task_id, times.state_at)?;
        if let Err(err) = self
            .deps
            .store
            .set_working_since(task_id, Some(since))
            .await
        {
            tracing::warn!(task = %task_id, error = %err, "could not continue the working stretch");
        }
        Some(since)
    }

    /// After the task was made Working: the stretch [`App::continue_working_stretch`] continued
    /// stays, also when a publish between the two writes ended it again (its idle task had no
    /// background work), and the task is published again then.
    pub(crate) async fn keep_working_stretch(&self, task_id: &TaskId, since: Option<Timestamp>) {
        let Some(since) = since else { return };
        let working = matches!(
            self.deps.store.task(task_id).await,
            Ok(Some(task)) if task.status == TaskStatus::Running
                && task.activity == Some(Activity::Working)
        );
        let Ok(Some(times)) = self.deps.store.task_times(task_id).await else {
            return;
        };
        if !working || times.working_since == Some(since) {
            return;
        }
        if let Err(err) = self
            .deps
            .store
            .set_working_since(task_id, Some(since))
            .await
        {
            tracing::warn!(task = %task_id, error = %err, "could not continue the working stretch");
            return;
        }
        self.publish_task(task_id).await;
    }

    /// The task `id` for a sandbox-level `action` by `ctx`'s person: viewing needs access to its
    /// sandbox, and anything more is control, which only its owner has ([`TaskAction::of`],
    /// SPEC-490 OWN-001): a path that changes a task is the owner's unless it asks
    /// [`App::load_task_to`] for [`TaskAction::Tidy`] or [`TaskAction::Answer`].
    ///
    /// # Errors
    /// As [`App::load_task_to`].
    pub(crate) async fn load_task(
        &self,
        ctx: &AuthContext,
        id: &str,
        action: Action,
    ) -> AppResult<TaskRecord> {
        // A stronger action asked (`Configure`) keeps its own access check (review round 1).
        let (action, needs) = TaskAction::with_access(action);
        let id = TaskId::parse(id).map_err(|_| AppError::NotFound)?;
        let task = self.deps.store.task(&id).await?.ok_or(AppError::NotFound)?;
        self.require_task_at(ctx, &task, action, needs).await?;
        Ok(task)
    }

    /// The task `id` for `ctx`'s person to view, tidy or control (SPEC-490 OWN-001, ADR-0331):
    /// the one rule every way to a task asks ([`yulius_domain::task_access::decide`]).
    ///
    /// # Errors
    /// `NotFound` without access, `Forbidden` with insufficient access, and for control by
    /// anyone but the owner.
    pub(crate) async fn load_task_to(
        &self,
        ctx: &AuthContext,
        id: &str,
        action: TaskAction,
    ) -> AppResult<TaskRecord> {
        let id = TaskId::parse(id).map_err(|_| AppError::NotFound)?;
        let task = self.deps.store.task(&id).await?.ok_or(AppError::NotFound)?;
        self.require_task(ctx, &task, action).await?;
        Ok(task)
    }

    /// Refuses `ctx`'s person unless they may do `action` to `task`: their access to its
    /// project (with their token's scope), then the task rule.
    ///
    /// # Errors
    /// As [`App::load_task_to`].
    pub(crate) async fn require_task(
        &self,
        ctx: &AuthContext,
        task: &TaskRecord,
        action: TaskAction,
    ) -> AppResult<AccessLevel> {
        self.require_task_at(ctx, task, action, action.sandbox_action())
            .await
    }

    /// [`App::require_task`] with the sandbox action `needs` checked for the project, at least
    /// the task action's own.
    async fn require_task_at(
        &self,
        ctx: &AuthContext,
        task: &TaskRecord,
        action: TaskAction,
        needs: Action,
    ) -> AppResult<AccessLevel> {
        let (_, level) = self.require_for(ctx, &task.sandbox_id, needs).await?;
        let guest = self.is_guest(&ctx.user);
        match task_access::decide_for(action, level, owns(task, &ctx.user.id), guest) {
            Ok(()) => Ok(level),
            Err(TaskRefusal::NotOwner) => Err(self.not_the_owner(task, guest).await),
            Err(TaskRefusal::Guest) => Err(AppError::Forbidden(format!(
                "Task #{} is @{}'s: a guest {} only their own tasks on this playground.",
                task.number,
                self.login_of(&task.owner).await,
                if action == TaskAction::Answer {
                    "answers the requests of"
                } else {
                    "stops, archives and deletes"
                }
            ))),
            // `require_for` refused a level below the action's already.
            Err(TaskRefusal::Access) => Err(AppError::Forbidden(
                "this needs write access to the project".into(),
            )),
        }
    }

    /// Refuses `ctx`'s person unless they own `task` (SPEC-490 OWN-004): for a path that
    /// checked their access to the project itself.
    ///
    /// # Errors
    /// `Forbidden`, naming the owner, the way to control and what is open to everyone.
    pub(crate) async fn require_control(
        &self,
        ctx: &AuthContext,
        task: &TaskRecord,
    ) -> AppResult<()> {
        if owns(task, &ctx.user.id) {
            return Ok(());
        }
        Err(self.not_the_owner(task, self.is_guest(&ctx.user)).await)
    }

    /// The refusal of control of `task` (SPEC-490 OWN-004): whose it is, why, how to ask, and
    /// what anyone may still do.
    async fn not_the_owner(&self, task: &TaskRecord, guest: bool) -> AppError {
        // How control is got (SPEC-510 TKC-006): taken, unless the owner chose to be asked or the
        // person is a playground's guest, who takes nothing and puts away only their own tasks.
        // A store failure says to ask, which works either way.
        let how = if guest {
            "Ask them for control on the task's page."
        } else if self
            .deps
            .store
            .control_ask_first(&task.owner)
            .await
            .unwrap_or(true)
        {
            "Ask them for control on the task's page. You can still stop, archive or delete it."
        } else {
            "Take control on the task's page to steer it. You can still stop, archive or delete it."
        };
        AppError::Forbidden(format!(
            "Task #{} is @{}'s and only they steer it: it acts on GitHub as them. {how}",
            task.number,
            self.login_of(&task.owner).await
        ))
    }

    /// Records a tidy of `task` (SPEC-490 OWN-005): by a tool always, under its actor; by a
    /// person on a page only when the task is someone else's, under their login. Either names
    /// the owner when the person is not the owner. An owner's own page action leaves none, as
    /// before. A failed write is logged: the change happened.
    pub(crate) async fn record_tidy(
        &self,
        ctx: &AuthContext,
        task: &TaskRecord,
        action: &str,
        tool: Option<ToolAudit<'_>>,
    ) {
        let Some((actor, detail)) = self.tidy_audit(ctx, task, tool).await else {
            return;
        };
        if let Err(err) = self
            .deps
            .store
            .audit(
                self.now(),
                &actor,
                action,
                Some(task.id.as_str()),
                Some(&detail.to_string()),
            )
            .await
        {
            tracing::warn!(task = %task.id, error = %err, action, "a tidy was not audited");
        }
    }

    /// The actor and the detail [`App::record_tidy`] writes, or none for an owner's own page
    /// action.
    async fn tidy_audit(
        &self,
        ctx: &AuthContext,
        task: &TaskRecord,
        tool: Option<ToolAudit<'_>>,
    ) -> Option<(String, serde_json::Value)> {
        let another = !owns(task, &ctx.user.id);
        if tool.is_none() && !another {
            return None;
        }
        let mut detail = tool.map_or_else(|| serde_json::json!({}), |tool| tool.detail.clone());
        detail["task"] = serde_json::json!(format!("#{} {}", task.number, task.title));
        if another {
            detail["owner"] = serde_json::json!(self.login_of(&task.owner).await);
        }
        let actor = match tool {
            Some(tool) => tool.actor.to_owned(),
            None => self.login_of(&ctx.user.id).await,
        };
        Some((actor, detail))
    }

    /// Says in `task`'s terminal who ended it, when that is not its owner (SPEC-490 OWN-005):
    /// "Stopped by @login." (`what` is the verb's past).
    pub(crate) async fn say_ended_by_another(
        &self,
        ctx: &AuthContext,
        task: &TaskRecord,
        what: &str,
    ) {
        if owns(task, &ctx.user.id) {
            return;
        }
        // Nobody watches a task that has no runtime: a cancelled queued task gets none.
        let Some(runtime) = self.existing_runtime(&task.id) else {
            return;
        };
        let login = self.login_of(&ctx.user.id).await;
        runtime.hub.notice(format!("{what} by @{login}."));
    }

    /// Tasks of a sandbox (archived or active).
    ///
    /// # Errors
    /// `NotFound` without access.
    pub async fn list_tasks(
        &self,
        ctx: &AuthContext,
        sandbox: &str,
        archived: bool,
    ) -> AppResult<Vec<TaskSummary>> {
        let sid = SandboxId::parse(sandbox).map_err(|_| AppError::NotFound)?;
        self.require_for(ctx, &sid, Action::View).await?;
        let tasks = self.deps.store.tasks(&sid, archived).await?;
        // Unarchived, the list is the project the summaries need; archived ones wait for nothing.
        // What the hold rule works out of it is kept for the whole list (SPEC-689).
        let holds = crate::supertask::HoldMemo::default();
        let project = (!archived).then_some((tasks.as_slice(), &holds));
        let requests = tokio::sync::OnceCell::new();
        let mut parked = self
            .parked_list_statuses(tasks.iter().map(|task| (task, &requests)).collect())
            .await;
        let requested = if archived {
            std::collections::HashSet::new()
        } else {
            requests
                .get_or_init(|| self.browser_requests(&sid))
                .await
                .clone()
        };
        let mut out = Vec::with_capacity(tasks.len());
        for task in &tasks {
            let sync_wait = !archived && !task.status.is_resting();
            let (summary, _) = self
                .display_summary(
                    task,
                    project,
                    parked.remove(&task.id),
                    Some(&requested),
                    sync_wait,
                )
                .await?;
            out.push(summary);
        }
        if self.github_budget().await?.display_paused {
            for row in &mut out {
                row.github_display_paused = true;
            }
        }
        Ok(out)
    }

    /// Render the plan from the parked eligibility check in both its progress and detail, and
    /// reconcile `needs_you_notice` / `task_wait_messages` once `parked_needs_you` is settled
    /// (SPEC-578).
    async fn display_summary(
        &self,
        task: &TaskRecord,
        project: Option<(&[TaskRecord], &crate::supertask::HoldMemo)>,
        mut status: Option<crate::sandboxes::ParkedStatus>,
        requested: Option<&std::collections::HashSet<String>>,
        sync_wait: bool,
    ) -> AppResult<(TaskSummary, Vec<StepRecord>)> {
        let steps = match status.as_mut().and_then(|read| read.steps.take()) {
            Some(snapshot) => snapshot,
            None => self.deps.store.steps(&task.id).await?,
        };
        // Defer `sync_wait_message` until after `parked_needs_you` is settled so a parked task
        // whose PR is already green/merged does not record a phantom `parked:resume` history row.
        let mut summary = self
            .task_summary_with(task, project, &steps, requested, false)
            .await?;
        if let Some(read) = status {
            let mut effective = read.facts;
            effective.plan_open = crate::sandboxes::plan_open(&steps);
            effective.spec_unfinished |= summary.spec_unfinished;
            effective.goal_unfinished |= summary.goal_unfinished;
            effective.browser_request |= summary.needs_you.is_some();
            effective.held_prompt |= summary.held_prompt.is_some();
            summary.parked_needs_you = Some(effective.needs_you());
            summary.parked_pr = read.pr;
            summary.needs_you_notice = self
                .resolve_needs_you_notice_with_pr(task, &effective, read.pr.map(|pr| pr.number))
                .await;
        }
        if sync_wait && task.archived_at.is_none() && !task.status.is_resting() {
            self.sync_wait_message(task, summary.needs_you_notice.as_ref())
                .await;
        }
        Ok((summary, steps))
    }

    /// Archived tasks across all visible sandboxes.
    ///
    /// # Errors
    /// Store failures.
    pub async fn archived_tasks(&self, ctx: &AuthContext) -> AppResult<Vec<TaskSummary>> {
        let empty = std::collections::HashSet::new();
        let mut out = Vec::new();
        for (sandbox, _) in self.visible_sandboxes(&ctx.user).await? {
            for task in self.deps.store.tasks(&sandbox.id, true).await? {
                let steps = self.deps.store.steps(&task.id).await?;
                out.push(
                    self.task_summary_with(&task, None, &steps, Some(&empty), false)
                        .await?,
                );
            }
        }
        Ok(out)
    }

    /// Full task detail.
    ///
    /// # Errors
    /// `NotFound` without access.
    pub async fn task_detail(&self, ctx: &AuthContext, id: &str) -> AppResult<TaskDetail> {
        let task = self.load_task(ctx, id, Action::View).await?;
        let store = &self.deps.store;
        let parked = if task.status == TaskStatus::Parked {
            Some(
                self.parked_status(&task, &tokio::sync::OnceCell::new(), self.status_deadline())
                    .await,
            )
        } else {
            None
        };
        let (mut summary, steps) = self
            .display_summary(&task, None, parked, None, true)
            .await?;
        // Subscription emails are for administrators (UI-022, SPEC-244 SUB-005).
        let admin = ctx.user.is_admin();
        if admin
            && let Some(attempt) = store.live_attempt(&task.id).await?
            && let Some(id) = attempt.account_id
        {
            summary.account_email = store.account(&id).await?.and_then(|a| a.email);
        }
        let mut attempts = Vec::new();
        let mut wall_ms: i64 = 0;
        let now = self.now();
        // What each run ran on: the model that answered and its Claude Code (SPEC-461 CCM-011).
        let ran = store.task_run_facts(&task.id).await?;
        // The latest session that names its Claude Code, and whether it is the one that runs.
        let mut cli_version = None;
        let mut live_cli = None;
        for a in store.attempts(&task.id).await? {
            wall_ms =
                wall_ms.saturating_add(a.ended_at.unwrap_or(now).millis_since(a.started_at).max(0));
            let account = match &a.account_id {
                Some(id) => store.account(id).await?,
                None => None,
            };
            let (account_label, account_email) = account.map_or((None, None), |acc| {
                (Some(acc.label), acc.email.filter(|_| admin))
            });
            let facts = ran.iter().find(|facts| facts.attempt == a.id);
            let ran_on = facts.and_then(|facts| facts.cli_version.clone());
            if ran_on.is_some() {
                cli_version.clone_from(&ran_on);
                live_cli = (!a.state.is_terminal()).then(|| ran_on.clone()).flatten();
            }
            attempts.push(AttemptView {
                seq: a.seq,
                harness: a.harness.as_str().to_owned(),
                account_label,
                account_email,
                launch_kind: a.launch_kind.as_str().to_owned(),
                state: a.state.as_str().to_owned(),
                started_at: rfc3339(a.started_at),
                ended_at: a.ended_at.map(rfc3339),
                exit_code: a.exit_code,
                exit_reason: a.exit_reason.clone(),
                model: facts.and_then(|facts| facts.model.clone()),
                cli_version: ran_on,
            });
        }
        // A running session on an older Claude Code than runs get now moves at its turn's end,
        // or at its next start only once a session could not continue on that version.
        let moves_to = live_cli
            .as_deref()
            .and_then(Version::parse)
            .zip(self.claude_code_for_new_runs())
            .filter(|(runs, newest)| runs < newest)
            .map(|(_, newest)| newest);
        let cli_moves_stopped = moves_to.is_some_and(|to| self.claude_moves_stopped_for(to));
        let cli_moves_to = moves_to.map(|newest| newest.to_string());
        // The task's settings for its next process start. Observed models live in metrics.
        use yulius_domain::harness::{
            DEFAULT_ANTIGRAVITY_EFFORT, DEFAULT_ANTIGRAVITY_MODEL, DEFAULT_CODEX_MODEL, Harness,
            codex_effort,
        };
        let model = task.model.clone().unwrap_or_else(|| match task.harness {
            Harness::Codex => DEFAULT_CODEX_MODEL.to_owned(),
            Harness::Antigravity => DEFAULT_ANTIGRAVITY_MODEL.to_owned(),
            Harness::ClaudeCode => DEFAULT_CLAUDE_MODEL.to_owned(),
        });
        let effort = match task.harness {
            Harness::Codex => Some(codex_effort(task.effort.as_deref()).to_owned()),
            Harness::Antigravity => task
                .effort
                .clone()
                .or_else(|| Some(DEFAULT_ANTIGRAVITY_EFFORT.to_owned())),
            Harness::ClaudeCode => claude_effort(&model, task.effort.as_deref()).map(str::to_owned),
        };
        // The model its live run was launched with, when the pool placed it with the fallback
        // (SPEC-482 FBK-009).
        let launched = store
            .live_attempt(&task.id)
            .await?
            .and_then(|run| run.model);
        let fallback_model = fell_back_to(&model, launched);
        let mut metrics = sum_metrics(&store.task_metrics(&task.id).await?);
        metrics.wall_ms = u64::try_from(wall_ms).unwrap_or(0);
        let switches: Vec<SwitchView> = store
            .switches(&task.id)
            .await?
            .into_iter()
            // A restart on a newer Claude Code keeps the subscription: its session's row says
            // which Claude Code it runs (SPEC-461 CCM-013).
            .filter(|s| s.reason != crate::claude_code::MOVE_REASON)
            .map(|s| SwitchView {
                at: rfc3339(s.at),
                reason: s.reason,
                from: s.from_desc,
                to: s.to_desc,
            })
            .collect();
        metrics.switches = u32::try_from(switches.len()).unwrap_or(u32::MAX);
        let mut feedback = Vec::new();
        for f in store.feedback(&task.id).await? {
            feedback.push(FeedbackView {
                login: self.login_of(&f.user_id).await,
                verdict: f.verdict,
                comment: f.comment,
                at: rfc3339(f.at),
            });
        }
        let started = !attempts.is_empty() || !store.provider_sessions(&task.id).await?.is_empty();
        let wait_history = self.wait_history_view(&task).await;
        Ok(TaskDetail {
            summary,
            spec_path: task.spec_path.clone(),
            worktree: task.worktree_path.clone(),
            attempts,
            steps_list: steps.iter().map(step_view).collect(),
            metrics,
            feedback,
            delivery: self.task_detail_delivery(&task, &ctx.user).await,
            switches,
            request: task.prompt.clone(),
            started,
            model,
            model_default: task.model.is_none(),
            fallback_model,
            effort,
            effort_default: task.effort.is_none(),
            cli_version,
            cli_moves_to,
            cli_moves_stopped,
            wait_history,
        })
    }

    /// Whether `task` is the onboarding task its pending sandbox waits for: it starts with Start
    /// onboarding (SPEC-153 OLC-006), so it is in line, not ended. The caller knows it never ran.
    pub(crate) async fn is_awaited_onboarding(&self, task: &TaskRecord) -> AppResult<bool> {
        if task.status != TaskStatus::Closed || task.origin != TaskOrigin::Onboarding {
            return Ok(false);
        }
        Ok(self
            .deps
            .store
            .sandbox(&task.sandbox_id)
            .await?
            .is_some_and(|sandbox| {
                sandbox.onboarding_task_id.as_ref() == Some(&task.id)
                    && crate::onboarding::OnboardingState::parse(&sandbox.onboarding_state)
                        == Some(crate::onboarding::OnboardingState::Pending)
            }))
    }

    /// Archives a resting task (UI-006), or a finished one (TSK-014): Done (`task_is_done`: the
    /// goal achieved, or the plan complete with its pull request merged or tested, and no
    /// background shell) or shown under Done (`shows_done`: an agent that answered with nothing
    /// open, SPEC-429), so nothing is left to wait for and it is closed as it is archived.
    ///
    /// # Errors
    /// `Conflict` for other live tasks; while a finished task's session is closing (it changed
    /// state meanwhile: "stop the task first"; still closing at the bound: "try again"; or its
    /// session could not be ended); and for the onboarding task its sandbox still waits for
    /// (SPEC-106 OTR-004).
    pub async fn archive_task(
        self: &Arc<Self>,
        ctx: &AuthContext,
        id: &str,
        archive: bool,
    ) -> AppResult<TaskSummary> {
        self.archive_task_as(ctx, id, archive, None).await
    }

    /// [`App::archive_task`] for a person on a page, or for a `tool` acting for them, which its
    /// audit then names (SPEC-490 OWN-005).
    ///
    /// # Errors
    /// As [`App::archive_task`].
    pub(crate) async fn archive_task_as(
        self: &Arc<Self>,
        ctx: &AuthContext,
        id: &str,
        archive: bool,
        tool: Option<ToolAudit<'_>>,
    ) -> AppResult<TaskSummary> {
        let task = self.load_task_to(ctx, id, TaskAction::Tidy).await?;
        // Done, or answered (SPEC-429 ANS-007): what the sidebar shows under Done.
        if archive && task.status == TaskStatus::Running {
            if !(self.task_is_done(&task).await || self.shows_done(&task).await) {
                return Err(AppError::Conflict(
                    "stop the task before archiving it".into(),
                ));
            }
            // Read after the checks, which can record a merge they observed.
            let record = self.deps.store.delivery(&task.id).await?;
            let achieved = Some((&task, record.as_ref()));
            if task.origin == TaskOrigin::Onboarding {
                self.close_selected_and_wait(&task.id, achieved).await?;
            } else {
                self.close_task_selected(&task.id, achieved).await?;
            }
        } else if archive && task.status == TaskStatus::Parked {
            self.close_task_now(&task.id).await?;
        } else if archive && !task.status.is_resting() {
            return Err(AppError::Conflict(
                "stop the task before archiving it".into(),
            ));
        }
        if archive {
            self.ensure_archive_allowed(&task).await?;
        }
        let now = self.now();
        let update = TaskFieldUpdate {
            archived_at: Some(archive.then_some(now)),
            ..TaskFieldUpdate::default()
        };
        self.deps.store.update_task(&task.id, &update, now).await?;
        let action = if archive {
            "task.archived"
        } else {
            "task.unarchived"
        };
        self.record_tidy(ctx, &task, action, tool).await;
        self.publish_task(&task.id).await;
        if archive {
            // Its build output goes now, not in the next round (SPEC-276 RDA-008).
            let app = Arc::clone(self);
            let sandbox = task.sandbox_id.clone();
            tokio::spawn(async move {
                if let Ok(Some(record)) = app.deps.store.sandbox(&sandbox).await
                    && let Err(err) = app.disk_upkeep(&record, false).await
                {
                    tracing::warn!(sandbox = %sandbox, error = %err, "disk upkeep after archiving failed");
                }
            });
        }
        let task = self
            .deps
            .store
            .task(&task.id)
            .await?
            .ok_or(AppError::NotFound)?;
        self.task_summary(&task).await
    }

    /// Deletes a task permanently (SPEC-001 TSK-009): write access, not live. Removes the
    /// local worktree and branch (uncommitted work included), run directories, archived
    /// transcripts and every record; remote branches and pull requests are untouched. Audited.
    /// A finished task (`task_is_done` or `shows_done`, as for archiving) is closed first, and deleted once its
    /// run has ended (SPEC-039).
    ///
    /// # Errors
    /// `NotFound`/`Forbidden` without access; `Conflict` while the task runs or starts, or
    /// while a finished task's session is still closing.
    pub async fn delete_task(self: &Arc<Self>, ctx: &AuthContext, id: &str) -> AppResult<()> {
        let actor = ctx.user.label();
        self.delete_task_as(ctx, id, &actor, None).await.map(|_| ())
    }

    /// [`App::delete_task`] audited as `actor`; a management tool passes its caller and the
    /// caller's audit detail (SPEC-066 MGT-010). Answers what became of the task's attachments:
    /// kept while another task's request names them, otherwise in the trash (SPEC-396).
    ///
    /// # Errors
    /// As [`App::delete_task`].
    pub(crate) async fn delete_task_as(
        self: &Arc<Self>,
        ctx: &AuthContext,
        id: &str,
        actor: &str,
        caller_detail: Option<&serde_json::Value>,
    ) -> AppResult<crate::attachment_trash::DeletedAttachments> {
        let mut task = self.load_task_to(ctx, id, TaskAction::Tidy).await?;
        if task.status == TaskStatus::Running
            && (self.task_is_done(&task).await || self.shows_done(&task).await)
        {
            // Read after the checks, which can record a merge they observed.
            let record = self.deps.store.delivery(&task.id).await?;
            self.close_selected_and_wait(&task.id, Some((&task, record.as_ref())))
                .await?;
            task = self
                .deps
                .store
                .task(&task.id)
                .await?
                .ok_or(AppError::NotFound)?;
        }
        let starting = matches!(
            task.status,
            TaskStatus::Starting
                | TaskStatus::Running
                | TaskStatus::Switching
                | TaskStatus::Stopping
        );
        if starting || self.deps.store.live_attempt(&task.id).await?.is_some() {
            return Err(AppError::Conflict(
                "stop the task before deleting it".into(),
            ));
        }
        // A parked (or resting) task being deleted may still hold a live browser tab handoff
        // (SPEC-578): clear it before removing the row.
        self.clear_task_browser_actions(&task.sandbox_id, &task.id, None)
            .await;
        let attempts = self.deps.store.attempts(&task.id).await?;
        if let Some(path) = &task.worktree_path {
            let repo = self.sandbox_repo(&task.sandbox_id);
            let root = self.sandbox_dir(&task.sandbox_id).join("worktrees");
            if let Err(err) = self
                .deps
                .git
                .discard_worktree(
                    &repo,
                    std::path::Path::new(path),
                    &root,
                    task.branch.as_deref(),
                )
                .await
            {
                tracing::warn!(task = %task.id, error = %err, "could not discard the task worktree");
            }
        }
        // Tasks waiting for this one need a person now (TSK-012).
        self.block_successors_deleted(&task).await;
        let deleted_in = task.sandbox_id.clone();
        let fork_neighbours = self.fork_neighbours(&task.id).await;
        if !self.deps.store.delete_task(&task.id).await? {
            return Err(AppError::NotFound);
        }
        // Its source and its forks no longer link to it (SPEC-628 FRK-008).
        for neighbour in &fork_neighbours {
            self.publish_task(neighbour).await;
        }
        // A start rule naming the deleted task now sees it as ended (SPEC-017), and a deleted
        // supertask no longer holds its project (SPEC-071).
        self.advance_rule_chains(&deleted_in).await;
        // A deleted onboarding task leaves its sandbox to start onboarding again (SPEC-106).
        if task.origin == TaskOrigin::Onboarding
            && let Err(err) = self.refresh_onboarding(&deleted_in).await
        {
            tracing::warn!(sandbox = %deleted_in, error = %err, "could not refresh onboarding");
        }
        if task.supertask {
            self.drain_queue().await;
        }
        let runs = self.config.data_dir.join("runs");
        for attempt in attempts {
            let dir = std::path::PathBuf::from(&attempt.run_dir);
            if dir.starts_with(&runs) {
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
        let _ = std::fs::remove_dir_all(
            self.config
                .data_dir
                .join("transcripts")
                .join(task.id.as_str()),
        );
        let attachments = self.settle_attachments(&task).await;
        self.forget_runtime(&task.id);
        // A tool's deletion, and anyone's of a task that is not theirs, names the task and its
        // owner (SPEC-490 OWN-005); an owner's own keeps the task's name alone.
        let tool = caller_detail.map(|detail| ToolAudit { actor, detail });
        let detail = match self.tidy_audit(ctx, &task, tool).await {
            Some((_, detail)) => detail.to_string(),
            None => format!("#{} {}", task.number, task.title),
        };
        let _ = self
            .deps
            .store
            .audit(
                self.now(),
                actor,
                "task.deleted",
                Some(task.id.as_str()),
                Some(&detail),
            )
            .await;
        self.events.publish(
            Some(task.sandbox_id.clone()),
            false,
            yulius_contracts::events::UiEvent::TaskRemoved {
                task_id: task.id.as_str().to_owned(),
            },
        );
        Ok(attachments)
    }

    /// Records the caller's feedback (ANL-002). Read access suffices.
    ///
    /// # Errors
    /// `Invalid` verdict.
    pub async fn task_feedback(
        &self,
        ctx: &AuthContext,
        id: &str,
        verdict: &str,
        comment: &str,
    ) -> AppResult<()> {
        if verdict != "correct" && verdict != "incorrect" {
            return Err(AppError::Invalid(
                "verdict must be correct or incorrect".into(),
            ));
        }
        let task = self.load_task(ctx, id, Action::View).await?;
        let comment: String = comment.chars().take(2000).collect();
        self.deps
            .store
            .put_feedback(&FeedbackRecord {
                task_id: task.id,
                user_id: ctx.user.id.clone(),
                verdict: verdict.to_owned(),
                comment,
                at: self.now(),
            })
            .await
    }

    /// Whether a status counts toward "active" lists.
    #[must_use]
    pub fn is_active_status(status: TaskStatus) -> bool {
        !matches!(
            status,
            TaskStatus::Closed | TaskStatus::Stopped(_) | TaskStatus::Failed(_)
        )
    }
}

/// The model a task set to `own` runs instead, when its live run was launched with its
/// fallback (SPEC-482 FBK-009). A run launched with any other model than `own` is not on a
/// fallback: a default task's run started on Fable before the default became Opus 5.5 keeps
/// Fable until its next launch, and its details must not read "Opus 5.5 was used up"
/// (SPEC-493, review of fix 1a).
fn fell_back_to(own: &str, launched: Option<String>) -> Option<String> {
    launched
        .filter(|launched| yulius_domain::harness::fallback_model(own) == Some(launched.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SPEC-482 FBK-009, SPEC-493: a task's details name another model than its own only when
    /// its run was launched with its fallback.
    #[test]
    fn a_fallback_is_named_only_for_a_run_launched_with_it() {
        let (fable, opus) = ("claude-fable-5-2", "claude-opus-5-5");
        let launched = |model: &str| Some(model.to_owned());
        assert_eq!(super::fell_back_to(fable, launched(opus)), launched(opus));
        assert_eq!(
            super::fell_back_to("claude-fable-5-1", launched(opus)),
            launched(opus)
        );
        // A default task's run that still runs Fable from before the default changed.
        assert_eq!(super::fell_back_to(opus, launched(fable)), None);
        assert_eq!(super::fell_back_to(fable, launched(fable)), None);
        assert_eq!(
            super::fell_back_to("claude-sonnet-5-5", launched(opus)),
            None
        );
        assert_eq!(super::fell_back_to(fable, None), None);
    }

    #[test]
    fn titles_from_prompts() {
        assert_eq!(
            title_from_prompt("\n  Make me an online store \nwith 3D"),
            "Make me an online store"
        );
        assert_eq!(title_from_prompt("   "), "Untitled task");
        let long = "x".repeat(100);
        assert_eq!(title_from_prompt(&long).chars().count(), TITLE_MAX + 1);
        // SPEC-124 INL-008: a file in the text, or on a line of its own, is not part of a title.
        assert_eq!(
            title_from_prompt("@/srv/a.png\nThis part @'/srv/b.png' looks wrong"),
            "This part looks wrong"
        );
    }

    #[test]
    fn unknown_metrics_stay_unknown() {
        let unknown = MetricsRecord::default();
        let known = MetricsRecord {
            input_tokens: Some(10),
            model: Some("m".into()),
            ..MetricsRecord::default()
        };
        let sum = sum_metrics(std::slice::from_ref(&unknown));
        assert_eq!(sum.input_tokens, None);
        let sum = sum_metrics(&[unknown, known.clone(), known]);
        assert_eq!(sum.input_tokens, Some(20));
        assert_eq!(sum.output_tokens, None);
        assert_eq!(sum.models, vec!["m".to_owned()]);
    }

    /// SPEC-087 TIM-002: background work left by an idle task keeps its working stretch (the task
    /// reads Working); none left ends it; not known yet changes nothing; a task that is not idle
    /// is decided by its status and activity alone.
    #[test]
    fn background_work_decides_an_idle_task_s_working_stretch() {
        let running = TaskStatus::Running;
        assert_eq!(
            idle_stretch(running, Some(Activity::Waiting), Some(1)),
            Some(true)
        );
        assert_eq!(
            idle_stretch(running, Some(Activity::Done), Some(0)),
            Some(false)
        );
        assert_eq!(idle_stretch(running, Some(Activity::Waiting), None), None);
        assert_eq!(
            idle_stretch(running, Some(Activity::Working), Some(0)),
            None
        );
        assert_eq!(
            idle_stretch(running, Some(Activity::NeedsAttention), Some(0)),
            None
        );
        assert_eq!(
            idle_stretch(TaskStatus::Queued, Some(Activity::Waiting), Some(0)),
            None
        );
    }

    /// SPEC-315: the stretch an idle task with background work continues stays remembered until
    /// its start is recorded; a write the task's change refused leaves it for the task's own
    /// wake-up, and only the stretch that was used is forgotten.
    #[test]
    fn an_ended_stretch_is_forgotten_only_once_recorded() {
        let runtime = crate::supervisor::TaskRuntime::new();
        let ended = EndedStretch {
            since: Timestamp(1_000),
            state_at: Timestamp(5_000),
        };
        let remembered = |runtime: &crate::supervisor::TaskRuntime| {
            runtime.ended_stretch.lock().ok().and_then(|slot| *slot)
        };
        let remember = |runtime: &crate::supervisor::TaskRuntime, ended| {
            if let Ok(mut slot) = runtime.ended_stretch.lock() {
                *slot = Some(ended);
            }
        };
        remember(&runtime, ended);
        assert_eq!(runtime.ended_stretch_from(Timestamp(6_000)), None);
        assert_eq!(runtime.ended_stretch_from(Timestamp(5_000)), Some(ended));
        // The write was refused: nothing is forgotten.
        assert_eq!(remembered(&runtime), Some(ended), "kept for the wake-up");
        // Another stretch ended since: the one used is not it.
        let later = EndedStretch {
            since: Timestamp(7_000),
            state_at: Timestamp(8_000),
        };
        remember(&runtime, later);
        runtime.forget_ended_stretch(ended);
        assert_eq!(remembered(&runtime), Some(later));
        runtime.forget_ended_stretch(later);
        assert_eq!(remembered(&runtime), None, "recorded, so used up");
    }

    /// SPEC-309 WSW-001/WSW-002: a task that goes on by itself from the idle state its stretch
    /// ended in continues that stretch; after any change of state in between, or with none
    /// remembered, it starts a new one.
    #[test]
    fn an_ended_stretch_continues_only_from_the_same_idle_state() {
        let ended = EndedStretch {
            since: Timestamp(1_000),
            state_at: Timestamp(5_000),
        };
        assert_eq!(
            continued_stretch(Some(ended), Timestamp(5_000)),
            Some(Timestamp(1_000))
        );
        assert_eq!(continued_stretch(Some(ended), Timestamp(6_000)), None);
        assert_eq!(continued_stretch(None, Timestamp(5_000)), None);
    }
}
