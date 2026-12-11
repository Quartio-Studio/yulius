---
yulius-task: 2a43fb9c-cf01-48e1-b9a3-775a2875a047
status: done
---

# SPEC-712 A provider outage waits without a card and resumes once

## Goal

The owner's request of 2026-12-10 (task #688, SPEC-702 D6, handed off as task #694): "a provider
outage waits without asking". When Claude Code pauses a goal after API errors, Yulius today opens
a "send the task a message" Needs you card (`goal_retry.rs` `goal_retries_spent`, ADR-0225,
ADR-0304). Instead the task shows that it waits for the provider, asks nobody, and is resumed once
when the provider answers again, by #690's one-wake rule (ADR-0492): a wait for one concrete
change, one wake after it, also across a restart of Yulius, nothing typed while nothing changed.

Done when a synthetic goal pause after API errors opens no card, and the task resumes exactly once
after a simulated recovery, also across a restart.

## Context

- **The pause.** Claude Code 2.1.292+ retries a goal turn an API error ended 3 times (1, 5 and 15
  minutes), then writes `Goal paused after 3 automatic retries · <cause> · send a message to
  continue` and does nothing more (ADR-0225). The causes it retries are transient ("the API was
  unavailable or the connection dropped", "the API returned an unexpected response", …: strings of
  2.1.337). Pauses it makes at once (`Goal paused · the API rejected the last request`, `· the last
  turn could not finish`, `· the request was rate limited`) are other errors, and one written at a
  usage limit is the limit path's (SPEC-464 UCL-007).
- **Today.** `goal_retry_observed` (live) and `apply_transcript_facts` (the replay after a restart)
  call `goal_retries_spent`: a Needs you request "Send the task a message (for example "continue")
  to retry once the API works again", the flag NeedsAttention, the audit
  `task.goal_retries_spent`. The request ends when the agent works again (ADR-0304).
- **Asking the provider.** `UsageProbe::model_answer` (SPEC-473) sends one request of one output
  token with a model on a subscription's stored sign-in and says whether the model ran, which
  limit refused it, or why it got no answer (`Rejected` for a refused sign-in, `Throttled` with
  its `Retry-After`, `Unavailable`). A run's attempt records its subscription and model.
- **One wake (#690, ADR-0492).** A waiting task is told of its event once; what was told is kept
  across restarts; nothing is typed while the state is unchanged. The outage wake after Yulius's
  own restart (SPEC-358, `outage.rs`) types "Yulius is back; continue" into a turn closed while it
  was down.
- **Showing a wait.** The task list already shows waits nobody acts on as "Waiting for …" in the
  Working group (`WAITING_ON_YULIUS`, `gate_wait` of SPEC-688 GHW-004, `staging_wait`).

## Requirements

- **PWT-001 Which pause waits.** Claude Code's spent-retries notice for a Running task's live
  Claude Code run, not at a usage limit, whose run Yulius can ask the provider about (the run's
  subscription is an Anthropic one with a readable sign-in, and its model does not run on Asari
  AI) opens no Needs you request, raises no flag and notifies nobody. The task's turn ends
  (Waiting) and it reads "Waiting for the provider" in the Working group, with Claude Code's
  notice. The audit records `task.provider_wait` with the notice. Every other pause keeps
  ADR-0225's request.
- **PWT-002 Asking.** While it waits, Yulius asks the provider `model_answer` with the run's model
  on the run's subscription: first 2 minutes after the pause, then after 4, 8 and at most 15
  minutes between questions (a longer `Retry-After` wins). A question that gets no answer types
  nothing.
- **PWT-003 One wake.** When the provider answers (the model ran, or a usage limit refused it,
  which the limit path then handles in the session), Yulius types one prompt into the session,
  "The provider answers again: continue your goal.", records `task.provider_wait.woken`, and the
  wait ends. A wake the session cannot take yet (a person's draft, input not ready) is tried again
  at the next question's time without asking again.
- **PWT-004 Ends without a wake.** A prompt anyone submits (its prompt hook or its record; a
  person's, Claude Code's own), the agent's work, an interrupt, a new run, the goal's end
  (achieved, failed or cleared) or the task leaving Running end the wait with nothing typed. While
  it waits, nothing of Yulius's own but the wake is typed into the session (the PR watch, a gate
  repair, a staging or handoff outcome, a reviewer note): each is held untold, never recorded as
  told, and comes after the wake, except the reviewer note and the scope-overlap notice, which
  give up after their usual twelve tries as they do behind a draft. The task is no available
  worker for a red gate's repair meanwhile, and the outage wake after a restart of Yulius skips it.
- **PWT-005 Bounds.** One wake per pause: a spent-retries pause that follows Yulius's wake with no
  agent work since opens ADR-0225's request (the provider answers Yulius, the session still
  fails). A sign-in the provider refuses opens it at once, and so does a wait older than 24 hours.
