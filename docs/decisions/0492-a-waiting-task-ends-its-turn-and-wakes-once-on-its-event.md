# 0492. A waiting task ends its turn and wakes once on its event

## Status

Accepted (task #690, SPEC-706, 2026-12-10). Narrows [ADR-0428](0428-a-goal-turn-continues-its-declared-work.md)
and [ADR-0063](0063-background-work-and-goal-verdict-from-the-transcript.md) for a task that waits,
and [ADR-0287](0287-yulius-types-what-happens-to-a-tasks-pull-request-into-its-session.md) for its
check-in, a merge-train hold and a merge a wait reported; keeps [ADR-0225](0225-claude-code-owns-the-goal-retry-after-an-api-error.md),
[ADR-0464](0464-a-codex-goal-continues-on-its-own-red-yulius-ci-run.md) and
[ADR-0466](0466-a-finished-task-whose-background-work-waits-hears-its-staging-outcome.md).

## Context

A goal task that has pushed its work waits for one change: its pull request's Yulius CI run, its
armed merge, or its staging request. Fourteen days of this instance's Claude Code transcripts
showed 162 Stop blocks of Claude Code's goal judge in 18 sessions, in streaks of up to 28, and 149
of them came with nothing running in the background: the judge found the goal unmet, the agent
had nothing to do, and each block was a model turn (about 325 000 output tokens). On top came
Claude Code's own check-ins while a background wait ran, Yulius's 45-minute check-in while CI was
still running, and 30 pairs of a `yulius wait` ending and a PR notice within five minutes, 26 of
them a merge-train hold ("number 1 of 1 in merge train …, hands off") and 2 a merge. Codex and
Antigravity have no native judge, but Yulius's own Stop gate continued their declared step while
they waited (ADR-0428), up to three times.

Claude Code 2.1.337, driven against a local stub API: a Stop hook answering
`{"continue": false, "stopReason": …}` ends the turn even when the goal judge blocks; the judge
evaluates once, the CLI records "Goal paused · a hook ended the turn", and a typed message resumes
the goal. `CLAUDE_CODE_GOAL_CHECKIN_MINUTES` is clamped to 0..10080; `0` also switches off the
re-prompt after an API error that ADR-0225 relies on.

## Decision

1. **The awaited event comes from Yulius's records.** A running task awaits an event while its
   staging request is undecided, its merge is armed or being decided (also one saved before a
   restart), or the newest Yulius CI run of its open pull request at its worktree's commit is
   queued or running, or the PR watch has news for it it has not typed yet. A read that fails or
   takes longer than the Stop gate's budget counts as none. No GitHub request is made.
2. **A Stop that awaits an event continues nothing, on every harness.** It goes to the shared
   Stop gate as `Await`: no continuation, no step nudge, no charge to the Stop budget, no move to a
   newer Claude Code. Claude Code gets `continue: false` with a `stopReason` naming the event;
   Codex and Antigravity get a plain Stop. An invalid spec, a capacity hold, a subscription move
   and a pause keep their precedence; a failed run is no awaited event (ADR-0464).
3. **The parked turn settles idle at once** (no goal verdict wait), so the merge queue may take
   the task, and the judge's "not met" for that turn does not make it Working again. A later
   prompt, typed notice or agent work is followed as before.
4. **The event is typed once.** The PR watch types the run's verdict, the merge's decision or
   the staging outcome by key, as before, kept in `pr-notices.json` across restarts. It no longer
   types its quiet check-in while the run, or a merge candidate holding it, is queued or running
   (an armed merge with nothing running keeps it: its decision may not come), records a merge-train
   hold as told without typing it (the task list shows it), keys a pass with no merge armed by its
   run so a rerun at a head told already is typed once, and records as told a merge whose line a
   `yulius wait` printed. The server decides that line by the wait's own rule (`settled`, shared
   with `yulius wait`).
