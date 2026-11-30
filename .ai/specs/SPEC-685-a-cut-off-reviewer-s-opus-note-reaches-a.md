---
yulius-task: ef053efa-b95e-48f6-a06d-5b4ef8f7c5d7
status: in-progress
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

- **ONR-001** The Opus note of a cut-off reviewer (REV-007) is typed into the session that ran the
  reviewer although its Stop set the task Waiting with nothing open: it is the answer to work the
  session started itself, as a finished task's awaited staging outcome is (SPEC-631 SWK-001).
- **ONR-002** It is still not typed into a task that is no longer running, needs attention, or
  whose live run is no longer the one the note was decided for; a person's draft or keystroke
  still holds it back as any machine notice.

## Plan

- [x] Write the spec and confirm the cause with a probe
- [x] Reproduce with a probe that holds the note's typing until the Stop is over, test-first
- [x] Type the note past the finished-task check, admitted for its own run
- [x] Stress the test beside busy loops and run the touched binaries
- [ ] Independent review approves

## Acceptance criteria

- **AC-1** With the note's typing held at the new pause point `ReviewerNoteTyping` until the
  Stop hook has set the task Waiting, the note reaches the screen (fails on dev: every try is
  refused).
- **AC-2** `a_cut_off_reviewer_nobody_can_run_is_told_to_go_on_on_opus` passes under
  `--stress-count` beside busy loops.
- **AC-3** With the note held the same way and the task needing attention by then, its next try
  is refused as well (ONR-002).
- **AC-4** The other `review_rounds::` tests and the touched unit tests pass.

## Test plan

`crates/yulius/tests/review_rounds.rs` `real`: a new test runs the existing cut-off scenario with
the note's typing held (`hold_point`) at `ReviewerNoteTyping` until the task is Waiting after the
"carry on" turn, then releases it and waits for the note. A second one sets the task
NeedsAttention before the release and holds the second try, which starts only once the first ended:
the screen has no note then. Run `review_rounds::` in full, then the
original test and the new one with `--stress-count` beside busy loops pinned to 4 CPUs.

## Decisions

- **Let the note through, admitted for its own run** (chosen): the note is typed as
  `Sender::YuliusAwaited` with an admission that the task still runs, does not need attention and
  its live run is the one the note was decided for. It reuses the existing exception to the
  finished-task check rather than adding another sender. Rejected: typing the note inside the Stop
  hook before `clean_stop` (a first try refused for a draft or a starting session would leave the
  retries refused again, and the Stop hook would wait on the typing); widening the test's wait
  (the product gap stays: the session never hears it should go on).

## Evidence

Commands run in this worktree (`PATH=.tools/bin:$PATH`), on 128 CPUs.

- Red (commit `962b57e84`, test before the fix):
  `scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main) & test(/^review_rounds::real::a_cut_off_reviewer/)'`:
  `a_cut_off_reviewers_opus_note_reaches_a_task_the_stop_set_waiting` FAIL after 32.7 s at the
  Opus note's wait, screen `hello`, `ECHO: hello`, `/reviewer-limit yulius-reviewer`,
  `REVIEWER … CUT OFF`, `carry on`, `ECHO: carry on`: the gate's failure of `071c4ce01`. The
  late step is the note's typing; it is not skipped but refused at every try once `clean_stop`
  set the task Waiting. Again with the final test and `review.rs` of `962b57e84`:
  `--stress-count 3`: 3/3 failed.
- Green: `review_rounds::` 44 passed. Mutation: the admission without its NeedsAttention clause
  fails `a_cut_off_reviewers_opus_note_waits_while_its_task_needs_attention` (typed on the first
  try).
- Stress (AC-2): 4 busy loops `taskset -c 0-3`, and
  `taskset -c 0-3 scripts/cargo nextest run -p yulius --stress-count 20` over the original test
  and both new ones: 20/20 iterations passed (255 s).
- `scripts/dev quick` passed; `scripts/cargo nextest run -p yulius-app --lib`: 757 passed;
  `scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main)'`: 2,866 passed, 26 skipped;
  `scripts/cargo clippy -p yulius-app -p yulius --all-targets --all-features -- -D warnings`:
  clean.
- Security scan: disabled for this project in Yulius (not run, not passed).
