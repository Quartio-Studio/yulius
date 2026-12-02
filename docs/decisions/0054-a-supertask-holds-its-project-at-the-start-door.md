# 0054. A supertask holds its project at the one door every run starts through

## Status

Accepted. Specified in [SPEC-071](../../.ai/specs/SPEC-071-somewhere-here-the-user-should-be-able-t.md)
(task #67, SPEC-001 TSK-018). On 2026-12-02
[SPEC-689](../../.ai/specs/SPEC-689-a-queued-task-says-why-it-waits-and-what-clears-it.md) (task
#673) added what a held task says; the rule itself is as decided here.

## Context

People want to start broad work (security hardening, a large refactor) while the project stands
still: the running tasks finish, the broad task runs alone, and every other task of the project
waits for it, also tasks queued or chained before it. Tasks start in several ways: created, from
the queue at the session limit, released from a chain or a start rule, Start now, Continue, and
resumed by the capacity loop after a pause before they started. All of them end in
`App::start_run`. Live runs keep their slot; a Done task's idle session holds nothing (SES-101).

## Decision

- A task can be a **supertask** (`tasks.supertask`, chosen at creation in the composer's start
  menu, the API or `task_create`). It cannot also run after a task or a start rule.
- The hold applies in `start_run`, before the session limit, to every task without a live run:
  - any task waits while its project has a **pending** supertask (queued, starting, running and
    not Done, switching, paused for capacity, or stopping until its process is reaped); a
    supertask waits only for one with a lower number;
  - a supertask also waits while its project has a **working** task (a live run that is not Done).
  A held task stays, or becomes, `queued`; nothing new in the state machine. Live runs are never
  stopped, paused or refused input. A task paused for capacity before it ran keeps its pause
  (kind, continuation) while held; the queue wakes the resume loop when it may go.
- The queue offers free slots to supertasks first, then FIFO, one start after the other, so the
  first in that order takes a free slot. Starts were already serialized by the launch lock. One
  queue pass runs at a time; a call during a pass makes it go once more. Each pass first
  refreshes every queued task's hold (also at the session limit). Creating, stopping, deleting or
  failing to start a supertask runs a pass. A start from the queue goes ahead only while the task
  is still queued under the launch lock, and a start of a task that already runs does nothing.
- The scope is the project (sandbox). Other projects keep running; they only share the session
  limit.
- A queued task's summary carries `held_by` (the numbers it waits for) and `queue_reason`, one
  sentence from the server that names each holder with what it is doing and says what clears the
  wait; `tasks_list` and `task_get` carry both, and mark a supertask. The queue publishes a held
  task when that sentence changes (SPEC-689 QWT-002, QWT-003).

## Alternatives

- **A new `held` status.** Clients, filters, counts and the state machine would all need to learn
  it, and every start path would need its own transition. `queued` with a reason says the same.
- **Pausing or stopping running tasks when a supertask arrives.** The request says running tasks
  keep running, and a forced stop loses a turn's work.
- **Instance-wide supertasks.** These would block other projects' unrelated code for no gain.
- **Supertask after a chain or a rule.** It could wait for a task its own hold keeps from
  starting, so the two would deadlock. It is refused instead.
- **Deriving the labels in the browser.** That duplicates the rule (Done, working, numbers) in
  JavaScript, which would drift.
- **Ending a hold when its holder only waits for a person** (after parking's grace period; built
  in SPEC-689 and taken out again on 2026-12-02 at the owner's word). A supertask would start
  beside a session whose person may come back to it at any moment, which is what "the whole app
  should not change" forbids. The hold is the intent; what was missing was its explanation, so a
  held task now says which task holds it, what that task is doing and what clears the wait.

## Consequences

- A supertask can wait as long as a running task that needs a person stays open: that is the
  intent ("the whole app should not change"), and the label names the tasks it waits for. Its
  reason says of each what it is doing ("waits for its person, @login") and that the wait ends
  when they are done, parked, stopped or closed (SPEC-689).
- The order among a project's supertasks is fixed by task number, so no cycle is possible: the
  earlier one never waits for a later one unless that one is already working.
- Each start of a task in a project that has supertasks reads the project's tasks and live
  attempts. That is cheap next to a launch. A project without supertasks stops after one read.
- A person typing into a Done task while a supertask runs makes it work again. That session was
  already running and is not held.
- Known limitation: the resume loop checks the hold before it ends a capacity pause. A
  supertask created in the moment between that check and the start makes the start queue the
  task (`queued`), and that one start loses its pause's kind and continuation (it resumes the
  session plainly). The window lasts until the start takes the launch lock; closing it would need
  the hold and the pause in one transaction. A wake of the resume loop can also be missed when a
  hold ends while a resume round runs; the task then resumes at the loop's next round (at most
  5 minutes) or the queue's next pass.
- A task's agent can create a supertask with `task_create` and so block its project. This is an
  accepted risk: the tool is told to do it only when the person asks, the hourly cap of tool-made
  tasks applies, the task is audited with the caller, and anyone with write access can stop it.
