---
yulius-task: 568ba34e-7773-4cd8-b787-9dfb3b627ede
status: in-progress
---

# SPEC-689 A queued task says why it waits, a supertask waits for work only, and its owner can start it now

## Goal

A person whose tasks sit in `queued` while sessions and subscriptions are free learns from every
place that shows the task what it waits for and what would clear it, and can start it at once.
A project no longer stands still behind a session in which nobody works. Request of 2026-12-01
(task #673): four tasks of one project waited up to eight hours, a restart changed nothing, and
neither the person nor their Superagent could find out why or start them.

## Context

Facts, read from the code at the instance's commit (`9eb71fc30`; the scheduler files did not
change between the last two promotions, so a state, not a release, caused it):

- A task stays `queued` only through `App::start_run_if` (`supervisor/start.rs`): the session
  limit, an update that holds starts, or a **supertask hold** (SPEC-071, ADR-0054). The pool's
  forecast ("needed 38, available 33") is a display; a task no subscription can run becomes
  `waiting_capacity`, not `queued`. The tick drains the queue every minute and after a restart.
- `queue_reason` (SPEC-512 PRK-007, `parking.rs`) is `None` for a queued task in exactly one
  case: a supertask hold. The session limit and an update each give a sentence, and a free
  session gives "Starting: a session is free". The report's "no queue reason" with 6 of 24
  sessions in use therefore names the supertask hold.
- The hold (`supertask.rs`): a plain task waits while its project has a *pending* supertask
  (queued, starting, running and not Done, switching, paused for capacity, stopping); a
  supertask waits while the project has a *working* task: any live run that is not Done. Done
  means the goal achieved or the pull request merged with no work left.
- So a session whose turn ended and that only waits for a person counts as working for as long
  as it lives. Yulius parks such a session after 30 minutes (SPEC-512), and a parked one no
  longer holds, but only when it can be parked: not with an open plan, spec or goal, a draft in
  its prompt box, a person's pause, a held prompt. Whether one person's unanswered question
  stops a whole project depended on that.
- Nothing but the web row says it. `tasks_list` and `task_get` (a task's, the Superagent's, the
  remote MCP's) drop `queue_reason` for a held task ("said by the brief's own fields",
  `task_questions.rs`) and carry neither `held_by` nor `supertask`. The web row reads "Queued
  after supertask #N" without the state of #N.
- `POST /api/tasks/{tid}/start-now` and `task_start_now` accept only `chained` and `prepared`
  ("the task is queued, not waiting in a chain or prepared"). A held task has Cancel only.
- A start that fails before its launch (a store error under the launch lock) leaves the task
  `queued` with a warning in the log, at every pass; a pass that never returns keeps the
  runner. Neither is told to anyone.

Assumption (the other project cannot be read from a task of this one): the composer proposes
"Run it as a supertask?" for a broad request (ADR-0152); the first of the four tasks was most
likely started so, waited for sessions that waited for people, and the later three and the
automation's task waited for it. The report after the deploy states what each task's reason says.

In scope: the hold's rule, the reasons, Start now for a queued task, a notice for a queue that
stands with nothing to wait for. Not in scope: the session limit and the pool's forecast (they
work as specified), the parking rule (SPEC-512 PRK-002 stays), ending or pausing live runs.

## Requirements

- **QWT-001 A supertask waits for work.** A task of the project holds a supertask while its
  live run works: it is starting, switching, stopping or paused for capacity; a turn runs or it
  asks in its terminal (`working`, `needs_attention`); its turn ended and something of it still
  goes on by itself (a background shell, subagent or workflow, `yulius wait`, an armed merge,
  pull request news due); or its turn ended less than the grace period ago. A session whose
  turn ended (`waiting` or `done`), in which nothing goes on by itself, stops holding once that
  has lasted the grace period (`YULIUS_PARK_AFTER_MINUTES`; 30 minutes when parking is off),
  whether or not Yulius can park it. Done as before holds at once nothing. What is not known
  reads as work: after a start or a restart a session's background work is not counted until
  Yulius's first look at it answers and its lines were read, and it holds a supertask
  meanwhile, a Done session and a Done supertask too. Both are bounded: a look that gives no
  answer counts as none a minute after the last one that answered, and lines that stay unread
  a minute after the watch began (however often a look answers), as the list counts them, so a
  host that cannot answer or a transcript that cannot be read does not hold for ever. A run
  the server has not reattached yet after a restart is not known either, until it has looked
  at every run. Owner: the queue
  (`drain_queue_now`, every tick); exit: the next pass after the grace period ends. Live runs
  are never stopped, paused or refused input: a person who writes to such a session later makes
  it work beside the supertask, as a Done task typed into again does (ADR-0054).