- **PWT-006 Restart.** The replay after a restart of Yulius finds the same pause (no prompt after
  it) and waits again from the time the audit recorded, writing no second `task.provider_wait`. A
  wake typed before the restart is a prompt in the transcript, so the replay finds no pause and
  types nothing.
- **PWT-007 Unchanged.** Armed retries, immediate API pauses, pauses at a usage limit, the
  request's end at agent work (ADR-0304) and every permission boundary stay as they are.

## Plan

- [x] Read the product context and related work, then write and validate the spec
- [x] A goal pause after spent API retries waits for the provider with no card
- [x] Yulius asks the provider with a backoff and types one wake when it answers
- [x] The wait ends on a prompt, work or the run's end, holds machine notices and is bounded
- [x] The wait and its single wake hold across a restart of Yulius
- [x] The task list and task page show Waiting for the provider
- [x] ADR-0493, architecture, API and changes docs describe the provider wait
- [x] Review rounds 1 and 2: held notices, gate repair, bounded sleep and steadier tests
- [x] Review round 3 of the provider wait, findings fixed test-first

## Acceptance criteria

- AC-1 A synthetic spent-retries notice on a running Claude Code task with a fake provider that
  fails leaves no Needs you request, no NeedsAttention flag, no `task.goal_retries_spent` audit,
  and the task summary says it waits for the provider (group Working).
- AC-2 With the fake provider still failing, nothing is typed into the session over several
  question times; once it answers, exactly one wake is typed, and later question times type
  nothing.
- AC-3 Rebuilding the app over the same store and data directory while the provider still fails
  types nothing and opens no card; after the recovery one wake is typed; a second restart after
  the wake types nothing more.
- AC-4 A refused sign-in, a pause right after Yulius's wake with no work since, an immediate API
  pause and a run without a subscription each open ADR-0225's request as before.
- AC-5 A prompt typed during the wait ends it: no wake follows a recovery.

## Test plan

- `crates/yulius/tests/task_done.rs` (beside the goal-retry tests, in the one test binary): the
  fake Claude Code run spends its goal retries and writes the synthetic notice, a `UsageProbe`
  whose answer the test switches (`SwitchedProvider`), short wait times instead of a paused
  clock; AC-1 to AC-5, the restart by three servers over the same data and port, and a staging
  outcome held untold during the wait.
- Unit tests for the backoff and for which pauses wait.
- The existing `goal_retry`, `usage_credits`, `model_fallback` and `awaited_wake` tests pass;
  e2e unit tests for the new status line. Each touched test binary in full; `scripts/dev quick`.

## Decisions

- **D1 Ask the provider with the existing one-token question.** It is the only signal that the
  provider answers that costs no model turn of the task, and it exists (SPEC-473). Rejected:
  typing "continue" on a timer (each try is a model turn that fails while the provider is down,
  ADR-0225's race with Claude Code's own check-in), and watching other tasks' sessions for work
  on the same subscription (no signal when the task is alone).
- **D2 Only spent retries wait.** Claude Code retries only what it deems transient, so three
  failed retries are an outage; an immediate pause names a refusal (a rejected request, a rate
  limit) a question would not tell apart. Rejected: every API pause (a rejected request would
  wake and fail forever), and classifying by cause text (Claude Code rewords its causes).
