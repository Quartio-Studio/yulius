# 0493. A provider outage waits without a card and wakes the task once

## Status

Accepted (task #694, SPEC-712, 2026-12-10). Refines
[ADR-0225](0225-claude-code-owns-the-goal-retry-after-an-api-error.md) (what spent retries do)
and [ADR-0304](0304-a-request-yulius-opens-for-a-goal-pause-ends-when-the-agent-works-again.md),
by the one-wake rule of [ADR-0492](0492-a-waiting-task-ends-its-turn-and-wakes-once-on-its-event.md).

## Context

When Claude Code spends its three retries of a goal turn API errors ended, it writes "Goal paused
after 3 automatic retries · <cause>" and does nothing more. ADR-0225 put such a task in Needs you
with a request to "send the task a message", so a person was asked to type "continue" during an
outage of the provider, which is nobody's action. The owner asked on 2026-12-10 (task #688,
SPEC-702 D6): "a provider outage waits without asking". Yulius already has a cheap question that
tells whether a model answers on a subscription: one request of one output token
(`UsageProbe::model_answer`, SPEC-473).

## Decision

1. **Which pause waits.** A spent-retries notice of a running task's live Claude Code run, not at a
   usage limit, whose run's subscription is an Anthropic one with a stored sign-in that this build
   can ask (`UsageProbe::asks_models`) and whose model does not run on Asari AI. It opens no
   request and raises no flag: the turn ends (Waiting), the task summary carries `provider_wait`
   and the task reads "Waiting for the provider" in the Working group. The audit records
   `task.provider_wait`. Pauses Claude Code makes at once, pauses at a usage limit and runs Yulius
   cannot ask about keep ADR-0225's request.
2. **Asking.** Yulius asks the run's model on the run's subscription 2 minutes after the pause,
   then twice as long each time up to 15 minutes (a longer `Retry-After` wins). A question that
   gets no answer types nothing.
3. **One wake.** When the provider answers (the model ran, or a usage limit refused it, which the
   session's limit path then takes), Yulius types "The provider answers again: continue your
   goal." once and audits `task.provider_wait.woken`. A wake the session cannot take yet is
   typed at the next try without asking again.
4. **Ends without a wake** at a submitted prompt (its hook or its record), the agent's work, an
   interrupt, a new run, the goal's end (achieved, failed or cleared) or the task leaving Running.
   While it waits, Yulius types nothing of its own into the session but the wake: its other
   messages are held untold and come after the wake, the task is no available worker for a red
   gate's repair, and the outage wake after a restart of Yulius skips it.
5. **Bounds.** One wake per pause: a spent-retries pause right after the wake, with no work of the
   agent since, asks a person. So do a sign-in the provider refuses and a wait older than 24
   hours.
6. **Restart.** The wait lives in the task's runtime. The replay after a restart finds the pause
   still the transcript's last word and waits again from the audited time, writing no second
   entry; a wake typed before the restart is a prompt in the transcript, so none follows.

## Alternatives

- **Type "continue" on a timer.** Each try is a model turn that fails while the provider is down,
  and it races Claude Code's own check-in (ADR-0225).
- **Watch other sessions on the same subscription for work.** No signal when the task is alone,
  and a different model may answer while the task's does not.
- **Wait out every API pause.** A rejected request would be woken and refused forever; only spent
  retries are what Claude Code itself judged transient.

## Consequences

- An outage costs a person nothing; a waiting task costs one one-token request per question, at
  most four an hour after the first half hour.
- To reverse: route spent retries back to `goal_retries_spent` in `goal_retry_observed` and
  `apply_transcript_facts`, and drop `provider_wait` from the summary and the web's status.
- The mark "woken, no work since" lives in memory and is cleared at every new run: a restart
  between the wake and a pause right after it lets one more wait and wake happen before the
  request.
- A task waiting for the provider hears no pull request news until it is woken; the news is
  typed after that, as for a task a person must answer.
