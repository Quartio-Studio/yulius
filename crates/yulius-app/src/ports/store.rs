//! Persistence ports, split per area. One adapter (SQLite) implements all of them.
//!
//! Compare-and-set methods return `Ok(false)` when the expected state no longer holds; callers
//! treat that as a lost race (one durable outcome, SPEC-002 §6).

use async_trait::async_trait;
use yulius_domain::ids::{AccountId, AttemptId, SandboxId, StepId, TaskId, UserId};
use yulius_domain::permission::AccessLevel;
use yulius_domain::task::{Activity, AttemptState, TaskStatus};
use yulius_domain::time::Timestamp;

use crate::error::AppResult;
use crate::model::{
    AccountChange, AccountRecord, AccountStatus, ApiTokenRecord, AttemptRecord, CachedAccess,
    ControlRequest, DeviceGrantBounds, DeviceGrantInsert, DeviceGrantRecord, FeedbackRecord,
    GitHubTokenRecord, InstanceRecord, MessageRecord, MetricsRecord, PersonPause,
    ProviderSessionRecord, RecordReservation, RecountOutcome, ReviewRoundRecord, RunFacts,
    SandboxRecord, ScopeClaimRecord, Sealed, StepRecord, SwitchDecisionRecord, TaskRecord,
    TaskTimes, UserRecord, WebSessionRecord,
};

/// Instance singleton and setup.
#[async_trait]
pub trait InstanceStore: Send + Sync {
    /// The instance row, if initialized.
    async fn instance(&self) -> AppResult<Option<InstanceRecord>>;
    /// Creates the instance row if absent (idempotent); returns the current row.
    async fn init_instance(
        &self,
        public_url: &str,
        setup_token_hash: &str,
    ) -> AppResult<InstanceRecord>;
    /// Replaces the setup token hash while setup is pending.
    async fn set_setup_token_hash(&self, hash: &str) -> AppResult<()>;
    /// Atomically creates the superadmin and completes setup. Fails with `Conflict` when a
    /// superadmin already exists.
    async fn complete_setup(&self, superadmin: &UserRecord, at: Timestamp) -> AppResult<()>;
    /// Stores GitHub App credentials and the owner.
    async fn set_github_app(
        &self,
        sealed: &Sealed,
        owner_login: &str,
        owner_kind: &str,
    ) -> AppResult<()>;
    /// Records the App installation id.
    async fn set_installation(&self, installation_id: Option<u64>) -> AppResult<()>;
    /// Updates the public URL.
    async fn set_public_url(&self, url: &str) -> AppResult<()>;
    /// Replaces the recovery code hash, clearing failures and the lock (ACC-011).
    async fn set_recovery_code(&self, hash: &str) -> AppResult<()>;
    /// Counts a wrong recovery code atomically; at `max_failures` the code is erased and
    /// recovery locked at `at`. Returns (failures, locked).
    async fn record_recovery_failure(
        &self,
        at: Timestamp,
        max_failures: u32,
    ) -> AppResult<(u32, bool)>;
}

/// Users and GitHub tokens.
#[async_trait]
pub trait UserStore: Send + Sync {
    /// User by id.
    async fn user(&self, id: &UserId) -> AppResult<Option<UserRecord>>;
    /// Whether `user` wants teammates to ask before taking control of their tasks (SPEC-510
    /// TKC-003); false for an unknown user.
    async fn control_ask_first(&self, user: &UserId) -> AppResult<bool>;
    /// Saves `user`'s choice of [`UserStore::control_ask_first`].
    async fn set_control_ask_first(&self, user: &UserId, ask_first: bool) -> AppResult<()>;
    /// User by GitHub login (case-insensitive).
    async fn user_by_login(&self, login: &str) -> AppResult<Option<UserRecord>>;
    /// User by GitHub numeric id.
    async fn user_by_github_id(&self, github_id: u64) -> AppResult<Option<UserRecord>>;
    /// The superadmin.
    async fn superadmin(&self) -> AppResult<Option<UserRecord>>;
    /// All users.
    async fn users(&self) -> AppResult<Vec<UserRecord>>;
    /// Inserts a user (`Conflict` on duplicate login).
    async fn insert_user(&self, user: &UserRecord) -> AppResult<()>;
    /// Updates flags.
    async fn update_user_flags(
        &self,
        id: &UserId,
        disabled_at: Option<Option<Timestamp>>,
        is_instance_admin: Option<bool>,
    ) -> AppResult<()>;
    /// Replaces a user's password hash (superadmin recovery, ACC-011).
    async fn set_password_hash(&self, id: &UserId, phc: &str) -> AppResult<()>;
    /// Links GitHub identity details after OAuth.
    async fn link_github(
        &self,
        id: &UserId,
        github_id: u64,
        login: &str,
        display_name: &str,
        avatar_url: Option<&str>,
    ) -> AppResult<()>;
    /// Stores the user's GitHub token.
    async fn save_github_token(&self, token: &GitHubTokenRecord, at: Timestamp) -> AppResult<()>;
    /// The user's GitHub token.
    async fn github_token(&self, user: &UserId) -> AppResult<Option<GitHubTokenRecord>>;
}

