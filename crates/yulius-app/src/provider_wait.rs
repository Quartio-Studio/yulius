//! A provider outage waits without a card and resumes once (SPEC-712, ADR-0493).
//!
//! Claude Code retries a goal turn an API error ended three times, then pauses the goal ("Goal
//! paused after 3 automatic retries · …") and does nothing more (ADR-0225). Such a pause is
//! an outage of the provider, not a person's matter: the task waits for the provider, asks nobody,
//! and is woken once when the provider answers again, by the one-wake rule of ADR-0492.
//!
//! While it waits, Yulius asks the provider one request of one output token with the run's model
//! on the run's subscription (`UsageProbe::model_answer`, SPEC-473): first [`WaitTimes::first`]
//! after the pause, then twice as long each time up to [`WaitTimes::max_gap`]. When it answers,
//! [`WAKE_TEXT`] is typed into the session once. The wait ends without a wake when anything else
//! moves the session (a prompt, the agent's work, an interrupt, the run's end). A pause that
//! follows that wake with no work of the agent since, a sign-in the provider refuses, a wait
//! longer than [`WaitTimes::give_up`] and a run Yulius cannot ask about open ADR-0225's request,
//! as before.
//!
//! The wait is kept with the task's runtime. A restart of Yulius replays the transcript, finds the
//! pause still its last word (no prompt after it) and waits again, from the time the audit
//! recorded; a wake typed before the restart is a prompt in the transcript, so none follows it.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use yulius_domain::harness::{DEFAULT_CLAUDE_MODEL, Harness, OFFERED_CLAUDE_MODELS, Provider};
use yulius_domain::ids::{AttemptId, TaskId};
use yulius_domain::task::{Activity, TaskStatus};
use yulius_domain::time::Timestamp;

use crate::context::App;
use crate::model::{AccountRecord, TaskRecord};
use crate::ports::usage::{UsageFailure, UsageFailureKind};
use crate::task_message::{Sender, Typed};

/// The audit action of a pause that waits for the provider.
pub const WAIT_ACTION: &str = "task.provider_wait";
/// The audit action of the wake typed once the provider answered.
pub const WOKEN_ACTION: &str = "task.provider_wait.woken";
/// What a woken session is told.
pub const WAKE_TEXT: &str = "The provider answers again: continue your goal.";
/// How Claude Code's notice begins when it spent its retries (ADR-0225).
const RETRIES_SPENT: &str = "Goal paused after ";

/// When Yulius asks the provider during a wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitTimes {
    /// From the pause to the first question.
    pub first: Duration,
    /// The longest time between two questions (a longer `Retry-After` wins).
    pub max_gap: Duration,
    /// How long a wait lasts before it asks a person after all.
    pub give_up: Duration,
}

impl Default for WaitTimes {
    fn default() -> Self {
        Self {
            first: Duration::from_secs(2 * 60),
            max_gap: Duration::from_secs(15 * 60),
            give_up: Duration::from_secs(24 * 60 * 60),
        }
    }
}

/// The wait of one goal pause, kept with the task's runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProviderWait {
    /// The run that paused: the wait ends with it.
    pub attempt: AttemptId,
    /// Claude Code's notice.
    pub notice: String,
    /// When the pause began (ms).
    pub since_ms: i64,
    /// Tells this wait from a later one of the same task.
    pub generation: u64,
}

/// What follows a question to the provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Next {
    /// The provider answered (the model ran, or a usage limit refused it, which the session's
    /// limit path handles): the session is woken.
    Wake,
    /// The provider refused the sign-in: only a person can sign in again.
    AskPerson,
    /// No answer yet: ask again after this long.
    AskAgainIn(Duration),
}

/// Whether Claude Code's `notice` says it spent its retries of a goal turn API errors ended (the
/// pauses it makes at once keep their request, SPEC-712 D2).
#[must_use]
pub(crate) fn retries_spent(notice: &str) -> bool {
    notice.starts_with(RETRIES_SPENT)
}