- **QWT-002 The supertask's own hold is unchanged.** A pending supertask holds its project
  until it is Done, parked, closed, stopped, failed, archived or deleted (SUP-005), also while
  it waits for its person: that is its meaning, and QWT-003 and QWT-006 make it visible and
  overridable.
- **QWT-003 Every queued task says why.** `TaskSummary.queue_reason` is never empty for a
  `queued` task. It is Yulius's own sentence, with what clears the wait:
  - the session limit ("Waiting for a free session: 8 of 8 in use"), an update, or a free
    session ("Starting: a session is free"), as before;
  - held by supertasks: "Queued after supertask #7, which runs alone in this project. #7 is
    working. It starts when #7 is done, stopped or closed.";
  - a supertask held by working tasks: "Supertask: it starts once #3 and #5 finish, then runs
    alone. #3 is working; #5 waits for a subscription with capacity."
  Each holder is named by number with its state in Yulius's words: working, starting, being
  stopped, moving to another subscription, waits for a subscription with capacity, needs its
  person (it asks in its terminal), waits for its person (its turn ended; both with the owner's
  login), paused by a person, waits for a free session, or what a queued supertask itself waits
  for. A supertask's sentence adds, by number, which working tasks that only wait for their
  person stop holding it and when; an earlier supertask that waits for its person holds until
  it is Done or ended (QWT-002), and no end is promised for it. At most four holders are spelled out; the rest are counted. No title, prompt or other
  text of a task is in it. A queue pass publishes a held task when its sentence changed.
- **QWT-004 The tools say the same.** `tasks_list` and `task_get` of a task's agent, the
  Superagent and the remote MCP carry for a queued task `queue_reason` (QWT-003), `held_by`
  (the numbers, when held) and `waits_for` with that sentence; every task's brief says
  `supertask: true` when it is one.
- **QWT-005 The web shows it.** The task page's line and the list's row detail show the
  server's `queue_reason` for a held task too (the row's label stays "Queued after supertask
  #N" / "Supertask · waits for …").
- **QWT-006 Start now.** `POST /api/tasks/{tid}/start-now`, the task page's Start now and the
  Superagent's `task_start_now` also take a `queued` task:
  - who: whoever may steer the task (its owner; the rule that only the owner steers stays),
    and a superadmin for any task;
  - held by a supertask (either way): the hold is overridden for this one start, which goes
    ahead as a queue pass would start it, audited `task.start_now` with the numbers passed;
  - nothing holds it: it starts now, and a start that fails answers with its error;
  - the session limit or an update: refused (409) with the reason and what ends it; nothing
    changes;
  - a task that left the queue meanwhile: answered as it is, nothing started twice.
  The web asks before overriding a hold. `task_restart` of a queued task points to
  `task_start_now` with the reason.
