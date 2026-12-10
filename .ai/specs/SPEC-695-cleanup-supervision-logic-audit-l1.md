---
yulius-task: 1d783d89-6780-4ccb-b0ee-08411f5e8dae
status: done
---

# SPEC-695: Cleanup: supervision logic (audit L1)

## Goal

Carry out the logic findings of the November 2026 audit of the task supervision core (L1): F6,
F7 and the unreachable arms, F2, F9, F10, F11, F12, F13, and the move of `hook_stop`'s generic
part into one supervisor `turn_boundary`. Less code doing the same thing; behaviour unchanged.

## Context

- The owner's cleanup charter makes this a chore and asks for no spec. Yulius holds code edits
  and delivery until a task has one, so this file is the task's plan record only (as SPEC-666).
- The audit's line numbers predate the split of `supervisor.rs` into `supervisor/` (SPEC-666);
  each place is found by name.
- The task's paths: `crates/yulius-app/src/supervisor.rs`, `supervisor/**`, `hooks.rs`,
  `task_questions.rs`, `task_message.rs`, `tasks.rs`, `lifecycle.rs`, `recovery.rs`. A finding's
  part that needs another product file is left and named under "Not done" in its pull request.
- Not done here by the request: F3 (task "Harness seam"), F4 (later, changes behaviour), F8
  (done by #656).

## Requirements

- CLN-001: behaviour stays the same. A simplification that would change it is not made and is
  reported.
- CLN-002: no new abstraction unless it replaces at least two existing copies.
- CLN-003: one pull request per step of the request, each from fresh `origin/dev`.
- CLN-004: tests of deleted code are deleted; no other assertion is weakened or deleted.
- CLN-005: comments that describe moved or removed code are updated in the same pull request.

## Plan

- [x] PR1: dead legacy goal-run recovery branch and its test removed (F6)
- [x] PR1: hypothetical ServerLost fallbacks dropped; status predicate copies in tasks.rs use domain helpers (F6, F7)
- [x] PR1: touched test binaries green and independent review approved
- [x] PR2: mark_lost/finalize_attempt divergences pinned by tests
- [x] PR2: one settle dispatch and one unheld-run end for both run-end recorders (F2)
- [x] PR2: start/resume/switch set-up duplicates folded (F9)
- [x] PR2: touched test binaries green and independent review approved
- [x] PR3: task creation pass-throughs and prompt check folded (F10)
- [x] PR3: independent review approved
- [x] PR4: needs-you notice built by one helper, unreachable wait reasons cut (F11)
- [x] PR4: independent review approved
- [x] PR5: one bracketed-paste helper, one resume and one logged audit for delivery (F12)
- [x] PR5: independent review approved
- [x] PR6a: ID and review-history comments stripped in supervisor/** (F13)
- [x] PR6a: independent review approved
- [x] PR6b: ID and review-history comments stripped in supervisor.rs, hooks.rs and the other files (F13)
- [x] PR6b: independent review approved
- [x] PR7: hook_stop generic part moved into one turn_boundary, or reported why not

## Acceptance criteria

- Each pull request removes product lines (or, for F2's pinning tests, adds only tests), and its
  description gives the audit finding, `git diff --shortstat origin/dev` for product and tests,
  "behaviour unchanged" and what was run.
- The whole test binaries a pull request touches pass on its head; Yulius CI is green on it.

## Test plan

Existing tests stay unchanged and pass. F2 first adds tests that pin how `mark_lost` and
`finalize_attempt` differ today; they pass before and, unchanged, after the change.

## Decisions

- F6's goal-run branch in `reconcile_lost` ("a goal run an older server started") is dead:
  `opening-pending` is written only for a typed first message, which the launch makes only for a
  prompt-mode Claude Code task, and a task's mode never changes. It goes with its test.
- F6's metrics recount (`metrics_recount.rs`, `background.rs`) and F7's domain helpers, the
  unreachable arms of `AttentionFacts::group` and the store's repeated status SQL are outside
  this task's paths: not done here.
- F2 keeps two recorders. `mark_lost` and `finalize_attempt` differ on purpose: a loss honours a
  close or stop only once the run's reader took it, takes a switch timeout's intent as its reason,
  never reads the exit, metrics or Claude Code's version move, and clears the run slot without
  checking its attempt; the exit recorder does each of these the other way. One recorder would
  branch on almost every step and move race points (`LossRecorded`, `RunEndTaken`). What both do
  the same is shared: the settle dispatch (`settle_run_end`), the end of an unheld run with its
  loss reason (`end_unheld_run`, also for `reconcile_lost`) and the rest after a restart
  (`rest_as_server_lost`). The settle divergences are pinned by existing tests, each checked by
  mutating it (see Evidence); the run-slot clear is not pinned and is issue #1901.
- F12's `deliver_prompt(task, prompt)` is not built: a message types through `type_task_message`
  (sender, draft) and an answer through `type_into_session`, a parked message also ends the open
  request, and the two race points sit at different moments. What the two do alike is shared
  instead: the resume-or-conflict (`resume_with`), the logged audit (`audit_sent`) and the paste
  wrapper (`bracketed`, `unbracketed`). The wrappers in files outside the paths and the parked
  halves in `lifecycle.rs` (other error text) and `terminal.rs` stay.
- F13 is two pull requests: stripping the IDs and rewrapping the paragraphs they sat in changes
  about 2,770 comment lines, above the charter's 1,500 per pull request. PR6a takes `supervisor/**`,
  PR6b `supervisor.rs`, `hooks.rs` and the other files, and what PR6a's review found left in
  `supervisor/**`. Spec and requirement IDs, issue numbers, dated feedback marks (`F 2026-10-10`),
  a spec's own `ADR-NN` and review-round notes go; `docs/decisions` references (`ADR-0115`) stay,
  as they name a kept decision record rather than a task's history.
- Step 7 (`hook_stop`'s generic part as one supervisor `turn_boundary(task, gate)`) is not done:
  it would not stay behaviour-identical. A goal-mode task's gate (`stop_gate`) is worked out after
  the rotation probes, which await the transcript read; a prompt-mode task's gate before them.
  Acting on the decision (a switch spawned, a reviewer or version move, a pause) needs the gate's
  continuation and runs under `steps_lock`, taken after the probes, with the task read again. One
  function given the gate would move `stop_gate` against those reads for one of the two modes. No
  pull request; the request says to stop and report in that case.
- Since `reconcile_lost` ends an unheld run through `end_unheld_run`, its terminate branch passes
  the `LostRunTermination` race point too; race points do nothing outside tests.

## Evidence

- PR1 (#1889, merged into dev at 0293a397c, CI run ba0f9808): `scripts/cargo clippy -p yulius-app
  -p yulius --all-targets -- -D warnings` clean; `nextest -p yulius-app --lib` 782 passed;
  `nextest -p yulius --test main` 2930 passed, 26 skipped.
- PR2 pins, on 0293a397c with `end.rs` mutated by hand (21 selected tests, baseline 21 passed):
  M1 `mark_lost` honours a live Close/Cancel → `parking::host_loss_before_the_reader_takes_close_keeps_the_loss_outcome`,
  `…_takes_cancel_keeps_the_loss_outcome`, `host_loss_with_a_newer_cancel_uses_the_live_intent_slot` fail;
  M2 it ignores a live Park → `parking::a_session_deaf_to_the_park_is_parked_by_the_escalation` fails;
  M3 it does not take the loss as the switch's → `task_done::a_switch_whose_old_run_had_to_be_killed_starts_no_new_run`,
  `task_done::a_run_its_switch_gave_up_is_that_switchs_loss_whoever_sees_it_first` fail;
  M4 `finalize_attempt` settles a switch timeout's exit as a crash →
  `task_done::a_run_that_exits_as_its_switch_gives_it_up_rests_the_task` fails.
- PR2 after the change: the same 21 tests pass unchanged; clippy clean; `nextest -p yulius-app
  --lib` 782 passed; `nextest -p yulius --test main` 2930 passed, 26 skipped.
- PR2 (#1899) merged into dev at b84c74be7 (merge train #1900, #1899; own CI run at a55b3a3 passed).
- PR3: clippy clean; `nextest -p yulius-app --lib` 782 passed; `nextest -p yulius --test main` 2930
  passed, 26 skipped.
- PR3 (#1906) merged into dev at 36c492f29 (merge train #1907, #1906).
- PR4: clippy clean; `nextest -p yulius-app --lib` 782 passed; `nextest -p yulius --test main` 2930
  passed, 26 skipped.
- PR4 (#1911) merged into dev at 30de3604a (merge train #1911).
- PR5: clippy clean; `nextest -p yulius-app --lib` 782 passed (783 at the reviewed head after a dev
  merge, the reviewer's run); `nextest -p yulius --test main` 2930 passed, 26 skipped.
- PR5 (#1915) merged into dev at eecb2b1e8 (merge train #1915, #1916).
- PR6a: a lexer that drops comments and keeps literals exact finds every changed file identical to
  `origin/dev` (it flags a changed string literal and a changed code line); clippy and `cargo doc`
  clean; `nextest -p yulius-app --lib` 783 passed; `nextest -p yulius --test main` 2930 passed, 26
  skipped.
- PR6a (#1921) merged into dev at 06d415622 (merge train #1921).
- PR6b: the same comment-only lexer check passes for all 12 files; no edited line over 100 columns;
  clippy clean; `nextest -p yulius-app --lib` 783 passed; `nextest -p yulius --test main` 2930
  passed, 26 skipped.
- PR6b: the PR6b review's minors (five IDs of other shapes, `R-06`, `U-08`, `AC-DSC-3`; one
  rephrase that said the opposite of SPEC-528) fixed after the approval, comment-only by the same
  lexer check.
