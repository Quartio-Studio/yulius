//! The subscription pool at run time (SPEC-001 ROT-003/004/010/013, SPEC-002 ADR-17): pausing
//! tasks gently when no subscription has capacity, resuming them oldest first and staggered,
//! the provider readings behind the burn rate, and the capacity view with its forecast.
//!
//! A pause is a row in `capacity_pauses` plus the task status `waiting_capacity`; nothing is
//! ever typed into the agent to pause it. How the task is held depends on [`PauseKind`]:
//!
//! - `turn` / `prompt`: the agent sits at its turn boundary while the Stop or
//!   `UserPromptSubmit` hook answers "hold" (`202`) and the hook client keeps polling
//!   (`hooks.rs`); an agent without hooks is simply idle;
//! - `limit`: the CLI ended a turn with a usage limit and waits at its limit message; it always
//!   resumes by a native resume past the limit (SPEC-034), even on its own subscription;
//! - `start`: there is no process yet; the task starts when capacity returns.
//!
//! The resume loop ([`App::start_capacity_loop`]) wakes on new usage, a new or removed account,
//! a new pause, the earliest known reset, and every 5 minutes. It walks the open pauses oldest
//! first and resumes each task the policy places, waiting [`crate::context::AppConfig`]
//! `resume_stagger_ms` between two resumes: in place when the paused process's account has
//! capacity again (the held hook simply answers on its next poll), otherwise by a native resume
//! on the chosen account. A `limit` pause always takes the native resume past the limit.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Notify;
use yulius_contracts::api::admin::{
    CapacityAccount, CapacitySessions, CapacityView, PoolTokensView, TokenSpendView,
};
use yulius_contracts::hooks::{RateLimitWindow, RateLimits};
use yulius_domain::capacity::{
    ForecastInput, PoolMember, PoolTokens, Span, TokenRun, TokenSpend, WeeklySample,
};
use yulius_domain::ids::{AccountId, TaskId};
use yulius_domain::rotation::{self, AccountView, Decision, RotationInput, Trigger};
use yulius_domain::task::{Activity, TaskEvent, TaskStatus};
use yulius_domain::time::Timestamp;
use yulius_domain::usage::{AccountUsage, LIMIT_RESET_MAX_MS, ModelFamily, UsageWindow};

use crate::accounts::{account_usage, in_use_count, usage_view};
use crate::auth::{AuthContext, rfc3339};
use crate::context::App;
use crate::error::{AppError, AppResult};
use crate::model::{
    AccountRecord, PauseKind, PauseRecord, TaskRecord, USAGE_FROM_SESSION, UsageSampleRecord,
};
use crate::supervisor::RunStart;

/// Default wait between two resumes of paused tasks ("resumed gently").
pub const RESUME_STAGGER_MS: u64 = 20_000;
/// The resume loop re-checks at least this often while nothing wakes it.
const RECHECK: Duration = Duration::from_secs(5 * 60);
/// Shortest sleep of the resume loop before the next pass.
const MIN_RECHECK: Duration = Duration::from_secs(1);
/// `Retry-After` of a held hook: how often the hook client asks again.
pub const HOLD_RETRY_SECS: u64 = 10;
/// Longest held prompt carried to another account as the resumed session's prompt (an argv
/// element; Linux limits one to 128 KiB).
pub const CONTINUATION_MAX: usize = 100 * 1024;
/// A held hook asks again every [`HOLD_RETRY_SECS`] (a restart: every 2 s); one nobody asked
/// about for this long was given up by the CLI (an interrupt, the CLI's own hook timeout — 15 s
/// for sessions started before ADR-17 — or a killed hook client): the agent is not held any more.
pub const HOLD_LOST_MS: i64 = 45_000;
/// While a hook is held, the resume loop looks at least this often whether it still is.
const HOLD_CHECK: Duration = Duration::from_secs(15);
/// Usage readings are kept this long (the forecast reads 7 days).
const SAMPLE_RETENTION_MS: i64 = 8 * 24 * 3_600_000;
const WEEK_MS: i64 = 7 * 24 * 3_600_000;

/// A session's usage reading is stored at once when a window moved by this many points (or
/// reset, or crossed the threshold); smaller moves at most every [`SESSION_WRITE_MS`].
const SESSION_STEP: f64 = 1.0;
/// Shortest time between two stored session readings of one subscription that moved less than
/// [`SESSION_STEP`].
const SESSION_WRITE_MS: i64 = 15_000;
/// Burn-rate samples from session readings: at most this often per subscription (and at every
/// window reset).
const SESSION_SAMPLE_MS: i64 = 5 * 60_000;
/// An unchanged session reading still refreshes when the usage was last seen, at most this
/// often, so a subscription in use never looks stale (F 2026-10-11).
const SESSION_TOUCH_MS: i64 = 60_000;

/// The last session reading stored for a subscription.
#[derive(Debug, Clone, Copy)]
struct SessionReading {
    five_hour: Option<UsageWindow>,
    seven_day: Option<UsageWindow>,
    written: Timestamp,
    sampled: Timestamp,
}

/// Runtime state of the pool controller (owned by [`App`]).
#[derive(Default)]
pub struct CapacityState {
    wake: Notify,
    /// How often the resume loop was woken, for tests that a change wakes it.
    #[cfg(feature = "test-support")]
    wakes: std::sync::atomic::AtomicU64,
    /// The last session reading stored per subscription (ADR-17: usage from the sessions).
    sessions: Mutex<HashMap<AccountId, SessionReading>>,
    /// When each subscription's usage may be asked for again (ROT-009 back-off), shared by the
    /// background round and on-demand reads so neither hammers the provider (F 2026-10-11).
    pub(crate) usage_not_before: tokio::sync::Mutex<HashMap<AccountId, Timestamp>>,
    /// When each subscription's email may be asked for again after a temporary failure
    /// (SPEC-244 SUB-004).
    pub(crate) email_not_before: tokio::sync::Mutex<HashMap<AccountId, Timestamp>>,
    /// The last usage round asked for by opening the subscriptions list (debounced).
    pub(crate) usage_asked: Mutex<Option<Timestamp>>,
    /// Each agent's accounts' state at the last resume pass (usable, every one to sign in again,
    /// none), in `Harness::ALL`'s order: when it changes, the paused tasks are shown again, so their `waits_for_account`
    /// follows (SPEC-246 CLA-004).
    accounts_seen: Mutex<Option<Vec<crate::account_gate::AgentAccounts>>>,
    /// Held while a subscription's stored usage is read, changed and written back
    /// ([`App::change_account_usage`]: a limit Claude reported, a session's reading, a
    /// provider's reading; and a new sign-in), so none of them writes over what another stored
    /// meanwhile: a limit recorded during a reading stays (SPEC-464 UCL-004). The write that
    /// marks a subscription refused takes it too, so no usage write stores the status it read
    /// before (#1211). Never held across a request to the provider.
    pub(crate) usage_writes: tokio::sync::Mutex<()>,
    /// The deadline of a refresh in milliseconds when a test set one (0: the default,
    /// [`crate::accounts::USAGE_REFRESH_DEADLINE`]).
    pub(crate) refresh_deadline_ms: std::sync::atomic::AtomicU64,
}

/// A window of Claude Code's status line input as a usage window of `minutes`; `None` without a
/// sane percentage. A reset time in the past or more than a week and a day ahead is unknown.
fn session_window(
    window: Option<RateLimitWindow>,
    minutes: u32,
    now: Timestamp,
) -> Option<UsageWindow> {
    let window = window?;
    let used = window
        .used_percentage
        .filter(|p| p.is_finite() && (0.0..=1_000.0).contains(p))?;
    let resets_at = window
        .resets_at
        .and_then(|s| s.checked_mul(1_000))
        .map(Timestamp)
        .filter(|at| *at > now && at.millis_since(now) <= LIMIT_RESET_MAX_MS);
    Some(UsageWindow {
        used_percent: Some(used),
        window_minutes: Some(minutes),
        resets_at,
    })
}

