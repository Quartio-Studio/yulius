---
yulius-task: bc6fedbc-951e-45cc-b05a-d09db548430a
status: done
---

# SPEC-706: A waiting task wakes once on a real change

## Goal

The owner asked (MrFishPL, 2026-12-10, through task #688): "Uwzględnij budzenie sesji. Zmierz
powtarzalne pingi w transkryptach. Agent ma czekać na konkretną zmianę i wznowić się raz po
zdarzeniu, także po restarcie, niezależnie od harnessu. Bez wiadomości ani tur modelu, gdy stan
się nie zmienił." A task's agent waits for one concrete change (its CI run's verdict, an armed
merge decided, a staging outcome) and is resumed exactly once after it, also across a Yulius
restart, on Claude Code, Codex and Antigravity alike. While the awaited state is unchanged, nothing
is typed into its session and no model turn runs.

Added the same day: the Superagent's hourly task-status check types a prompt even when no task
changed. A durable watch on task state transitions replaces such a check, with no idle model
turn and across restarts. Explicit time-based reminders stay as they are.

## Context

Measured on this sandbox's transcripts (2026-12-10, the last 14 days; method and scripts under
Evidence):

- **Claude Code's `/goal` judge.** There were 162 "Stop hook feedback" blocks in 18 sessions, in
  streaks of 9 to 28. Of these, 127 followed a turn that called no tool. Background work was
  running at only 13 of them, so 149 came with none. Task #688 counted 69 blocks "while a
  background `yulius wait` ran", but its script never saw those waits end. The judge
  answers "not met" because the pull request has not merged yet, and every block is a model turn
  that changes nothing. Claude Code 2.1.337 overrides the hook after 9 blocks in a row and pauses
  the goal ("goal checks kept finding it unmet"). Yulius's next typed notice resumes it. The
  streaks end like this: 14 by that override, 8 by a background command's end, 3 by a Yulius
  notice, 3 by a check-in, 1 by a person.
- **Claude Code's check-ins.** "Goal check-in: background work still running" woke a session
  27 times. Claude Code skips the goal judge while background work runs, and then wakes the
  session after `CLAUDE_CODE_GOAL_CHECKIN_MINUTES` (default 30), doubling up to 120. At most 3
  idle check-ins come before the next message.
- **Two wakes for one event.** 24 times a `yulius wait` ended (its task notification is a turn)
  and the PR watch typed a notice into the same session within 5 minutes. The watch types its
  events whatever a running wait has already returned.
- **Yulius's own time-based pings.** The PR watch types a check-in after 45 quiet minutes
  (PRN-008), even while the PR's CI run is still going (6 records). Its stall notice had 14
  records and the armed-merge check-in 4. Repeats per event key are rare: 4 of 107 notices
  (pr_watch.rs PRN-007).
- **Codex and Antigravity.** This sandbox holds no Codex (`$HOME/.codex/sessions`) or Antigravity
  (`$HOME/.gemini/antigravity-cli/brain`) transcript, so the measurement found 0 sessions there.
  The code shows the same cause: they have no native judge. At their clean Stop, Yulius's own gate
  continues a goal task with an open step (ADR-0428) while it waits for its CI run. That is up to
  three continuations with no change, and after them the task is flagged.

A probe of the installed Claude Code 2.1.337 (a PTY against a local stub of the Messages API,
launched with `/goal` as its prompt the way Yulius launches it; scripts in
`$HOME/.cache/yulius-task-690/probe`) showed:

1. With no background work, a "not met" judge blocks 9 times. That is 9 model turns, then an
   override and "Goal paused · goal checks kept finding it unmet this turn".
2. If Yulius's Stop hook answers `{"continue": false, "stopReason": …}`, the judge runs once and
   its block is recorded (a `Stop hook feedback` record and `goal_status` not met). The turn then
   ends with `preventedContinuation: true` and "Goal paused · a hook ended the turn", and no model
   turn follows. A typed message later resumes the goal: one turn, then the judge runs again.
3. A background command defers the judge: no judge request is sent while it runs. With
   `CLAUDE_CODE_GOAL_CHECKIN_MINUTES=1`, a check-in came after 60 s. With `10080` (the maximum the
   CLI accepts) none came in 100 s, and the command's end was one turn. A value of `0` would also
   switch off Claude Code's re-prompt after an API error (`R9i`), which ADR-0225 relies on.

Related decisions: ADR-0063 (verdict from the transcript), 0095, 0225, 0386, 0428 (a goal turn
continues declared work), 0464 (Codex red CI), 0466 (staging outcome to a finished task), 0287
(PR events typed), 0335 (Superagent checks), 0465 (script watches).