- **QWT-007 A wait on nothing is told.** A `queued` task that nothing holds (no supertask, a
  free session, no update) and that is still queued five minutes later says so in its
  `queue_reason`, with the error of its last start when there was one ("Yulius could not start
  it: …. It tries again every minute; Start now tries at once."). The instance's
  administrators get one notice for it (`queue:stuck`, instance-wide, admin only: how many
  tasks, the oldest wait, the error), replaced while it lasts and removed once no such task is
  left. Owner: a watch of its own (not the queue's runner, which may be what hangs), every
  minute; it survives a pass that never returns.
- **QWT-008 Documents.** ADR-0054 (refined in place: what holds a supertask, the override),
  the product summary, the architecture document, the API reference and `docs/changes.md` say
  what is built.

## Plan

- [x] Reproduce the reported state in a test instance and write the spec
- [x] A supertask waits for work, not for a session that waits for a person
- [x] Every queued task's summary says why it waits and names each holder's state
- [x] tasks_list and task_get carry the reason, the hold and the supertask mark
- [x] The task page and the list show the server's reason for a held task
- [ ] Documents of slice 1 and its independent review, answered
- [ ] Start now starts a queued task for its owner or a superadmin and overrides a hold
- [ ] The Superagent's task_start_now and task_restart follow, and the task page offers Start now
- [ ] Documents of slice 2 and its independent review, answered
- [ ] A queued task that nothing holds says what kept it from starting
- [ ] Administrators are told once of a queue that stands with nothing to wait for
- [ ] Documents of slice 3 and its independent review, answered

## Acceptance criteria

- **AC-1 (the reported state, QWT-001, QWT-003, QWT-004)** A project with a session whose turn
  ended hours ago and that waits for its person (open plan, so never parked), a supertask
  created after it, two tasks of the same person and one of another created later; 2 of 24
  sessions in use. Before the fix: all four stay `queued` over queue passes and a restart
  (`reconcile`), the Superagent's `task_get` shows no `queue_reason`, `task_start_now` answers
  "the task is queued, not waiting in a chain or prepared". After it: the supertask is offered
  its slot at the next pass; the three others say "Queued after supertask #N, …" in the
  summary, `task_get` and `tasks_list`.
- **AC-2 (QWT-001, each side)** A supertask still waits for: a session in a turn; one whose
  turn ended within the grace period; one with a background shell or an unfinished workflow;
  one in `yulius wait`, or with a staging outcome or pull request news still to be told (an
  armed merge counts through the same check as the staging outcome, `delivery_will_wake_task`,
  which this change does not touch); one paused for capacity; and, after a restart, one whose
  background work is not counted yet: for a minute from the last answer of a look, and for a
  minute from the watch's start while its lines stay unread. It does not wait for an idle
  session past the grace period with an open plan, nor for a Done one. With parking off the
  grace period is 30 min.
- **AC-3 (QWT-002)** A running supertask that waits for its person still holds a plain task,
  whose reason names the supertask and its owner's login.
- **AC-4 (QWT-003)** The sentence for one, two and six holders; a queued supertask's holders'
  holders; no task title in any of them; the limit, update and free-session sentences as before.
- **AC-5 (QWT-005, mock UI)** A held task's page and row show the server's sentence.
- **AC-6 (QWT-006)** Start now of a held task by its owner starts it while the supertask stays
  pending, audited with the supertask's number; by a superadmin for another person's task too;
  by another writer it is refused naming the owner; at the session limit and during an update
  it is refused with the reason and the task stays queued; of a task that nothing holds it
  starts, or answers the start's error; `task_start_now` does the same. The web asks before an
  override (e2e).
- **AC-7 (QWT-007)** A queued task whose start fails before its launch says so after five
  minutes of the test clock and the administrators' notice is posted once over several rounds;
  a pass held at a probe point does not stop the watch; the notice goes when the task starts.
- `scripts/dev quick`, the touched test binaries in full and the touched e2e specs pass.

## Test plan

- `crates/yulius/tests/queue_wait.rs` (new, in the integration binary): AC-1 on the cockpit
  fixture (the Superagent's tools over the internal MCP, the HTTP API, a restart by
  `reconcile`), AC-2, AC-3, AC-6, AC-7 with the test clock and probe points; each red first.
- Unit tests beside the rule (`supertask.rs`) and the sentences (AC-4).
- `supertask.rs`, `parking.rs`, `peer_status.rs`, `cockpit.rs`, `prepared.rs` in full.
- e2e (mock): `supertask.e2e.ts` and a queued-task spec for AC-5 and the Start now of AC-6.
- Not testable from here: the four tasks of the other project. The report says what the
  deployed instance's reasons show once the fix is promoted.

## Decisions

- **The hold is the cause; the forecast, limits and sign-ins are not.** Only a supertask hold
  leaves a queued task without `queue_reason`; every other candidate either gives a sentence or
  another status. Recorded in Context.
- **Work, not parkability, holds a supertask (QWT-001).** Alternatives: keep "every live run
  that is not Done" and only show it (a project still stands for days behind one unanswered
  question, and the override would be needed every time); park such sessions so they stop
  holding (the park rule keeps a session with an open plan for good reasons, SPEC-512). ADR-0054
  called the long wait intended; SPEC-512 already ended it for every session it can park, so
  the remaining cases were an accident of the park rule, not a decision.
- **The supertask's own hold stays (QWT-002).** Alternative: release the project when the
  supertask has waited for its person for the grace period. Rejected: tasks would start under a
  supertask's half-made change without anyone deciding it; the reason and Start now give that
  decision to the people it concerns.
- **One grace period.** The hold uses parking's (`park_after_ms`), so "idle long enough to
  give its session up" means one thing; 30 minutes when parking is off, because a hold must
  still end.
- **Not counted yet is work, for a minute** (review rounds 1 and 2). After a restart the
  shells of a reattached session are unknown until the first probe answers, and the queue runs
  a pass at once: a supertask would start beside them. Alternatives: no pass of the queue for
  some time after a start (delays every queued task); unknown as work without a bound (a host
  whose probe never answers would hold a supertask for ever, the incident again). Unread lines
  have their own bound, from the watch's start: bound by the last answered probe (the version
  written after round 1) they held for ever, since probes answer every few seconds.
- **No "turn in progress" term.** The server starts a turn only together with the activity
  `working`, which is work before anything else is asked; a term for a turn known while the
  activity reads idle had no way to be true and no test.
- **Start now overrides in the start itself, with nothing stored.** A start condition that
  skips the hold under the launch lock; refused, with nothing changed, when the limit or an
  update would queue it again. Alternative: a stored override flag (a migration, and a flag to
  clear on every exit from the queue).