/// Web sessions, CLI tokens, device grants and OAuth states.
#[async_trait]
pub trait SessionStore: Send + Sync {
    /// Inserts a web session.
    async fn insert_web_session(&self, session: &WebSessionRecord) -> AppResult<()>;
    /// Web session by cookie hash.
    async fn web_session(&self, id_hash: &str) -> AppResult<Option<WebSessionRecord>>;
    /// Revokes one session.
    async fn revoke_web_session(&self, id_hash: &str, at: Timestamp) -> AppResult<()>;
    /// Revokes all sessions and tokens of a user.
    async fn revoke_user_credentials(&self, user: &UserId, at: Timestamp) -> AppResult<()>;
    /// Inserts an API token.
    async fn insert_api_token(&self, token: &ApiTokenRecord) -> AppResult<()>;
    /// API token by hash (not revoked).
    async fn api_token(&self, token_hash: &str) -> AppResult<Option<ApiTokenRecord>>;
    /// A user's live (not revoked) API tokens, newest first.
    async fn api_tokens_of(&self, user: &UserId) -> AppResult<Vec<ApiTokenRecord>>;
    /// Revokes the user's token `id`; `false` when they have no such live token.
    async fn revoke_api_token(&self, user: &UserId, id: &str, at: Timestamp) -> AppResult<bool>;
    /// Records a token's last use.
    async fn touch_api_token(&self, id: &str, at: Timestamp) -> AppResult<()>;
    /// Inserts a device grant unless its client or the instance already holds `bounds` live
    /// grants (not expired at `grant.created_at`, not consumed); deletes expired and consumed
    /// grants first, in the same transaction.
    async fn insert_device_grant(
        &self,
        grant: &DeviceGrantRecord,
        bounds: DeviceGrantBounds,
    ) -> AppResult<DeviceGrantInsert>;
    /// Deletes device grants expired at `now` (any status) and consumed ones; returns how many.
    async fn purge_device_grants(&self, now: Timestamp) -> AppResult<usize>;
    /// Device grant by device-code hash.
    async fn device_grant_by_device(
        &self,
        device_code_hash: &str,
    ) -> AppResult<Option<DeviceGrantRecord>>;
    /// Device grant by user code.
    async fn device_grant_by_user_code(
        &self,
        user_code: &str,
    ) -> AppResult<Option<DeviceGrantRecord>>;
    /// Sets status/user/token of a pending grant; `Ok(false)` if not pending.
    async fn resolve_device_grant(
        &self,
        user_code: &str,
        status: &str,
        user: Option<&UserId>,
        token: Option<&Sealed>,
    ) -> AppResult<bool>;
    /// Approves the pending grant `user_code` for `token`'s user with the `sealed` token and
    /// inserts `token`, in one transaction: the token exists only when this call changed a pending
    /// grant (#725); `Ok(false)` if not pending.
    async fn approve_device_grant(
        &self,
        user_code: &str,
        token: &ApiTokenRecord,
        sealed: &Sealed,
    ) -> AppResult<bool>;
    /// Marks an approved grant consumed and clears its sealed token; `Ok(false)` if not approved.
    async fn consume_device_grant(&self, device_code_hash: &str) -> AppResult<bool>;
    /// Stores an OAuth state, after forgetting the expired ones; `Ok(false)`, storing nothing,
    /// while `max_live` unexpired states are kept (a start needs no sign-in, so the table is
    /// bounded: SPEC-483 A4).
    async fn insert_oauth_state(
        &self,
        state_hash: &str,
        next_path: &str,
        at: Timestamp,
        expires_at: Timestamp,
        max_live: usize,
    ) -> AppResult<bool>;
    /// Removes and returns an unexpired OAuth state's next path.
    async fn take_oauth_state(&self, state_hash: &str, now: Timestamp)
    -> AppResult<Option<String>>;
}

/// GitHub permission cache.
#[async_trait]
pub trait PermissionStore: Send + Sync {
    /// Cached access.
    async fn cached_access(
        &self,
        user: &UserId,
        sandbox: &SandboxId,
    ) -> AppResult<Option<CachedAccess>>;
    /// Stores access.
    async fn put_access(
        &self,
        user: &UserId,
        sandbox: &SandboxId,
        level: AccessLevel,
        at: Timestamp,
    ) -> AppResult<()>;
    /// Drops a user's cache (sign-in, disable).
    async fn clear_access(&self, user: &UserId) -> AppResult<()>;
    /// A counter that grows with every write that can change who may type into a terminal: a
    /// task's owner (hand-over, take-over, delete), a sandbox's removal, a user's flags or GitHub
    /// link, a revoked session or token, a cached GitHub level that changed, a cleared cache.
    /// Read in memory, without the database: a terminal viewer's write grant holds while it is
    /// unchanged (SPEC-118 KEY-002).
    fn access_epoch(&self) -> u64;
}