/// What follows the provider's `answer`, asked `gap` after the question before.
#[must_use]
pub(crate) fn after_question(
    answer: &Result<yulius_domain::usage::ModelAnswer, UsageFailure>,
    gap: Duration,
    times: WaitTimes,
) -> Next {
    match answer {
        Ok(_) => Next::Wake,
        Err(failure) if failure.kind == UsageFailureKind::Rejected => Next::AskPerson,
        Err(failure) => {
            let doubled = gap.saturating_mul(2).min(times.max_gap);
            Next::AskAgainIn(
                failure
                    .retry_after
                    .map_or(doubled, |asked| asked.max(doubled)),
            )
        }
    }
}

/// How long the wait sleeps before its next try: `gap`, cut to what is left of the bound after
/// `waited`, so a long `Retry-After` never carries the wait past [`WaitTimes::give_up`].
#[must_use]
pub(crate) fn sleep_before_next_try(gap: Duration, waited: Duration, times: WaitTimes) -> Duration {
    gap.min(times.give_up.saturating_sub(waited))
}

/// The model Yulius asks the provider about: the run's own when it is one of the full model ids
/// offered, else the default model (an alias or a custom name is no API model id).
#[must_use]
fn asked_model(run: Option<&str>) -> &'static str {
    run.and_then(|model| {
        OFFERED_CLAUDE_MODELS
            .iter()
            .copied()
            .find(|offered| *offered == model.trim())
    })
    .unwrap_or(DEFAULT_CLAUDE_MODEL)
}

/// Whom Yulius asks about a run: its subscription and model.
struct Asked {
    attempt: AttemptId,
    account: AccountRecord,
    model: &'static str,
}

impl App {
    /// Claude Code paused `task`'s goal on API errors with `notice`, live or as the replay after a
    /// restart found it (SPEC-712 PWT-001): a pause after spent retries that Yulius can ask the
    /// provider about waits for the provider; any other asks a person, as before.
    pub(crate) async fn goal_paused_on_api_errors(
        self: &Arc<Self>,
        task: &TaskRecord,
        notice: &str,
    ) {
        let runtime = self.runtime(&task.id);
        // A pause right after Yulius's wake, with no work of the agent since: the provider answers
        // Yulius, the session still fails (PWT-005).
        let woken_in_vain = runtime.provider_woken.swap(false, Ordering::SeqCst);
        // A task that already needs a person keeps that request (as the replay does).
        if !retries_spent(notice)
            || woken_in_vain
            || task.activity == Some(Activity::NeedsAttention)
        {
            self.goal_retries_spent(task, notice).await;
            return;
        }
        let Some(asked) = self.whom_to_ask(task).await else {
            self.goal_retries_spent(task, notice).await;
            return;
        };
        tracing::info!(task = %task.id, notice, "Claude Code stopped retrying the goal: the task waits for the provider");
        // The turn is over, as for spent retries that ask a person.
        runtime.goal_retry_armed.store(false, Ordering::SeqCst);
        runtime.verdict_stop_ms.clear();
        runtime.resumed_turn.store(false, Ordering::SeqCst);
        runtime.end_turn();
        let since_ms = self.wait_began(task, notice, &runtime).await;
        let generation = runtime
            .provider_wait_generation
            .fetch_add(1, Ordering::SeqCst)
            + 1;
        let wait = ProviderWait {
            attempt: asked.attempt,
            notice: notice.to_owned(),
            since_ms,
            generation,
        };
        if let Ok(mut slot) = runtime.provider_wait.lock() {
            *slot = Some(wait);
        }
        if task.activity != Some(Activity::Waiting)
            && let Err(err) = self.set_task_activity(task, Activity::Waiting).await
        {
            tracing::warn!(task = %task.id, error = %err, "could not settle a goal pause that waits for the provider");
        }
        self.publish_task(&task.id).await;
        let app = Arc::clone(self);
        let task_id = task.id.clone();
        tokio::spawn(async move { app.ask_provider_until_it_answers(task_id, generation).await });
    }

    /// When the pause began: the audit's entry of this pause when one was written since the
    /// session's last prompt (the replay after a restart finds the same pause again, PWT-006),
    /// else now, audited.
    async fn wait_began(
        &self,
        task: &TaskRecord,
        notice: &str,
        runtime: &crate::supervisor::TaskRuntime,
    ) -> i64 {
        let store = &self.deps.store;
        let last_prompt = runtime.turn_moved_ms.load(Ordering::SeqCst);
        if let Ok(Some(entry)) = store
            .last_audit(task.id.as_str(), WAIT_ACTION, Timestamp(last_prompt))
            .await
        {
            return entry.at.0;
        }
        let now = self.now();
        if let Err(err) = store
            .audit(
                now,
                "system",
                WAIT_ACTION,
                Some(task.id.as_str()),
                Some(notice),
            )
            .await
        {
            tracing::warn!(task = %task.id, error = %err, "could not log a wait for the provider");
        }
        now.0
    }

