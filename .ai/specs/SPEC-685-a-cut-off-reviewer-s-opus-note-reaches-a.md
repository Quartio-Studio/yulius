---
yulius-task: ef053efa-b95e-48f6-a06d-5b4ef8f7c5d7
status: done
---

# SPEC-685 A cut-off reviewer's Opus note reaches a task the Stop set Waiting

## Goal

When a usage limit cuts off a review round's reviewer and no Claude subscription can run its
model, the session is told to start the review again on Opus 5.5 (SPEC-493 RLM-002, REV-007)
whatever the order of that note's typing and the Stop hook's end of the turn. Issue #1809.

## Context

- Symptom: the integration gate at `071c4ce01` failed
  `review_rounds::real::a_cut_off_reviewer_nobody_can_run_is_told_to_go_on_on_opus`: 30 s after
  "carry on" the screen had no "no Claude subscription can run Fable 5.2 now" note. Intermittent;
  not reproduced by load alone (tasks #651, #662).
- Code path: the Stop hook (`hooks.rs`, the turn boundary) asks `reviewer_move_target`
  (`review.rs`). With nowhere to move it forgets the reviewer and spawns a task that types the
  note as `Sender::Yulius`, up to 12 tries 10 s apart. The Stop hook goes on to `clean_stop`,
  which sets the task Waiting.
- `type_into_session_written` refuses Yulius's own messages unless `accepts_machine_notice`
  holds. Its view `machine_notice_tasks` (migration 0086) sets `needs_goal` for a Waiting task
  with no open step, spec or pull request, and then refuses unless a native goal is unfinished:
  "the task finished its work". A Prompt task with no plan, as in the test, is such a task.
- Root cause: once `clean_stop` has set Waiting, every try is refused, so the note reaches the
  session only when its first try beats `clean_stop`. Under load the spawned task runs later and
  loses. Only the last refusal (after 2 minutes) is logged, so the gate saw nothing.
- Why the tests missed it: the spawned task usually runs before the Stop hook's remaining awaits
  finish; no test held the typing until the Stop was over.

## Requirements

- **ONR-001** The Opus note of a cut-off reviewer (REV-007) is typed into the run whose Stop decided
  it, as any machine notice, and also when the input boundary refuses it only as a task that
  finished its work (`needs_goal`: the Stop left it Waiting with nothing open). Such a note answers
  work the session started itself, as a finished task's awaited staging outcome does (SPEC-631
  SWK-001). [ADR-0346](../../docs/decisions/0346-a-cut-off-reviewer-is-resumed-after-its-session-moves.md)
  records the rule.
- **ONR-002** The note is never typed into any of these:
  - a task that is no longer running;
  - a later run than the one whose Stop decided it;
  - a task that is parked or parking.

  Past the finished-task refusal, it is also not typed into a task that is paused (by its person or
  for an update), holds a prompt, asks a person for something, or is Done, needs attention or was
  merged with nothing open. These tasks get no note, as before. A person's draft or keystroke
  still holds the note back, as it does any machine notice. A task the boundary already accepted
  gets the note as before, an open step's task that needs attention included.

## Plan

- [x] Write the spec and confirm the cause with a probe
- [x] Reproduce with a probe that holds the note's typing until the Stop is over, test-first
- [x] Type the note past the finished-task check, admitted for its own run
- [x] Stress the test beside busy loops and run the touched binaries
- [x] Answer review round 1: only the finished-task refusal is passed, bound to the Stop's run, in ADR-0346

## Acceptance criteria

- **AC-1** With the note's typing held at the new pause point `ReviewerNoteTyping` until the
  Stop hook has set the task Waiting, the note reaches the screen (fails on dev: every try is
  refused).
- **AC-2** `a_cut_off_reviewer_nobody_can_run_is_told_to_go_on_on_opus` passes under
  `--stress-count` beside busy loops.
- **AC-3** With the note held the same way, the task then needing attention, asking a person for
  something, paused by its person, or stopped and continued in a new run, the note's first try is
  refused: its second try starts with no note on the screen (ONR-002).
- **AC-4** The other `review_rounds::` tests and the touched unit tests pass.

## Test plan

These tests are in the `real` module of `crates/yulius/tests/review_rounds.rs`. Each runs the
existing cut-off scenario with the note's typing held (`hold_point`) at `ReviewerNoteTyping` until
the task is Waiting after the "carry on" turn.

