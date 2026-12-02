---
yulius-task: 2f41ec7c-3482-4c04-a00a-7b59d4b9543d
status: done
---

# SPEC-688: No "Needs you" for an armed pull request held only by a red integration gate; and Superagent checks that really fire

## Goal

A request reaches whoever can act on it. A task whose armed pull request waits only for the
repair of the integration branch's red after-merge gate asks nobody: it shows as waiting for
that repair, its agent is told once to keep its hands off, and it merges by itself. The task
Yulius attributes the red gate to is told at once, or its person when it cannot act; a gate no
task is named for goes to the project's owner once. Such requests end by themselves when the
gate is green. A Superagent's scheduled check runs when its session is idle, and
`superagent_checks` says when one did not and why.

## Context

The owner asked for this on 2026-12-01, after a night in a project with many parallel tasks:

- One task's merge turned the after-merge gate of `dev` red. The merge queue held five armed,
  green pull requests, as [SPEC-676](SPEC-676-a-red-after-merge-gate-stops-the-project.md)
  says it should. After 20 minutes each of the five raised a "Needs you" ("Open task #N to
  inspect PR #M, check why it has not entered the merge queue, or nudge the agent"), whose own
  Problem field already named the red gate. Neither those tasks nor their person could act.
- The task the failures were attributed to heard nothing from Yulius. The Superagent told it by
  hand, and its repair merged about an hour later.
- The person's Superagent held a check every 30 minutes for such requests. It never ran:
  `next_at` stayed at its first due time, with no `last_run_at`, while the session was idle. An
  older check of the same session had a `next_at` days in the past. Nothing said so.

What the code does today:

- **The armed-merge stall** (`crates/yulius-app/src/pr_watch.rs` `decide_armed_stall`, SPEC-580
  AWM-004). An armed, green pull request that no merge candidate tests gets a check-in after 10
  minutes and a "Needs you" after 20, whatever the reason. A merge the stopped queue holds
  (`MergeStop`, `crates/yulius-app/src/merge_stop.rs`) is such a pull request: its queue note
  is the stop's waiting note, which became the request's Problem. The generic check-in
  (PRN-008, 45 minutes) and the stall (PRN-009, 60 minutes) apply to it as well.
- **The repair assignment** (`crates/yulius-app/src/ci/gate_history.rs` `tell_gate_repairs`,
  SPEC-612 GF-004, SPEC-676 RGS-009). One repair owner is chosen among the project's *working*
  tasks (the `gate_workers` view of migration 0086: a live run with an open delivery, open
  steps or unfinished work), preferring the breaker. A task whose pull request just merged has
  none of these: the breaker is no worker, and Yulius refuses to type a machine notice into it
  ("the task finished its work", `task_message.rs`). So the lowest-numbered working task is
  told "You own this repair", which here is one of the tasks told to wait.
- **Superagent checks** (`crates/yulius-app/src/superagent_checks.rs`, SPEC-487 CHK-001 to
  CHK-005, [ADR-0335](../../docs/decisions/0335-the-superagents-standing-jobs-are-held-by-yulius.md)).
  The Cockpit's watch (`cockpit.rs` `watch_cockpit`) types a due check only when its
  `TurnState` reads idle and no restart is pending. `TurnState` reads the conversation's
  transcript from its start: a turn is open from a prompt or agent work until a closing
  record, and background work (a Monitor, a background agent, a workflow) counts from its
  launch until a `<task-notification>` ends it.

Why the check did not fire. The instance's own state cannot be read from a task's sandbox, so
the cause is argued from the code, from real transcripts and from a probe with the real Claude
Code (2.1.333) against a local stand-in API. Each path is reproduced by a test:

- **A restart for new tools that cannot start held every check, and said nothing.** After an
  update, a Superagent adopted from the earlier Yulius starts again once it is idle (SPEC-186
  SAV-006). That restart needs a subscription to start on. While none has capacity it fails
  and is tried again every minute, for as long as that lasts, and ADR-0335 typed no check
  while a restart was pending. On a busy instance that is hours to days. It fits what was
  seen: a check set at 23:17 that never ran, an older one due for days, and a session that was
  idle and answered its person all along. This is the most likely cause.
- **A turn cut with its process read open until a later turn ended.** The probe: Claude Code
  killed in the middle of a turn and started again with `--continue` writes no closing record
  for that turn. The conversation ends in the prompt, and the new process sits idle at its
  prompt box. The watch reads the conversation from its start, so a Superagent started again
  after a cut (a reboot, its person's restart, or Yulius starting it for a due check, CHK-004)
  read as in a turn, and no check was typed until its person's next turn ended. A move past a
  usage limit is the other case: that start redoes the cut turn (SPEC-074 SUP-004), so its
  process is in a turn from its start (review of slice 3).
- **Background work held a check, and an agent without an end record for good.** Claude Code
  2.1.3xx launches every sub-agent in the background. In this project's 251 task transcripts
  819 of 821 such launches have their end record, and the probe shows that a resumed Claude
  Code ends an agent lost with its process by a notification written for the transcript only.
  So a lost end is rare. But typing a prompt disturbs no background work, and a Monitor or an
  agent that runs for an hour held every check for that hour; one whose end was lost had no
  bound at all.
- `superagent_checks` showed `next_at` and `last_run_at` only, so none of this was visible.

In scope: the pull request watch, the repair routing while the queue is stopped, the
Superagent's checks, their views (task list, task page, `tasks_list`, `merge_queue`,
`superagent_checks`) and the documents. Out of scope: what the merge queue checks before a
merge (unchanged: an armed pull request merges only on a green gate), the gate history and its
attribution, and the repair assignment of projects whose queue a red gate does not stop
(SPEC-612 stays as it is there).

## Requirements

### A merge the stopped queue holds (slice 1)

- **GHW-001 The state.** An armed pull request is *held by the gate* when the project's merge
  queue is stopped (SPEC-676 RGS-002), the stop does not let its task through (it is neither a
  marked repair nor a breaker's), the armed head's own run passed (or the project requires no
  checks), and that head does not conflict with the integration branch. The pull request watch
  reads it at each pass from the stop the queue keeps. Before its own run passed, the pull
  request waits for that run as before; a conflicting one is told of the conflict, and the
  merge pass drops its arm. A stop that cannot be read holds nothing, as for the queue.
- **GHW-002 Nobody is nagged.** While a merge is held by the gate, its task gets no armed-merge
  check-in and no "Needs you" (SPEC-580 AWM-004), no check-in (PRN-008) and no stall (PRN-009).
  The hold's start and its end are progress: the stall clock and the armed-merge clock start
  afresh when the hold ends.
- **GHW-003 Its agent is told once.** At the first pass that sees the hold, the watch types one
  notice into the task's session: the gate is red, which failures, from which revisions and
  tasks, which run, that the merge stays armed and merges by itself, and "Hands off": no
  re-arming, no merge of the integration branch into it, no push. It is typed once per armed
  head while the hold lasts, also across a restart of Yulius; a later hold of the same head
  (the gate was green in between) is told again. The "armed, not merged yet" notice (PRN-006) is
  not typed for a held merge. A person's prompt on screen or an open request still keeps
  everything from being typed (review M1 of SPEC-444).
- **GHW-004 It shows as waiting for the repair.** The task's summary has `gate_wait` while the
  hold lasts: the tasks Yulius attributes the failures to and the note. The task list and the
  task page show "Waiting for the gate repair by #N" (or without a task, when none is named) in
  place of "Waiting on Yulius"; `tasks_list` says it on the task's line; `merge_queue` has the
  stop (failures, run, attributed tasks) and marks each held merge. The waiting note
  (`delivery_merge`'s answer, `yulius wait`, the task page) carries the same hands-off words.
- **GHW-005 An open request ends.** A "Needs you" the armed-merge stall opened ends at the first
  pass that sees its merge held by the gate, without a person. (It also ends, as before, when
  the pull request moves, merges or is disarmed.)
- **GHW-006 A waiting task repairs nothing.** While the queue is stopped, a task with an armed
  merge the stop does not let through is no repair worker, whether its own run passed yet or
  not: it is neither assigned the repair nor told who owns it by `tell_gate_repairs`. The
  watch's notice, once its run passed, is its one message. (Slice 1 merged with two more
  sentences here: the task that already owned the repair stayed its owner, and the project's
  people heard that nobody repairs after 10 ticks. GRR-002 replaces both: while the queue is
  stopped no working task is assigned the repair at all, and a person is asked by GRR-003 and
  GRR-004.)

### The repair goes to whoever can act (slice 2)

- **GRR-001 The breaker is told at once.** While the queue is stopped, each task the stop
  attributes a failure to gets one message in its session, in the staging tick that first sees
  the stop: its failing tests, the revision that first showed them, the run to read, how many
  armed pull requests wait (with their numbers), and "repair it first, in a small pull request
  of its own", delivered with `repairs_gate: true`. It is typed also when the task's own work is
  finished (a merged delivery, every step done), into its running session; the usual holds of a
  session (a person typing or a draft, a starting session) defer it to the next tick. Told once
  per task and failing revisions, kept across restarts. When a red verdict judges a repair of
  its (the revision its pull request landed as, or a later one), it is told that the gate is
  still red, with the new run; a red verdict that judged nothing of its (another task's
  revision, an older one, a narrowing run) tells it nothing again.
- **GRR-002 No second owner.** While the queue is stopped, no other task is assigned the repair
  (SPEC-612 GF-004 and SPEC-676 RGS-009 apply where no stop is in force), and the project's
  people get no per-test "nobody repairs" notices (SPEC-624 NTC-010): the stop's routing says it
  once.
- **GRR-003 A breaker that cannot act asks its person.** One notice of kind Needs you that
  waits for a decision, with the failures, the run, the number of waiting merges and what to
  do (continue the task and tell it to repair first, start a repair task, or rerun the run
  when it is not the code):
  - at once when the attributed task is parked, closed, stopped, failed, archived or deleted;
  - after 10 ticks when it runs but cannot take the message (paused by a person, waiting for
    a person, its person's unsent text in its prompt box) or is not running yet. The flag
    Yulius sets itself when a person's text holds the message is no wait of the task's: once
    the box is empty the message is typed;
  - when it was told and its turn ended with nothing of the repair on its way (no pull
    request of its open, no merge of its armed): 2 ticks after that (it said the failure is
    not its change's, or did nothing); 60 ticks when it left background work running, which
    may be the repair's tests;
  - when a pull request of its merged since it was told (its repair: the newest of the
    task's landings, also when its next pull request is open already, or a merge its delivery
    shows before the landed revision is confirmed): only if no verdict on it is known and no
    gate run judges it for 10 ticks, whatever became of the task since (closed by its person,
    parked).

  A gate run of the branch that is queued or running decides first: while one is, nobody is
  asked about a told breaker whose repair merged or whose turn ended (a request already
  posted stays). A breaker that ended with no repair merged is asked about at once all the
  same. The request goes to the task's owner (the project's owner when
  the task is gone or its owner disabled; the project's people when that person is disabled
  too). It stays as posted while its cause holds, also when the ticks are counted anew after a
  restart of Yulius, and is removed when the breaker is told or works on the repair again, is
  no longer named, a gate run judges its merged repair, or the stop ends. A breaker that works
  on its repair, or whose repair's pull request is open, asks nobody: that pull request is
  watched like any other.
- **GRR-004 A gate no task is named for goes to the project's owner once.** A stop is routed
  whatever its attribution, also while a red verdict's range is still narrowed (SPEC-653) and
  nobody is named. When it has a failure with no attributed task and no gate run of the branch
  is queued or running for 10 ticks (while one is, the attribution may still come), one such
  notice goes to the project's owner (the person who added the project; the project's people
  when that person is gone or disabled): the failures, the run, the number of waiting merges,
  and what to do (rerun the run when it is not the code; start a task for the repair). One per
  project, not one per waiting task; it stays while the failure has no task.
- **GRR-005 It ends by itself.** When the stop ends (a later revision's gate or a rerun passed,
  or the setting is off), every notice of this routing is removed for everyone and what was told
  is forgotten, so a later stop is routed afresh. A stop that cannot be read is no stop that
  ended: the tick is deferred and nothing changes. A request left without its route (the file
  was not saved before a restart) is removed at the first tick after a start.
- **GRR-006 The Superagent sees it.** `merge_queue`'s stop says who repairs: the tasks told, the
  people asked, each with the task the request is about. The notices are in `notices_list`.

### Superagent checks fire (slice 3)

- **SCF-001 Only the running process counts.** The Cockpit's watch reads a turn or background
  work as open only from records written since its process started; a record without a time
  counts once the transcript's history is read. What an earlier process left open is history.
  One exception: a process started to redo the turn its predecessor was cut in (a move past a
  usage limit, SPEC-074 SUP-004) is in that turn from its start, while the conversation's
  history ends in an open turn and until a record of the new process closes it. That it was
  started so is kept with the shell's record, so a Yulius that adopts it reads the same. For
  that process a turn that a usage limit ended is open too: the closing record Claude Code
  writes after the limit's does not close it. The step back removes both records, and one
  that failed leaves them while Claude Code redoes the turn all the same.
- **SCF-002 Background work is bounded.** For the restart for new tools (SPEC-186 SAV-006),
  background agents and workflows count until their end record, until a turn's closing record
  says Claude Code waits for none (`turn_duration` without a pending count), or 60 minutes after
  their launch, whichever comes first; Monitors until their expiry, as before.
- **SCF-003 A due check needs a closed turn and a quiet prompt box.** A due check is typed
  when no turn of the running process is open, its prompt box holds no draft, nobody typed in
  the last minute, the process is past its first 20 seconds and 30 seconds passed since the
  last check typed. Background work does not hold it, nor does a restart that is pending or
  could not start. A restart is not begun within 30 seconds of a check typed, and a check is
  not typed into a conversation that was written to since the watch read it (the next pass
  reads it first).
- **SCF-004 The watch is kept alive.** Every minute, a running Superagent whose watch has ended
  gets its watch started again (logged as a warning): the watch types its checks, sees its
  usage limits and restarts it after an update.
- **SCF-005 `superagent_checks` says what happened.** Each check shows `next_at`, `last_run_at`,
  and, while it is due and not run, `due_since` and `waiting_for` (why: its turn is open and
  since when, its person holds the prompt box, the session is starting, its conversation
  cannot be read, it is not running and why it was not started, its terminal did not take
  it); `missed_runs` counts the whole intervals that passed without a run since the check was
  set, kept with the check. A check that could not be typed stays due since when it was (it
  used to move a minute ahead), says what the terminal said until the next try or the next
  check typed, and is tried again after the 30 seconds. The watch waits at most 5 seconds for
  a terminal that something else writes to, and 5 for the check's own paste and Enter, so a
  terminal that takes no input does not stop it. A terminal in which a write of the check
  was cut is let go of, as after a resize it did not take (SPEC-623): nothing more is written
  to that connection, and the shell connects to its host anew. That reconnect spends none of
  the three a shell has for a lost connection, and until it is made a key or a resize is
  answered that the terminal is reconnecting. Of a Superagent that is not running
  `waiting_for` says why it was not started, never what its watch last found.
- **SCF-006 An overdue check is told once.** A check due for more than one interval posts one
  notice for its person (kind Needs you, with the check's name, since when and why). It is
  removed when the check runs, is set again or is deleted, and posted again only for a later
  overdue stretch (key `check-overdue:<name>`, no expiry). A Yulius that just started tells
  none at its first tick: its sessions' watches have not looked yet, and a check that its
  downtime made overdue is typed within seconds; one still overdue a minute later is told.
- **SCF-007 Recovery.** The new fields are optional in `superagent-checks.json`: a file written
  before this change reads as before, and a restart of Yulius keeps what was counted and told.

## Plan

- [x] Spec: requirements for the three slices and their decisions
- [x] Slice 1: the pull request watch reads a merge held by the gate; no check-in, stall or Needs you; an open request ends
- [x] Slice 1: the held task is told once with hands off, and a waiting task is no repair worker
- [x] Slice 1: the task shows as waiting for the gate repair (summary, tasks_list, merge_queue, web list and page)
- [x] Slice 1: documents and the independent review of slice 1, answered
- [x] Slice 2: the breaker is told at once, also when its work is finished; no second owner while the queue is stopped
- [x] Slice 2: a breaker that cannot act asks its person, an unnamed gate the project's owner, once; both end when the gate is green
- [x] Slice 2: the reproduction (a red merge, two armed pull requests, the repair, both merge, no Needs you) and merge_queue's routing
- [x] Slice 2: documents and the independent review of slice 2, answered
- [x] Slice 2: the second review's findings (a repair judged whatever became of its task, a newer verdict told only after a repair, what was told kept at once, the remaining states tested)
- [x] Slice 2: what the follow-up's reviews left (a first-form record without a landing, an earlier landing that is no repair, the kept verdict read)
- [x] Slice 3: the check that never fired reproduced (tests, and the real Claude Code on a resumed session)
- [x] Slice 3: a due check is typed at a closed turn of the running process; background work is bounded; the watch is kept alive
- [x] Slice 3: superagent_checks shows missed runs and why; an overdue check is told once
- [x] Slice 3: checks across an idle session and a restart of Yulius and of the Superagent, and the documents
- [x] Slice 3: the review's findings (a redone turn holds a check and a restart; a check's typing bounded as a whole; a failed try keeps its reason; tests for the rules that had none)
- [x] Slice 3: what the second review left (a terminal let go of spends none of the shell's reconnects; a turn a limit ended stays open for the process that redoes it; the typing's own five seconds)

## Acceptance criteria

- **AC-1** (GHW-001, GHW-002, GHW-005) On a merge-first project whose gate is red, an armed,
  green pull request that is no repair gets no check-in, no stall and no "Needs you" however
  long the gate stays red; a "Needs you" the stall opened before ends at the next pass. With
  the stop off, or for a marked repair, the armed-merge stall works as before.
- **AC-2** (GHW-003) Its agent gets exactly one notice for the hold, with the failures, the
  attributed task and the hands-off words; after a restart of Yulius none again; after the
  gate was green and red again, one more.
- **AC-3** (GHW-004, GHW-006) The task's summary has `gate_wait` with the attributed task; the
  list shows "Waiting for the gate repair by #N"; `tasks_list` and `merge_queue` say it; the
  held task gets no repair assignment.
- **AC-4** (GRR-001, GRR-002) The attributed task, finished and idle, gets one message with its
  tests, the run and the waiting pull requests; no other task is told it owns the repair.
- **AC-5** (GRR-003, GRR-004, GRR-005) A parked or closed breaker's owner gets one notice; an
  unnamed failure's goes to the project's owner after the grace; both are gone at the first
  tick after the gate is green.
- **AC-6** (reproduction) In a test project, a merge turns the gate red, two armed pull requests
  wait behind it, the breaker's repair merges, the gate turns green and both merge by
  themselves; no task ever shows "Needs you".
- **AC-7** (SCF-001 to SCF-003) A Superagent started again with a transcript that ends in an
  open turn, or in a background agent with no end record, types its due check; so does one
  with a Monitor running, and one whose restart cannot start. A turn of the running process
  that is open holds the check, and so does the turn a process redoes after a move past a
  usage limit, also for a Yulius that adopts it then.
- **AC-8** (SCF-005, SCF-006, SCF-007) A check held by an open turn shows `waiting_for` and, once
  overdue by more than an interval, one notice; when it runs, `missed_runs` has grown, the
  notice is gone; a second server on the same data reads the same. A check set again starts
  afresh and takes its notice along, a deleted one too. A terminal that takes no input, or
  that something else writes to, holds the watch five seconds at most.
- **AC-9** A check fires on time across an idle session and across a restart of Yulius and of
  the Superagent.

## Test plan

- Unit tests in `pr_watch` (`decide` with a held merge; the armed-merge stall sees a held
  merge only as "not waiting", so it is proven by the integration tests), in `merge_queue` (the
  note's words, who is named, at most five failures) and in `mcp_text` (the `tasks_list`
  line).
- Integration tests in `crates/yulius/tests/merge_train.rs` and `staging.rs` (real
  repositories, fake GitHub, recorded verdicts): AC-1 to AC-6, with the watch's bounds set to
  minutes so that every bound passes.
- `crates/yulius/tests/cockpit.rs` and unit tests in `cockpit` and `superagent_checks`: AC-7 to
  AC-9, with synthetic transcripts and the test clock, and one with the records the real
  Claude Code wrote when it was cut in a turn and continued (a fixture).
- e2e (`e2e/tests`): the task list and the task page show the gate wait (mock data).
- A probe with the real Claude Code against a local stub API: a session with a background
  agent, and one in the middle of a turn, each killed and resumed, to read what its
  transcript holds (evidence; the second one's records are the fixture above).
- Mutation checks by hand for each rule (the hold ignored; the notice typed twice; the breaker
  not told; pre-start records counted).

## Decisions

- **The hold is read from the queue's own stop** (`App::merge_stop`), not from the queue note's
  text: one meaning of "stopped" for the queue, the page and the watch. `App::gate_holds` is
  the one meaning of "held" for the watch, the task's views and `merge_queue` (review round 1).
- **A stop that cannot be read forgets the notice's key.** The watch then sees no hold, as the
  queue does, and types the notice once more when the stop reads again. Accepted: it is a
  failed read of Git or the store, it opens no request, and telling it apart would add a third
  state to every reader of the stop.
- **A note and a notice name at most five failures** and count the rest: the run has them all,
  and a merge that breaks hundreds of tests is not pasted whole into every waiting session.
- **A held merge is told by the watch, not by the repair broadcast.** The watch knows the pull
  request and its head; the broadcast would be a second message. So a waiting task is no
  repair worker (GHW-006).
- **The notice's key is the armed head, forgotten when a pass sees no hold.** So it is typed
  once per head and hold, a restart types nothing again (the key is kept in `pr-notices.json`),
  and a later hold is told again. A pass that could not look (deferred) forgets nothing.
- **The gate's queue note is marked as such** (`QueueNote.held_by_gate`). The armed-merge pass
  writes it, and the next pass replaces it up to three minutes after the gate turned green;
  until then the watch does not repeat it as "armed, not merged yet", in a check-in or as the
  reason of a stall.
- **The hold's end restarts the clocks**: the progress string carries the hold, and the check-in
  clock starts as after a message. A pull request held for hours is not stalled or checked in on
  in the minute the gate turns green.
- **A task's brief carries the attributed task numbers only** (`gate_wait.tasks`): the note with
  the project's test names is in the summary for its readers and in `merge_queue`.
- **While the queue is stopped, the breaker or a person repairs, never another working task.**
  The owner's rule of 2026-12-01 ("a request goes to whoever can act"), and SPEC-676's context:
  tasks repairing `dev` for one another is what the stop was made to end. SPEC-612's assignment
  among working tasks stays where no stop is in force. Rejected: making the breaker a
  `gate_workers` row (a migration and a second meaning of "worker" for one message); keeping a
  fallback worker beside the person's request (two repairs of one failure).
- **A finished breaker is typed into with `Sender::YuliusAwaited`**, as a finished task's own
  staging outcome is (SPEC-631): the news is about its own merged work. Only a person resumes a
  parked or closed task (SPEC-612 GF-006 stays): those ask their person.
- **A breaker that took the message is watched, not timed** (review round 2 of slice 1: "an
  owner that took the assignment and does not repair has no bound"). The owner's rule asks its
  person only when the task has stopped, ended or cannot act, so a breaker at work is left to
  work; one whose turn ended without a pull request has stopped, and its person is asked.
  Rejected: a request after a fixed time of red gate, which would ask while the repair is in
  review.
- **A verdict on its way decides first** (review round 1 of slice 2). While a gate run of the
  integration branch is queued or running (the branch's own run, or a merged revision's for
  staging), no tick of a told breaker or of an unnamed failure counts: a repair that merged is
  being judged, an attribution narrowed. Before, a repaired breaker's person was asked in the
  minutes its gate ran, and a stop nobody was named for was never routed. Rejected: counting
  from the merge (the gate takes minutes, and longer behind other suites); asking while the
  narrowing runs (it invites a second repair of one failure).
- **A red verdict tells a breaker again only when it judged its repair** (review round 2 of
  slice 2): the verdict's revision is the one the breaker's repair landed as, or a later one.
  The stop's run follows every red verdict, also another task's revision and each run of a
  narrowing; those say nothing, so a task at its repair gets no second message and a posted
  request is not taken away. The question is asked at each tick, of the stop as it reads
  then, and nothing is noted about a verdict that judged nothing (review of #1873: such a
  note was final, and a breaker whose landing the delivery did not show at that tick never
  heard). Only what was judged for a breaker that could not be told is kept, so an older
  verdict read later does not take its person's request back. Rejected: the run in the told
  key (the first form of this rule: one narrowing told a breaker four times), and a set of
  told runs (it still tells for verdicts that judged nothing of the breaker's).
- **A repair is the newest of the task's landings**, read from what it landed and not from the
  pull request its delivery is at: a task opens its next pull request by itself at a turn's
  end, and its repair is judged all the same. A merge the delivery shows before its landed
  revision is confirmed counts under the same name (`#N`), so the confirmation is no second
  landing. Nor is it read from the task's state: a task whose repair merged is closed by its
  person or parked after half an hour.
- **A routes file of the first form reads as what it says.** #1870 kept the red run in the
  told key and the landed revision beside it. Such a record is the same failures, told
  already: its key is read without the run and kept in the form of now, so an update with a
  stop in force tells nobody twice.
- **A posted request keeps its words.** Replacing a notice rings again, so its detail (the run,
  the merges that wait) is from when it was posted; `merge_queue` has the stop as it is.
- **A request stays while its cause holds.** The ticks are counted in memory and anew after a
  restart; a posted request is in the store and is not removed for a count that started over.
- **Background work a told breaker left gets an hour**, as a background agent is waited for
  (SPEC-079 BGW-004): it may be the repair's tests, and a shell left for good is no repair.
- **The tick reads the stop itself, and an error is no answer.** `try_read_merge_stop` tells
  "no stop" from "not known"; the queue's own readers keep reading "not known" as no stop
  (SPEC-676's contract: an unreadable history stops nothing).
- **Requests to people are keyed notices of kind Needs you that wait for a decision**
  (SPEC-624): one per cause, replaced and removed by key, reaching the bell, Telegram, the
  digest and the Superagent's `notices_list`. A task-level `needs_you` would need a task that
  shows it, and an ended task shows none.
- **What was told is kept in `gate-routes.json` beside the database**, as the watch keeps
  `pr-notices.json`: small, rewritten whole, and forgotten when the stop ends.
- **A check does not wait for background work or a pending restart.** Typing a prompt cuts
  neither; only the restart itself must not cut a check just typed (30 seconds). This refines
  ADR-0335, whose first form typed a check only with no restart pending.
- **The process's start separates what counts.** The Cockpit's shell keeps its `created_at`
  when a restarted Yulius adopts it, so an adopted Superagent's own open turn still counts,
  and a process started again counts nothing of its predecessor. Rejected: reading only the
  transcript's end (a turn can be longer than any tail), and reading the screen for a prompt
  box (Claude Code's screen is no contract; the transcript is).
- **Background work is bounded as a task's is**: an hour for an agent or workflow without a
  word of its end (SPEC-079 BGW-004), ended earlier by a turn's closing record that counts
  none pending. It counts only for the restart for new tools and the look for leftover
  processes.
- **The cause is named as likely, not as proven.** The instance's logs and the Superagent's
  state of that night are not readable from a task's sandbox. Every way the code could hold a
  check without saying so is closed and tested, and `waiting_for` names the reason from now
  on.
- **An open turn of the running process always holds a check.** Typing there could answer a
  permission prompt on screen. The bound for that wait is the person: the overdue notice.
- **A process started to redo a turn is marked at its start** (review of slice 3). Every record
  of the redone turn is older than the process, and Claude Code's own first record of the
  redo opens nothing in the watch's eyes, so the start itself is what says "in a turn": where
  it decides to continue the interrupted turn it marks the shell, and the mark counts only
  while the history read ends in an open turn. Rejected: reading Claude Code's hidden
  "Continue from where you left off." record as a prompt (its text is no contract, and the
  reducer ignores such records for every reader); reading every resumed process whose history
  ends open as in a turn (that is the second path of the incident: a plain resume sits idle).
- **A check's typing is bounded in place, and a terminal that took no input is let go of**
  (review of slice 3). The watch gives the terminal five seconds in all; past them the write
  may have stopped inside a frame, so that connection is closed and the shell's reader
  connects anew, which is what a resize that timed out does (SPEC-623). Rejected: typing in a
  task of its own that the watch does not wait for (it would hold the terminal for as long as
  the stall lasts, and ending the session and Yulius's own shutdown wait for the terminal:
  aborting the watch would no longer free it); giving up the write and keeping the connection
  (the next write would follow half a frame).
- **A failed try's reason stays until the next try or the next check typed** (review of slice
  3). The gap after it is the wait before the next try, not another reason; a busy terminal
  counts as a try, so it is asked again after the gap and not at every look.
- **A let-go is marked, not counted** (second review of slice 3). The shell's pump connects
  anew three times in a shell's life and then ends it; that is for a host that keeps
  dropping its client. A terminal Yulius lets go of itself is marked on the shell, and the
  pump connects anew for it without counting. Rejected: counting anew after every connect
  that succeeds (a host that accepts and drops would be connected to five times a second,
  for good); leaving it (the fourth let-go ended the Superagent, with whatever it had running
  in the background).
- **A turn that a usage limit ended is open for the process that redoes it** (second review
  of slice 3). The step back removes the limit's record and the closing record after it; when
  it fails, both stay, and Claude Code skips a young limit's records and redoes the turn all
  the same (ADR-0027). So the watch does not take that closing record as the turn's end for
  a process started to redo. If Claude Code then redoes nothing (the records are older than
  its bound), the check waits and says so until a record of that process, as any open turn.
  Rejected: not marking a start whose step back failed (the turn is redone unseen).
- **The check's own typing has its own five seconds, and only a cut write lets the terminal
  go** (second review of slice 3). Sharing them with the wait for a busy terminal left none
  for a terminal held nearly that long, and a healthy connection was dropped in the pause
  before Enter. The watch can stand ten seconds at most.
- **A Superagent that redoes a turn when this change is deployed is adopted without the
  mark.** Its shell's record was written before the mark existed. One time, in the minute
  before its first answer: accepted.
- No new ADR: ADR-0482 (the stop), ADR-0450 (the repair owner) and ADR-0335 (the checks) are
  refined in place with these rules.

## Evidence

### Slice 1 (a merge the stopped queue holds)

- Tests added, and what each proves:
  - `merge_train::a_merge_the_red_gate_holds_asks_nobody` (AC-1, AC-3): a request the stall
    opened ends when the gate turns red, and none follows over 12 hours of red gate;
    `gate_wait`, `tasks_list`, `task_get` and `merge_queue` say it; it merges by itself once
    green.
  - `merge_train::the_gate_holds_only_a_green_merge_that_is_no_repair` (GHW-001, AC-1): of five
    armed merges under a red gate, only the green one that is no repair is held; the breaker's
    own, a marked repair, one whose run still runs and one that conflicts are not, the two
    repairs reach the stall's request as before, `merge_queue` marks the same merge, and the
    fourth is held once its run passed.
  - `antigravity_armed_merge::a_merge_the_red_gate_holds_is_told_once_in_its_live_session`
    (AC-2, GHW-002, GHW-006), a real PTY session: one notice with the hands-off words, then
    nothing in ten passes past every bound of the watch (armed-merge check-in and request,
    check-in, stall), no repair assignment, the people's notice at the tenth tick, the key kept
    in `pr-notices.json`; after a merge pass left the gate's note and the gate turned green,
    nothing typed names the red gate; red again, told again.
  - `antigravity_armed_merge::the_repairs_owner_stays_its_owner_when_it_arms_unmarked`.
  - `pr_watch::tests::a_merge_the_gate_holds_is_told_once_and_never_nagged`,
    `pr_watch::tests::a_hold_never_told_restarts_the_check_in_clock_at_its_end`,
    `merge_queue::tests::a_held_merge_is_told_why_it_waits`,
    `merge_queue::tests::a_note_names_five_failures_and_counts_the_rest`, and the cases added to
    `mcp_text::tests::every_reason_a_task_gives_is_in_its_line` and
    `peer_status::tests::waits_are_yuliuss_own_sentences`.
  - e2e `task-done.e2e.ts`: "a task whose merge the red gate holds shows that it waits for the
    repair" and "a held merge reads as a wait with its pull request open or its goal achieved".
- Mutation checks by hand, each restored (a script kept outside the repository); every mutant
  fails the named test:
  - the hold forced off: `a_merge_the_red_gate_holds_asks_nobody` (the stall's request stays);
  - the repair and breaker exception dropped, the own-run condition dropped, the conflict rule
    dropped: `the_gate_holds_only_a_green_merge_that_is_no_repair`;
  - the gate's stale note repeated, `decide` without its early return for a held merge, a held
    task kept as a repair worker: the live session test;
  - the incumbent owner excluded: `the_repairs_owner_stays_its_owner_when_it_arms_unmarked`;
  - the check-in clock not restarted for an untold hold, the failures not capped: their unit
    tests;
  - the status rule switched off: both e2e specs.
- The independent review (`yulius-reviewer`), round 1 at 9553cbce5: request changes. One major
  (no test failed without the repair exception or the own-run condition) and minors: the
  gate's queue note untested; a stall assertion that could not fail; two meanings of "held";
  an incumbent repair owner replaced when it armed unmarked; the people's notice after the
  grace untested and undocumented; an unbounded failure list in the notice and the summary.
  Nits: the check-in clock after an untold hold, a second notice after an unreadable stop, a
  conflict and "hands off" in one paste, a Git read per held task, the `merge_queue` tool's
  description, a Test plan line. All are answered in the commits after 9553cbce5: the tests
  above, `App::gate_holds` as the one meaning of "held", the incumbent kept, five failures
  named, one stop read per pass; the unreadable stop is recorded under Decisions.
- Commands on the head given to round 2:
  - `scripts/cargo nextest run -p yulius-domain -p yulius-app -p yulius-contracts -p yulius-store
    -p yulius-server`: 1709 passed.
  - `scripts/cargo nextest run -p yulius --no-fail-fast` (the whole integration binary):
    3592 passed, 26 skipped.
  - `scripts/dev quick`, `scripts/dev lint`, `scripts/dev docs`: passed.
  - `python3 scripts/repository_tests.py`: 102 passed.
  - `cd e2e && npx e2e run tests/task-done.e2e.ts`: 34 passed (the web files are unchanged
    since).
- The security scan (Vidoc) is turned off for this project: not run, and not counted as passed.

### Slice 2 (the repair goes to whoever can act)

- Tests, and what each proves:
  - `parking::the_task_that_turned_the_gate_red_is_told_at_once_although_it_finished` (AC-4;
    GRR-001 to GRR-003, GRR-005), real PTY sessions: the breaker, whose own work is finished,
    gets its message at the first tick (its test, the run, `repairs_gate: true`), and once; two
    working tasks are assigned nothing. Its turn ends with no pull request of the repair: its
    owner is asked at the second tick, once. A red rerun that judged nothing of its tells it
    nothing again and leaves that request the same notice. An open pull request of the repair
    takes the request away. Its repair merged, nobody is asked while no verdict has come; a
    red verdict of the older revision says nothing; the red verdict on the merged revision
    tells it once that the gate is still red, with the new run. A passed rerun ends the stop,
    and nothing stays routed.
  - `staging::a_stopped_queue_asks_the_person_who_can_act_once` (AC-5; GRR-002 to GRR-006): no
    notice per failing test under a stop; an ended breaker's owner is asked at once and once; a
    breaker with no session, and a failure no task is named for, after ten ticks (the
    project's owner for the second); `merge_queue`'s `stop.routing` names who is asked and
    about which task; a second server on the same data keeps the same notices at its first
    tick; all of it is gone at the first tick after the gate passed.
  - `staging::each_state_of_a_breaker_asks_its_person_at_its_time` (GRR-003, AC-5): parked,
    archived and deleted at once; not started, waiting for a person, paused and holding a
    typed prompt after ten ticks, each with its reason; a disabled owner's request goes to the
    project's owner, and with that person disabled to the project's people.
  - `staging::an_ended_breaker_whose_repair_merged_waits_for_its_verdict` (GRR-003): a told
    breaker whose delivery says merged (no landed revision recorded) and whose task is
    closed is asked nothing about in twelve ticks of a running gate run, and at the tenth
    tick without one about a repair no verdict is known of. That request ends when a run
    starts again; a red verdict on the confirmed landing asks about the ended task at once,
    once, and what was judged is kept.
  - `parking::a_repairs_red_verdict_is_told_although_the_task_opened_its_next_pull_request`
    and `parking::a_repairs_red_verdict_seen_before_its_merge_is_recorded_is_told_when_it_is`
    (GRR-001), real sessions: the breaker is told once that the gate is still red, with the
    run, although its delivery is at its next pull request, and although the verdict was
    seen before the merge was recorded; nobody is asked about an unjudged repair.
  - `parking::a_routes_file_with_the_run_in_its_key_tells_nobody_again` (GRR-001): a record
    as #1870 wrote it is read as told, and kept in the form of now.
  - `delivery::tests::the_newest_landing_of_a_task_outlives_its_next_pull_request` (the
    store's read behind it).
  - `merge_train::a_breaker_whose_session_takes_no_message_asks_its_person_after_the_grace`
    (GRR-003): nothing for nine ticks, the request at the tenth, once.
  - `staging::an_unnamed_failure_asks_the_owner_once_no_gate_run_is_on_its_way` (GRR-004): a
    stop whose range is still narrowed is routed; nobody is asked in twelve ticks while the
    narrowing run runs; with it cancelled the owner is asked at the tenth tick; the notice
    stays when a run starts again and ends when the breaker is named.
  - `staging::a_stop_that_cannot_be_read_changes_nothing` (GRR-005): the clone is taken away
    between the tick's read of the failures and its read of the stop (a pause point); the tick
    fails, the request and the route stay.
  - `staging::two_breakers_are_routed_apart_and_a_leftover_request_is_swept` (GRR-002, GRR-003,
    GRR-005): two requests; the pages hide only the told breaker's failure; a breaker a later
    verdict no longer names is forgotten while the other's notice stays the same one; a
    request without its route is removed at the first tick after a start.
  - `merge_train::a_red_gate_two_waiting_merges_and_the_repair_end_without_a_needs_you` (AC-6):
    the reproduction. A merge turned the gate red, two armed pull requests wait for two hours
    of watch, merge pass and staging tick, the breaker's repair merges through the stopped
    queue, three ticks pass before its gate run is queued and twenty while it runs (its
    person closes the breaker's task in the tenth), the gate passes and both merge in the
    order they were armed. No task shows "Needs you", the audit log has no stall request and
    the routing asked nobody, at every round.
  - `merge_train::a_merged_repair_that_no_gate_run_judges_asks_its_person_after_the_grace`
    (GRR-003): nobody is asked for nine ticks, its person at the tenth, once; the request ends
    when the merged revision's gate run is queued.
  - `parking::a_told_breaker_that_left_background_work_asks_its_person_after_an_hour`
    (GRR-003), a real session with a shell left running: nothing in 59 ticks, the request at
    the sixtieth.
  - `task_message::the_breakers_message_is_typed_once_its_person_cleared_their_text`
    (GRR-001, GRR-003), a real session: a person's text holds the message and the task is
    flagged; left for ten ticks, its person is asked with that reason; cleared, the next tick
    types the message, and the flag and the request end.
  - `antigravity_armed_merge::a_merge_the_red_gate_holds_is_told_once_in_its_live_session`
    proves the slice 2 rules for a held task: no assignment under a stop, the request for
    the unnamed failure at the tenth tick, gone when the gate is green.
    `…::the_repairs_owner_stays_its_owner_when_it_arms_unmarked` went with the rule it proved
    (GRR-002).
  - Five `staging` tests of the per-test notices (SPEC-624 NTC-010) run on a project with
    `stop_on_red_gate = false`, where those notices still apply.
  - Unit tests: `stop_routing::tests::a_told_breaker_asks_only_with_nothing_on_its_way`,
    `merge_queue::tests::the_breaker_is_told_what_it_broke_and_who_waits` (with the key of a
    later red run and the "still red" words),
    `merge_queue::tests::a_person_is_asked_with_the_failures_and_what_to_do`, and
    `pr_watch::tests::a_hold_whose_notice_was_refused_restarts_the_clocks_at_its_end` (review
    round 2 of slice 1, its first nit; its second, the own run read twice, is one read now).
- The review of slice 2, round 1 (request changes, all own code), and its answers:
  - Major: a repaired breaker's person was asked while its repair's gate still ran. A gate
    run on its way decides first, a merged repair is its own state, and a red verdict tells
    the breaker again (GRR-001, GRR-003).
  - Major: a stop nobody was named for was never routed while its range was narrowed. The
    tick reads the stop whatever the attributed failures are; the owner is asked once no gate
    run is on its way for ten ticks (GRR-004).
  - Minor: a restart posted graced requests again (a posted request stays); a failed read of
    the stop ended the routing (the tick is deferred); Yulius's own flag for a held message
    blocked the message (it is typed once the box is empty); a leftover background shell
    silenced a told breaker for ever (an hour); a disabled owner was asked (the project's
    owner is); requests without a route stayed (swept once per start); the pages hid every
    failure once one breaker was told (only its own).
  - Untested states: the tests above. Nits: the field's comment, the routing view's `task`,
    a warning for an unreadable routes file. This Plan's fourth slice 2 item is ticked with
    the commit that answers the review.
- The review of slice 2, round 2: approve at 2e1fad1cd (merged as #1870), with four minor
  findings and four nits in own code, answered in a pull request of their own:
  - A newer red verdict told a breaker again whatever it judged, and took a posted request
    away (one narrowing told a breaker four times). It is told again only when the verdict
    judged a repair of its; other verdicts say nothing (GRR-001).
  - A told breaker whose repair merged and whose task ended was asked about at once while
    its repair's gate ran. A merged repair is judged whatever became of its task (GRR-003).
  - What was told was recorded after steps that can fail. It is read before the message and
    saved with it.
  - Four reasons had no test: paused, a held prompt, a session that takes no message, a
    person's unsent text that stays. The tests above.
  - Nits: a repair whose landed revision is not confirmed read as no repair (it is known
    from the delivery); a comment on the stop's run; a posted request keeps its words (a
    Decision says why). The Plan's item for this answer is ticked with the commit that holds
    it.
- The review of #1873 (the pull request of those answers): request changes, one major and
  three minor findings in own code, answered in it:
  - Major: a red verdict that judged the repair was noted as judging nothing whenever the
    task's delivery did not show the landing at that tick (its next pull request open; the
    merge recorded after the verdict), and the note was final. What a task landed is the
    newest of its landings, and the question is asked at each tick with nothing noted.
  - Minor: a routes file of #1870's form told every breaker once more (it reads as told);
    the module's contract still named the red verdict in the key (corrected); no test for a
    repair judged red while its breaker has ended (added to the `staging` test above).
  - Nits: the reason for a repair without a known verdict says so ("no verdict of the gate
    on it is known"); what was judged for a breaker that could not be told is kept, so a
    request does not come and go with an older verdict read later.
- Mutation checks by hand, each restored; all forty-one mutants fail the named test at the
  head the review reads (mutants of earlier rounds whose code changed were rewritten for the
  code as it is, or replaced):
  - thirteen for the second review's findings and the review of #1873: an ended breaker with
    a merged repair asked at once; any newer red verdict telling a repaired breaker again; a
    verdict that judged its repair not told; what was told not saved at once; what a task
    landed read from the pull request its delivery is at; an unconfirmed merge read as no
    landing; a record with the run in its key told again; what was judged for an ended
    breaker not kept; a repair judged red waited for as if no verdict came; a paused
    breaker, and one holding a typed prompt, typed into; a person's unsent text read as an
    empty box; a session that takes no message never asked about;
  - the twelve of the first round, on the code as it is now: a finished breaker typed into
    as a plain machine notice, what was told not recognized, a told breaker that stopped
    never asked about, an open pull request of the repair still asking, a working task still
    assigned the repair under a stop (the `parking` test); an ended breaker waiting for the
    grace, no grace for an unnamed failure, a request posted again each tick, the stop's end
    removing nothing, the people's per-test notices under a stop, the pages hiding a failure
    nobody was told of (the first `staging` test); a refused hold forgotten (`pr_watch`);
  - sixteen for the first review's findings: a merged repair asking although a gate run
    judges it (the reproduction); a merged repair nobody judges never asked about; the stop
    read only with attributed failures, an unnamed failure asked about while it is narrowed; a
    breaker's and the
    unnamed request removed after a restart; an unreadable stop ending the routing; Yulius's
    own flag read as a wait; background work no reason to wait, and waited for without end;
    a disabled owner asked; leftover requests never looked for; the pages hiding every
    failure once one breaker was told; a parked and an archived breaker waiting for the
    grace; `merge_queue` not saying which task a request is about.
- At the head the second review round of #1873 reads (with `dev` at c06f94c6b merged in):
  `scripts/cargo nextest run -p yulius --no-fail-fast`: 3616 passed, 26 skipped;
  `scripts/cargo nextest run --workspace --exclude yulius --no-fail-fast`: 2855 passed, 2
  skipped; `scripts/dev quick`, `scripts/dev lint` and `scripts/dev docs`: exit 0; `python3
  scripts/repository_tests.py`: 23 passed. The mutants ran before that merge. Yulius CI
  passed at both reviewed heads of #1870 (fe270ab3e: run f3e88bcb; 2e1fad1cd: run a46e4cbb)
  and at the first of #1873 (010e2bca9: run 8d9e474b).
- Not run: the security scan (Vidoc is turned off for this project). No web asset changed in
  this slice, so the e2e suite is left to Yulius CI.
- What the reviews of #1873 left, answered with slice 3's pull request: a record of the first
  form that has no landed revision reads as told with the newest landing while its pull
  request is still open (`parking::a_first_form_record_without_a_landing_tells_nobody_again`);
  a landing behind the one a breaker was told with is no repair, and the kept verdict of a
  repair is read (`stop_routing::tests::a_repair_is_a_later_landing_and_a_first_form_record_reads_as_told`,
  and the step added to `staging::an_ended_breaker_whose_repair_merged_waits_for_its_verdict`:
  the judged run runs again and the request stays the same notice). Not changed, as written
  in that review: only the newest landing is the repair; a verdict held back at a later
  revision counts as judging it.

### Slice 3 (Superagent checks fire)

- The check that never fired, reproduced before the fix (dev at 1b1b7d041, 2026-12-02): four
  tests each timed out waiting for the check to be typed:
  `cockpit::a_due_check_is_typed_whatever_an_earlier_process_left_open`,
  `…_after_claude_code_was_cut_in_a_turn_and_continued`,
  `…_beside_the_running_process_s_background_work` and `…_while_a_restart_cannot_start`.
- The probe with the real Claude Code (2.1.333, a local stand-in API, a PTY; kept outside the
  repository):
  - killed in the middle of a turn and started again with `--continue`, it wrote no closing
    record for that turn: the conversation ends in the prompt, and the new process is idle at
    its prompt box. Those records (without attachments and API request records, paths
    shortened) are `crates/yulius/tests/fixtures/claude/turn-cut-and-continued-2.1.333.jsonl`;
  - killed with a background agent running, the resumed process ended that agent itself, by
    a notification written for the transcript only, which the watch already read;
  - an agent that ends while the session is idle wakes it with a user record, and the turn
    closes with `turn_duration`. In 2716 such records of this project's task transcripts the
    pending count is present exactly when agents are pending (1249) and absent otherwise.
- Tests, and what each proves:
  - the four above (AC-7; SCF-001, SCF-003): typed although an earlier process left a turn
    and an agent open; with the real records; beside a Monitor and an agent of the running
    process; and on an adopted Superagent whose restart has no subscription to start on, into
    a conversation whose last turn is closed. Without a conversation:
    `cockpit::a_due_check_starts_a_conversation_while_a_restart_cannot_start`.
  - `cockpit::an_open_turn_holds_a_check_which_says_so_and_tells_its_person_once` (AC-7, AC-8;
    SCF-003, SCF-005 to SCF-007): `waiting_for` names the open turn, `due_since` is the due
    time, nothing is typed; after 61 more minutes one notice for its person, the same at the
    next tick and for a second server on the same data; `missed_runs` 2; when the turn ends
    the check is typed, the count is kept and the notice gone.
  - `cockpit::a_check_fires_across_an_idle_session_and_restarts` (AC-9): four runs on time
    (`missed_runs` 0): twice in an idle session, once after a restart of Yulius (the adopted
    Superagent), once after the Superagent's process was cut in a turn and Yulius started it
    again for the check.
  - `cockpit::a_check_that_could_not_be_typed_stays_due_since_when_it_was` (SCF-005): the
    terminal takes no input; the check says so and stays due since its time; typed after the
    gap once it does.
  - `cockpit::an_updates_restart_does_not_cut_a_check_just_typed` (SCF-003): a restart that
    waited for a Monitor is held eleven seconds after a check was typed (seen at a pause
    point in the hold), and begun thirty seconds after it.
  - `cockpit::a_superagent_whose_watch_ended_gets_it_back` (SCF-004).
  - Unit tests: `cockpit::tests::what_an_earlier_process_left_open_is_history`,
    `…::a_turn_s_end_that_waits_for_no_agent_ends_the_agents`,
    `…::a_conversation_is_idle_without_a_turn_or_background_work` (the hour's bound), and
    `superagent_checks::tests::a_due_check_says_what_it_waits_for_and_counts_what_it_missed`.
  - Two existing tests of the restart for new tools modelled "this process is in a turn" with
    a prompt ten seconds before its start; they now write it a second after (SCF-001).
- Mutation checks by hand, each restored; all twenty-one mutants fail the named test. Two
  survived the first run and showed two weak tests, which were tightened: the restart that
  cannot start was only tried without a conversation, and the restart held for a check could
  pass while the restart was under way. The mutants: a turn an
  earlier process left open counted (the synthetic and the real records); background work,
  and a restart that cannot start (with and without a conversation), holding a check; an
  open turn not holding it; a turn's
  end that waits for none keeping the agents; an agent without an end counting for ever; an
  untimed record of history opening a turn; a restart cutting a check just typed; a due
  check not saying what it waits for; missed runs not counted; an overdue check told at
  every tick, and one that is only due read as overdue; the notice staying after the check
  ran; an ended watch not started again; a check that could not be typed moving ahead, and
  not saying so; and the three of the routing's leftovers above.
- At the head the review reads (with `dev` at be3dd584a merged in; the mutants ran before
  that merge): `scripts/cargo nextest run -p yulius --no-fail-fast`: 3631 passed, 26 skipped;
  `scripts/cargo nextest run --workspace --exclude yulius --no-fail-fast`: 2860 passed, 2
  skipped; `scripts/dev quick`, `scripts/dev lint` and `scripts/dev docs`: exit 0; `python3
  scripts/repository_tests.py`: 24 passed.
- The review of #1875, round 1 (2026-12-02, at f82f258d4): request changes. Its findings and
  what answers them:
  - Major: a Superagent that moved past a usage limit redoes the cut turn. Every record of
    that turn is older than the new process, and Claude Code's first record of the redo is
    its own hidden prompt, so a due check was typed into the redone turn after the start's 20
    seconds, and a Yulius that adopted it then would have restarted it for new tools. Fixed
    (SCF-001's exception): `cockpit::a_due_check_waits_for_the_turn_a_superagent_redoes_after_a_limit_move`
    (the check waits, the adopting Yulius's restart waits, both go on once a record of the
    new process closes the turn, and the start after it redoes nothing),
    `global_superagent::a_moved_global_superagent_is_in_the_turn_it_redoes` and
    `cockpit::tests::a_process_started_to_redo_a_cut_turn_is_in_it_from_its_start`. The
    Context above named the usage limit's move among the starts that sit idle: corrected.
  - Minor: after a try that failed, the watch's next look replaced what the terminal said by
    "another check was typed in the last 30 seconds", also in the overdue notice. Fixed: the
    reason stays until the next try or the next check typed
    (`cockpit::a_check_that_could_not_be_typed_stays_due_since_when_it_was`, extended: the
    reason at a look within the gap, the notice's words, `missed_runs` 2 and the notice gone
    once it ran; `cockpit::a_typed_check_ends_what_a_failed_try_said`).
  - Minor: rules without a test. Added:
    `cockpit::a_check_is_not_typed_into_a_conversation_written_to_since_it_was_read` (a
    prompt written between the watch's read and its decision, at a pause point),
    `cockpit::an_overdue_check_set_again_or_deleted_takes_its_notice_along` and
    `cockpit::a_check_whose_superagent_cannot_be_started_says_why`.
  - Minor: the five seconds bounded only the wait for a terminal that something else writes
    to; the check's own paste and Enter had no bound, and the bound had no test. Fixed: one
    bound for both, and a terminal that took no input is let go of.
    `cockpit::a_terminal_that_takes_no_input_does_not_stop_the_watch` (the reason after five
    seconds, due since when it was, the watch looks again, the shell connects to its host
    anew, and the check is typed once when the terminal takes input) and
    `cockpit::a_check_does_not_wait_for_a_terminal_that_something_else_writes_to` (a key of
    its person stuck in the terminal; tried again after the gap, not at every look). The
    tests' session host can now stall its input.
  - Nits answered: what its watch last found is no longer said of a Superagent that has
    ended (held by the test of the not-running reasons); what was noted for a Superagent goes
    with its last check, its person or its sandbox; no overdue check is told at a Yulius's
    first tick (`cockpit::a_yulius_that_just_started_tells_no_overdue_check_at_its_first_tick`):
    after a downtime longer than a check's interval it rang for a check that was typed
    seconds later. Left as they are: a notice whose removal failed (a store error) stays
    until its check is deleted or its person dismisses it, and a conversation that cannot be
    watched reads as none, as before this slice.
  - A first form of the bound typed the check in a task of its own, which the watch did not
    wait for. It was dropped before it was committed: it held the terminal for as long as a
    stall lasted, and ending the session and Yulius's own shutdown wait for the terminal.
  - The redo tests stamped the limit's record after the start of the process that follows
    it, which no real record is; that process then handled the same limit once more. The
    record is now older than the process, as a real one is.
- Mutation checks of that round, by hand, each restored: twenty-three mutants, all failing
  the named test. One survived the first run (a check set again keeping its missed runs: the
  count was zero before the check ever ran), and the test now has the check run late before
  it is set again. The twenty-one of before ran again at the final code and all fail; one of
  them survived that run at first (a check that is only due reading as overdue), because the
  rule for a Yulius's first tick had emptied the assertion that caught it, which now asks
  outright. The mutants of the round: a process started to redo reading idle, any resumed process
  reading as redoing, a redone turn never ending, the mark forgotten at an adoption, not
  kept with the shell's record, and not set for a sandbox's or the Global Superagent; the
  gap replacing what the terminal said, and that reason staying after a check was typed; a
  check typed into a conversation written to since it was read; a check set again keeping
  its missed runs, its notice or its told mark, a deleted one its notice; a failed start and
  a disabled person not said; a watch's reason said of a Superagent that is not running; the
  wait for a busy terminal and the check's own typing without a bound, a terminal that took
  no input written to again, a busy terminal tried at every look; an overdue check told at
  the first tick, and none told by the tick at all.
- At the head the second review reads (`dev` at be3dd584a is merged in, and has not moved):
  `scripts/cargo nextest run -p yulius --no-fail-fast`: 3640 passed, 26 skipped;
  `scripts/cargo nextest run --workspace --exclude yulius --no-fail-fast`: 2861 passed, 2
  skipped; `scripts/dev quick`, `scripts/dev lint` and `scripts/dev docs`: exit 0; `python3
  scripts/repository_tests.py`: 24 passed. The tests of the checks (21) ran eight more times
  pinned to two CPUs shared with four busy loops: no failure.
- The review of #1875, round 2 (2026-12-02, at a3622c1b2): approve, with no blocker and no
  major. It probed the records as Claude Code writes them at a limit (the limit's record,
  then the turn's closing record; after a tool result and after a new prompt): the step back
  removed both, and the moved process held its check. #1875 merged into `dev` at 9c74c8fa2.
  What that review left in the change's own code, and what answers it in the pull request
  that follows:
  - Minor: each let-go of a terminal spent one of the three reconnects a shell has in its
    life. With a terminal that takes no input while a check is due, the fourth try ended the
    Superagent (the reviewer's probe: the shell gone at try 4). Fixed:
    `cockpit::a_terminal_let_go_of_spends_none_of_the_shells_reconnects` (in its last form:
    a let-go, then three connections lost on purpose that each find their reconnect, and a
    fourth that ends the shell).
  - Minor: the redo mark held only while the history ends in an open turn, which a step back
    that failed does not leave. Fixed:
    `cockpit::a_due_check_waits_for_a_redone_turn_whose_step_back_failed` (a line cut short
    names the limit's record, so the real step back declines; the transcript is unchanged,
    the check waits, and is typed when a record of the new process ends the turn) and
    `cockpit::tests::a_turn_a_limit_ended_is_open_for_the_process_that_redoes_it`.
  - Nit: the five seconds were shared with the wait for a busy terminal, so a healthy
    connection could be dropped in the pause before Enter. Fixed: the typing is a unit with
    a budget of its own, tested on a paused clock
    (`superagent_checks::tests::a_check_s_typing_has_a_budget_and_says_whether_a_write_was_cut`:
    sent; a paste that never ends; an Enter that never ends; a budget that ends in the
    pause; no terminal).
  - Nit: a key into a terminal that is being connected anew was answered "the shell has
    ended". Fixed, and held by the reconnect test (the reconnect held, a key sent).
  - Nit: a Superagent that redoes a turn when this change is deployed is adopted without
    the mark, one time. Accepted, in the Decisions.
- Mutation checks of that follow-up, by hand, each restored: twenty-four mutants, all failing
  the named test. One survived the first run (the pump counting a let-go: nothing lost a
  connection after the four tries), and the reconnect test now loses one on purpose. Among
  the twenty-four are the rules of the first round whose code moved: the two bounds, the
  terminal let go of, the reason kept, the redo mark and what a turn's end ends.
- At the follow-up's head (`dev` at 9c74c8fa2 merged in): `scripts/cargo nextest run -p
  yulius --no-fail-fast`: 3642 passed, 26 skipped; `scripts/cargo nextest run --workspace
  --exclude yulius --no-fail-fast`: 2863 passed, 2 skipped; `scripts/dev quick`, `scripts/dev
  lint` and `scripts/dev docs`: exit 0; `python3 scripts/repository_tests.py`: 1 passed (the
  one test that reads what this change touches). The tests of the checks (23) ran five times
  pinned to two CPUs shared with four busy loops: no failure.
- The review of #1876 (2026-12-02, at ae2b84d0b): approve, with no blocker and no major. One
  minor in its own code: no test held that the mark of a let-go is spent by one reconnect
  (its mutant, the mark never cleared, passed every test; a host that accepts and drops
  would then be connected to for good). Answered in the same pull request, within what an
  approval carries (16 product lines, the wording below): the reconnect test is now one
  let-go and four lost connections, eight seconds where four stalled tries took 27 (its
  nit), and a key and a resize meanwhile are both told that the terminal is reconnecting
  (its nit); a budget that ends after the paste went in says that the Enter did not go in
  (its nit). With these the follow-up's mutants are twenty-six, all failing the named test.
  At that head: 3642 and 2863 tests passed, `scripts/dev quick`, `lint` and `docs` exit 0.
- Not tested: a write that really stops inside a frame (the tests' host stalls before the
  real writer is called; the connection's close and the shell's reconnect in those tests are
  the real ones); that Claude Code redoes a turn whose limit records a failed step back left
  (ADR-0027 measured it for SPEC-034; not run again here); the instance's own logs and state
  of 2026-12-01, which a task's sandbox cannot read, so the cause is named as likely, not as
  proven. Not run: the security scan (Vidoc is turned off for this project); the e2e suite,
  which this slice does not touch, is left to Yulius CI.
