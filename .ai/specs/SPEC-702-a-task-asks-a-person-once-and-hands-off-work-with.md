---
yulius-task: a79474c6-c72f-4bb8-86bd-872bc1485b4d
status: in-progress
---

# SPEC-702 A task asks a person once and hands off work with its acceptance criterion

## Goal

Yulius delivers what its owner intended, judged by a test of acceptance. The owner's request of
2026-12-10 (task #688, in Polish):

> Yulius dowozi według intencji właściciela i testu akceptacji. Agent sam rozstrzyga odwracalne
> wybory, wznawia pracę i zleca krótkie zadania podające wynik i kryterium odbioru. Pokaż „Needs
> you" raz, tylko dla niezbędnej czynności człowieka. Sprawdź regresje na syntetycznych
> przykładach zadań i superagenta, zachowując istniejące granice uprawnień.

Two things were missing (see Context): an agent that asks the same thing again notifies people
again, and an agent can hand work to a new task with no acceptance criterion in its request. This
change fixes both and proves on synthetic tasks and a synthetic Superagent that nothing else
changed, permission boundaries included.

## Context

Each part of the request, checked against the code on `dev` at `cbd38e0c7`:

- **The agent decides reversible choices itself.** Already the rule. The briefing tells every
  task "never ask a person for help, a decision or an action … decide, record why and carry on"
  (`crates/yulius-domain/src/briefing.rs`), `needs_you`'s description says "Not for questions you
  can decide yourself", and Claude Code's own Yes/No safety questions in a contained run are
  answered locally (SPEC-680). Whether a choice is reversible is a judgement a tool cannot make
  from text, so nothing new is enforced here (Decisions D3).
- **The agent resumes its work.** Already in place. A goal task is held to its goal by the Stop
  hook until its definition of done holds (`finish.rs`, `goal_retry.rs`), a usage limit is waited
  out or moved past and the task resumes (SPEC-464), and a parked task resumes on its pull
  request's events (SPEC-512). Nothing new here; the regression tests in slice 3 cover a goal
  task that keeps working after it asked a person.
- **"Needs you" once.** A defect. `tool_needs_you` (`crates/yulius-app/src/needs_you.rs`) builds
  a new record with `at = now` on every call and writes it. When the agent asks the same thing
  again (the same action, problem, decision, link and people, often after a restart or a resumed
  turn), the row changes only in `at`. The chat notifier keys a task's Needs you episode by that
  `at` (`notify.rs` `task_reading`, `task_signature`), so the person is notified again for a
  request they already have, and a second `task.needs_you` audit entry is written. Reproduced by
  the test of slice 1 before the fix.
- **Hand off short tasks that state the result and the acceptance criterion.** A gap.
  `task_create` (`crates/yulius-app/src/manage.rs` `tool_task_create`) takes a free `prompt`; its
  description asks for "what, why, where, done when", but nothing checks it, and an agent's
  follow-up task can start without any statement of when it is done. The new task's agent then
  has no test of acceptance for its own goal.
- **Superagent and permission boundaries.** The Superagent (Cockpit) and the remote MCP call
  `task_create` as their person with no task of their own (`ProjectCaller.task` is `None`); a task
  agent calls it with `ProjectCaller.task` set, for its owner (SPEC-037), never for its own task.
  `needs_you` is a task-agent tool only. Neither change may let a caller do anything it could not
  do before.

## Requirements

- **ONC-001** A `needs_you` call whose request equals the task's open request (same action,
  happened, problem, decision, link, cause and named people, after the usual cleaning) changes
  nothing: the stored request keeps its time and its withdrawn names, no notification or audit
  entry is made, and the answer says the request is already open and was not asked again. Its
  `print` and `next` are the same as for a first call.
- **ONC-002** A request that differs in any of those fields, a request after the open one ended
  (answered or resolved), and a first request behave as before: recorded with the time of the call
  and notified.
- **DEL-001** A `task_create` call from a task's agent (`ProjectCaller.task` set, also an
  automation's task) needs `done_when`: one line (at most 300 characters, cleaned as `needs_you`'s
  lines) saying how the result is accepted. Without it the call is refused with `Invalid`, nothing
  is created and no hourly slot is used; the message says what to give.
- **DEL-002** The created task's request is the prompt followed by a blank line and
  `Done when: <done_when>`, so the new task's agent, its page and its goal judge read the
  acceptance criterion.
- **DEL-003** The Superagent, the global Superagent and the remote MCP (no task of their own) may
  give `done_when`, which is added the same way, and may leave it out: their calls behave as
  before. Every other argument, check and refusal of `task_create` is unchanged, and so is who may
  call it.