/// Whether a new reading of a window must be stored at once: it appeared, reset, moved by
/// [`SESSION_STEP`] or more, or crossed the switch threshold.
fn moved_much(before: Option<UsageWindow>, after: Option<UsageWindow>) -> bool {
    match (before, after) {
        (None, None) => false,
        (Some(b), Some(a)) => {
            let (b_used, a_used) = (
                b.known_percent().unwrap_or(0.0),
                a.known_percent().unwrap_or(0.0),
            );
            b.resets_at != a.resets_at
                || (a_used - b_used).abs() >= SESSION_STEP
                || (b_used < rotation::THRESHOLD) != (a_used < rotation::THRESHOLD)
        }
        _ => true,
    }
}

/// What happened to one paused task in a resume pass.
enum Resume {
    /// It resumed (in place, by a switch, or by starting).
    Resumed,
    /// Still no capacity for it; the earliest known time that may change.
    Waiting(Option<Timestamp>),
    /// The pause no longer applies (task gone or not paused); it was closed.
    Gone,
}

/// The next weekly reset of a window whose reset time may have passed (weekly windows reset at
/// the same time every week).
fn next_weekly_reset(window: &UsageWindow, now: Timestamp) -> Option<Timestamp> {
    let at = window.resets_at?;
    if at > now {
        return Some(at);
    }
    let weeks = now.millis_since(at) / WEEK_MS + 1;
    Some(at.plus_millis(weeks.saturating_mul(WEEK_MS)))
}

/// The family of the model a task set to `model` is launched with: the default model's when it
/// names none (Opus 5.5, bound by the weekly Opus window; SPEC-493). A limit
/// Claude reports for "the model of the request" is taken as this family's: a model switched
/// inside the session is not followed, and the next launch runs this one again.
#[must_use]
pub(crate) fn model_family(model: Option<&str>) -> ModelFamily {
    ModelFamily::of(Some(
        model.unwrap_or(yulius_domain::harness::DEFAULT_CLAUDE_MODEL),
    ))
}

/// The family of the default model.
#[must_use]
pub(crate) fn default_family() -> ModelFamily {
    model_family(None)
}

/// The model a run of a task set to `model` is launched with instead while no subscription can
/// run that model (SPEC-482): Opus 5.5 for a Fable model. None for the default model, which is
/// Opus 5.5 itself (SPEC-493 MDL-002): a default task waits.
#[must_use]
pub(crate) fn fallback_of(model: Option<&str>) -> Option<&'static str> {
    yulius_domain::harness::fallback_model(
        model.unwrap_or(yulius_domain::harness::DEFAULT_CLAUDE_MODEL),
    )
}

/// The family of the model a run was launched with (SPEC-482 FBK-005): `launched`, the model
/// its record names, else the one its task is set to (a run recorded before schema version 54).
#[must_use]
pub(crate) fn run_family(launched: Option<&str>, task_model: Option<&str>) -> ModelFamily {
    model_family(launched.or(task_model))
}

/// The model `task` runs: its own, else its agent's default (SPEC-511, SPEC-505).
pub(crate) fn task_model(task: &TaskRecord) -> Option<&str> {
    Some(
        task.model
            .as_deref()
            .unwrap_or(task.harness.default_model()),
    )
}

/// The result of accepting a resting owner's Continue in the store.
pub enum ContinuationAdmission {
    /// The pool will choose the subscription at launch.
    Pool,
    /// Placement from the model and subscription records at acceptance.
    Named {
        /// The subscription the owner requested.
        account: Box<AccountRecord>,
        /// The task's model at acceptance.
        model: Option<String>,
        /// The fallback chosen by the pool policy for this launch.
        fallback: Option<&'static str>,
    },
}

pub(crate) fn rotation_view(account: &AccountRecord, in_use: u32) -> AccountView {
    AccountView {
        id: account.id.clone(),
        provider: account.provider,
        healthy: account.status.healthy(),
        usage: account_usage(account),
        in_use,
    }
}

fn start_input(
    task: &TaskRecord,
    accounts: Vec<AccountView>,
    at: Timestamp,
    rebalance: f64,
) -> RotationInput {
    let model = task_model(task);
    RotationInput {
        current: None,
        task_provider: task.harness.provider(),
        family: model_family(model),
        fallback: fallback_of(model).map(|fallback| model_family(Some(fallback))),
        running: None,
        accounts,
        now: at,
        threshold: rotation::THRESHOLD,
        rebalance,
    }
}

impl ContinuationAdmission {
    /// Decide a named start from one transaction's task and account records. A manual
    /// choice needs eligibility and the pool's fallback family, neither of which ranks load.
    ///
    /// # Errors
    /// Returns the usual subscription refusal when the selected account cannot take the task.
    pub fn named(
        task: &TaskRecord,
        accounts: Vec<AccountRecord>,
        requested: &AccountId,
        at: Timestamp,
    ) -> AppResult<Self> {
        let views = accounts
            .iter()
            .filter(|account| account.credential.is_some())
            .map(|account| rotation_view(account, 0))
            .collect();
        // A person's choice ranks nothing: the rebalance threshold plays no part.
        let input = start_input(task, views, at, rotation::THRESHOLD);
        let (decision, reason) = rotation::decide(
            &input,
            Trigger::Manual {
                account: requested.clone(),
            },
        );
        let account = accounts
            .into_iter()
            .find(|account| &account.id == requested);
        if !matches!(decision, Decision::Switch { .. }) {
            return Err(AppError::Capacity(crate::supervisor::refused_choice(
                account.as_ref().map(|account| account.label.as_str()),
                input.task_provider,
                &reason,
            )));
        }
        Ok(Self::Named {
            account: Box::new(account.ok_or(AppError::NotFound)?),
            model: task.model.clone(),
            fallback: fallback_of(task.model.as_deref())
                .filter(|_| rotation::placing_family(&input) != input.family),
        })
    }
}

impl App {
    /// Wakes the resume loop: usage changed, an account was added or removed, a task paused.
    pub fn capacity_changed(&self) {
        #[cfg(feature = "test-support")]
        self.capacity
            .wakes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.capacity.wake.notify_one();
    }