- **Start now does not pass the session limit.** The limit protects the host's memory;
  Settings raise it, and `tasks_reorder` moves a task to the head of the queue.
- **The reason is the server's sentence.** The web composed the supertask line from
  `held_by`; the tools had none. One sentence from where the rule lives serves all readers
  (ADR-0054 rejected deriving labels in the browser).
- **The notice is for a wait with no cause, and instance-wide.** A hold with a visible holder is
  told on the task; the administrators hear only of a queue that should move and does not.

## Evidence

Slice 1 (QWT-001 to QWT-005, QWT-008 for it), at the head merged with `dev` (`ea6a70b3b`), after
review rounds 1 and 2.

- **The reported state, before any fix** (2026-12-01, code of `e6b87c063`, in-memory instance with
  the Superagent's tools): a session of another person that waits for them, a supertask of theirs,
  a task of theirs and one of the asker's. `tasks_list` and `task_get` answered `status: queued`,
  `shows: queued`, `waits_for: []` and no `queue_reason` for all three; `task_start_now` answered
  "the task is queued, not waiting in a chain or prepared" for the asker's own task and "Task #2
  is @carol's and only they steer it: …" for the others: the report's words. The idle session's
  row read `shows: done` while it held the supertask.
- **Red, with real sessions and a restart**: `queue_wait::real::
  a_project_no_longer_stands_behind_a_session_that_waits_for_its_person` on the unfixed code
  passed its grace-period and restart checks ("a restart changes nothing") and failed with "timed
  out waiting for the supertask to start" after the clock moved eight hours. The in-memory
  `a_supertask_stops_waiting_…` and `the_hold_ends_after_thirty_minutes_…` failed with
  `held_by` still `[1]`.
- **Green**: `scripts/cargo nextest run -p yulius -p yulius-app --no-fail-fast` → 4382 passed, 26
  skipped (the whole integration binary and the app's unit tests). `queue_wait::` has 18 tests,
  6 of them with real sessions:
  - the rule: idle past the grace period, everything that works, parking off, a keystroke;
  - what an ended turn left going on: a background shell and an unfinished workflow (real
    sessions), a `yulius wait`, a staging outcome and pull request news still to be told;
  - what is not counted yet: a restart whose look at the session gives no answer (a Done session
    holds until a look answers), lines that stay unread (a minute from the watch's start), a look
    that stops answering (a minute from the last answer), a run and a Done supertask the server
    has not reattached yet;
  - the supertask's own hold; the sentences in the summary and the list, with no end promised
    for an earlier supertask; the publish on a holder's change; the tools as records and as text.
- **Mutation checks by hand**, each restored: round 1, 10 of 10 killed; after review round 1, 17
  of 18 killed, the survivor being the Done session's hold after a restart, whose test depended
  on whether the first probe had answered; that test now silences the probe. After review round
  2, 8 of 9 killed (the bound for unread lines, the recorded answer and watch start, the Done
  session and the Done supertask, the promise's names, the reattaching). The survivor is the
  workflow term of `GoesOn`: a workflow left running is also in the count of background work
  Yulius keeps (the probe folds launches in, whether or not it answers), so the term cannot be
  told apart by a run; it stays, as in the parking rule, and the real-process test shows that a
  workflow holds. The bound for unread lines was first killed by the unit test only; the real
  test now makes a look answer after the minute, and kills it too.
- **Web**: `cd e2e && E2E_TELEMETRY_DISABLED=1 npx e2e run` → 104 files passed, 1 skipped; 1391
  tests passed, 1 skipped. `supertask.e2e.ts` reads the server's sentence on the held task's bar
  and in its row; `parked.e2e.ts` the sentence as `activityLine` and the status detail.
- `scripts/dev quick`, `scripts/dev lint` and `scripts/cargo doc --locked --workspace
  --all-features --no-deps` passed (the first push failed the `docs` job on a private rustdoc
  link, fixed in `5708f419d`).
- **Reviews**: round 1 (head `971929a4f`) and round 2 (head `01c17669b`) asked for changes; their
  findings and the answers are in the commits `7f2337ad2`, `01c17669b` and `40e23e593`. Round 3
  approved head `d40cbf1e3`; its minor (the unread-lines test did not catch the earlier formula
  by itself) and nits (the watch's start stored before the watch reads as alive, two wordings
  here) are answered in the commit after it: a test, a reorder of four product lines, this text.
- **Outside this change**: `brokered_commands::a_restart_loses_a_running_run_and_removes_its_files`
  failed once in a full run ("failed" instead of "lost") and passed 15 of 15 alone: a race of a
  brokered run's own executor, filed as issue #1871.
- Not run here: `scripts/dev ci` as a whole (Yulius CI's) and the Vidoc scan (turned off for this
  project: disabled, not passed).
