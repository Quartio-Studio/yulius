---
yulius-task: 568ba34e-7773-4cd8-b787-9dfb3b627ede
status: done
---

# SPEC-689 A queued task says why it waits and what clears it

## Goal

A person whose task sits in `queued` learns from every place that shows the task what it waits
for and what clears the wait: its page, the list, and `tasks_list` and `task_get`. Request of
2026-12-01 (task #673): four tasks of one project waited for hours with sessions free, and
neither the person nor their Superagent could find out why. Rescoped by the owner on
2026-12-02: the queue and the supertask work as intended and nothing was broken; what was
missing is the explanation. What makes a task wait is not changed here.

## Context

Facts, read from the code:

- A task stays `queued` only through `App::start_run_if` (`supervisor/start.rs`): the session
  limit, an update that holds starts, or a **supertask hold** (SPEC-071, ADR-0054). The pool's
  forecast is a display; a task no subscription can run becomes `waiting_capacity`, not
  `queued`.
- `queue_reason` (SPEC-512 PRK-007, `parking.rs`) was `None` for a queued task in exactly one
  case: a supertask hold. The session limit and an update each gave a sentence, and a free
  session gave "Starting: a session is free". A queued task "without a reason" while sessions
  are free is therefore one a supertask's hold keeps.
- The hold (`supertask.rs`): a plain task waits while its project has a *pending* supertask
  (queued, starting, running and not Done, switching, paused for capacity, stopping); a
  supertask waits while the project has a *working* task: any live run that is not Done, also
  one whose turn ended and that waits for its person. That is the rule's intent ("the whole app
  should not change"), confirmed by the owner. A parked, stopped or closed session has no live
  run and holds nothing.
- Nothing but the web row said it. `tasks_list` and `task_get` (a task's, the Superagent's, the
  remote MCP's) dropped `queue_reason` for a held task and carried neither `held_by` nor
  `supertask`. The web row read "Queued after supertask #N" without what #N was doing or what
  would end the wait.
- The queue starts its tasks one after the other, one pass at a time (`App::drain_queue`). While
  a start of the pass does not return, no queued task is started, and each of them says
  "Starting: a session is free".

History of this change. Its first version (pull request #1869 up to head `d40cbf1e3`, three
review rounds) also ended a supertask's wait for a session that only waits for its person, and
two more slices were prepared: Start now for a queued task and a notice to administrators. On
2026-12-02 the owner decided that the hold is intended and asked to keep only the explanations.
The rule change was taken out of the pull request, and the two slices were not delivered.

In scope: the reason of every queued task, in the summary, the list, the tools and the web.
Not in scope: the hold's rule, the session limit, the parking rule, starting a queued task by
hand, notices to administrators.

## Requirements

- **QWT-001 Every queued task says why.** `TaskSummary.queue_reason` is never empty for a
  `queued` task and null for any other. In order: a supertask's hold (QWT-002), an update
  ("Waiting for the Yulius update to finish"), the session limit ("Waiting for a free session: 8
  of 8 in use"), a start of the queue that does not return (QWT-006), else "Starting: a session
  is free".
- **QWT-002 A hold names its holders and what clears it.** Yulius's own sentence:
  - a task held by supertasks: "Queued after supertask #7, which runs alone in this project. #7
    is working. It starts when #7 is done, parked, stopped or closed.";
  - a supertask held by working tasks and earlier supertasks: "Supertask: it starts once #3 and
    #5 are done, parked, stopped or closed, then runs alone. #3 is working; #5 waits for its
    person, @login."
  Each holder is named by number with what it is doing: is working (a turn runs, or its ended
  turn left a background shell, a `yulius wait`, an armed merge, a staging outcome or pull
  request news its agent is still to be told), is starting, is being stopped, is moving to
  another subscription, waits for a subscription with capacity, needs its person (it asks in its
  terminal), waits for its person (its turn ended; both with the owner's login), is paused by a
  person, or itself waits for other tasks (a queued supertask). A queued supertask that nothing
  holds is said to wait for what its own reason names (QWT-001, QWT-006): the Yulius update, a
  free session, a start of the queue that has not returned for over 5 min; else it "is next to
  start". At most four holders are spelled out; past that the first three and a count. No
  title, prompt or other text of a task is in it. A queue pass publishes a held task when its
  sentence changed, so its page follows what its holder does.
- **QWT-003 The tools say the same.** `tasks_list` and `task_get` of a task's agent, the
  Superagent and the remote MCP carry for a queued task `queue_reason`, `held_by` (the numbers,
  when held) and, in `task_get`, `waits_for` with that sentence; every task's brief says
  `supertask: true` when it is one. As text: the list's line has "supertask" and "waits: …",
  the task's "Waits for: …".
- **QWT-004 The web shows it.** The task page's bar and the list's row detail show the server's
  `queue_reason` for a held task too (the row's label stays "Queued after supertask #N" /
  "Supertask · waits for …"); a sentence of the server is shown as it is, also over the
  blank terminal of a task that has not started.
- **QWT-005 The hold's rule is unchanged.** Who holds whom, and for how long, is as SPEC-071
  and ADR-0054 made it: a supertask waits for every live run of its project that is not Done,
  also one that only waits for its person, however long; a pending supertask holds its project.
  What a holder is said to be doing (QWT-002) never decides whether it holds.
- **QWT-006 A queued task that nothing holds says what keeps it.** While a start of the queue's
  pass has not returned for five minutes, every queued task that nothing else holds (no
  supertask, a session free, no update) says which start keeps it: its own ("A session is free,
  but this task's start has not returned for over 5 min. …"), that of a task of its project by
  number ("… the queue has been starting #12 for over 5 min and has not come to this task. …"),
  or that of "a task of another project" (no number: it would mean another task here). Each ends
  "The queue goes on when that start returns or Yulius is restarted; Yulius's log may say what
  it waits for." Owner: the queue's pass, which notes a start before it begins it and forgets
  it when it returned. The queued tasks' pages are told when that changes: once when a start
  became slow, by the next call for a pass (the tick, every minute), and once when none is slow
  any more, by the pass. A slow start that returned counts as said, told or not: any publish
  may have drawn its line on a page. One telling at a time, each decided when its turn comes,
  so a page ends with what was decided last. Bounded by the passes that run (one).
- **QWT-007 Documents.** ADR-0054, the product summary, the architecture document, the API
  reference and `docs/changes.md` say what is built.

## Plan

- [x] Reproduce the reported state in a test instance and write the spec
- [x] Every queued task's summary says why it waits and names each holder's state
- [x] tasks_list and task_get carry the reason, the hold and the supertask mark
- [x] The task page and the list show the server's reason for a held task
- [x] The supertask's rule stays as it was: the change to what it waits for is taken out again
- [x] A queued task that nothing holds says what kept it from starting
- [x] Documents and the independent review of what remains, answered

## Acceptance criteria

- **AC-1 (the reported state; QWT-001, QWT-002)** A project with a session whose turn ended and
  that waits for its person (open plan, so never parked), a supertask created after it and a
  task created after that, with sessions free. Both stay `queued` over queue passes, a restart
  of the server and eight hours, as before, and each says why in its summary and in the list's
  row: the supertask names the session and its person, the task names the supertask and what it
  waits for itself. Stopping the session starts the supertask; the task after it then names the
  supertask until that ends. With real sessions and in memory.
- **AC-2 (QWT-005)** The rule is as on `dev`: `supertask.rs` differs from it only by what is
  said; a session that waits for its person holds a supertask after 0, 30 minutes and 8 hours; a
  Done session holds nothing; a holder whose ended turn left something going on reads "is
  working" and one that left nothing "waits for its person", and both hold.
- **AC-3 (QWT-003)** The Superagent's `task_get` and `tasks_list` and a task's own `task_get`
  carry the sentence, the numbers and the supertask mark, as records and as text.
- **AC-4 (QWT-006)** A queued task whose start is held before its launch says "Starting" for
  five minutes of the test clock, then that its own start has not returned; a task of its
  project behind it names it by number, a task of another project learns no number. The next
  call for a pass tells their pages once; when the start returns they are told again, also when
  no call for a pass had told them. A hold, the session limit and an update keep their own
  reasons meanwhile.
- **AC-5 (QWT-004, mock UI)** A held task's bar, row and blank terminal show the server's
  sentence; a queued task's strip shows a slow start's sentence.
- **AC-6 (QWT-002, review round 4)** A task held by a queued supertask that nothing holds says
  what that supertask waits for: it "is next to start" with a session free, "waits for a free
  session" at the limit, "waits for the Yulius update to finish" during an update (also at the
  limit), and "waits for a start of the queue that has not returned for over 5 min" while its
  start hangs. In memory and in the mock. When an update's hold goes on or off, the queued
  tasks' pages are told what they wait for now (review round 5).
- `scripts/dev quick`, `scripts/dev lint`, the documentation build, the touched test binaries
  in full and the e2e suite pass.

## Test plan

- `crates/yulius/tests/queue_wait.rs` (in the integration binary): AC-1, AC-2 and AC-4 with the
  test clock, a scripted session host and probe points; `queue_wait/tools.rs`: AC-3 on the
  cockpit fixture; `queue_wait/real.rs`: AC-1 with real sessions and a restart, and a real
  background shell for "is working".
- Unit tests beside the sentences (`supertask.rs`, `parking.rs`) and the in-flight start
  (`queue_starts.rs`).
- `crates/yulius/tests/supertask.rs` (SPEC-071's own tests) unchanged and green.
- e2e (mock): `supertask.e2e.ts` (with `blank=1`, the mock's new option: a task that has not
  started has a blank terminal, as on the server), `parked.e2e.ts`; `task-graph.e2e.ts` as on
  `dev`.
- Mutation checks by hand on the kept code.
- Not testable from here: the tasks of the other project. Their reasons can be read there once
  this is promoted and deployed.

## Decisions

- **The hold was the missing reason, and it stays.** Only a supertask hold left a queued task
  without `queue_reason`. The owner checked on 2026-12-02: the hold is intended. This change
  explains it and does not move it.
- **The rule change is taken out again.** Built first (a session that only waits for its
  person stopped holding a supertask after parking's grace period, with bounds for background
  work not counted yet after a restart) and approved in review round 3; dropped at the owner's
  word. `supertask.rs` keeps `dev`'s rule line for line; `background.rs`, `finish.rs`,
  `supervisor.rs`, `supervisor/end.rs` and `supervisor/watch.rs` are as on `dev`.
- **The reason text does not need the rule change.** What a holder is doing is read from its
  status, its activity, a person's pause and whether its ended turn left something going on.
  The last only chooses between "is working" and "waits for its person"; the hold is decided
  before, by `dev`'s rule.
- **"Done, parked, stopped or closed" is what clears a hold.** Each ends the holder's live run
  or makes it Done, which is all the rule asks; a person can do three of them, and Yulius parks
  an idle session that can be parked by itself (SPEC-512).
- **The reason is the server's sentence.** The web composed the supertask line from `held_by`;
  the tools had none. One sentence from where the rule lives serves all readers (ADR-0054
  rejected deriving labels in the browser).
- **Start now for a queued task and the administrators' notice are not built.** Both were
  planned (Start now overriding a hold; a notice for a queue that stands) and dropped at the
  owner's word; nothing of them is in this change.
- **What keeps an unheld task is a start that does not return (QWT-006).** The queue starts
  one task at a time, so that is the only thing such a task waits for. Alternatives: a count of
  how long each task has been startable, with one general sentence (the first form of this
  slice: it could not say what kept the task, counted nothing for the tasks behind a hung
  start, and would have alarmed the last tasks of a long burst of normal starts); the error of
  the task's last start (a start that fails before its launch fails on a store read, which the
  pass's own reads and the summary share; its public message is "internal error", and no test
  can produce it); a watch loop of its own with a notice (dropped with the notice).
- **Five minutes.** A launch takes seconds and the first install of a provider's CLI about a
  minute; a start that is still running after five says nothing false by being named.
- **Told when it changes, by whoever sees it.** The pass is what stands, so it cannot say that
  its start became slow: the next caller that asks for a pass (the tick, every minute) does, on
  a task of its own, so no caller waits for a publish. The pass says that none is slow any
  more, after each start that returned. What the pages were last told is kept, the tellings
  take turns, and each decides when its turn comes: two that cross cannot leave a page with the
  older line (the first form told on the edge, from both sides, and could).
- **A queued supertask that nothing holds says what its own reason says** (review round 4).
  The tasks it holds said "waits for a free session" of it always: also while an update held
  every start, and while its own start hung with sessions free. One decision (`Unheld` in
  `parking.rs`) now gives a task's own reason and the words of the tasks it holds, in the same
  order: the update, the session limit, a start that has not returned, else "is next to start".
  Alternative: neutral words for all four ("is next to start"), which would hide what the
  supertask waits for where Yulius knows it.
- **A slow start that returned counts as said** (review round 4). A page can draw the slow
  start's line with any publish between the five minutes and the next call for a pass. Told
  only on a change of "a start is slow", that page kept the line when the start returned before
  such a call (at most a minute's window). The pass now tells the pages whenever a slow start
  returned.
- **An update's hold is told to the queued tasks' pages** (review round 5). No pass runs while
  an update holds the starts, and the hold's switch told only the live tasks' pages (SPEC-191
  PAU-002). A queued task's page so kept "Starting: a session is free" for the hold's time, and
  a task held by a queued supertask its earlier words; after a cancelled update at the session
  limit the update's line stayed. That was so for a queued task's own reason before this
  change; the new words made it one more case. The switch publishes the queued tasks as well.
- **No memo for what a queued supertask waits for** (review round 5). A task such a supertask
  holds reads the session count once for it, in a list and in the queue's pass: local reads,
  bounded by queued tasks times live sessions, of the order of reading what each running
  holder is doing (QWT-002). In a list every queued task read that count for its own reason
  before this change, and a held task no longer does. A memo would keep four more states in
  step with the reason for the time of one read: not worth it without a measurement.
- **A pass that died is not repaired here.** Its note stays, so the queued tasks say that the
  queue stands until a restart, which is true: a probe test with a start that panics left two
  tasks queued over three more calls for a pass. That is so on `dev` too; making the runner
  survive it is another change (#1872).

## Evidence

After the rescope of 2026-12-02, at the head merged with `dev` (`73ef11409`).

- **The reported state, before any change** (2026-12-01, code of `e6b87c063`, in-memory instance
  with the Superagent's tools): a session of another person that waits for them, a supertask of
  theirs, a task of theirs and one of the asker's. `tasks_list` and `task_get` answered
  `status: queued`, `shows: queued`, `waits_for: []` and no `queue_reason` for all three;
  `task_start_now` answered "the task is queued, not waiting in a chain or prepared" for the
  asker's own task: the report's words. That is the red of QWT-001 to QWT-003.
- **The reported state as a test (AC-1)**: `queue_wait::real::
  a_project_behind_a_session_that_waits_for_its_person_says_why`, with real sessions: the
  supertask and the task after it stay queued over queue passes, a restart and eight hours, and
  each says why; stopping the idle session starts the supertask.
- **Green**: `scripts/cargo nextest run -p yulius -p yulius-app --no-fail-fast` → 4384 passed,
  26 skipped (the whole integration binary and the app's unit tests). `queue_wait::` has 11
  tests, 2 of them with real sessions; SPEC-071's own `supertask::` tests are unchanged and
  green. The four tests that hold a start at a probe point: 40 of 40 under `--stress-count 40`.
- **The rule (AC-2)**: `git diff origin/dev -- crates/yulius-app/src/supertask.rs` leaves
  `holders` and the two flags of `supertask_holders_among` as they are; `background.rs`,
  `finish.rs`, `supervisor.rs`, `supervisor/end.rs` and `supervisor/watch.rs` have no diff.
  `queue_wait::the_supertasks_rule_is_as_it_was` holds it at 0, 30 minutes and 8 hours.
- **Mutation checks by hand**, each restored (`target/evidence-673/mutants-rescope.py`): 27 of
  27 killed. The first run killed 26: dropping the update from the slow start's condition lived,
  because the test reached its update check with the session limit full, so the limit answered
  first. `an_update_keeps_its_reason_while_a_start_does_not_return` checks it with sessions
  free and kills it. They cover the words of a hold, each term of what goes on after a turn, a
  holder's words never deciding the hold, the publish on a changed sentence, the slow start's
  three conditions and five minutes, the note of a start and its end, both tellings and their
  once-only, the number kept from another project, and the tools' four fields.
- **Web**: `cd e2e && E2E_TELEMETRY_DISABLED=1 npx e2e run` → 104 files passed, 1 skipped; 1391
  tests passed, 1 skipped. Web mutation checks by hand: 8 of 8 killed (the bar, the strip, the
  row detail, the activity line, the blank terminal's sentence, the mock's words and states).
- `scripts/dev quick`, `scripts/dev lint` and `scripts/cargo doc --locked --workspace
  --all-features --no-deps` passed.
- **A pass that dies** (the last Decision): a temporary test made a start panic inside the
  pass. Both queued tasks stayed queued over three more calls for a pass; after five minutes
  they said that the start had not returned. The same runner is on `dev`: filed as #1872.
- **Outside this change**: #1872 above; `brokered_commands::
  a_restart_loses_a_running_run_and_removes_its_files` failed once in an earlier full run and
  passed 15 of 15 alone (a race of a brokered run's own executor): filed as #1871.
- Not run here: `scripts/dev ci` as a whole (Yulius CI's) and the Vidoc scan (turned off for
  this project: disabled, not passed). Not testable from here: the tasks of the other project.
- **Delivered**: pull request #1869, merged into `dev` at `c06f94c6b` from head `92a2e0749`,
  whose own Yulius CI run passed.

Second delivery: the answers to review round 4, on `dev` at `c06f94c6b`.

- **Review round 4** (independent, fresh session) approved head `92a2e0749`: "I found no
  blocker and no major. One minor and two nits are below." All three are in this change's own
  code and are answered here, test-first:
  - minor, `supertask.rs`: "A holder that is a queued supertask with nothing holding it always
    reads "#N waits for a free session"." Red: `queue_wait::
    a_held_task_says_what_its_queued_supertask_waits_for` and `queue_wait::
    a_held_task_names_the_session_or_the_update_its_supertask_waits_for` failed with "#1 waits
    for a free session" where "#1 is next to start" and "#1 waits for the Yulius update to
    finish" were expected. Green with `Unheld` (the Decision above); AC-6.
  - nit, `queue_starts.rs`: "If the start then returns before any `drain_queue` call,
    `said_slow` is still false and the pass does not tell that page again." Red: `queue_wait::
    a_slow_start_that_nobody_told_of_is_told_when_it_returns` waited 20 s for the page and
    failed. Green: a slow start that returned counts as said.
  - nit, `docs/api.md`: "The list of what counts as "is working" leaves out the armed merge
    and the staging outcome." Both are named now, with the new words of a queued supertask.
- **Green**: `scripts/cargo nextest run -p yulius -p yulius-app --no-fail-fast` → 4388 passed,
  26 skipped. `queue_wait::` has 14 tests. The seven tests that hold a start at a probe point
  or read a held task's sentence: 40 of 40 under `--stress-count 40`.
- **Mutation checks by hand** on the changed and new code, each restored
  (`target/evidence-673/mutants-round4.py`): 14 of 14 killed (the order of the update, the
  limit and the slow start; each of the four words of a queued supertask; its own holders
  first; a start's end forgotten, told and counted as said only when slow). In the mock: 5 of 5.
- **Web**: the whole e2e suite → 104 files passed, 1 skipped; 1391 tests passed, 1 skipped.
  `supertask.e2e.ts` reads the four words on the held task's bar.
- `scripts/dev quick`, `scripts/dev lint` and the documentation build passed.
- **The rule (AC-2)** is untouched by this delivery too: `holders`, `waits_or_runs` and
  `supertask_holders_among` have no diff against `dev`.
- **Review round 5** (independent, fresh session) approved head `8421dacf3`: "no blocker, no
  major, no minor; two nits in own code." Both are answered after it, in nine product lines
  (an approval carries across twenty), on a clean merge of `dev` (`1b1b7d041`):
  - "the new words "#S waits for the Yulius update to finish" reach a held task's page only
    through some other publish." Red: `self_update::
    an_update_s_hold_is_told_to_the_queued_tasks_pages` got no event for the queued supertask
    when the hold went on. Green: the hold's switch publishes the queued tasks too; the test
    also holds what the pages hear when the update is cancelled.
  - "`unheld(holder)` runs `sessions_in_use` once per task the queued supertask holds": kept,
    for the reason in the Decision above. "`queue_starts.rs:13` names `queue_reason_of` as the
    only reader of `not_started`": the line names both readers now.
- **Green after it**: `scripts/cargo nextest run -p yulius -p yulius-app --no-fail-fast` → 4394
  passed, 26 skipped (with `dev`'s own new tests); `scripts/dev quick`, `scripts/dev lint` and
  the documentation build passed. No web file changed after the e2e run above.
- The Vidoc scan is turned off for this project: disabled, not passed.
