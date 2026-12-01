# 0054. A supertask holds its project at the one door every run starts through

## Status

Accepted. Specified in [SPEC-071](../../.ai/specs/SPEC-071-somewhere-here-the-user-should-be-able-t.md)
(task #67, SPEC-001 TSK-018). Refined on 2026-12-01 by
[SPEC-689](../../.ai/specs/SPEC-689-a-queued-task-says-why-it-waits-a-supertask-waits.md) (task
#673): what counts as working, and what a held task says.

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
  - a supertask also waits while its project has a **working** task: a live run that is not Done
    and that works. A run works while it starts, moves to another subscription, is stopped or is
    paused for capacity; while a turn runs or it asks in its terminal; and after its turn ended
    while something of it goes on by itself (a background shell, subagent or workflow, `yulius
    wait`, an armed merge, pull request news its agent is still to be told). A session whose turn
    ended and in which nothing goes on waits for a person: it holds a supertask for the grace
    period of parking ([ADR-0367](0367-an-idle-session-is-parked-and-resumed-by-a-message.md),
    `YULIUS_PARK_AFTER_MINUTES`, 30 minutes when parking is off) and no longer, whether or not
    Yulius can park it (SPEC-689 QWT-001). What is not known reads as work: after a start or a
    restart a session's background work is not counted until Yulius's first look at it answers
    and its lines were read, and it holds a supertask meanwhile, a Done session and a Done
    supertask too. Both are bounded, so a host that cannot answer or a transcript that cannot
    be read does not hold for ever: a look that gives no answer counts as none a minute after
    the last one that answered, and lines that stay unread a minute after the watch began, as
    the task list counts them.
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
  sentence from the server that names each holder with what it is doing and what clears the wait;
  `tasks_list` and `task_get` carry both, and mark a supertask. The queue publishes a held task
  when that sentence changes (SPEC-689 QWT-003, QWT-004).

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
- **Every live run that is not Done holds a supertask** (the rule until 2026-12-01). A session
  that only waited for a person held the supertask until Yulius parked it, which it never does
  with an open plan, spec or goal, a draft in the prompt box or a person's pause. One unanswered
  question then kept a project's whole queue for hours, with free sessions.
- **Releasing the project when the supertask itself waits for its person.** Tasks would start
  under a supertask's half-made change without anyone deciding it. Its hold stays; the held
  tasks say whom it waits for.

## Consequences

- A supertask waits as long as a task of its project works, and for half an hour after a turn
  ended. A task that then gets a message works beside the supertask, as a Done task typed into
  again does: live runs are never held.
- A supertask that waits for its person holds its project until it is Done, parked or ended.
  The tasks it holds name it and the person it waits for.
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