## Requirements

- **AWK-001 Awaited event.** For a running goal task, Yulius decides from its own records whether
  the task awaits an event: a staging request of the task that is not decided yet; its armed merge
  (armed or being decided); or the newest Yulius CI run of its open pull request, at the commit
  its worktree is on, that is queued or running. If the PR watch holds news for the task that it
  has not typed yet, that counts too: the event happened and its notice is on the way. A read that
  fails counts as no event, so the gates work as before. No GitHub request is made.
- **AWK-002 Stop.** A clean Stop of a goal task that awaits an event continues nothing on any
  harness: no gate continuation, no step nudge, no charge to the Stop budget. On Claude Code the
  hook answers `continue: false`. Its `stopReason` names the awaited event and says Yulius types
  the outcome once, so the native judge's block starts no turn. A spec the gate finds invalid
  still continues, because that is the agent's own work. A capacity hold, a subscription move and
  a pause keep their precedence.
- **AWK-003 Parked turn.** Such a Stop settles the turn idle at once, without waiting for the
  judge's verdict, so the merge queue and staging may take the task (`queue_readiness`). The
  judge's "not met" for that Stop does not make the task Working again. A later prompt, typed
  notice or agent work is followed as before. Claude Code's "Goal paused · a hook ended the turn"
  raises no request (already so, ADR-0225).