- **Held** (AC-1): the test releases the hold and waits for the note.
- **Refused** (AC-3): before the release, the test makes one change:
  - NeedsAttention;
  - a needs-you request;
  - a person's pause;
  - a stop and continue.

  It then holds the second try, which starts only once the first ended, and expects no note on
  the screen.

The test file's helper `a_cut_off_reviewer_held` drives both kinds. Each clause of the admission
is mutated by hand. Run `review_rounds::` in full, then the original test and the new ones with
`--stress-count` beside busy loops pinned to 4 CPUs.

## Decisions

- **Pass only the finished-task refusal, bound to the Stop's run** (chosen). The note is typed as
  `Sender::YuliusAwaited`, with the admission `reviewer_note_due`. It requires:
  - the task still runs;
  - its live run is the Stop's own (`ctx.attempt.id`, passed in by the hook);
  - `accepts_machine_notice` holds, or the task is still a `machine_notice_tasks` row (refused
    only for `needs_goal`) and nothing holds it, with the holds `tell_staging_outcomes` checks.

  It reuses the existing exception to the finished-task check rather than adding another sender.
  [ADR-0346](../../docs/decisions/0346-a-cut-off-reviewer-is-resumed-after-its-session-moves.md)
  is refined in place (review round 1).
- **Rejected:**
  - Typing the note inside the Stop hook before `clean_stop`. A first try refused for a draft or
    a starting session would leave the retries refused again, and the Stop hook would wait on the
    typing.
  - Widening the test's wait. The product gap stays: the session never hears it should go on.
  - Replacing `accepts_machine_notice` with a narrower admission, as round 1's head did. That
    refused a task with an open step that needs attention, which got the note on dev.

## Evidence

Commands run in this worktree (`PATH=.tools/bin:$PATH`), on 128 CPUs.

- **Red** (commit `962b57e84`, the test before the fix):
  `scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main) & test(/^review_rounds::real::a_cut_off_reviewer/)'`.
  - `a_cut_off_reviewers_opus_note_reaches_a_task_the_stop_set_waiting` failed after 32.7 s at the
    Opus note's wait.
  - The screen showed `hello`, `ECHO: hello`, `/reviewer-limit yulius-reviewer`,
    `REVIEWER … CUT OFF`, `carry on`, `ECHO: carry on`: the gate's failure of `071c4ce01`.
  - The late step is the note's typing. It is not skipped: it is refused at every try once
    `clean_stop` set the task Waiting.
  - Again with the test of `abbc9ccf1` and `review.rs` of `962b57e84`, `--stress-count 3`: 3 of 3
    failed.
- **Green** (head `f60eb4c6e`): `review_rounds::` 47 passed.
- **Mutations** (a local script, by hand): each clause of `reviewer_note_due` was replaced, and each
  replacement fails only its own test:

  | Clause replaced | Failing test |
  |---|---|
  | the run check | `..._is_not_typed_into_a_later_run` |
  | the needs-you check | `..._is_not_typed_while_its_task_needs_you` |
  | the pause check | `..._is_not_typed_while_its_person_paused_the_task` |
  | the finished-task exception (`false`) | `..._reaches_a_task_the_stop_set_waiting` |

  The NeedsAttention refusal follows from the view: a task with nothing open is no row there
  unless it is Working or Waiting. Round 1's head showed its test fails when that refusal is
  missing.
- **Not tested end to end:** the update hold (`update_holds_starts`) and a pending prompt hold.
  They are the same calls `tell_staging_outcomes` makes.
- **Stress** (AC-2): 4 busy loops on `taskset -c 0-3`, and
  `taskset -c 0-3 scripts/cargo nextest run -p yulius --stress-count 20` over the original test
  and the six new ones: 20 of 20 iterations passed (259 s).
- **Other checks:**
  - `scripts/cargo nextest run -p yulius-app --lib`: 757 passed.
  - `scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main)'`: 2,869 passed, 26 skipped.
  - `scripts/cargo clippy -p yulius-app -p yulius --all-targets --all-features -- -D warnings`:
    clean.
  - `scripts/dev quick`: passed.
- **Security scan:** disabled for this project in Yulius (not run, not passed).