5. **Claude Code task runs start with `CLAUDE_CODE_GOAL_CHECKIN_MINUTES=10080`**, the CLI's
   maximum, so its own background check-ins do not come while ADR-0225's re-prompt stays.
6. `scripts/measure_wakes.py` counts these wakes in Claude Code, Codex and Antigravity
   transcripts, printing counts only.
7. **A Superagent check may wait for task changes** (`superagent_check_set` with
   `on: "task_changes"`, extending ADR-0335). At each interval the minute's tick compares the
   project's tasks (number, status, a goal reached, an open needs-you request, pull request
   stage, all read from the store) with what the check last typed. Unchanged: the next interval counts from then, nothing is typed and no
   run is missed. Changed: the change is kept with the check in `superagent-checks.json` and
   typed once, listed ('#12 "…": running → closed, pull request merged_integration'), by the
   same path as a timed
   check, which starts a Superagent that is not running. One due rule serves typing, starting
   and the overdue notice. A check without `on` is typed every interval, as before.

## Alternatives

- **Only the guidance to run `yulius wait` in the background.** It defers Claude Code's judge,
  but 149 of 162 blocks came with nothing running, and guidance holds for no harness.
- **Holding the Stop hook until the event.** It holds the CLI, its prompt queue and a person's
  input for as long as CI runs, and a hook's timeout is not meant for hours.
- **Clearing the goal while waiting.** It removes the judge's purpose, a task that must not end
  before its goal holds, and Yulius would have to type `/goal` again after the event.
- **`CLAUDE_CODE_GOAL_CHECKIN_MINUTES=0`.** It also switches off the re-prompt after an API error.

## Consequences

- A waiting task costs no model turn and no typed message until its event; then one.
- To reverse: drop `StopGate::Await` (the gate's old Handoff/Declared paths come back), the
  environment variable, and the four watch rules. Two kept shapes change: a pass with no merge
  armed is told as `{head}:unarmed:{run}` (an older Yulius reads it as untold and types that pass
  once more), and a check may hold `on`, `seen` and `change` (an older Yulius ignores them and
  types such a check every interval).
- A restart between a `yulius wait` returning a merge and the watch's next pass (20 s) can type
  that merge once more; the mark is in memory until that pass writes it. Likewise the parked
  Stop's mark: a restart between it and the judge's verdict (seconds) lets that "not met" make the
  task Working with no turn, as before this decision.
- A run that ends cancelled with no run after it types nothing: the parked session hears of it
  at the quiet check-in. A pass at a head whose receipt an older Yulius wrote without the run
  counts as told for that head, so an update retypes nothing.
- A task-change check lists at most 40 changed tasks and counts the rest. A task that is archived
  or deleted is a change too ("archived or deleted"). It looks once per interval, so a task that
  changes and changes back between two looks is no change, and a change found is kept as found
  until it is typed: later changes come with the next look after it. A look reads every task's
  record and delivery, once per project and interval.
- The compared state is not the task list's group: that group is derived from what a process
  has seen (background work, pull request readings), which a restart forgets, so it would change
  with no task changing. A goal reached is recorded (activity done) and told; a prompt task
  that answered is told when it is parked or closed, or its pull request moves; a permission
  prompt on screen is not told. A switch of subscription counts as running, so a look during
  it tells nothing. The check does not look for
  a person who may no longer work in the project, as their Superagent's tools refuse them, and
  task titles are typed quoted, as data. A kept check of a kind a later Yulius wrote is dropped on reading, not the whole file.
- A Stop with a run pending parks also an agent that stopped early with work left (a dirty
  worktree, an open step besides the delivery): it gets ADR-0428's continuation or the judge's
  block once the verdict is typed, or with the stall notice, not at that Stop.
- The check-in variable applies to every Claude Code task run. Claude Code's same timer also says
  "background work no longer running" for work that ended without reporting back; such a session
  is no longer woken by the CLI for it: a pull request's stall notice, a typed event or a person
  moves it on.