- **AWK-004 One wake per event.** The PR watch types nothing that is only progress toward the
  decision the agent waits for: that a merge candidate holds its armed merge ("number 1 of 1 in
  merge train …, hands off") is recorded as told in `pr-notices.json`, never typed, and the task
  list still shows it. A merge whose line a `yulius wait` printed to the agent (its outcome or
  the delivery's move, by the wait's own rule) is recorded as told at the watch's next pass, so
  the watch does not type it again. Each run's pass is typed once, a rerun at the same head too. In the measured sample, 28 of the 30
  pairs of a wait's end and a notice were these two kinds (26 holds, 2 merges); the other two were
  a green run and a conflict, once each, and stay as they are.
- **AWK-005 No time-based wake while waiting.** Claude Code runs start with
  `CLAUDE_CODE_GOAL_CHECKIN_MINUTES=10080`, so Claude Code's own background check-ins do not come.
  The PR watch's quiet check-in (PRN-008) is not typed while the pull request's run, or a merge
  candidate holding it, is queued or running. An armed merge with nothing running keeps it: its
  decision may not come by itself (a cancelled or missing run). Claude
  Code's API-error re-prompts (ADR-0225), stall notices and needs-you escalations are unchanged.
- **AWK-006 Restart.** The awaited state, what was told and the armed merges are records that a
  restart keeps. After a restart with an event still pending, nothing is typed and no Stop
  continues. Once the event comes, one notice is typed, and a restart after that types it again
  neither.
- **AWK-007 Unchanged.** When nothing is awaited, ADR-0428's continuations, ADR-0464's
  continuation on a told red run (a failed run is no awaited event), ADR-0466's staging outcome,
  the merge queue's order and readiness, and every permission boundary stay as they are. A task
  still cannot end before its goal holds: a parked turn is not Done.
- **SAW-001 Task-change check.** `superagent_check_set` takes `on: "task_changes"`. When such a
  check is due, it compares the states of its project's tasks with the snapshot it kept: each
  task's number, its status, whether its goal was reached, whether it waits for a person (an
  open needs-you request), and its
  pull request's stage, all as Yulius recorded them, never what a process has seen since its
  start (a restart forgets that, and a state derived from it would change with no task
  changing). If
  nothing changed, nothing is typed and the next interval counts from then; that is not a missed
  run. If a state changed, its prompt is typed once with the changes listed ('#12 "Fix login":
  running → closed, pull request merged_integration'). The snapshot is taken when the check is set and kept with the check in
  `superagent-checks.json`, with a change found and not typed yet, so a restart neither repeats
  nor loses a change.
- **SAW-002 Time-based checks unchanged.** A check without `on` is typed every interval as
  before. The tool descriptions steer task-status monitoring to `on: "task_changes"`.
- **MEA-001 Measurement.** `scripts/measure_wakes.py` counts the repeated wakes in Claude Code,
  Codex and Antigravity transcripts: judge blocks and their streaks, with or without background
  work running; check-ins (Claude Code's and Yulius's); PR notices repeated per key; and a wait's
  end paired with a notice. It prints counts and metadata only, never message content.

## Plan

- [x] Measure the repeated wakes in this sandbox's transcripts, probe Claude Code's goal judge, and write and validate the spec
- [x] A goal task's awaited event (CI run, armed merge, staging, pending news) is read from Yulius's records
- [x] A Stop that awaits an event continues nothing on any harness, and Claude Code's judge is answered with continue:false
- [x] The parked turn settles idle at once and a not-met verdict for it does not reopen it
- [x] Regression test per harness: no typed message and no continuation while the run is pending, one wake after the verdict, still one after a restart
- [x] An event a yulius wait returned is recorded as told, so the PR watch does not type it again
- [x] Claude Code runs start without goal check-ins, and the PR watch's quiet check-in waits for the awaited event
- [x] The measurement script in the repository, ADR-0492, architecture, API and changes docs
- [x] Independent review of the wait-and-wake pull request, findings fixed test-first
- [x] Review notes on the merged wake: a merge counts as heard only when the wait printed it, every awaited verdict is typed once, docs, tests for a live armed merge and a pause
- [x] A Superagent check on task changes types only when a task's state changed, kept across restarts
- [x] Tool descriptions, docs and tests for the task-change check; time-based checks unchanged
- [x] Follow-up review notes: an armed merge's outcome heard once, an older pass receipt upgraded to its run, the session's parked mark reset kept as an untested guard (why: Evidence)
- [x] Independent review of the Superagent pull request, findings fixed test-first
- [x] Staging deploy of the merged changes and the measurement on a fresh sample in the Evidence

## Acceptance criteria

- A test per harness (Claude Code, Codex, Antigravity), with synthetic hook calls and records,
  shows a goal task waiting on a pending CI run receives zero typed messages and zero Stop
  continuations until the run's verdict, exactly one wake after it, and still exactly one after a
  simulated restart in between.
- The existing agent_hooks, pr_watch, queue_wait, task_done, codex, antigravity and Superagent
  check tests pass unchanged, except where a test asserted a ping this spec removes; such a test
  is named in Evidence.
- A Superagent task-change check types nothing while no task changed, types once with the change
  listed, and after a restart neither repeats nor loses one.
- The measurement script's numbers on a fresh sample after the staging deploy are in Evidence.

## Test plan

- `crates/yulius/tests/awaited_wake.rs` (new, in the one test binary): one fixture per harness
  with a live attempt, an open pull request and a running CI run at the worktree head. It calls
  the Stop hook several times and runs PR watch passes, with a writer that records every byte
  typed. It moves the run to Passed and checks for one typed notice, rebuilds the app over the
  same store and data directory, and checks that no further notice comes. It also covers an
  armed merge and the verdict "not met" after a parked Stop.
- Unit tests in `yulius-app` for the awaited-event read, the watch's check-in rule and the
  wait's told keys. Launch tests in `yulius-harness` for the check-in environment variable.
- `crates/yulius/tests/cockpit.rs` and `superagent_checks` unit tests for the task-change check,
  including a restart.
- Each touched test binary is run in full; `scripts/dev quick` before each commit.

## Decisions

- **Claude Code: `continue: false` at a Stop that awaits an event.** Rejected: keeping only the
  guidance to run `yulius wait` in the background. It does defer the judge, but 149 of 162 blocks
  came with nothing running, and a guidance-only rule cannot hold for Codex or Antigravity.
  Rejected: holding the Stop hook until the event. Hook timeouts are seconds, and a held hook
  holds the CLI, its queue and a person's input. Rejected: clearing the goal while waiting. That
  drops the judge's purpose, and Yulius would have to type `/goal` again. The cost is the judge's
  one evaluation of that Stop, not a model turn (probe 2).
- **`CLAUDE_CODE_GOAL_CHECKIN_MINUTES=10080`, not `0`.** `0` also switches off the re-prompt after
  an API error. The CLI clamps the variable to 0..10080, so 10080 (a week) is the most it
  accepts.
- **Awaited events from Yulius's own records**, like ADR-0464's evidence. A failed read counts as
  nothing awaited, so the existing gates decide as before.
- **One rule for all three harnesses in the shared Stop gate.** Only the reply differs per
  harness. Codex and Antigravity have no native judge to override, so a plain Stop is enough.
- **The Superagent check gets a filter, not a new tool.** Checks already have the scheduling,
  persistence, start-up and overdue paths. A second tool would copy them. A script watch (ADR-0465)
  cannot read Yulius's task list.
- Reversible choices, recorded in ADR-0492.

## Evidence

### Measurement method (baseline, 2026-12-10)

`python3 -I scripts/measure_wakes.py --days 14` over this sandbox's home (counts only). Claude
Code: 35 sessions, 207 Stop blocks (167 with nothing running in the background), streaks up to 18
(nine-block streaks ended by the CLI's goal pause 19 times), 32 check-ins, 136 PR notices (35 of
them merge-train holds), 33 pairs of a wait's end and a notice within 5 min (26 holds, 2 merges).
Codex and Antigravity: no transcripts in this sandbox (`~/.codex` holds only `tmp`, the
Antigravity brain is empty). The numbers grew from the spec's first sample because this task's own
session added to it.

### Wake and wait slice: PR #1948, merged into `dev` at f9fcb3724 on green Yulius CI

- Review: `yulius-reviewer` round 1 requested changes (2 blockers, 3 majors), round 2 approved
  e9f08b6f6 (0 blockers, 0 majors, 5 minors, 2 nits; the minors are the next slice).
- `crates/yulius/tests/awaited_wake.rs`: per harness, zero typed messages and zero continuations
  while the run is pending, one notice after the verdict, still one after two restarts; the
  ignored "not met" of a parked turn and a later turn's verdict resuming work; each awaited event
  (saved and live arm, staging, untyped news) and the gates' order (invalid spec, running wait,
  pause); a merge heard from a wait.
