---
yulius-task: 1d783d89-6780-4ccb-b0ee-08411f5e8dae
status: in-progress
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

- [ ] PR1: dead legacy goal-run recovery branch and its test removed (F6)
- [ ] PR1: hypothetical ServerLost fallbacks dropped; status predicate copies in tasks.rs use domain helpers (F6, F7)
- [ ] PR1: touched test binaries green and independent review approved
- [ ] PR2: mark_lost/finalize_attempt divergences pinned by tests
- [ ] PR2: one end-of-run recorder and one loss dispatch (F2)
- [ ] PR2: start/resume/switch set-up duplicates folded (F9)
- [ ] PR2: touched test binaries green and independent review approved
- [ ] PR3: task creation pass-throughs and prompt check folded (F10)
- [ ] PR3: independent review approved
- [ ] PR4: needs-you notice built by one helper, unreachable wait reasons cut (F11)
- [ ] PR4: independent review approved
- [ ] PR5: one deliver-prompt path and one bracketed-paste helper (F12)
- [ ] PR5: independent review approved
- [ ] PR6: ID and review-history comments stripped (F13)
- [ ] PR6: independent review approved
- [ ] PR7: hook_stop generic part moved into one turn_boundary, or reported why not
- [ ] PR7: independent review approved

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