- **REG-001** Regression tests on synthetic tasks and a synthetic Superagent show the unchanged
  boundaries: a task agent still cannot create a task without write access of its owner, a
  Superagent's `task_create` without `done_when` still creates the task with its prompt unchanged,
  and a goal task that asked a person keeps working toward its goal.

## Plan

- [x] Read the product context and related work, then write and validate the spec
- [x] A repeated identical needs_you request keeps the open one and notifies nobody again
- [ ] A task agent's task_create states its acceptance criterion in done_when
- [ ] Regression checks on synthetic tasks and the Superagent keep the permission boundaries
- [ ] Docs, tool descriptions and the changes log describe the new behavior
- [ ] Independent review in a fresh session, findings fixed test-first
- [ ] Every gate green, docs and the changes log updated

## Acceptance criteria

- AC-1 Calling `needs_you` twice with the same arguments, the clock moved between the calls,
  leaves the stored request's `at` at the first call's time, writes one `task.needs_you` audit
  entry, and the second answer says it was already open. A third call with another action
  replaces it with the new time.
- AC-2 After `needs_you {resolved: true}` the same request asked again is recorded with the new
  time.
- AC-3 A task agent's `task_create` without `done_when` is refused, creates no task and leaves the
  hourly bound untouched; with `done_when: "cargo test -p x passes"` the new task's prompt ends
  with `\n\nDone when: cargo test -p x passes`.
- AC-4 A Superagent's (Cockpit's) `task_create` without `done_when` creates the task with its
  prompt exactly as given; with `done_when` the line is added.
- AC-5 A task agent whose owner lost write access is still refused by `task_create` with
  `done_when` given.

## Test plan

Integration tests in the `yulius` test binary, on synthetic tasks (the `agent_hooks.rs` and
`task_management` fixtures: a running task with its MCP token, a Cockpit caller, a remote caller),
written first and seen failing:

- `agent_hooks.rs`: AC-1, AC-2, and a goal task's Stop after a repeated request still lets it end
  in Needs you without a new episode.
- The `task_create` tests: AC-3 to AC-5, the tool's other existing tests run unchanged.
- Run every touched test file in full, `scripts/dev quick`, clippy on the touched crates.

## Decisions

- **D1 Same request = same cleaned fields, compared in the app.** The tool compares the cleaned
  new request with the open one before writing. Rejected: comparing in SQL without `at` (the
  stored JSON includes `at`, and withdrawn names must survive), and a time window ("not again
  within 10 minutes"), which still repeats a request nobody answered and hides a genuinely new
  one.
- **D2 `done_when` is a separate, required argument for task agents only.** A field is checked
  mechanically; reading "done when" out of a free prompt is guesswork. It is required where the
  delegator is an agent, whose follow-up runs unattended; a person's own agents (the Superagent,
  the remote MCP) keep the current contract, so nothing a person relies on breaks. Rejected:
  required for every caller (breaks the Superagent's and scripts' calls for no gain: the person
  reads the task), and a soft nudge in the answer (agents ignore nudges; the task already started
  without the criterion).
- **D3 No mechanical check of "reversible".** Refusing `needs_you {decision: true}` for choices
  judged reversible would need the tool to understand the choice. The rule stays in the briefing
  and the tool description; ONC-001 bounds the cost of a needless request to one notification.
- **D5 Waking a waiting session is task #690's.** The owner added on 2026-12-10, during this
  task: "Uwzględnij budzenie sesji. Zmierz powtarzalne pingi w transkryptach. Agent ma czekać na
  konkretną zmianę i wznowić się raz po zdarzeniu, także po restarcie, niezależnie od harnessu.
  Bez wiadomości ani tur modelu, gdy stan się nie zmienił." Measured here on the sandbox's
  Claude Code transcripts (14 days, 30 task sessions; scripts kept in
  `$HOME/.cache/yulius-task-688/pings`): 162 Stop blocks from Claude Code's `/goal` judge in
  streaks of 9 to 28, 131 of them answered by a model turn that called no tool, 69 while a
  background `yulius wait` already ran; 27 "Goal check-in" wake-ups of Claude Code's own; Yulius's
  pull request notices repeat for an unchanged state only 4 times in 107. The fix changes the
  Stop hook, the goal continuation and the typed wake-ups of three harnesses: another concern
  than this change's, so it was handed off as task #690 with its result and acceptance criterion
  (a per-harness regression test: no message or continuation while the awaited state is
  unchanged, one wake after the event, still one after a restart). Rejected: doing it in this
  pull request (two concerns, well past 400 lines), and only measuring and filing an issue (the
  owner asked for the behavior, not a report).
- **D4 `sandbox_handoff` is unchanged.** It has its own approval path and its own outcome report
  to the handing task; adding the field there is a separate contract change, left out to keep this
  change one concern.

## Evidence

(Filled in when the work is done.)
