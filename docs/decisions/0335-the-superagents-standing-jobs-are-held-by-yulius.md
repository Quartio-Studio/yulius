# 0335. The Superagent's standing jobs are held by Yulius

## Status

Accepted. Specified in
[SPEC-487](../../.ai/specs/SPEC-487-the-superagent-can-do-everything-its-per.md) (CHK-001 to
CHK-005), task #469, slice 9b. Follows [0330](0330-the-superagent-does-what-its-person-may-do.md);
keeps [0150](0150-the-superagent-uses-agent-secrets-as-a-task-does.md)'s restart for
new tools (SPEC-487 slice 9a keeps the person's text across it).

## Context

Every restart of the Superagent (11 between 10 and 13 November: updates, usage limits, reboots)
ended its crons, watchers and background scripts: they live in its Claude Code process. Once
there was no monitoring for 15 hours while the person believed it was on (wall 8 of task #469).
The conversation itself survives a restart (it is resumed); the schedulers do not.

## Decision

- **Checks belong to Yulius.** `superagent_check_set {name, every_minutes, prompt}` (5 minutes to
  a day, a prompt of at most 2 KiB, at most 10 per Superagent), `superagent_checks` and
  `superagent_check_delete` keep a Superagent's standing jobs in `superagent-checks.json` beside
  the database (owner-only, written whole by one writer at a time), read back at a start before
  the server takes calls (a check out of bounds is dropped, a file that cannot be read kept as
  `.bad`); audited without the prompt.
- **Typed when no turn is open.** When a check is due and no turn of its Superagent's running
  process is open (and no draft is in its prompt box, no keystroke came in the last minute),
  Yulius types its prompt into the session as one paste labelled `Yulius check "<name>"`, then
  Enter, and counts the next interval from then: a check never piles up behind a busy session.
  Not in the first 20 seconds after the Superagent started (a heuristic: its prompt box is
  usually up by then, and a check swallowed by a slower start comes again at its next
  interval), nor within 30 seconds of the last check typed into it; whether its person holds
  the prompt box is checked again with its terminal held, so no keystroke comes between. A
  check that could not be typed stays due since when it was and is tried again after those 30
  seconds.
- **What holds a check is bounded and said**
  ([SPEC-688](../../.ai/specs/SPEC-688-no-needs-you-for-an-armed-pull-request-h.md), after a
  check set on 2026-12-01 never ran while its session was idle, and an older one had been due
  for days). The first form of the rule above waited for an idle conversation and for no
  pending restart:
  - Only records the running process wrote open a turn or count as background work. The
    conversation is read from its start, and a turn that was cut with an earlier process has
    no closing record: Claude Code 2.1.333 writes none when it resumes. One exception: a
    process started to redo the turn a usage limit cut (SPEC-074 SUP-004) is in that turn
    from its start, until a record of its own closes it; the shell's record keeps that it was
    started so, for a Yulius that adopts it. The closing record Claude Code writes after the
    limit's does not close that turn for it: a step back that failed leaves both, and Claude
    Code redoes the turn all the same.
  - Background work (a Monitor, an agent, a workflow) does not hold a check: typing a prompt
    cuts none of it. For the restart for new tools it still counts, an agent or workflow at
    most an hour without a word of its end.
  - A restart for new tools that waits or cannot start (no subscription to start on) does not
    hold a check; it is only not begun within 30 seconds of a check typed.
  - `superagent_checks` says for a due check since when and what it waits for, and counts the
    runs it missed. A check overdue by more than its interval tells its person once; not at
    the first tick of a Yulius that just started, when a check its downtime made overdue is
    about to be typed.
  - The watch gives a terminal that something else writes to five seconds, and the check's
    own paste and Enter five: it also sees the session's usage limits and restarts it, and
    must not stand still. A terminal in which a write was cut is let go of, as after a resize
    it did not take (SPEC-623): the write may have stopped inside a frame, so the shell
    connects to its host anew. That reconnect is none of the three a shell has in its life
    for a lost connection: a terminal that takes no input is let go of at every try, and the
    fourth would end the Superagent.
  - Every minute, a running Superagent whose watch ended gets a new one.
- **Started when not running.** Every minute, the Superagent of a due check that is not running
  (after a reboot, after its person ended it, or before its panel was ever opened) is started as
  opening its panel would, with its person's rights at that moment (an access lost or a disabled
  person starts nothing). A start that fails is tried again after 2, 4, … up to 60 minutes; the
  checks of a person or a sandbox that is gone are deleted.
- **The instructions send standing jobs there**, never to a timer or loop of the Superagent's own.

## Alternatives

- **Automations.** They create tasks: a task per check reopens the board and costs a session
  per run, where the person asked their Superagent to watch.
- **Recreating the Superagent's crons after a restart.** Yulius cannot read or replay Claude
  Code's in-process schedulers, and a reboot would still lose them.
- **Delivering a check as a notification to the person.** The job is the Superagent's to do;
  the person asked it to watch, not to be reminded.

## Consequences

- "Keep monitoring the deploy" survives updates, usage limits and reboots.
- A due check can start a Superagent and use a subscription's capacity; at most 10 checks of at
  least 5 minutes bound it.