    /// The subscription and model of `task`'s live Claude Code run, when Yulius can ask the
    /// provider about them: an Anthropic subscription it may ask with a stored sign-in, and a
    /// model that does not run on Asari AI.
    async fn whom_to_ask(&self, task: &TaskRecord) -> Option<Asked> {
        if task.harness != Harness::ClaudeCode {
            return None;
        }
        let attempt = self.deps.store.live_attempt(&task.id).await.ok()??;
        let model = attempt.model.as_deref().or(task.model.as_deref());
        if yulius_domain::asari::runs_on_asari(model) {
            return None;
        }
        let account = self
            .deps
            .store
            .account(attempt.account_id.as_ref()?)
            .await
            .ok()??;
        (account.provider == Provider::Anthropic
            && account.credential.is_some()
            && self.deps.usage.asks_models(account.provider))
        .then(|| Asked {
            attempt: attempt.id,
            account,
            model: asked_model(model),
        })
    }

    /// The wait of `task_id` numbered `generation`, while it is the current one.
    fn current_provider_wait(&self, task_id: &TaskId, generation: u64) -> Option<ProviderWait> {
        let runtime = self.existing_runtime(task_id)?;
        let slot = runtime.provider_wait.lock().ok()?;
        slot.as_ref()
            .filter(|wait| wait.generation == generation)
            .cloned()
    }

    /// Ends `task_id`'s wait for the provider, if it waits: something else moved its session (a
    /// prompt, the agent's work, an interrupt), so nothing is typed for it (PWT-004).
    pub(crate) fn provider_wait_ended(&self, task_id: &TaskId) {
        let Some(runtime) = self.existing_runtime(task_id) else {
            return;
        };
        let ended = runtime
            .provider_wait
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if ended.is_some() {
            tracing::info!(task = %task_id, "the session moved: the wait for the provider ends");
        }
    }

    /// The agent worked: a later pause is not one right after Yulius's wake (PWT-005).
    pub(crate) fn provider_wake_answered(&self, task_id: &TaskId) {
        if let Some(runtime) = self.existing_runtime(task_id) {
            runtime.provider_woken.store(false, Ordering::SeqCst);
        }
    }

    /// Whether `task_id` waits for the provider.
    pub(crate) fn provider_waiting(&self, task_id: &TaskId) -> bool {
        self.existing_runtime(task_id).is_some_and(|runtime| {
            runtime
                .provider_wait
                .lock()
                .is_ok_and(|slot| slot.is_some())
        })
    }

    /// What the task page says of `task_id`'s wait for the provider: since when, and Claude
    /// Code's notice.
    pub(crate) fn provider_wait_view(
        &self,
        task_id: &TaskId,
    ) -> Option<yulius_contracts::api::tasks::ProviderWait> {
        let runtime = self.existing_runtime(task_id)?;
        let wait = runtime.provider_wait.lock().ok()?.clone()?;
        Some(yulius_contracts::api::tasks::ProviderWait {
            since: crate::auth::rfc3339(Timestamp(wait.since_ms)),
            text: format!(
                "{}. Yulius asks the provider and resumes the task once it answers; nobody has to act.",
                wait.notice
            ),
        })
    }

    /// Ends the wait numbered `generation` and asks a person, as ADR-0225 does.
    async fn provider_wait_asks_a_person(&self, task_id: &TaskId, generation: u64, notice: &str) {
        let Some(runtime) = self.existing_runtime(task_id) else {
            return;
        };
        let current = runtime.provider_wait.lock().ok().is_some_and(|mut slot| {
            let current = slot.as_ref().is_some_and(|w| w.generation == generation);
            if current {
                *slot = None;
            }
            current
        });
        if !current {
            return;
        }
        if let Ok(Some(task)) = self.deps.store.task(task_id).await
            && task.status == TaskStatus::Running
        {
            self.goal_retries_spent(&task, notice).await;
        }
    }