    /// How often the resume loop was woken ([`App::capacity_changed`]).
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn capacity_wakes(&self) -> u64 {
        self.capacity
            .wakes
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The policy input for `task` (its provider, its model family and its fallback's) with
    /// `current` as the account it runs on, and the model its live run was launched with.
    ///
    /// # Errors
    /// Store failures.
    pub async fn rotation_input(
        &self,
        task: &TaskRecord,
        current: Option<AccountId>,
    ) -> AppResult<RotationInput> {
        let model = task_model(task);
        // A run stays, and its subscription is left out, by the model the run was launched
        // with, which is the fallback's while no subscription could run the task's own.
        let running = match &current {
            Some(_) => self
                .deps
                .store
                .live_attempt(&task.id)
                .await?
                .map(|run| run_family(run.model.as_deref(), model)),
            None => None,
        };
        Ok(RotationInput {
            current,
            running,
            ..start_input(
                task,
                self.account_views().await?,
                self.now(),
                self.config.rebalance.of(task.harness.provider()),
            )
        })
    }

    /// The family of the model `run` was launched with ([`run_family`]); the default model's
    /// when its record names none and its task cannot be read.
    pub(crate) async fn run_family_of(&self, run: &crate::model::AttemptRecord) -> ModelFamily {
        let task = self.deps.store.task(&run.task_id).await.ok().flatten();
        run_family(run.model.as_deref(), task.as_ref().and_then(task_model))
    }

    /// Reads `account`'s stored usage, changes it with `change` and stores what that gives,
    /// under the one lock every such change takes ([`CapacityState::usage_writes`]): a limit
    /// Claude reported, a session's reading and a provider's reading each go through here, so
    /// none writes over what another stored meanwhile (SPEC-464 UCL-004). `None` when the
    /// account cannot be read (nothing is stored then) or `change` gives nothing to store.
    pub(crate) async fn change_account_usage(
        &self,
        account: &AccountId,
        change: impl FnOnce(AccountUsage) -> Option<AccountUsage> + Send,
    ) -> Option<AccountUsage> {
        self.change_usage_of(account, |_, usage| change(usage))
            .await
    }

    /// [`Self::change_account_usage`] for a change that also depends on the account as it is
    /// stored now (its sign-in), read under the same lock.
    pub(crate) async fn change_usage_of(
        &self,
        account: &AccountId,
        change: impl FnOnce(&crate::model::AccountRecord, AccountUsage) -> Option<AccountUsage> + Send,
    ) -> Option<AccountUsage> {
        let _writing = self.capacity.usage_writes.lock().await;
        let record = match self.deps.store.account(account).await {
            Ok(Some(record)) => record,
            _ => return None,
        };
        crate::race::reached(
            crate::race::Point::UsageRead,
            std::path::Path::new(account.as_str()),
        );
        let usage = change(&record, account_usage(&record))?;
        self.record_account_usage(account, &usage).await;
        Some(usage)
    }

    /// The subscription a run outside any task that names its model's family runs on (a split
    /// proposal): the best placement of the pool for a run of `family`, whose weekly cap binds
    /// too. A Superagent is placed with [`Self::place_default_run`].
    ///
    /// # Errors
    /// `AccountRequired` without a usable Claude account, `Capacity` while none has capacity.
    pub(crate) async fn pool_account(
        &self,
        provider: yulius_domain::harness::Provider,
        family: ModelFamily,
    ) -> AppResult<crate::model::AccountRecord> {
        // No usable account is a refusal with where to connect one (SPEC-246 CLA-002).
        self.ensure_agent_account(provider).await?;
        let accounts = self.account_views().await?;
        let input = RotationInput {
            current: None,
            task_provider: provider,
            family,
            fallback: None,
            running: None,
            accounts,
            now: self.now(),
            threshold: rotation::THRESHOLD,
            rebalance: self.config.rebalance.of(provider),
        };
        match rotation::decide(&input, Trigger::Start).0 {
            Decision::Switch { account } => self
                .deps
                .store
                .account(&account)
                .await?
                .ok_or(crate::error::AppError::NotFound),
            Decision::Stay | Decision::Wait { .. } => Err(crate::error::AppError::Capacity(
                "no subscription has capacity right now".into(),
            )),
        }
    }

    /// Where the pool places a run of the default model outside any task (a Superagent), with
    /// the default model's fallback while no subscription can run it (SPEC-482 FBK-011; Opus
    /// 5.5 has none, so nothing falls back today, SPEC-493). `current` is the subscription a
    /// usage limit just cut the run on, with the family of the model that limit binds (the
    /// launched one, or the one its person switched it to): the run is placed off it unless
    /// its model changes.
    ///
    /// # Errors
    /// `AccountRequired` without a usable Claude account, `Capacity` while none has capacity.
    pub(crate) async fn place_default_run(
        &self,
        current: Option<(AccountId, ModelFamily)>,
    ) -> AppResult<crate::supervisor::Placed> {
        let provider = yulius_domain::harness::Provider::Anthropic;
        self.ensure_agent_account(provider).await?;
        let trigger = match current {
            Some(_) => Trigger::LimitReached,
            None => Trigger::Start,
        };
        let (current, running) = current.unzip();
        let input = RotationInput {
            current,
            task_provider: provider,
            family: default_family(),
            fallback: fallback_of(None).map(|fallback| model_family(Some(fallback))),
            running,
            accounts: self.account_views().await?,
            now: self.now(),
            threshold: rotation::THRESHOLD,
            rebalance: self.config.rebalance.of(provider),
        };
        match rotation::decide(&input, trigger).0 {
            Decision::Switch { account } => Ok(crate::supervisor::Placed {
                account: self
                    .deps
                    .store
                    .account(&account)
                    .await?
                    .ok_or(crate::error::AppError::NotFound)?,
                fallback: fallback_of(None)
                    .filter(|_| rotation::placing_family(&input) != input.family),
            }),
            Decision::Stay | Decision::Wait { .. } => Err(crate::error::AppError::Capacity(
                "no subscription has capacity right now".into(),
            )),
        }
    }

    /// Pauses a task for lack of capacity (ROT-010): records the pause, moves the task to
    /// `waiting_capacity` and tells viewers (never the agent). A task that is already paused
    /// keeps its pause, except that a usage limit the CLI reported turns it into a `limit`
    /// pause (the cut turn resumes past the limit, SPEC-034).
    ///
    /// # Errors
    /// Store failures.
    pub async fn pause_task(
        &self,
        task_id: &TaskId,
        kind: PauseKind,
        account: Option<AccountId>,
        continuation: Option<String>,
    ) -> AppResult<()> {
        let store = &self.deps.store;
        let Some(task) = store.task(task_id).await? else {
            return Ok(());
        };
        let now = self.now();
        let runtime = self.runtime(task_id);
        let during_turn = task.harness == yulius_domain::harness::Harness::ClaudeCode
            && kind == PauseKind::Prompt
            && (runtime.turn_in_progress()
                || (task.activity == Some(Activity::Working)
                    && runtime
                        .turn_began_ms
                        .load(std::sync::atomic::Ordering::SeqCst)
                        > 0));
        let inserted = store
            .insert_pause(&PauseRecord {
                id: self.deps.crypto.new_id(),
                task_id: task_id.clone(),
                kind,
                account_id: account,
                continuation: continuation.filter(|c| c.len() <= CONTINUATION_MAX),
                during_turn,
                started_at: now,
                ended_at: None,
                outcome: None,
            })
            .await?;
        if !inserted && kind == PauseKind::Limit {
            store.update_open_pause(task_id, kind, None).await?;
        }
        if task.status != TaskStatus::WaitingCapacity
            && let Ok(next) = task.status.apply(TaskEvent::CapacityExhausted)
        {
            store
                .transition_task(task_id, Some(task.status), next, None, now)
                .await?;
        }
        if inserted {
            store
                .audit(
                    now,
                    "system",
                    "task.paused",
                    Some(task_id.as_str()),
                    Some(kind.as_str()),
                )
                .await?;
            // A start with no account to run on waits for one to be connected, and says so
            // (SPEC-246 CLA-004); otherwise (or when the accounts cannot be read) the pool is only
            // out of capacity.
            let accounts = if !kind.holds_process() {
                self.agent_accounts(task.harness.provider())
                    .await
                    .unwrap_or(crate::account_gate::AgentAccounts::Usable)
            } else {
                crate::account_gate::AgentAccounts::Usable
            };
            self.runtime(task_id).hub.notice(
                crate::account_gate::waiting_notice(accounts, task.harness.provider())
                    .unwrap_or_else(|| {
                        "Yulius paused this task: no subscription has capacity left. It \
                         continues by itself."
                            .to_owned()
                    }),
            );
        }
        self.publish_task(task_id).await;
        self.capacity_changed();
        Ok(())
    }

    /// Closes the open pause of a task, if any (the task resumed, ended or was stopped).
    pub(crate) async fn end_pause(&self, task_id: &TaskId, outcome: &str) {
        // A task that no longer waits needs nobody for a subscription (SPEC-447 MOV-006).
        self.end_no_subscription_request(task_id).await;
        if let Err(err) = self
            .deps
            .store
            .end_pause(task_id, self.now(), outcome)
            .await
        {
            tracing::warn!(error = %err, task = %task_id, "could not close a capacity pause");
        }
    }

    /// A Codex run's reading of its subscription's windows, from its rollout (SPEC-503
    /// CDX-004): stored under the lock every usage write takes, and only when it is not older
    /// than what is stored ([`rollout_reading`]).
    pub(crate) async fn rollout_usage(&self, account: &AccountId, reading: &AccountUsage) {
        let now = self.now();
        self.change_account_usage(account, |stored| rollout_reading(stored, reading, now))
            .await;
    }

    /// A running session's reading of its subscription's plan usage (Claude Code's status line:
    /// the rate-limit headers of its own API responses, ADR-17). The only usage a
    /// `claude setup-token` sign-in can see: the usage endpoint refuses it. The five-hour and
    /// weekly windows replace the stored ones (per-model caps and a reported limit stay); stored
    /// when they changed — at once for a move of a point or more, a reset or the threshold, else
    /// at most every 15 s — and sampled for the burn rate at most every 5 minutes. Only a
    /// reading that carries both windows says when the usage was read
    /// ([`AccountUsage::observed_at`]).
    pub(crate) async fn session_usage(&self, account: &AccountId, limits: &RateLimits) {
        let now = self.now();
        let five_hour = session_window(limits.five_hour, 5 * 60, now);
        let seven_day = session_window(limits.seven_day, 7 * 24 * 60, now);
        if five_hour.is_none() && seven_day.is_none() {
            return;
        }
        let Some(sample) = self.session_reading_due(account, five_hour, seven_day, now) else {
            return;
        };
        let stored = self
            .change_account_usage(account, |mut usage| {
                usage.primary = five_hour.or(usage.primary);
                usage.secondary = seven_day.or(usage.secondary);
                // Claude Code's status line carries a window only while the API reports it
                // and its reset has not passed. A reading of one window is stored, but it is
                // no reading of the usage: the provider is asked for the rest (SPEC-473).
                if five_hour.is_some() && seven_day.is_some() {
                    usage.observed_at = Some(now);
                }
                Some(usage)
            })
            .await;
        if stored.is_none() {
            return;
        }
        if sample {
            let windows = AccountUsage {
                primary: five_hour,
                secondary: seven_day,
                observed_at: Some(now),
                ..AccountUsage::default()
            };
            self.record_usage_samples(account, &windows, USAGE_FROM_SESSION)
                .await;
        }
    }

    /// Whether a session reading is to be stored now (`Some(sample)`, with whether it is also a
    /// burn-rate sample), remembering it when it is.
    fn session_reading_due(
        &self,
        account: &AccountId,
        five_hour: Option<UsageWindow>,
        seven_day: Option<UsageWindow>,
        now: Timestamp,
    ) -> Option<bool> {
        let mut sessions = self.capacity.sessions.lock().ok()?;
        let (write, sample, sampled) = match sessions.get(account) {
            None => (true, true, now),
            Some(last) if last.five_hour == five_hour && last.seven_day == seven_day => (
                now.millis_since(last.written) >= SESSION_TOUCH_MS,
                false,
                last.sampled,
            ),
            Some(last) => {
                let much =
                    moved_much(last.five_hour, five_hour) || moved_much(last.seven_day, seven_day);
                let write = much || now.millis_since(last.written) >= SESSION_WRITE_MS;
                let reset = last.five_hour.map(|w| w.resets_at) != five_hour.map(|w| w.resets_at)
                    || last.seven_day.map(|w| w.resets_at) != seven_day.map(|w| w.resets_at);
                let sample =
                    write && (reset || now.millis_since(last.sampled) >= SESSION_SAMPLE_MS);
                (write, sample, if sample { now } else { last.sampled })
            }
        };
        if !write {
            return None;
        }
        sessions.insert(
            account.clone(),
            SessionReading {
                five_hour,
                seven_day,
                written: now,
                sampled,
            },
        );
        Some(sample)
    }

    /// Stores readings of an account's windows for the burn rate (ROT-013); `source` says who
    /// read them ([`crate::model::USAGE_FROM_PROBE`] or [`USAGE_FROM_SESSION`]).
    pub(crate) async fn record_usage_samples(
        &self,
        account: &AccountId,
        usage: &AccountUsage,
        source: &str,
    ) {
        let at = usage.observed_at.unwrap_or_else(|| self.now());
        let samples: Vec<UsageSampleRecord> = [
            ("five_hour", usage.primary),
            ("seven_day", usage.secondary),
            ("seven_day_opus", usage.weekly_opus),
            ("seven_day_sonnet", usage.weekly_sonnet),
        ]
        .into_iter()
        .filter_map(|(window, w)| {
            let w = w?;
            Some(UsageSampleRecord {
                account_id: account.clone(),
                at,
                window: window.to_owned(),
                used_percent: w.known_percent()?,
                resets_at: w.resets_at,
                source: source.to_owned(),
            })
        })
        .collect();
        if samples.is_empty() {
            return;
        }
        if let Err(err) = self
            .deps
            .store
            .record_usage_samples(&samples, at.plus_millis(-SAMPLE_RETENTION_MS))
            .await
        {
            tracing::warn!(error = %err, "could not store usage readings");
        }
    }

    /// Starts the resume loop; call once (from `start_background`).
    pub fn start_capacity_loop(self: &Arc<Self>) {
        let app = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let wait = app.resume_round().await;
                tokio::select! {
                    () = app.capacity.wake.notified() => {}
                    () = tokio::time::sleep(wait) => {}
                }
            }
        });
    }

    /// One pass over the open pauses, oldest first: each task the policy can place resumes,
    /// with the configured stagger between two resumes. Returns how long to sleep before the
    /// next pass (until the earliest known reset, at most 5 minutes).
    pub async fn resume_round(self: &Arc<Self>) -> Duration {
        // An instance update holds every task; the pool resumes them after it (ADR-18).
        if self.update_holds_starts() {
            return Duration::from_secs(5);
        }
        let Ok(pauses) = self.deps.store.open_pauses().await else {
            return RECHECK;
        };
        self.republish_when_accounts_change(&pauses).await;
        let mut earliest: Option<Timestamp> = None;
        let mut resumed = 0_u32;
        let mut holding = false;
        for pause in pauses {
            holding |= self.hook_held(&pause);
            if resumed > 0 && self.would_resume(&pause).await {
                tokio::time::sleep(Duration::from_millis(self.config.resume_stagger_ms)).await;
            }
            match self.resume_paused(&pause).await {
                Resume::Resumed => resumed += 1,
                Resume::Waiting(until) => {
                    if let Some(at) = until {
                        earliest = Some(earliest.map_or(at, |e| e.min(at)));
                    }
                }
                Resume::Gone => {}
            }
        }
        let wait = earliest.map_or(RECHECK, |at| {
            let ms = u64::try_from(at.millis_since(self.now()).max(0)).unwrap_or(0);
            // Wake a moment after the reset so the window reads as reset.
            Duration::from_millis(ms.saturating_add(1_000)).clamp(MIN_RECHECK, RECHECK)
        });
        if holding { wait.min(HOLD_CHECK) } else { wait }
    }

    /// Shows the paused tasks again when an account of any agent's provider became usable or
    /// stopped being usable since the last pass: whether each waits for an account or for
    /// capacity changed with it.
    async fn republish_when_accounts_change(&self, pauses: &[PauseRecord]) {
        use yulius_domain::harness::Harness;
        let mut now = Vec::with_capacity(Harness::ALL.len());
        for harness in Harness::ALL {
            let Ok(accounts) = self.agent_accounts(harness.provider()).await else {
                return;
            };
            now.push(accounts);
        }
        let changed = self
            .capacity
            .accounts_seen
            .lock()
            .map(|mut seen| {
                seen.replace(now.clone())
                    .is_some_and(|before| before != now)
            })
            .unwrap_or(false);
        if changed {
            for pause in pauses {
                self.publish_task(&pause.task_id).await;
            }
        }
    }

    /// Whether `pause` holds an agent at a hook of a run that reports through hooks (a `turn`
    /// or `prompt` pause with a process): only such a hold is asked about again and again.
    fn hook_held(&self, pause: &PauseRecord) -> bool {
        matches!(pause.kind, PauseKind::Turn | PauseKind::Prompt)
            && pause.account_id.is_some()
            && self
                .existing_runtime(&pause.task_id)
                .is_some_and(|rt| rt.hooks_seen.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Whether the CLI gave up the hook that `pause` holds: nobody asked about it for
    /// [`HOLD_LOST_MS`]. The clock starts with the first look when no poll was seen since this
    /// server started.
    fn hold_given_up(&self, pause: &PauseRecord) -> bool {
        if !self.hook_held(pause) {
            return false;
        }
        let now = self.now();
        let polled = &self.runtime(&pause.task_id).hold_polled_ms;
        let last = polled.load(std::sync::atomic::Ordering::SeqCst);
        if last <= 0 {
            polled.store(now.0, std::sync::atomic::Ordering::SeqCst);
            return false;
        }
        now.millis_since(Timestamp(last)) > HOLD_LOST_MS
    }

    /// A paused task whose hold ended without the resume loop — the person typed or interrupted
    /// the held turn, or the CLI gave the hold up — runs again on its own process: its pause
    /// closes with `outcome` and the task is `running` with `activity` (F 2026-10-10: the task
    /// follows its session; a pause that holds nothing must not read "Paused").
    pub(crate) async fn hold_ended(&self, task_id: &TaskId, outcome: &str, activity: Activity) {
        self.end_pause(task_id, outcome).await;
        let store = &self.deps.store;
        if let Ok(Some(task)) = store.task(task_id).await
            && task.status == TaskStatus::WaitingCapacity
            && store.live_attempt(task_id).await.ok().flatten().is_some()
            && let Ok(next) = task.status.apply(TaskEvent::CapacityReturned)
        {
            let _ = store
                .transition_task(task_id, Some(task.status), next, Some(activity), self.now())
                .await;
            tracing::info!(task = %task_id, %outcome, "a held turn ended without the pool: the task runs again");
            self.publish_task(task_id).await;
        }
    }

    /// The policy decision for a paused task now: `Stay` resumes in place, `Switch` on another
    /// account, `Wait` keeps it paused.
    async fn paused_decision(&self, task: &TaskRecord) -> AppResult<(Decision, String, bool)> {
        let live = self.deps.store.live_attempt(&task.id).await?;
        let has_process = live.is_some();
        // A task set to an Asari AI model with no run waits for no subscription: it starts on
        // Asari now (SPEC-704 ASR-005). A held run stays as the pool decides until its person's
        // Switch moves it: ending it here would lose a prompt waiting in Claude Code's queue.
        if !has_process && crate::account_gate::task_on_asari(task) {
            return Ok((Decision::Stay, "Asari".into(), false));
        }
        let current = live.and_then(|a| a.account_id);
        let trigger = if has_process {
            Trigger::Proactive
        } else {
            Trigger::Start
        };
        let input = self.rotation_input(task, current).await?;
        let (decision, reason) = self.decide_for_waiting(&task.id, &input, trigger);
        Ok((decision, format!("{reason:?}"), has_process))
    }

    /// The pool's decision for a task that waits. What refused it again at a limit nothing says
    /// the end of is not tried again while a reset is known to wait for, whatever a reading
    /// said since (SPEC-464 UCL-010): each subscription, for the model it refused (SPEC-482
    /// FBK-007).
    pub(crate) fn decide_for_waiting(
        &self,
        task: &TaskId,
        input: &RotationInput,
        trigger: Trigger,
    ) -> (Decision, rotation::DecisionReason) {
        let left_out = self
            .existing_runtime(task)
            .and_then(|rt| Some(rt.blind_limits.lock().ok()?.left_out().to_vec()))
            .unwrap_or_default();
        if left_out.is_empty() {
            rotation::decide(input, trigger)
        } else {
            rotation::decide_leaving_out(input, trigger, &left_out)
        }
    }

    async fn would_resume(&self, pause: &PauseRecord) -> bool {
        match self.deps.store.task(&pause.task_id).await {
            // A task a supertask holds does not resume (SPEC-071), unless its process lives on
            // (the hold never touches a live run): no stagger before a held one.
            Ok(Some(task)) if task.status == TaskStatus::WaitingCapacity => {
                match self.paused_decision(&task).await {
                    Ok((Decision::Stay | Decision::Switch { .. }, _, has_process)) => {
                        has_process
                            || !self
                                .supertask_holders(&task)
                                .await
                                .is_ok_and(|holders| !holders.is_empty())
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    async fn resume_paused(self: &Arc<Self>, pause: &PauseRecord) -> Resume {
        // Startup can be handing the reattached run to its owner. Leave this pause for the
        // next pass and keep serving the other tasks in the pool.
        let runtime = self.existing_runtime(&pause.task_id);
        let _moving = if let Some(runtime) = &runtime {
            let Ok(moving) = runtime.reattach_move.try_lock() else {
                return Resume::Waiting(Some(self.now()));
            };
            Some(moving)
        } else {
            None
        };
        // The hand-over may have finished since the round listed this pause.
        if !self.pause_open(pause).await {
            return Resume::Gone;
        }
        crate::race::reached(
            crate::race::Point::CapacityPauseObserved,
            std::path::Path::new(pause.task_id.as_str()),
        );
        let store = &self.deps.store;
        let task = match store.task(&pause.task_id).await {
            Ok(Some(task)) if task.status == TaskStatus::WaitingCapacity => task,
            Ok(_) => {
                crate::race::reached(
                    crate::race::Point::CapacityStaleCleanup,
                    std::path::Path::new(pause.task_id.as_str()),
                );
                if let Err(err) = self.end_stale_pause(pause).await {
                    tracing::warn!(error = %err, task = %pause.task_id, "could not close the observed capacity pause");
                    return Resume::Waiting(None);
                }
                return Resume::Gone;
            }
            Err(_) => return Resume::Waiting(None),
        };
        let (decision, reason, has_process) = match self.paused_decision(&task).await {
            Ok(d) => d,
            Err(_) => return Resume::Waiting(None),
        };
        // A turn held at its Stop is not moved over a prompt that waits in Claude Code's queue,
        // which would go with the process: the hold is released in place, the Stop is asked
        // again and decides as any turn's end does (SPEC-479 SWQ-003). The lines written so
        // far are read first, as at a turn's end.
        if matches!(decision, Decision::Switch { .. })
            && has_process
            && pause.kind == PauseKind::Turn
            && self.prompt_waits_in_held_turn(&task.id).await
        {
            crate::race::reached(
                crate::race::Point::HeldTurnProbed,
                std::path::Path::new(task.id.as_str()),
            );
            // The pause may have ended while the lines were read (its person typed into the
            // held turn): only the pause that was read is released.
            if !self.pause_open(pause).await {
                return Resume::Gone;
            }
            tracing::info!(
                task = %task.id,
                "the held turn is not moved to another subscription: a prompt waits in Claude Code's queue"
            );
            self.release_in_place(&task, pause).await;
            return Resume::Resumed;
        }
        match decision {
            // Still no capacity, but nobody is held any more: the CLI gave the hook up.
            Decision::Wait { .. } if self.hold_given_up(pause) => {
                self.hold_ended(&task.id, "abandoned", Activity::Waiting)
                    .await;
                Resume::Gone
            }
            Decision::Wait { until } => Resume::Waiting(until),
            // A turn the limit cut cannot go on in place without typing into it: it resumes past
            // the limit like on another subscription (SPEC-034).
            Decision::Stay if has_process && pause.kind != PauseKind::Limit => {
                self.release_in_place(&task, pause).await;
                Resume::Resumed
            }
            Decision::Stay | Decision::Switch { .. } => {
                let account = match decision {
                    Decision::Switch { account } => Some(account),
                    _ => None,
                };
                if has_process {
                    // The CLI may have continued a cut turn by itself while the policy was read
                    // (#276): a run is ended only for a pause still open.
                    if !self.pause_open(pause).await {
                        return Resume::Gone;
                    }
                    let switched = match pause.kind {
                        PauseKind::Limit => {
                            self.resume_paused_after_limit(&task.id, account, &reason)
                                .await
                        }
                        // The held prompt is the session's first message, typed with its
                        // images: a fresh session types it again, images included; the hook's
                        // text has none (SPEC-068 OPN-003).
                        PauseKind::Prompt if self.held_opening(&task.id).await => {
                            let start = RunStart::Fresh { prompt: None };
                            self.switch_with(&task.id, account, &reason, start).await
                        }
                        kind => {
                            let continuation = match kind {
                                PauseKind::Prompt => pause.continuation.clone(),
                                PauseKind::Turn => self.stop_continuation(&task).await,
                                _ => None,
                            };
                            self.switch_with(
                                &task.id,
                                account,
                                &reason,
                                RunStart::Resume {
                                    prompt: continuation,
                                }
                                .with_goal_continuation(
                                    task.mode == crate::model::TaskMode::Goal
                                        && kind == PauseKind::Turn,
                                ),
                            )
                            .await
                        }
                    };
                    if let Err(err) = switched {
                        tracing::warn!(error = %err, task = %task.id, "resume on another subscription failed");
                    }
                } else {
                    // A supertask holds the project's starts (SPEC-071): the pause stays, with
                    // its kind and continuation, until the queue wakes this loop again.
                    if self.held_by_supertask(&task).await.unwrap_or(false) {
                        self.supertask_holds.capacity_held();
                        return Resume::Waiting(None);
                    }
                    // The start ends the pause once it is made or waits in the queue
                    // (`start_run`); one that is refused (the queue is full) leaves it open.
                    let start = match self.start_for_capacity_pause(&task, pause).await {
                        Ok(start) => start,
                        Err(err) => {
                            tracing::warn!(error = %err, task = %task.id, "cannot select a session for the capacity retry");
                            return Resume::Waiting(None);
                        }
                    };
                    crate::race::reached(
                        crate::race::Point::CapacityStartReady,
                        std::path::Path::new(task.id.as_str()),
                    );
                    match self.start_paused_run(pause, start, account).await {
                        Ok(true) => {}
                        Ok(false) => return Resume::Gone,
                        Err(err) => {
                            tracing::warn!(error = %err, task = %task.id, "paused task failed to start");
                            return Resume::Waiting(None);
                        }
                    }
                }
                Resume::Resumed
            }
        }
    }

    /// Rebuild a start that waited without a process. An admitted goal keeps both its
    /// launch mode and its instruction. An older turn hold decides from current work and lineage.
    pub(crate) async fn start_for_capacity_pause(
        &self,
        task: &TaskRecord,
        pause: &PauseRecord,
    ) -> AppResult<RunStart> {
        let prompt = pause.continuation.clone();
        match pause.kind {
            PauseKind::FreshStart => return Ok(RunStart::Fresh { prompt }),
            PauseKind::GoalFreshStart => {
                return Ok(RunStart::GoalFresh {
                    prompt: crate::hooks::retained_goal_instruction(prompt),
                });
            }
            PauseKind::GoalResumeStart => {
                return Ok(RunStart::GoalResume {
                    prompt: crate::hooks::retained_goal_instruction(prompt),
                });
            }
            PauseKind::Prompt if self.held_opening(&task.id).await => {
                return Ok(RunStart::Fresh { prompt: None });
            }
            _ => {}
        }
        let prompt = if pause.kind == PauseKind::Turn {
            self.stop_continuation(task).await
        } else {
            prompt
        };
        let lineage = self.deps.store.provider_sessions(&task.id).await?;
        let start = if lineage.is_empty() {
            RunStart::Fresh { prompt }
        } else if pause.kind == PauseKind::Limit {
            RunStart::AfterLimit
        } else {
            RunStart::Resume { prompt }
        };
        Ok(start.with_goal_continuation(
            task.mode == crate::model::TaskMode::Goal && pause.kind == PauseKind::Turn,
        ))
    }

    /// Whether a move of the task's session, whose turn is held at its Stop, would lose a
    /// prompt ([`Self::prompt_waits_for_turns_end`]), asked once the lines written so far
    /// were read.
    async fn prompt_waits_in_held_turn(&self, task_id: &TaskId) -> bool {
        let prompts_before = self.prompts_passed(task_id);
        self.await_transcript_read(task_id).await;
        self.prompt_waits_for_turns_end(task_id, prompts_before)
    }

    /// An ended task may already have continued into a different pause by the time the
    /// worker cleans up. End the observed row and its observed subscription request only.
    async fn end_stale_pause(&self, pause: &PauseRecord) -> AppResult<()> {
        let store = &self.deps.store;
        let request = store.task_needs_you(&pause.task_id).await?;
        if store
            .end_pause_if(&pause.task_id, Some(&pause.id), self.now(), "ended")
            .await?
            && let Some(request) =
                request.filter(|r| crate::moves::is_no_subscription_action(&r.action))
        {
            self.end_needs_you_asked_at(&pause.task_id, request.at, request.cause)
                .await;
        }
        Ok(())
    }

    /// Whether `pause` is still the task's open pause.
    pub(crate) async fn pause_open(&self, pause: &PauseRecord) -> bool {
        matches!(
            self.deps.store.open_pause(&pause.task_id).await,
            Ok(Some(open)) if open.id == pause.id
        )
    }

    /// Capacity is back on the account the paused process uses: the pause ends and the task
    /// runs again; a held hook answers on its next poll. Nothing is typed (a `limit` pause never
    /// comes here, SPEC-034).
    async fn release_in_place(&self, task: &TaskRecord, pause: &PauseRecord) {
        let store = &self.deps.store;
        self.end_pause(&task.id, "released").await;
        if let Ok(next) = task.status.apply(TaskEvent::CapacityReturned) {
            let activity = match pause.kind {
                PauseKind::Turn
                    if task.mode == crate::model::TaskMode::Prompt
                        || (pause.continuation.is_none()
                            && self.stop_continuation(task).await.is_none()) =>
                {
                    Activity::Waiting
                }
                _ => Activity::Working,
            };
            let _ = store
                .transition_task(
                    &task.id,
                    Some(task.status),
                    next,
                    Some(activity),
                    self.now(),
                )
                .await;
        }
        self.runtime(&task.id)
            .hub
            .notice("A subscription has capacity again: the task continues.");
        self.publish_task(&task.id).await;
    }

    /// The instance's sessions on the Capacity card (SPEC-512 PRK-008), with `working` the live
    /// sessions the limit counts ([`App::working_attempts`]).
    ///
    /// # Errors
    /// Store failures.
    async fn capacity_sessions(&self, working: usize) -> AppResult<CapacitySessions> {
        let store = &self.deps.store;
        let live = store.live_attempts().await?.len();
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        Ok(CapacitySessions {
            working: count(working),
            limit: self.max_live_sessions(),
            idle: count(live.saturating_sub(working)),
            parked: count(store.tasks_with_status(&[TaskStatus::Parked]).await?.len()),
            queued: count(store.tasks_with_status(&[TaskStatus::Queued]).await?.len()),
            park_after_ms: self.config.park_after_ms,
        })
    }

    /// The subscription pool, its burn rate and forecast for the caller (`GET /api/capacity`):
    /// everyone signed in sees labels, status and usage; ids and live task counts are for
    /// instance administrators (like the Status panel).
    ///
    /// # Errors
    /// Store failures.
    pub async fn capacity_view(&self, ctx: &AuthContext) -> AppResult<CapacityView> {
        let store = &self.deps.store;
        let admin = ctx.user.is_admin();
        let now = self.now();
        let threshold = rotation::THRESHOLD;
        let records = store.accounts().await?;
        // A subscription is held by working tasks only (SPEC-057 SUB-001).
        let live = self.working_attempts().await?;
        let views = self.account_views().await?;
        // One read of the week's runs: their lifetimes for the forecast, their tokens for the
        // pool's token use (SPEC-110).
        let token_runs: Vec<TokenRun> = store
            .token_runs(now.plus_millis(-WEEK_MS))
            .await?
            .into_iter()
            .map(token_run)
            .collect();
        let pool = yulius_domain::capacity::pool_tokens(&token_runs, now, 7);
        // For a task of the default model: its own weekly window binds too (SPEC-464). A
        // default model with a fallback would be placed with that while no subscription can
        // run it (SPEC-482); Opus 5.5 has none.
        let default_task = RotationInput {
            current: None,
            task_provider: yulius_domain::harness::Provider::Anthropic,
            family: default_family(),
            fallback: fallback_of(None).map(|fallback| model_family(Some(fallback))),
            running: None,
            accounts: views,
            now,
            threshold,
            rebalance: self
                .config
                .rebalance
                .of(yulius_domain::harness::Provider::Anthropic),
        };
        let placing = rotation::placing_family(&default_task);
        // Fable work (a task set to a Fable model) runs its fallback while no subscription can
        // run Fable (SPEC-482): the panel says so. The default model has no fallback (SPEC-493).
        let fable = yulius_domain::harness::REVIEW_CLAUDE_MODEL;
        let fable_work = RotationInput {
            family: model_family(Some(fable)),
            fallback: fallback_of(Some(fable)).map(|fallback| model_family(Some(fallback))),
            ..default_task.clone()
        };
        let fable_fallback = fallback_of(Some(fable))
            .filter(|_| rotation::placing_family(&fable_work) != fable_work.family);
        let views = &default_task.accounts;
        let mut accounts = Vec::with_capacity(records.len());
        let mut members = Vec::new();
        let mut five_hour_left: Option<f64> = None;
        let mut available = 0_u32;
        for record in &records {
            let usage = account_usage(record);
            let is_available = views.iter().any(|v| {
                v.id == record.id && rotation::assess(v, now, threshold, placing).is_some()
            });
            if is_available {
                available += 1;
            }
            if record.credential.is_some() && record.status.healthy() {
                members.push(PoolMember {
                    weekly_used: usage.secondary.and_then(|w| w.current_percent(now)),
                    weekly_resets_at: usage.secondary.and_then(|w| next_weekly_reset(&w, now)),
                });
                if let Some(p) = usage.primary.and_then(|w| w.current_percent(now)) {
                    five_hour_left = Some(five_hour_left.unwrap_or(0.0) + (threshold - p).max(0.0));
                }
            }
            accounts.push(CapacityAccount {
                label: record.label.clone(),
                email: if admin { record.email.clone() } else { None },
                provider: record.provider.as_str().to_owned(),
                status: record.status.as_str().to_owned(),
                usage: usage_view(&usage),
                available: is_available,
                id: admin.then(|| record.id.to_string()),
                in_use_by: admin.then(|| in_use_count(&record.id, &live)),
            });
        }
        let since = now.plus_millis(-WEEK_MS);
        let samples: Vec<WeeklySample> = store
            .usage_samples(since)
            .await?
            .into_iter()
            .filter(|s| s.window == "seven_day")
            .map(|s| WeeklySample {
                account: s.account_id.to_string(),
                at: s.at,
                used_percent: s.used_percent,
                resets_at: s.resets_at,
            })
            .collect();
        let runs: Vec<Span> = token_runs.iter().map(|r| r.span).collect();
        let pause_records = store.pauses_since(since).await?;
        let span = |p: &PauseRecord| Span {
            start: p.started_at,
            end: p.ended_at,
        };
        let pauses: Vec<Span> = pause_records.iter().map(span).collect();
        let held: Vec<Span> = pause_records
            .iter()
            .filter(|p| p.kind.holds_process())
            .map(span)
            .collect();
        let forecast = yulius_domain::capacity::forecast(&ForecastInput {
            now,
            threshold,
            members: &members,
            samples: &samples,
            runs: &runs,
            pauses: &pauses,
            held: &held,
        });
        let paused_tasks = u32::try_from(
            pause_records
                .iter()
                .filter(|p| p.ended_at.is_none())
                .count(),
        )
        .unwrap_or(u32::MAX);
        // With nothing available, work resumes when the first subscription of any provider does
        // (SPEC-503: Codex subscriptions are a pool of their own).
        let resumes_at = (available == 0)
            .then(|| {
                let codex = RotationInput {
                    task_provider: yulius_domain::harness::Provider::OpenAi,
                    family: ModelFamily::Any,
                    fallback: None,
                    ..default_task.clone()
                };
                [&default_task, &codex]
                    .into_iter()
                    .filter_map(rotation::available_again)
                    .min()
            })
            .flatten();
        let sessions = self.capacity_sessions(live.len()).await?;
        Ok(CapacityView {
            sessions,
            threshold,
            subscriptions: forecast.subscriptions,
            unknown_usage: forecast.unknown_usage,
            available,
            weekly_left: forecast.weekly_headroom,
            five_hour_left,
            burn_24h: forecast.burn_24h,
            burn_7d: forecast.burn_7d,
            burn_per_day: forecast.burn_per_day.clone(),
            paused_hours_per_day: forecast.paused_hours_per_day.clone(),
            runs_out_at: forecast.runs_out_at.map(rfc3339),
            paused_hours_7d: forecast.paused_hours_7d,
            active_hours_7d: forecast.active_hours_7d,
            needed: forecast.needed,
            add: forecast.add,
            recommendation: forecast.recommendation(),
            paused_tasks,
            resumes_at: resumes_at.map(rfc3339),
            fallback_model: fable_fallback.map(str::to_owned),
            accounts,
            tokens: pool_view(&pool),
        })
    }
}

fn token_run(r: crate::model::TokenRunRecord) -> TokenRun {
    let m = r.metrics.unwrap_or_default();
    TokenRun {
        span: Span {
            start: r.started_at,
            end: r.ended_at,
        },
        model: m.model,
        input: m.input_tokens,
        output: m.output_tokens,
        cache_read: m.cache_read,
        cache_write: m.cache_write,
        parts: m.parts,
    }
}

fn round_tokens(v: f64) -> u64 {
    if v.is_finite() && v > 0.0 {
        v.round() as u64
    } else {
        0
    }
}

fn spend_view(s: &TokenSpend) -> TokenSpendView {
    TokenSpendView {
        input: round_tokens(s.input),
        output: round_tokens(s.output),
        cache_read: round_tokens(s.cache_read),
        cache_write: round_tokens(s.cache_write),
        cost_usd: s.cost(),
    }
}

/// The wire form: whole tokens per period, and a 7-day total that is the sum of its periods.
fn pool_view(pool: &PoolTokens) -> PoolTokensView {
    let per_day: Vec<TokenSpendView> = pool.per_day.iter().map(spend_view).collect();
    let all = pool.per_day.iter().fold(TokenSpend::default(), |mut a, d| {
        a.cost_usd += d.cost_usd;
        a.priced |= d.priced;
        a.unpriced |= d.unpriced;
        a
    });
    let sum = |f: fn(&TokenSpendView) -> u64| per_day.iter().map(f).sum::<u64>();
    PoolTokensView {
        last_24h: per_day.last().cloned().unwrap_or_default(),
        last_7d: TokenSpendView {
            input: sum(|d| d.input),
            output: sum(|d| d.output),
            cache_read: sum(|d| d.cache_read),
            cache_write: sum(|d| d.cache_write),
            cost_usd: all.cost(),
        },
        per_day,
        unknown_usage_runs: pool.unknown_usage_runs,
        unpriced_runs: pool.unpriced_runs,
        ultrafast_cost_usd: pool
            .ultrafast_premium_usd
            .map(|premium| all.cost_usd + premium),
    }
}

/// `stored` with a Codex rollout's `reading` (SPEC-503 CDX-004), `None` when the reading is older
/// than what is stored: a watch that starts again reads its rollout from the start. The windows it
/// carries replace the stored ones; a reached limit is recorded, and one it does not carry stays
/// until its reset. It is a reading of the usage only when it carries both windows. The line's
/// time is the agent's to write: one ahead of `now` counts as read now, so it cannot keep later
/// readings out.
fn rollout_reading(
    stored: AccountUsage,
    reading: &AccountUsage,
    now: Timestamp,
) -> Option<AccountUsage> {
    let read_at = reading.observed_at.map(|at| at.min(now));
    if let (Some(read), Some(known)) = (read_at, stored.observed_at)
        && read < known
    {
        return None;
    }
    let mut usage = stored;
    usage.primary = reading.primary.or(usage.primary);
    usage.secondary = reading.secondary.or(usage.secondary);
    if reading.limit_reached {
        usage.limit_reached = true;
        usage.limit_resets_at = reading.limit_resets_at;
    }
    if reading.primary.is_some() && reading.secondary.is_some() {
        usage.observed_at = read_at.or(usage.observed_at);
    }
    Some(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_pool_prices_only_the_weeks_eligible_tokens_at_ultrafast()
    -> Result<(), Box<dyn std::error::Error>> {
        let promotion_ends = Timestamp(1_803_888_000_000);
        let hour = 3_600_000;
        for (now, astra_multiplier) in
            [(promotion_ends.plus_millis(-1), 3.0), (promotion_ends, 6.0)]
        {
            let run = |model: &str, start: i64, end: i64| TokenRun {
                span: Span {
                    start: now.plus_millis(start * hour),
                    end: Some(now.plus_millis(end * hour)),
                },
                model: Some(model.into()),
                input: Some(1_000_000),
                output: Some(1_000_000),
                cache_read: Some(1_000_000),
                cache_write: Some(1_000_000),
                parts: Vec::new(),
            };
            let runs = [
                run("gpt-6.2-astra", -170, -166), // only half in the window
                run("gpt-6.2-sol", -40, 0),       // spans two days
                run("gpt-6-astra", -18, -17),
                run("gpt-6.1-sol", -10, -9),
                run("gpt-6-luna", -1, 0),
                run("claude-opus-5-5", -1, 0),
                run("unknown", -1, 0),
            ];
            let view =
                |runs: &[TokenRun]| pool_view(&yulius_domain::capacity::pool_tokens(runs, now, 7));
            let base_eligible = 58.4 / 2.0 + 14.6;
            let older_eligible = 73.5 + 14.6;
            let ineligible = 0.735 + 29.2;
            let priced = serde_json::to_value(view(&runs))?;
            assert_eq!(priced["unpriced_runs"], 1);
            let base = priced["last_7d"]["cost_usd"].as_f64().ok_or("base")?;
            assert!((base - (base_eligible + older_eligible + ineligible)).abs() < 1e-9);
            let scenario = priced["ultrafast_cost_usd"].as_f64().ok_or("Ultrafast")?;
            let expected = base_eligible * astra_multiplier + older_eligible * 6.0 + ineligible;
            assert!((scenario - expected).abs() < 1e-9);
            let no_eligible = serde_json::to_value(view(&runs[4..]))?;
            assert!(no_eligible["ultrafast_cost_usd"].is_null());
        }
        Ok(())
    }

    #[test]
    fn persisted_pause_kinds_identify_which_pauses_hold_a_process() {
        for (kind, holds_process) in [
            (PauseKind::Start, false),
            (PauseKind::FreshStart, false),
            (PauseKind::GoalFreshStart, false),
            (PauseKind::GoalResumeStart, false),
            (PauseKind::Prompt, true),
            (PauseKind::Turn, true),
            (PauseKind::Limit, true),
        ] {
            assert_eq!(PauseKind::parse(kind.as_str()), kind);
            assert_eq!(kind.holds_process(), holds_process);
        }
    }

    /// SPEC-503 CDX-004: a Codex rollout's windows replace the stored ones only when they are not
    /// older than what is stored (a watch reads its rollout again from the start after a
    /// restart); a reached limit is recorded, one a reading does not carry stays until its
    /// reset, and the per-model caps are not the rollout's to change.
    #[test]
    fn a_rollout_reading_replaces_only_an_older_one() {
        let window = |percent: f64| UsageWindow {
            used_percent: Some(percent),
            window_minutes: Some(300),
            resets_at: Some(Timestamp(9_000)),
        };
        let stored = AccountUsage {
            primary: Some(window(50.0)),
            secondary: Some(window(20.0)),
            weekly_opus: Some(window(10.0)),
            observed_at: Some(Timestamp(2_000)),
            ..AccountUsage::default()
        };
        let older = AccountUsage {
            primary: Some(window(40.0)),
            secondary: Some(window(15.0)),
            observed_at: Some(Timestamp(1_000)),
            ..AccountUsage::default()
        };
        let now = Timestamp(5_000);
        assert_eq!(
            rollout_reading(stored, &older, now),
            None,
            "an older reading is dropped"
        );
        let newer = AccountUsage {
            primary: Some(window(60.0)),
            secondary: None,
            limit_reached: true,
            limit_resets_at: Some(Timestamp(9_000)),
            observed_at: Some(Timestamp(3_000)),
            ..AccountUsage::default()
        };
        let merged = rollout_reading(stored, &newer, now).unwrap_or_default();
        assert_eq!(merged.primary, Some(window(60.0)));
        assert_eq!(
            merged.secondary,
            Some(window(20.0)),
            "a window it did not carry stays"
        );
        assert_eq!(merged.weekly_opus, Some(window(10.0)));
        assert!(merged.limit_reached);
        assert_eq!(merged.limit_resets_at, Some(Timestamp(9_000)));
        // One window is no reading of the usage: it keeps the stored date.
        assert_eq!(merged.observed_at, Some(Timestamp(2_000)));
        let both = AccountUsage {
            secondary: Some(window(25.0)),
            ..newer
        };
        assert_eq!(
            rollout_reading(stored, &both, now).and_then(|u| u.observed_at),
            Some(Timestamp(3_000))
        );
        // A line dated ahead of the server's clock counts as read now: it cannot keep later
        // readings out.
        let ahead = AccountUsage {
            observed_at: Some(Timestamp(99_000)),
            ..both
        };
        let stored_ahead = rollout_reading(stored, &ahead, now).unwrap_or_default();
        assert_eq!(stored_ahead.observed_at, Some(now));
        let later = AccountUsage {
            observed_at: Some(Timestamp(6_000)),
            ..both
        };
        assert!(rollout_reading(stored_ahead, &later, Timestamp(6_000)).is_some());
    }

    /// SPEC-482: a task of a Fable model falls back to Opus 5.5; a default task is an Opus task
    /// and has no fallback (SPEC-493 MDL-002). A run's family is that of the model its record
    /// names, else of its task's (a run recorded before the launch model was).
    #[test]
    fn a_runs_family_is_its_launch_models() {
        assert_eq!(fallback_of(None), None);
        for fable in ["claude-fable-5-2", "claude-fable-5-1"] {
            assert_eq!(fallback_of(Some(fable)), Some("claude-opus-5-5"), "{fable}");
        }
        assert_eq!(fallback_of(Some("claude-opus-5-5")), None);
        assert_eq!(fallback_of(Some("claude-sonnet-5-5")), None);
        let opus = Some("claude-opus-5-5");
        assert_eq!(run_family(opus, None), ModelFamily::Opus);
        assert_eq!(run_family(None, None), ModelFamily::Opus);
        assert_eq!(
            run_family(None, Some("claude-sonnet-5-5")),
            ModelFamily::Sonnet
        );
        assert_eq!(
            run_family(Some("claude-fable-5-2"), opus),
            ModelFamily::Fable
        );
    }

    /// SPEC-464, SPEC-493 MDL-001: a task that names no model runs the default one, Opus 5.5,
    /// which the weekly Opus window binds; a task that names one is bound by that model's family.
    #[test]
    fn a_tasks_model_family_is_its_models_or_the_defaults() {
        assert_eq!(default_family(), ModelFamily::Opus);
        assert_eq!(model_family(None), ModelFamily::Opus);
        for (model, family) in [
            ("claude-fable-5-2", ModelFamily::Fable),
            ("claude-fable-5-1", ModelFamily::Fable),
            ("claude-opus-5-5", ModelFamily::Opus),
            ("claude-sonnet-5-5", ModelFamily::Sonnet),
            ("claude-haiku-4-5", ModelFamily::Any),
        ] {
            assert_eq!(model_family(Some(model)), family, "{model}");
        }
    }

    /// SPEC-398 VSH-005 (#728): a session's reading is bounded before it is stored: a percentage
    /// that is not finite or outside 0..=1000 drops the window, and a reset time in the past or
    /// more than a week and a day ahead is unknown.
    #[test]
    fn session_readings_are_bounded() {
        let now = Timestamp(100 * WEEK_MS);
        let reading = |used: f64, resets_at: Option<i64>| {
            session_window(
                Some(RateLimitWindow {
                    used_percentage: Some(used),
                    resets_at,
                }),
                300,
                now,
            )
        };
        let in_an_hour = (now.0 + 3_600_000) / 1_000;
        assert_eq!(
            reading(42.5, Some(in_an_hour)),
            Some(UsageWindow {
                used_percent: Some(42.5),
                window_minutes: Some(300),
                resets_at: Some(Timestamp(in_an_hour * 1_000)),
            })
        );
        for used in [f64::NAN, f64::INFINITY, -0.5, 1_000.5] {
            assert_eq!(reading(used, Some(in_an_hour)), None, "{used}");
        }
        let past = (now.0 - 1_000) / 1_000;
        let too_far = (now.0 + LIMIT_RESET_MAX_MS + 1_000) / 1_000;
        for resets_at in [Some(past), Some(too_far), Some(i64::MAX), None] {
            assert_eq!(
                reading(100.0, resets_at).and_then(|w| w.resets_at),
                None,
                "{resets_at:?}"
            );
        }
        assert_eq!(session_window(None, 300, now), None);
    }

    #[test]
    fn weekly_resets_roll_forward_by_whole_weeks() {
        let now = Timestamp(100 * WEEK_MS);
        let window = |at: i64| UsageWindow {
            used_percent: Some(1.0),
            window_minutes: None,
            resets_at: Some(Timestamp(at)),
        };
        assert_eq!(
            next_weekly_reset(&window(now.0 + 5), now),
            Some(Timestamp(now.0 + 5))
        );
        assert_eq!(
            next_weekly_reset(&window(now.0 - 1), now),
            Some(Timestamp(now.0 - 1 + WEEK_MS))
        );
        assert_eq!(
            next_weekly_reset(&window(now.0 - WEEK_MS - 1), now),
            Some(Timestamp(now.0 - 1 + WEEK_MS))
        );
        assert_eq!(
            next_weekly_reset(
                &UsageWindow {
                    resets_at: None,
                    ..window(0)
                },
                now
            ),
            None
        );
    }
}