- **D3 One wake, then the card.** Rejected: waking again after every pause (an endless loop when
  the provider answers a small question but the session's own request keeps failing) and no
  bound on the wait.
- **D4 Shown as a wait in the Working group**, like `gate_wait`, not as a pause of the run: a
  person may still type, move or stop the task. Rejected: a `pause` with `by: provider` (the pause
  actions and the update path treat a pause as frozen input).
- **D5 One hold where Yulius types, its own sender for the wake** (review round 1).
  `type_into_session` refuses every message of Yulius's own while the task waits, except the
  wake (`Sender::YuliusProviderWake`, with an admission check that the wait is still current, no
  person's pause and no update hold); the callers that read "no machine notice" as "finished"
  (staging, handoff, gate repair, reviewer note) hold such a task first. Rejected: making
  `accepts_machine_notice` say no (those callers then mark the outcome told without typing it),
  and a check in each caller only (a new caller would type into the wait).
- **D6 Known limits.** A refusal other than 401 or a usage limit (a 403, say) reads as "no answer"
  and waits up to the 24-hour bound before a person is asked; the mark "woken, no work since"
  lives in memory (ADR-0493 Consequences).
- Reversible choices recorded in ADR-0493.

## Evidence

- AC-1/AC-2 `task_done::a_provider_outage_waits_without_a_card_and_resumes_once`: after the
  fake run spends its retries the summary has no `needs_you`, `yulius_wait` and `provider_wait`
  are set, `task.goal_retries_spent` is never audited, three questions type nothing; after
  `recover()` one wake prompt reaches the transcript, `task.provider_wait.woken` once, no
  question in three rounds after it.
- AC-3 `task_done::a_provider_wait_and_its_one_wake_hold_across_restarts`: three servers over
  the same data and port; the second waits on with one `task.provider_wait` and wakes once; the
  third asks nothing and types nothing (one wake in the transcript).
- AC-4 `a_refused_sign_in_during_a_provider_wait_asks_a_person`,
  `a_pause_right_after_the_providers_wake_asks_a_person` (fake `--paused-prompts-die`),
  `a_provider_wait_past_its_bound_asks_a_person`; the 12 older goal-pause tests keep the card
  (a probe that cannot ask). AC-5 `a_message_during_a_provider_wait_ends_it_without_a_wake`.
  Review fixes: `a_staging_outcome_during_a_provider_wait_stays_untold`,
  `a_task_waiting_for_its_provider_takes_no_gate_repair`; unit tests in `provider_wait.rs` and
  `peer_status.rs`; web `e2e/unit/task-done.test.ts`.
- Mutations: the replay route and the live route reverted to the card, the prompt-hook end
  removed, the woken-in-vain check removed, the bound disabled, the gate-worker skip absent, and
  both message holds removed each made a test fail; either message hold alone keeps the staging
  test green (redundant guards).
- `scripts/cargo nextest run --no-fail-fast -p yulius-app -p yulius` at 4ea9d0780: 4614 passed;
  `-p yulius-contracts -p fake-agent` with them at 443327fe9: 4716 passed; the three bound tests
  `--stress-count 8`: 24/24; `scripts/dev quick` and clippy `-D warnings` pass;
  `npm run unit` 96 passed; rustdoc `-D warnings` on yulius-app passes (CI `docs` failed once on
  `<cause>`, fixed in 185d81dda, whose CI run passed).
- Independent review (`yulius-reviewer`): round 1 request changes (3 majors), round 2 request
  changes (gate-repair worker), round 3 approve at 4ea9d0780.
- Not tested: real Claude Code against a real provider outage; a wake held by a draft and typed
  later (PWT-003), the outage wake's skip of a waiting task and an interrupt ending the wait are
  covered by code reading only; the in-memory woken mark across a restart (ADR-0493).
  Unrelated flake seen: `cockpit::a_task_change_check_types_only_a_change_once_also_across_a_restart`
  (#1970). Security scan: Vidoc disabled for this project (not run).