/// Sandboxes.
#[async_trait]
pub trait SandboxStore: Send + Sync {
    /// Inserts a sandbox (`Conflict` when the repository is already linked).
    async fn insert_sandbox(&self, sandbox: &SandboxRecord) -> AppResult<()>;
    /// Sandbox by id (including removed).
    async fn sandbox(&self, id: &SandboxId) -> AppResult<Option<SandboxRecord>>;
    /// Active sandbox by slug.
    async fn sandbox_by_slug(&self, slug: &str) -> AppResult<Option<SandboxRecord>>;
    /// Active sandbox by repository.
    async fn sandbox_by_repo(&self, owner: &str, name: &str) -> AppResult<Option<SandboxRecord>>;
    /// Active sandboxes.
    async fn sandboxes(&self) -> AppResult<Vec<SandboxRecord>>;
    /// Removed sandboxes, oldest removal first (their leftovers, SPEC-215).
    async fn removed_sandboxes(&self) -> AppResult<Vec<SandboxRecord>>;
    /// Removed sandboxes whose port ranges still have a reservation, lowest first.
    async fn retiring_port_owners(&self) -> AppResult<Vec<SandboxRecord>>;
    /// Releases a removed sandbox's reservation after its holders and listeners have ended.
    async fn release_removed_ports(&self, id: &SandboxId) -> AppResult<()>;
    /// Next free port base (multiples of `count` from `start`).
    async fn next_port_base(&self, start: u16, count: u16) -> AppResult<u16>;
    /// Replaces the profile JSON.
    async fn set_profile(&self, id: &SandboxId, profile_json: &str) -> AppResult<()>;
    /// Replaces the recorded default branch (an empty repository's, SPEC-241 EMP-002).
    async fn set_default_branch(&self, id: &SandboxId, branch: &str) -> AppResult<()>;
    /// Sets onboarding state and task.
    async fn set_onboarding(
        &self,
        id: &SandboxId,
        state: &str,
        task: Option<&TaskId>,
    ) -> AppResult<()>;
    /// Moves the onboarding state from `from` to `to` only while it is still `from`; `false`
    /// (nothing written) when it changed meanwhile (SPEC-153 OLC-001).
    async fn transition_onboarding(&self, id: &SandboxId, from: &str, to: &str) -> AppResult<bool>;
    /// Marks removed.
    async fn remove_sandbox(&self, id: &SandboxId, at: Timestamp) -> AppResult<()>;
    /// Records the live playground `id` as the GitHub repository `owner/name` (SPEC-176), only
    /// while it is still a playground; `false` (nothing written) otherwise. `Conflict` when
    /// another sandbox holds that repository. Access changes, so the access epoch grows.
    async fn move_to_github(
        &self,
        id: &SandboxId,
        owner: &str,
        name: &str,
        github_repo_id: Option<u64>,
    ) -> AppResult<bool>;
    /// Renames the slug of a removed sandbox of `owner/name` holding `slug` to
    /// `<slug>-removed-<removed_at ms>`, freeing it for the same repository added again; `false`
    /// when no such removed sandbox holds it.
    async fn release_removed_slug(&self, slug: &str, owner: &str, name: &str) -> AppResult<bool>;
    /// Records `by`'s request to purge the playground `id`'s code (SPEC-171); `false` when one
    /// is already recorded.
    async fn request_purge(&self, id: &SandboxId, by: &UserId, at: Timestamp) -> AppResult<bool>;
    /// Sandboxes whose purge was requested and is not done yet, oldest request first.
    async fn pending_purges(&self) -> AppResult<Vec<SandboxId>>;
    /// Marks the purge of `id` done; `false` when it was done already.
    async fn finish_purge(&self, id: &SandboxId, at: Timestamp) -> AppResult<bool>;
}

/// Field updates for a task (only `Some` fields change).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskFieldUpdate {
    /// Title.
    pub title: Option<String>,
    /// Harness.
    pub harness: Option<yulius_domain::harness::Harness>,
    /// Branch.
    pub branch: Option<String>,
    /// Worktree.
    pub worktree_path: Option<String>,
    /// Spec path.
    pub spec_path: Option<String>,
    /// Model.
    pub model: Option<Option<String>>,
    /// Effort.
    pub effort: Option<Option<String>>,
    /// Archived time.
    pub archived_at: Option<Option<Timestamp>>,
    /// Gate block counter.
    pub gate_blocks: Option<u32>,
    /// Idle wake flag.
    pub wake_enabled: Option<bool>,
}

/// A task's English name from the namer (SPEC-709 ENG-002, ENG-003), applied in one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskNaming {
    /// Replace the title only while it is still this one (the title derived from the request):
    /// a title a person or the task's creator gave stays. `None` keeps the title.
    pub derived_title: Option<String>,
    /// The English title.
    pub title: String,
    /// The new title's branch: set with the title, only while the task has no worktree.
    pub branch: Option<String>,
    /// The English brief, stored whatever happens to the title.
    pub brief: String,
}

/// Field updates for an attempt's terminal transition or pids.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttemptUpdate {
    /// ptyhost pid.
    pub ptyhost_pid: Option<u32>,
    /// Child pid.
    pub child_pid: Option<u32>,
    /// End time.
    pub ended_at: Option<Timestamp>,
    /// Exit code.
    pub exit_code: Option<i32>,
    /// Exit reason.
    pub exit_reason: Option<String>,
}

