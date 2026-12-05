---
yulius-task: 71e2cb8e-7e46-4b18-b9f7-71f5ed904ea2
status: in-progress
---

# SPEC-697: Cleanup: tests phase 2 (audit L8 §2.1, §2.2)

## Goal

Carry out §2.1 and §2.2 of the November 2026 test-suite audit (L8) for the merge train and the
parked candidate owner, check issues #1591 and #1712, and measure the `main` test build before
any binary split. Same behaviour, same coverage, fewer real seconds. One pull request per step,
each delivered before the next starts.

## Context

- The owner's cleanup charter and the audit report are task attachments outside the repository
  (`audit-2026-11-25/CHARTER.md`, `L8-tests.md`). The charter treats this work as a chore with no
  spec. This file exists only because Yulius runs no CI for a task without a registered spec. It
  records the plan and the evidence, nothing else.
- Phase 1 (#657, SPEC-673) added the shared fixtures. #671 (SPEC-687) gave the parked reads a
  timer on the `Clock` port that a test holds.
- Paths: `crates/yulius/tests/**`, `crates/yulius-app/src/parking.rs`,
  `crates/yulius-app/src/merge_train.rs`, and the timer seam on the `Clock` port.

## Requirements

- CLN-001: Behaviour stays the same. Every decision case stays covered, at the app level or end to
  end; one end-to-end test stays per path.
- CLN-002: Each step is its own pull request into `dev`, delivered before the next starts.
- CLN-003: The whole test binary of every touched crate passes before review.

## Plan

- [x] PR1: the Clock port's one timer (instant, sleep_until) replaces the parked-read pair
- [x] PR1: the merge train's head-poll gap waits on that timer; the stale-read train tests pass it
- [x] PR1: review findings answered
- [ ] PR2: merge-train own-run decisions as an app-level table without CI processes
- [ ] PR2: end-to-end merge-train tests cut to one per path
- [ ] PR2: review findings answered
- [ ] PR3: parked candidate decisions moved where their code is in these paths
- [ ] PR3: review findings answered
- [ ] Issues #1591 and #1712 checked against dev
- [ ] The main test build measured with --timings and reported

## Acceptance criteria

- Each step is merged into `dev` on green Yulius CI, or named under "Not done" in the closing
  summary with the reason.

## Test plan

- Per pull request: clippy with `-D warnings`, the whole `yulius::main` binary, the `yulius-app`
  lib tests when `yulius-app` changes, and `scripts/dev quick`; test-seconds of the touched files
  before and after.

## Decisions

- A spec is written despite the charter's "no spec": without one, Yulius starts no CI run and
  nothing can merge. It holds only this plan and its evidence.