- A test whose ping this change removed: `parking::candidate::a_later_train_holding_the_rearmed_owner_does_not_revive_a_bisected_candidate`
  expected the "number 1 of 1 in merge train … Hands off" notice typed; it now expects nothing
  typed and the key under `keys.held` (AWK-004).
- Mutation checks (each made the named test fail, then was reverted): the parked-verdict guard
  off and `turn_began_ms` dropped from the parked comparison
  (`a_not_met_verdict_of_a_waiting_turn_leaves_the_task_idle`); the heard-merge `since` rule off
  (`a_merge_a_wait_reported_is_not_typed_again`).
- `scripts/cargo nextest run -p yulius-app -p yulius-contracts -p yulius-harness`: 1134 passed;
  the whole `yulius::main` binary passed but for `cross_sandbox_live::a_prepared_task_of_another_sandbox_is_started_and_messaged_from_a_superagent`,
  a dev test fixed by #1951, which passed after merging it. Yulius CI run e5b9ed30 at e9f08b6f6
  passed; the merge train's run passed before the merge.
- Security scan: Vidoc is turned off for this project (disabled, not passed).

### Review round 2 notes: PR #1956, merged into `dev` at cb42c52f1 on green Yulius CI

- `yulius-reviewer` approved 2b3089222: 0 blockers, 0 majors, 4 minors (3 own code, answered in
  the next slice; 1 pre-existing, issue #1958), 5 nits.
- `settled()` moved verbatim into `yulius-app` (the reviewer diffed both: identical); the
  `OtherLine` case of `a_merge_a_wait_reported_is_not_typed_again` (a CD run's line comes first:
  the merge is typed); `a_rerun_at_a_told_head_is_typed_once_when_it_passes`; the live arm and
  the Turn pause's 202 in `each_awaited_event_ends_the_stop_and_the_gates_keep_their_order`.
- 4876 tests of `yulius`, `yulius-app`, `yulius-contracts`, `yulius-harness` passed; Yulius CI
  run 2106a64b at 2b3089222 passed, then the merge train's run.

### Superagent task-change check and the follow-up notes (this pull request)

- `cockpit::a_task_change_check_types_only_a_change_once_also_across_a_restart`: three
  unchanged intervals type nothing, miss nothing, and are not due between an interval's end and
  the tick; a task that starts is typed once with "#1 Fix the login page: queued (queued) →
  working (running)"; a change found while the Superagent is stopped survives a restart of Yulius,
  starts the Superagent, is typed once ("working (running) → ended (stopped_cancelled)"), and
  the next interval types nothing. Passed 8 of 8 under `--stress-count 8`.
- `superagent_checks::tests::a_task_change_check_is_due_only_with_a_change_it_lists`: due only
  with a change, never overdue without one, new/moved/gone lines, 40 lines and a count, the paste,
  and an unchanged time-based paste.
- Mutation: the shared due rule reduced to `next_at <= now` failed both tests.
- Follow-up notes: `agent_wait::tests::a_wait_says_the_merge_only_by_its_own_line` covers the
  armed outcome's half of the rule (removing it failed the test); a receipt from an older Yulius
  is rewritten to name its run, so a later rerun at that head is typed once (the extended
  `a_rerun_at_a_told_head_is_typed_once_when_it_passes` failed without it). The reset of
  `parked_stop_ms` at a new session has no test: reaching it needs a goal verdict in a new
  session before its first turn, and Claude Code's judge answers only a Stop, which follows a
  turn. It stays as a guard.
- `scripts/cargo nextest run -p yulius -p yulius-app -p yulius-contracts -p yulius-harness`:
  4879 passed, 26 skipped; `scripts/cargo clippy -p yulius-app -p yulius --all-targets -- -D
  warnings` clean; `python3 -m unittest test_measure_wakes`: OK; `scripts/dev quick` passed.
- Review round 1 of this pull request (`yulius-reviewer`, 15e7a8c34): request changes, 1 major
  (a restarted Yulius read list groups before its runs were reattached), 6 minors, 5 nits.
  Answered: `a_task_change_check_waits_until_a_restarted_yulius_knows_its_tasks` (a running task
  with unknown background work is not looked at within the grace; the pull request stage in the
  state; set again keeps a change; a disabled person is not looked for; a removed project drops
  the check). Mutations each failed it: the grace off; the access rule always true; the gone
  cleanup off. A first-tick skip was tried and dropped: it changed no test, the grace covers it.
  Titles are quoted and filtered as data; `docs/api.md` documents `on` and `changes`.
- Review round 2 (6420094dc): request changes. Blocker: the `docs` job failed on a rustdoc link
  to a private constant. Major: the list group is derived from what a process has seen (pull
  request readings, background work), which a restart forgets, so the grace did not cover it.
  Answered by comparing only recorded states (status, an open needs-you request, pull request
  stage), which removes the grace and the constant:
  `a_task_change_check_compares_what_yulius_recorded_across_a_restart` (no change after a
  restart with the same records; a request and a merge are one listed change; a clock set back
  two hours looks within one interval; set again keeps a change; access and gone as before) and,
  in the first test, a terminal that takes no input keeps the change until it is typed once.
  `a_later_kind_is_dropped_and_titles_are_cleaned` covers the unknown kind and the title
  filter. Mutations each failed a test: the clamp removed; a failed write dropping the change.
- Review round 3 (`yulius-reviewer-opus`, 14b8b719f): approved, 2 minors and 1 nit, fixed after
  it within the approval's bound: a goal reached (activity done) is a change and a subscription
  switch is not (the restart test's last part failed without it); the spec's example.
- Security scan: Vidoc is turned off for this project (disabled, not passed).

### Superagent slice: PR #1963, merged into `dev` at 1a2ac0d0f on green Yulius CI

- Review: round 1 and round 2 requested changes (answered above), round 3
  (`yulius-reviewer-opus`) approved 14b8b719f; its two minors were fixed in 9 product lines
  within the approval's bound, armed at 02f74eff7 and merged from PR head 3e891c8c5 (Yulius's
  `dev` merge on top of it) after the merge train's run passed.

### Staging deploy and the fresh sample (2026-12-10)

- `cd_deploy {"environment":"dev"}`: staging request 998716e9 for 1a2ac0d0f; the full gate (CI
  run 464d9213) passed, CD run 59388481 deployed and verified 1a2ac0d0f on the staging VM
  (`/internal/version` reports it, the contained doctor and the Docker smoke pass).
- Fresh sample, `python3 -I scripts/measure_wakes.py --days 1` from this sandbox's home at
  20:52Z (the window starts 2026-12-09 20:52Z, so it overlaps the baseline above): Claude Code, 15 sessions, 188 Stop blocks (129 with nothing running in the background),
  19 streaks ended by the CLI's goal pause (streak lengths 11, 10, seventeen of 9, and 3), 18 check-ins, 78 PR notices (17 merge-train
  holds, 41 "no merge armed"), 15 pairs of a wait's end and a notice within 5 min; Codex and
  Antigravity: no transcripts.
- That sample is still the old behaviour: the Yulius this sandbox runs on reports commit
  8b47793d5 (the promotion of 2026-12-05), which holds neither PR #1948 nor PR #1963, and the
  staging VM's sessions are not readable from here. The change reaches these sessions once a person
  promotes `dev` to `main` and the instance installs that release ("Update now"); the same
  command then measures it over a window that starts after that update. Until
  then the regression tests above are the proof, per harness.
- Not tested here: Codex and Antigravity transcripts (none in this sandbox; their behaviour is
  covered by `awaited_wake.rs`), and a measured sample on the new build.