/// Tasks, attempts, lineage, metrics, feedback and switch decisions.
#[async_trait]
pub trait TaskStore: Send + Sync {
    /// Inserts a task, allocating the next number in its sandbox; returns the stored record.
    async fn insert_task(&self, task: &TaskRecord) -> AppResult<TaskRecord>;
    /// Task by id.
    async fn task(&self, id: &TaskId) -> AppResult<Option<TaskRecord>>;
    /// Task by sandbox and number.
    async fn task_by_number(
        &self,
        sandbox: &SandboxId,
        number: u32,
    ) -> AppResult<Option<TaskRecord>>;
    /// Tasks of a sandbox, archived or not.
    async fn tasks(&self, sandbox: &SandboxId, archived: bool) -> AppResult<Vec<TaskRecord>>;
    /// Tasks in any of the given statuses (all sandboxes).
    async fn tasks_with_status(&self, statuses: &[TaskStatus]) -> AppResult<Vec<TaskRecord>>;
    /// CAS status change; `expected = None` means any. Sets `updated_at`, `closed_at`/
    /// `queued_at` as appropriate, and the state's time when the status or activity changes
    /// (SPEC-087 TIM-001).
    async fn transition_task(
        &self,
        id: &TaskId,
        expected: Option<TaskStatus>,
        next: TaskStatus,
        activity: Option<Activity>,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Starts an idle move only while its observed activity, update time and live attempt
    /// still match. A lost claim leaves the task and attempt in place (SPEC-611).
    async fn claim_idle_switch(
        &self,
        id: &TaskId,
        from: (Activity, Timestamp),
        attempt: &AttemptId,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Sets activity while running; the state's time moves only when it changes (SPEC-087).
    async fn set_activity(
        &self,
        id: &TaskId,
        activity: Option<Activity>,
        at: Timestamp,
    ) -> AppResult<()>;
    /// Sets the activity of a running task only while it still reads `from`: that activity
    /// (or none), entered at that state time (SPEC-213); whether it did.
    async fn set_activity_from(
        &self,
        id: &TaskId,
        from: (Option<Activity>, Timestamp),
        activity: Option<Activity>,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Flags a running task `needs_attention` at `at`, with the flag's `reason` (or none), in
    /// one statement (SPEC-472): from any other activity, or, with `from`, only while the task
    /// still reads that activity (or none), entered at that state time. Whether it did: a task
    /// that is not running, is flagged already or left `from` keeps its state and its reason.
    async fn flag_attention(
        &self,
        id: &TaskId,
        from: Option<(Option<Activity>, Timestamp)>,
        reason: Option<&crate::attention::AttentionRecord>,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Accepts Continue only for the ended status, attempt and archive the owner selected.
    /// Clears that archive and question atomically with Starting or the complete queued start.
    async fn claim_continuation(
        &self,
        selected: &TaskRecord,
        queue: Option<&crate::model::QueuedStart>,
        requested: Option<&AccountId>,
        at: Timestamp,
    ) -> AppResult<Option<crate::capacity::ContinuationAdmission>>;
    /// Queues the task `id`, which must read `expected`, and keeps how it is to start, in one
    /// step (SPEC-483 QST-001): [`Self::transition_task`] to `queued` and the start. `false`,
    /// and nothing changed, when the task no longer reads `expected`.
    async fn queue_task(
        &self,
        id: &TaskId,
        expected: TaskStatus,
        start: &crate::model::QueuedStart,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// How the queued task `id` is to start, as kept since it was queued this time. None for a
    /// task that is not queued, was queued without a start, or whose kept start is of an
    /// earlier wait in the queue.
    async fn queued_start(&self, id: &TaskId) -> AppResult<Option<crate::model::QueuedStart>>;
    /// The reason of the flag a running task reads now (SPEC-472), the one written when that
    /// flag was raised, and when it was raised. None for a task that reads no flag, for a flag
    /// raised without a reason and for a reason of an earlier flag.
    async fn task_attention(
        &self,
        id: &TaskId,
    ) -> AppResult<Option<(crate::attention::AttentionRecord, Timestamp)>>;
    /// Gives the flag a running task reads since `flagged` another `reason` (or none), at `at`:
    /// the flag stays as it is, with its time, and says what it now waits for (SPEC-472
    /// ATN-011). Whether anything changed: not for a task that left that flag, and not when the
    /// reason is the one it has.
    async fn replace_attention(
        &self,
        id: &TaskId,
        flagged: Timestamp,
        reason: Option<&crate::attention::AttentionRecord>,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Since when `task` is in its current state and working (SPEC-087 TIM-001), if it exists.
    async fn task_times(&self, task: &TaskId) -> AppResult<Option<TaskTimes>>;
    /// Records that `task`'s harness was drawn at creation (SPEC-505 RND-001, SPEC-520 RHM-003).
    async fn record_harness_draw(&self, task: &TaskId, at: Timestamp) -> AppResult<()>;
    /// Whether `task`'s harness was drawn at creation (SPEC-505 RND-001, SPEC-520 RHM-003).
    async fn harness_drawn(&self, task: &TaskId) -> AppResult<bool>;
    /// Records the start of `task`'s working stretch, or its end with `None` (SPEC-087
    /// TIM-002). The task's other times stay.
    async fn set_working_since(&self, task: &TaskId, since: Option<Timestamp>) -> AppResult<()>;
    /// The subscription a person chose for `task` (SPEC-629 RBL-005); `None` without one.
    async fn task_pin(&self, task: &TaskId) -> AppResult<Option<AccountId>>;
    /// Pins `task` to `account`, or ends its pin with `None` (SPEC-629 RBL-005).
    async fn set_task_pin(&self, task: &TaskId, account: Option<&AccountId>) -> AppResult<()>;
    /// Records the start or end of `task`'s working stretch like [`TaskStore::set_working_since`],
    /// only while the running task still reads `from`: that activity (or none) and those times
    /// (SPEC-315 FWS-001); whether it did.
    async fn set_working_since_from(
        &self,
        task: &TaskId,
        from: (Option<Activity>, TaskTimes),
        since: Option<Timestamp>,
    ) -> AppResult<bool>;
    /// A person's pause of `task` (SPEC-191 PER-001), if any.
    async fn person_pause(&self, task: &TaskId) -> AppResult<Option<PersonPause>>;
    /// Records `by`'s pause of `task`'s run `attempt` unless a pause is recorded; returns the
    /// pause in force.
    async fn set_person_pause(
        &self,
        task: &TaskId,
        by: &UserId,
        attempt: &AttemptId,
        at: Timestamp,
    ) -> AppResult<PersonPause>;
    /// Clears the pause of `task`; whether one was recorded.
    async fn clear_person_pause(&self, task: &TaskId, at: Timestamp) -> AppResult<bool>;
    /// The tasks a person paused, with their pauses (at most 1000).
    async fn person_paused_tasks(&self) -> AppResult<Vec<(TaskId, PersonPause)>>;
    /// The request for control of `task` that waits for its owner (SPEC-070), if any.
    async fn control_request(&self, task: &TaskId) -> AppResult<Option<ControlRequest>>;
    /// Records `by`'s request for control of `task` unless another person's request waits (one
    /// at a time); a request of `by` that already waits stays as it is. Returns whether `by`'s
    /// request waits now.
    async fn request_control(&self, task: &TaskId, by: &UserId, at: Timestamp) -> AppResult<bool>;
    /// Drops `by`'s waiting request for control of `task`; false when none of theirs waits.
    async fn drop_control_request(
        &self,
        task: &TaskId,
        by: &UserId,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Passes control of `task` from `from` to `to`, whose request waits, and drops the request,
    /// in one statement: false (and nothing changes) unless `from` still owns the task and `to`'s
    /// request still waits. `from` becomes the giver who may take it back, unless `to` is the
    /// giver recorded (it is handed back): then nobody is (SPEC-490 OWN-009).
    async fn pass_control(
        &self,
        task: &TaskId,
        from: &UserId,
        to: &UserId,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Who handed `task` over on request and may take it back (SPEC-490 OWN-009), if anyone.
    async fn control_from(&self, task: &TaskId) -> AppResult<Option<UserId>>;
    /// Gives `task` back from `owner` to `giver`, who handed it over, and drops any request and
    /// the giver, in one statement: false unless `owner` still owns it and `giver` is still the
    /// one recorded (SPEC-490 OWN-009).
    async fn take_back_control(
        &self,
        task: &TaskId,
        owner: &UserId,
        giver: &UserId,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Passes control of `task` from `from` to `to`, who takes it without asking (SPEC-510
    /// TKC-001), and drops any waiting request, in one statement: false unless `from` still owns
    /// the task and has not chosen to be asked first. `from` becomes the giver who may take it
    /// back, unless `to` is the giver recorded (it is taken back): then nobody is.
    async fn seize_control(
        &self,
        task: &TaskId,
        from: &UserId,
        to: &UserId,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Passes control of `task` from `from`, an owner who can no longer act, to `to` whatever
    /// request waits, and drops that request, in one statement: false unless `from` still owns
    /// the task (SPEC-070 R5). Nobody can take it back afterwards.
    async fn take_control(
        &self,
        task: &TaskId,
        from: &UserId,
        to: &UserId,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Appends `addition` to the prompt of a task that has never started (SPEC-052 QMS-002): it is
    /// `queued`, `chained` or `waiting_capacity` with no attempt and no provider session, and the
    /// prompt stays within `max_bytes`. One statement, so a start's compare-and-set to `starting`
    /// either follows it (and reads the addition) or makes it fail. Returns whether it appended.
    async fn append_unstarted_prompt(
        &self,
        id: &TaskId,
        addition: &str,
        max_bytes: usize,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Replaces the prompt of a task that has never started (SPEC-487 TCT-002), under the rule
    /// of [`Self::append_unstarted_prompt`] and only while the prompt is still `expected`: one
    /// statement, so a start either follows it (and reads the new prompt) or makes it fail, and
    /// a message queued into the request meanwhile is never overwritten. Returns whether it
    /// replaced.
    async fn replace_unstarted_prompt(
        &self,
        id: &TaskId,
        expected: &str,
        prompt: &str,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Gives the queued tasks `order` the queue slots they hold among themselves, in that
    /// order (SPEC-487 TCT-003): the earliest slot to the first; every other queued task keeps
    /// its slot. One transaction; nothing changes and false is returned unless every one of
    /// them is `queued`. Without ties only the named tasks' places change; where tasks shared
    /// a millisecond, the places from the first named slot on are spread a millisecond apart,
    /// in the order the queue then has, other tasks' included (their `updated_at` stays). A
    /// task's stored start (`queued_start`) keeps naming its place.
    async fn reorder_queued(&self, order: &[TaskId], at: Timestamp) -> AppResult<bool>;
    /// Appends `addition` to the prompt of a task created resting that never ran (SPEC-256
    /// LOB-005: the onboarding task before Start onboarding): it is `closed` with no attempt and no
    /// provider session, the prompt does not hold `addition` already, and it stays within
    /// `max_bytes`. One statement, as
    /// [`Self::append_unstarted_prompt`]. Returns whether it appended.
    async fn append_resting_prompt(
        &self,
        id: &TaskId,
        addition: &str,
        max_bytes: usize,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Stores `naming`'s brief and, while the task's title is still `derived_title`, its title
    /// (and branch, while it has no worktree). `true` when the title was replaced.
    async fn apply_task_naming(
        &self,
        id: &TaskId,
        naming: &TaskNaming,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// The task's English brief (SPEC-709), when the namer gave one.
    async fn task_brief(&self, id: &TaskId) -> AppResult<Option<String>>;
    /// Updates fields.
    async fn update_task(
        &self,
        id: &TaskId,
        update: &TaskFieldUpdate,
        at: Timestamp,
    ) -> AppResult<()>;
    /// Atomically charge one delivered Stop continuation against the current budget.
    async fn consume_stop_attempt(&self, id: &TaskId, ceiling: u32, at: Timestamp)
    -> AppResult<()>;
    /// Deletes a task and everything recorded for it (attempts, lineage, steps, messages to or
    /// from it, metrics, feedback, delivery, switch decisions, claims, its chain link and held
    /// prompts); references from automation runs, sandbox onboarding, chained successors and
    /// held prompts of other tasks are cleared. Returns whether it existed.
    async fn delete_task(&self, id: &TaskId) -> AppResult<bool>;
    /// Inserts an attempt (`Conflict` when another live attempt exists for the task).
    async fn insert_attempt(&self, attempt: &AttemptRecord) -> AppResult<()>;
    /// Attempt by id.
    async fn attempt(&self, id: &AttemptId) -> AppResult<Option<AttemptRecord>>;
    /// The recorded state, independently of optional run metadata.
    async fn attempt_state(&self, id: &AttemptId) -> AppResult<AttemptState>;
    /// Attempt by token hash.
    async fn attempt_by_token(&self, token_hash: &str) -> AppResult<Option<AttemptRecord>>;
    /// Attempts of a task in order.
    async fn attempts(&self, task: &TaskId) -> AppResult<Vec<AttemptRecord>>;
    /// Whether the task ever had an attempt (cheaper than [`Self::attempts`]).
    async fn has_attempts(&self, task: &TaskId) -> AppResult<bool>;
    /// The spawning/live attempt of a task.
    async fn live_attempt(&self, task: &TaskId) -> AppResult<Option<AttemptRecord>>;
    /// All spawning/live attempts.
    async fn live_attempts(&self) -> AppResult<Vec<AttemptRecord>>;
    /// CAS attempt state change (only allowed transitions per `AttemptState::can_become`).
    async fn transition_attempt(
        &self,
        id: &AttemptId,
        next: AttemptState,
        update: &AttemptUpdate,
    ) -> AppResult<bool>;
    /// Records the provider session id of an attempt.
    async fn set_attempt_session(&self, id: &AttemptId, session_id: &str) -> AppResult<()>;
    /// Upserts a lineage entry (by sandbox, harness, session id); a session already in another
    /// task's lineage is left as it is (SPEC-281).
    async fn upsert_provider_session(&self, record: &ProviderSessionRecord) -> AppResult<()>;
    /// Lineage of a task in the order its sessions were adopted (`last_seen`): the session
    /// adopted last, which watchers read and a resume continues, is last (SPEC-281 SSN-003).
    async fn provider_sessions(&self, task: &TaskId) -> AppResult<Vec<ProviderSessionRecord>>;
    /// Whether a provider session is already known in a sandbox.
    async fn provider_session_exists(
        &self,
        sandbox: &SandboxId,
        harness: &str,
        session_id: &str,
    ) -> AppResult<bool>;
    /// Upserts metrics for an attempt.
    async fn put_metrics(
        &self,
        attempt: &AttemptId,
        task: &TaskId,
        metrics: &MetricsRecord,
        at: Timestamp,
    ) -> AppResult<()>;
    /// Metrics of all attempts of a task.
    async fn task_metrics(&self, task: &TaskId) -> AppResult<Vec<MetricsRecord>>;
    /// Records the agent CLI version a run's transcript names (SPEC-461 CCM-011), beside its
    /// metrics; the other figures are left as they are.
    async fn set_run_cli_version(
        &self,
        attempt: &AttemptId,
        task: &TaskId,
        version: &str,
        at: Timestamp,
    ) -> AppResult<()>;
    /// Records the agent CLI version a run is taken to run until its transcript names one (a
    /// session restarted on a newer Claude Code that has written nothing yet, SPEC-461 CCM-013):
    /// a version the transcript named already stays, and one it names later replaces this.
    async fn assume_run_cli_version(
        &self,
        attempt: &AttemptId,
        task: &TaskId,
        version: &str,
        at: Timestamp,
    ) -> AppResult<()>;
    /// What each run of a task ran on: its attempt, the model that answered and its agent CLI
    /// version (each `None` while unknown).
    async fn task_run_facts(&self, task: &TaskId) -> AppResult<Vec<RunFacts>>;
    /// The agent CLI version of every live run that names one, with its task (SPEC-461
    /// CCM-013).
    async fn live_cli_versions(&self) -> AppResult<Vec<(TaskId, String)>>;
    /// Runs queued for one recount of their metrics from their transcripts: those recorded
    /// before schema version 23 and not recorded yet, oldest first (SPEC-091 RCT-003).
    async fn queued_metrics_recounts(&self) -> AppResult<Vec<AttemptId>>;
    /// Records a queued run's recount, in one transaction: with `metrics`, the run's stored
    /// figures are replaced (a model it does not name keeps the stored one); the figures after
    /// are recorded with the outcome (those before were when it was queued). `false` when the run was not queued (already
    /// recorded, or never queued): nothing changes (RCT-004).
    async fn finish_metrics_recount(
        &self,
        attempt: &AttemptId,
        outcome: RecountOutcome,
        metrics: Option<&MetricsRecord>,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Upserts feedback.
    async fn put_feedback(&self, feedback: &FeedbackRecord) -> AppResult<()>;
    /// Feedback of a task.
    async fn feedback(&self, task: &TaskId) -> AppResult<Vec<FeedbackRecord>>;
    /// Records a switch decision.
    async fn insert_switch(&self, decision: &SwitchDecisionRecord) -> AppResult<()>;
    /// Updates a switch outcome.
    async fn set_switch_outcome(&self, id: &str, outcome: &str) -> AppResult<()>;
    /// Switch decisions of a task.
    async fn switches(&self, task: &TaskId) -> AppResult<Vec<SwitchDecisionRecord>>;
}

/// Provider accounts.
#[async_trait]
pub trait AccountStore: Send + Sync {
    /// Inserts an account.
    async fn insert_account(&self, account: &AccountRecord) -> AppResult<()>;
    /// Account by id.
    async fn account(&self, id: &AccountId) -> AppResult<Option<AccountRecord>>;
    /// All accounts.
    async fn accounts(&self) -> AppResult<Vec<AccountRecord>>;
    /// Applies what a person changes on an account, as one write: its name, and the email they
    /// typed for it (SPEC-463 EML-004). A typed email stays until its person changes or removes
    /// it: a new sign-in keeps it and Claude's answer never replaces it. Removing it also clears
    /// Claude's check, so Claude is asked again. An empty change writes nothing.
    async fn update_account(
        &self,
        id: &AccountId,
        change: &AccountChange,
        at: Timestamp,
    ) -> AppResult<()>;
    /// Stores the email of the account's Claude account (`None`: unknown) and when Claude answered
    /// for it definitely (`None`: never, the background round asks again) (SPEC-244), only while
    /// the account still holds `credential`, the one the answer is for. `false` when it does not
    /// (signed in again meanwhile) and nothing was written. Beside an email a person typed, only
    /// the time of the answer is stored (SPEC-463 EML-004).
    async fn set_account_email(
        &self,
        id: &AccountId,
        credential: &Sealed,
        email: Option<&str>,
        checked_at: Option<Timestamp>,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Stores the sealed credential and status. A new credential is a new sign-in, perhaps of
    /// another Claude account: the email read from Claude and its check are cleared. An email a
    /// person typed stays (SPEC-463 EML-004).
    async fn set_account_credential(
        &self,
        id: &AccountId,
        credential: &Sealed,
        status: AccountStatus,
        at: Timestamp,
    ) -> AppResult<()>;
    /// Replaces the sealed credential with `refreshed`, a refresh of the same sign-in (a Codex
    /// run's `auth.json`, SPEC-503 CDX-006), only while the account still holds `previous`:
    /// status, error, usage and email stay as they are, so no status read earlier is written
    /// back. `false` when the account holds another credential or none (signed in again or out,
    /// removed, or another run's refresh stored first).
    async fn refresh_account_credential(
        &self,
        id: &AccountId,
        previous: &Sealed,
        refreshed: &Sealed,
        at: Timestamp,
    ) -> AppResult<bool>;
    /// Stores status, usage snapshot and error.
    async fn set_account_state(
        &self,
        id: &AccountId,
        status: AccountStatus,
        usage_json: Option<&str>,
        last_error: Option<&str>,
        at: Timestamp,
    ) -> AppResult<()>;
    /// Records a note about reading an account's usage (`usage: …`) as its last error unless
    /// another error is there: a sign-in or re-login error stays (ROT-009).
    async fn set_usage_error(&self, id: &AccountId, note: &str, at: Timestamp) -> AppResult<()>;
    /// Clears an account's last error when it is a note about reading its usage (`usage: …`);
    /// any other error stays.
    async fn clear_usage_error(&self, id: &AccountId, at: Timestamp) -> AppResult<()>;
    /// Deletes an account, with its billing cycle.
    async fn delete_account(&self, id: &AccountId) -> AppResult<()>;
    /// Sets the billing cycle a person gave for an account (SPEC-651 BIL-001), or removes it
    /// (`None`; removing none is no error). A new sign-in or a rename keeps it (BIL-005).
    async fn set_account_billing(
        &self,
        id: &AccountId,
        cycle: Option<yulius_domain::billing::BillingCycle>,
        at: Timestamp,
    ) -> AppResult<()>;
    /// The billing cycle of every account that has one.
    async fn account_billing(
        &self,
    ) -> AppResult<Vec<(AccountId, yulius_domain::billing::BillingCycle)>>;
    /// Token totals per account of the runs started at or after `since`.
    async fn account_tokens(&self, since: Timestamp)
    -> AppResult<Vec<crate::model::AccountTokens>>;
}

/// The round a reviewer start matched in the task's current pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewStart {
    /// Unknown, already merged, or sent before the current round.
    Ignored,
    /// The subagent linked to its launch or resumed an unfinished round.
    Active,
    /// A new round was reserved for a previously reported reviewer.
    Continued,
}

/// Steps, messages, scope claims and record numbers.
#[async_trait]
pub trait CoordinationStore: Send + Sync {
    /// Replaces the step list of a task (records events for status changes).
    async fn replace_steps(
        &self,
        task: &TaskId,
        steps: &[StepRecord],
        actor: &str,
        at: Timestamp,
    ) -> AppResult<()>;
    /// Steps of a task in order.
    async fn steps(&self, task: &TaskId) -> AppResult<Vec<StepRecord>>;
    /// How many steps the task's plan had when its first step was finished (done or skipped):
    /// kept once by the step write that finished it ([`Self::replace_steps`],
    /// [`Self::update_step`]), so a plan that grew later can say so (SPEC-484 PLN-009). `None`
    /// while no step is finished, and for an unknown task.
    async fn plan_first_steps(&self, task: &TaskId) -> AppResult<Option<u32>>;
    /// Keeps what the task's spec says of its work, the `status` of its frontmatter as written
    /// (SPEC-491 DON-004); `None` when the spec names none. Returns whether it changed.
    async fn set_spec_status(&self, task: &TaskId, status: Option<&str>) -> AppResult<bool>;
    /// Records that another task's pull request `pr`, merged into the integration branch as
    /// `merged_sha`, delivered this task's result (SPEC-702 FB-002); a later record replaces it.
    async fn set_delivered_by(
        &self,
        task: &TaskId,
        pr: u64,
        merged_sha: Option<&str>,
        at: Timestamp,
    ) -> AppResult<()>;
    /// The pull request [`Self::set_delivered_by`] recorded for `task`, and its merge commit.
    async fn delivered_by(&self, task: &TaskId) -> AppResult<Option<(u64, Option<String>)>>;
    /// What the task's spec said of its work when Yulius last read it. `None` for a task without
    /// a spec, one whose spec was never read, and an unknown task.
    async fn spec_status(&self, task: &TaskId) -> AppResult<Option<String>>;
    /// When each step of a task last started and finished, from `step_events`.
    async fn step_timings(&self, task: &TaskId) -> AppResult<Vec<crate::model::StepTiming>>;
    /// Updates one step and records an event; `NotFound` if absent. It ends a person's decision
    /// on the step (SPEC-702 FB-001).
    async fn update_step(
        &self,
        step: &StepId,
        status: &str,
        note: Option<&str>,
        actor: &str,
        at: Timestamp,
    ) -> AppResult<StepRecord> {
        self.update_step_with_decision(step, status, note, false, actor, at)
            .await
    }
    /// [`Self::update_step`] that also records, in the same write, whether a person decided to
    /// leave the blocked step undone (`decided`, kept only for a blocked step).
    async fn update_step_with_decision(
        &self,
        step: &StepId,
        status: &str,
        note: Option<&str>,
        decided: bool,
        actor: &str,
        at: Timestamp,
    ) -> AppResult<StepRecord>;
    /// Inserts a message and receipts for the recipients. Nothing in the product writes messages
    /// since SPEC-028; tests seed the old rows a project's export still carries.
    async fn insert_message(&self, message: &MessageRecord, recipients: &[TaskId])
    -> AppResult<()>;
    /// Messages of a sandbox involving a task (sent or received), newest last: history, for a
    /// project's export.
    async fn task_messages(&self, task: &TaskId, limit: u32) -> AppResult<Vec<MessageRecord>>;
    /// Inserts a review round (SPEC-493 REV-004).
    async fn insert_review_round(&self, round: &ReviewRoundRecord) -> AppResult<()>;
    /// Records one round per Codex child. A report can be the first event to reach the store.
    async fn record_codex_review_round(
        &self,
        task: &TaskId,
        subagent: &str,
        model: &str,
        head: Option<&str>,
        started_at: Timestamp,
        report: Option<(Timestamp, yulius_domain::review::Verdict)>,
    ) -> AppResult<()>;
    /// The review rounds of a task, oldest first: those of its open pull request only
    /// (`open_only`), else all.
    async fn review_rounds(
        &self,
        task: &TaskId,
        open_only: bool,
    ) -> AppResult<Vec<ReviewRoundRecord>>;
    /// Current rounds if any, otherwise the requested PR's latest landed rounds.
    async fn delivery_review_rounds(
        &self,
        task: &TaskId,
        pr: Option<u64>,
    ) -> AppResult<Vec<ReviewRoundRecord>>;
    /// Links a new reviewer, resumes an unfinished round, or reserves `continuation_id`
    /// for a reviewer that previously reported. Delayed events cannot change a later round.
    async fn start_review_subagent(
        &self,
        task: &TaskId,
        agent: &str,
        subagent: &str,
        continuation_id: &str,
        at: Timestamp,
    ) -> AppResult<ReviewStart>;
    /// Attaches the head read at a continued reviewer's start to the round it reserved,
    /// while its pull request is still open.
    async fn set_review_round_head(&self, id: &str, head: &str) -> AppResult<()>;
    /// The review rounds of the pull requests of `sandboxes` merged in `[from, to)` (either end
    /// open when `None`), the newest merges first, at most a bound's worth (SPEC-493 REV-006).
    async fn merged_review_rounds(
        &self,
        sandboxes: &[SandboxId],
        from: Option<Timestamp>,
        to: Option<Timestamp>,
    ) -> AppResult<Vec<ReviewRoundRecord>>;
    /// The model of an unfinished reviewer whose round matches the observation time.
    async fn unfinished_review_model_at(
        &self,
        task: &TaskId,
        subagent: &str,
        at: Timestamp,
    ) -> AppResult<Option<String>>;
    /// Notes the model or cut-off on the round that ran when the source record was written.
    /// An undated replay can identify a reviewer with a single round.
    async fn note_review_subagent(
        &self,
        task: &TaskId,
        subagent: &str,
        model: Option<&str>,
        cut_off: bool,
        at: Option<Timestamp>,
    ) -> AppResult<()>;
    /// Ends the open round run by `subagent` with its report: when, its verdict, and the model
    /// that answered when known. `false` when no open round is that subagent's.
    async fn end_review_round(
        &self,
        task: &TaskId,
        subagent: &str,
        at: Timestamp,
        verdict: Option<&str>,
        model_answered: Option<&str>,
    ) -> AppResult<bool>;
    /// Ends, with `subagent`'s report, the newest open round that no subagent was linked to and
    /// that started at or before `at`, links it to `subagent` and records the reviewer `agent`
    /// and its `model` as what ran (SPEC-633 RRE-001: its `SubagentStart` came before the round,
    /// and the reviewer may run as asked rather than as decided). Only while no round of the
    /// task carries `subagent`; `false` when none was ended.
    async fn end_unlinked_review_round(
        &self,
        task: &TaskId,
        ran: (&str, &str),
        subagent: &str,
        at: Timestamp,
        verdict: Option<&str>,
    ) -> AppResult<bool>;
    /// Inserts a scope claim.
    async fn insert_claim(&self, claim: &ScopeClaimRecord) -> AppResult<()>;
    /// Active claims of a sandbox.
    async fn active_claims(&self, sandbox: &SandboxId) -> AppResult<Vec<ScopeClaimRecord>>;
    /// Releases claims of a task (all when `pattern` is `None`); returns count.
    async fn release_claims(
        &self,
        task: &TaskId,
        pattern: Option<&str>,
        at: Timestamp,
    ) -> AppResult<u32>;
    /// Reserves a record number (SPEC-083); `false` when that number of that directory and
    /// prefix is already reserved.
    async fn reserve_record_number(&self, reservation: &RecordReservation) -> AppResult<bool>;
    /// The record numbers reserved in a sandbox's directory `dir`, oldest first.
    async fn record_reservations(
        &self,
        sandbox: &SandboxId,
        dir: &str,
    ) -> AppResult<Vec<RecordReservation>>;
}

/// Append-only audit log.
#[async_trait]
pub trait AuditStore: Send + Sync {
    /// Appends an entry.
    async fn audit(
        &self,
        at: Timestamp,
        actor: &str,
        action: &str,
        target: Option<&str>,
        detail: Option<&str>,
    ) -> AppResult<()>;
    /// The details of the newest `limit` entries of `action` about `target`, newest first.
    async fn audit_details(&self, target: &str, action: &str, limit: u32)
    -> AppResult<Vec<String>>;
    /// The entries about sandbox `slug` (target `<slug>`), its tasks (`<slug>#<n>`) and the
    /// targets `also` (its tasks' ids, as a person's armed merge names them) whose action is one
    /// of `actions`, written in `[from, to)` (open ends unbounded): the newest `limit`, oldest
    /// first, each with its target (SPEC-493 MQC-005).
    async fn audit_of_sandbox(
        &self,
        slug: &str,
        also: &[String],
        actions: &[&str],
        from: Option<Timestamp>,
        to: Option<Timestamp>,
        limit: u32,
    ) -> AppResult<Vec<(String, crate::automations::AuditEntry)>>;
    /// The newest entry of `action` about `target` written at `since` or later, if any.
    async fn last_audit(
        &self,
        target: &str,
        action: &str,
        since: Timestamp,
    ) -> AppResult<Option<crate::automations::AuditEntry>>;
}

/// Every store area; the SQLite adapter implements this.
pub trait Store:
    InstanceStore
    + UserStore
    + SessionStore
    + PermissionStore
    + SandboxStore
    + TaskStore
    + AccountStore
    + CoordinationStore
    + AuditStore
    + crate::ports::store_ext::ExtensionStores
{
}

impl<T> Store for T where
    T: InstanceStore
        + UserStore
        + SessionStore
        + PermissionStore
        + SandboxStore
        + TaskStore
        + AccountStore
        + CoordinationStore
        + AuditStore
        + crate::ports::store_ext::ExtensionStores
{
}
