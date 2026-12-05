---
yulius-task: 71e2cb8e-7e46-4b18-b9f7-71f5ed904ea2
status: done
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
- [x] PR2: merge-train own-run decisions measured as an app-level table without CI processes
- [x] PR2: the table left out (no seconds saved, more lines); reasons recorded
- [x] PR3: parked candidate cases profiled; their decisions and restart wait lie outside these paths
- [x] Issues #1591 and #1712 checked against dev
- [x] The main test build measured with --timings and reported
- [x] Last PR: the review notes of #1894 and this spec's evidence
- [x] Last PR: review findings answered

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
- Step 2 (§2.2) lands no test change. Measured on the merge train: a table of its five own-run
  tests, with every run ended through the store and no CI process, took 23.0 test-seconds against
  23.8 s for the five end-to-end tests (two runs each, same host, nextest in parallel) and was 45
  lines longer. Git setup (repositories, task worktrees, the candidate's build, about 2.8 s of 4 s
  per case) is the cost, not CI processes or restarts: these tests already call the decisions at
  the app level (`App::merge_armed` on the in-process harness). Under the charter (less code, same
  behaviour) that is a loss, so it was not proposed. Its row for an own run failing during the
  candidate also lacked the hold point of
  `a_member_whose_own_run_fails_during_the_merges_is_not_merged`.
- The parked candidate cases (`parking/candidate.rs`, `with_idle_candidate`): seeding 0.5 s,
  restart 2.0 s, check 0.2 s. The restart waits for two rounds of the reattached session's
  transcript watcher, which sleeps `WATCH_INTERVAL_MS` (1 s) on tokio's real clock in
  `crates/yulius-app/src/supervisor/watch.rs`. The notice decisions themselves are in
  `crates/yulius-app/src/pr_watch.rs`. Both files are outside this task's paths; routing that sleep
  through `Clock::sleep_until` is the next lever, and it affects every live-session test.
- Tokio's paused clock is not used for the harness tests: `SqliteStore::call` awaits its database
  thread on a oneshot, so a paused runtime auto-advances to the next timer during a query (a
  `timeout` or `eventually` would fire mid-query). That fix belongs to `crates/yulius-store`.

## Evidence

- PR1 merged into `dev` as #1894 (8c429ec5a) on green Yulius CI (run b5c20966, merge train run
  59fd31dd). Product 4 files +14/−15. `a_merge_train_survives_a_restart` 21.1 s → 4.8 s,
  `a_yulius_base_merge_keeps_the_merge_armed` 10.9 s → 2.8 s; with the gap back on
  `tokio::time::sleep` the restart test fails. Clippy `-D warnings` clean, `yulius-app` lib 782
  passed, `yulius::main` 2931 passed.
- Issues #1591 (closed by #1865/#1866) and #1712 (closed by #1782) were already fixed on `dev`:
  the #1712 test waits on its condition with `eventually`, the #1591 tests run on the held timer.
  `parking::a_staging_outcome_reaches_its_task_once` and both
  `agent_hooks::…classify_a_green_head_while_the_first_is_slow` passed 20 of 20 `--stress-count`
  iterations (no added load).
- The `main` test build, 128-CPU host, after touching `crates/yulius/tests/main.rs`, each a full
  recompile of the crate:
  - `scripts/cargo build -p yulius --tests --timings` (its cache session turns incremental
    compilation off): 83.3 s for the one unit (`main`), 9.3 GB peak RSS.
  - `-Z time-passes` (plain cargo, a cold incremental session; 108 s in all): borrow checking
    36.3 s, type checking 29.5 s, coherence 8.0 s, macro expansion 2.5 s (frontend about 79 s,
    73 %); codegen 28.3 s (monomorphization 13.4 s, LLVM IR 12.5 s), LLVM passes 10.9 s beside
    it; link 1.9 s (2 %).
  - A warm `CARGO_INCREMENTAL=1` edit, which reuses the checking of unchanged functions, was not
    measured.
  - The test executable is 593 MB and the product binary 356 MB; the tests are 232,672 lines in
    147 modules.
- For a full recompile the frontend, serial per crate, dominates and the link does not, so a split
  into 3 or 4 binaries by area would shorten that loop roughly in proportion; each extra binary
  links the product again (disk, ADR-0028). No split is made here: it needs a `yulius-testkit`
  crate for `support/` first, a measurement of the warm incremental loop, and a decision on the
  disk.