    /// Asks the provider about the wait numbered `generation` until it answers, then wakes the
    /// session once (PWT-002, PWT-003). Bounded by [`WaitTimes::give_up`]; it ends as soon as the
    /// wait does.
    async fn ask_provider_until_it_answers(self: Arc<Self>, task_id: TaskId, generation: u64) {
        let times = self.config.provider_wait;
        let mut gap = times.first;
        let mut answered = false;
        loop {
            let Some(wait) = self.current_provider_wait(&task_id, generation) else {
                return;
            };
            let waited = Duration::from_millis(
                u64::try_from(self.now().0.saturating_sub(wait.since_ms)).unwrap_or(0),
            );
            tokio::time::sleep(sleep_before_next_try(gap, waited, times)).await;
            let Some(wait) = self.current_provider_wait(&task_id, generation) else {
                return;
            };
            let task = match self.deps.store.task(&task_id).await {
                Ok(Some(task)) if task.status == TaskStatus::Running => task,
                _ => {
                    self.provider_wait_ended(&task_id);
                    return;
                }
            };
            let Some(asked) = self.whom_to_ask(&task).await else {
                self.provider_wait_asks_a_person(&task_id, generation, &wait.notice)
                    .await;
                return;
            };
            if asked.attempt != wait.attempt {
                // Another run: it has its own story.
                self.provider_wait_ended(&task_id);
                return;
            }
            let waited = self.now().0.saturating_sub(wait.since_ms);
            if u128::try_from(waited).unwrap_or(0) >= times.give_up.as_millis() {
                tracing::warn!(task = %task_id, "the provider did not answer within the wait's bound: the task needs a person");
                self.provider_wait_asks_a_person(&task_id, generation, &wait.notice)
                    .await;
                return;
            }
            let next = if answered {
                Next::Wake
            } else {
                let answer = match self.usage_credential(&asked.account) {
                    Ok(credential) => {
                        self.deps
                            .usage
                            .model_answer(asked.account.provider, &credential, asked.model)
                            .await
                    }
                    // A sign-in Yulius cannot read is a person's matter, not an outage.
                    Err(failure) => Err(UsageFailure::of(
                        UsageFailureKind::Rejected,
                        failure.message,
                    )),
                };
                after_question(&answer, gap, times)
            };
            match next {
                Next::Wake => {
                    answered = true;
                    if self.wake_after_provider(&task, generation).await {
                        return;
                    }
                    // The session could not take it yet: typed at the next try, unasked.
                    gap = times.first.min(times.max_gap);
                }
                Next::AskPerson => {
                    self.provider_wait_asks_a_person(&task_id, generation, &wait.notice)
                        .await;
                    return;
                }
                Next::AskAgainIn(next) => gap = next,
            }
        }
    }

    /// Types [`WAKE_TEXT`] into `task`'s session once for the wait numbered `generation`, which it
    /// ends; `false` when the session could not take it yet (it stays waiting).
    async fn wake_after_provider(&self, task: &TaskRecord, generation: u64) -> bool {
        let Some(runtime) = self.existing_runtime(&task.id) else {
            return true;
        };
        if self.current_provider_wait(&task.id, generation).is_none() {
            return true;
        }
        // Marked first: the woken turn's work may be read before the typing returns.
        runtime.provider_woken.store(true, Ordering::SeqCst);
        let paste = format!("\x1b[200~{WAKE_TEXT}\x1b[201~");
        // Its holds are read again right before the paste: the wait still current, no person's
        // pause, no update holding starts.
        let admit = async {
            let Ok(Some(current)) = self.deps.store.task(&task.id).await else {
                return false;
            };
            self.current_provider_wait(&task.id, generation).is_some()
                && current.status == TaskStatus::Running
                && !self.update_holds_starts()
                && !self.is_paused(&current).await
        };
        match self
            .type_into_session_if(
                task,
                paste.as_bytes(),
                Typed::Prompt,
                Sender::YuliusProviderWake,
                Some(admit),
            )
            .await
        {
            Ok(()) => {
                if let Ok(mut slot) = runtime.provider_wait.lock()
                    && slot.as_ref().is_some_and(|w| w.generation == generation)
                {
                    *slot = None;
                }
                tracing::info!(task = %task.id, "the provider answers again: the task is woken once");
                if let Err(err) = self
                    .deps
                    .store
                    .audit(
                        self.now(),
                        "system",
                        WOKEN_ACTION,
                        Some(task.id.as_str()),
                        Some(WAKE_TEXT),
                    )
                    .await
                {
                    tracing::warn!(task = %task.id, error = %err, "could not log a provider wake");
                }
                self.publish_task(&task.id).await;
                true
            }
            Err(err) => {
                runtime.provider_woken.store(false, Ordering::SeqCst);
                tracing::debug!(task = %task.id, error = %err, "the wake after the provider's outage waits");
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yulius_domain::usage::ModelAnswer;

    const TIMES: WaitTimes = WaitTimes {
        first: Duration::from_secs(120),
        max_gap: Duration::from_secs(900),
        give_up: Duration::from_secs(86_400),
    };

    /// PWT-001, D2: only Claude Code's spent retries wait; its at-once pauses ask a person.
    #[test]
    fn only_spent_retries_wait_for_the_provider() {
        assert!(retries_spent(
            "Goal paused after 3 automatic retries · the API was unavailable or the connection dropped"
        ));
        for at_once in [
            "Goal paused · the API rejected the last request",
            "Goal paused · the last turn could not finish",
            "Goal paused · the request was rate limited",
        ] {
            assert!(!retries_spent(at_once), "{at_once}");
        }
    }

    /// PWT-002, PWT-003, PWT-005: an answer wakes, a refused sign-in asks a person, anything else
    /// asks again later, twice as long up to the bound, or after the provider's `Retry-After`.
    #[test]
    fn a_question_wakes_asks_a_person_or_asks_again_later() {
        let ran = Ok(ModelAnswer::default());
        assert_eq!(after_question(&ran, TIMES.first, TIMES), Next::Wake);
        let limited = Ok(ModelAnswer {
            refused: Some(yulius_domain::usage::ReportedLimit {
                scope: yulius_domain::usage::LimitScope::Model(None),
                window_minutes: None,
                resets_at: None,
            }),
            ..ModelAnswer::default()
        });
        assert_eq!(
            after_question(&limited, TIMES.first, TIMES),
            Next::Wake,
            "a limit is an answer: the session's limit path takes it"
        );
        let refused = Err(UsageFailure::of(UsageFailureKind::Rejected, "no"));
        assert_eq!(
            after_question(&refused, TIMES.first, TIMES),
            Next::AskPerson
        );
        let down = Err(UsageFailure::new("down"));
        assert_eq!(
            after_question(&down, TIMES.first, TIMES),
            Next::AskAgainIn(Duration::from_secs(240))
        );
        assert_eq!(
            after_question(&down, Duration::from_secs(600), TIMES),
            Next::AskAgainIn(TIMES.max_gap),
            "never more than the bound between questions"
        );
        let throttled = Err(UsageFailure::throttled(Some(Duration::from_secs(1_800))));
        assert_eq!(
            after_question(&throttled, TIMES.first, TIMES),
            Next::AskAgainIn(Duration::from_secs(1_800)),
            "a longer Retry-After wins"
        );
    }

    /// The question names a model the API knows.
    #[test]
    fn a_long_retry_after_never_sleeps_past_the_bound() {
        let times = TIMES;
        let hour = Duration::from_secs(3_600);
        assert_eq!(
            sleep_before_next_try(hour, Duration::from_secs(86_000), times),
            Duration::from_secs(400)
        );
        assert_eq!(
            sleep_before_next_try(Duration::from_secs(120), Duration::ZERO, times),
            Duration::from_secs(120)
        );
        assert_eq!(
            sleep_before_next_try(hour, Duration::from_secs(90_000), times),
            Duration::ZERO
        );
    }

    #[test]
    fn the_question_names_a_full_model_id() {
        assert_eq!(asked_model(Some("claude-sonnet-5-5")), "claude-sonnet-5-5");
        assert_eq!(asked_model(Some("opus")), DEFAULT_CLAUDE_MODEL);
        assert_eq!(asked_model(None), DEFAULT_CLAUDE_MODEL);
    }
}
