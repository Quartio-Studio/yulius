---
yulius-task: b150689e-19c1-4641-9fe3-c22de13444c7
status: in-progress
---

# SPEC-684: A later stall pass reports the stall once, after the diagnosis turn is read

## Goal

`parking::candidate::a_later_stall_reports_the_singleton_status_without_retyping_its_diagnosis`
fails intermittently with `expected bounded stall check-in: []` (#1808, gate run `40fba43c` at
`071c4ce01`; earlier #1606). Find the racing step with a probe, and make the test pass
deterministically.

## Context

- Symptom: after the candidate diagnosis is echoed and the task reads `Waiting`, a `watch_prs`
  pass with `stall_quiet_ms: 0, stall_after_ms: 0` returns no notice.
- `decide` (`crates/yulius-app/src/pr_watch.rs`) types a stall only when `!facts.working`, and
  `refresh_notice_activity` sets `working = runtime.turn_in_progress()`.
- The reattached fake agent writes the turn's user record, prints `ECHO:` and writes the answer
  at once; no prompt or Stop hook reaches Yulius in this fixture. The session watcher
  (`supervisor/watch.rs`) reads the records on its next 1 s round: `Observation::UserTurn` runs
  `start_turn`, awaits store writes (Working, publishing), then `Observation::TurnComplete` runs
  `end_turn` and the task goes back to `Waiting`.
- The test waited for `ECHO:` on the screen and `Activity::Waiting`. Both already hold before the
  watcher reads the turn (the `Waiting` is from the turn before), so the wait can pass while the
  watcher is between `start_turn` and `end_turn`; a stall pass reading activity there sees
  `working = true` and returns `[]`.
- Probe (task #668, 2026-11-29): a test-only `race::Point::UserTurnStarted` reached right after
  `start_turn`, held by the test. With the hold, the old wait passed, the stall pass printed `[]`
  and the test failed at `candidate.rs` with `expected bounded stall check-in: [] (left 0,
  right 1)`, the gate's message, on every run. Task #662's load runs never hit the window
  because the stall pass usually reads activity before the watcher's next round.
- The product is right: a stall check-in is not typed while the agent's turn runs. Only the
  test's wait is wrong. Non-goals: no change to `decide`, `pr_facts` or the session watcher's
  behavior.

## Requirements

- **STL-001** The stall case waits until the diagnosis turn was read and closed: `ECHO:` on the
  screen, then two more transcript rounds begun (`transcript_rounds`, BGW-004: the lines written
  before were read and applied) and the task `Waiting` again.
- **STL-002** The test holds the watcher at `UserTurnStarted` for the diagnosis turn and asserts
  that its wait is not met there, so the race is exercised on every run instead of by load.
- **STL-003** `race::Point::UserTurnStarted` is reached by the session watcher right after a
  prompt's `start_turn`, keyed by the task id; it does nothing without `test-support`.

## Plan

- [x] Reproduce the gate failure with a probe hold after the watcher's `start_turn`
- [ ] Commit the hold point and the held stall test, failing without the fix
- [ ] Make the stall test wait for the diagnosis turn to be read and closed
- [ ] Stress the test beside busy loops and run the whole parking test file
- [ ] Independent review of the change approved

## Acceptance criteria

- The test fails with the old wait and the hold (`[]`), passes with the new wait.
- It passes under `--stress-count` pinned to 4 CPUs beside busy loops.
- All `parking::` tests pass.

## Test plan

- Regression: the stall case of `cold_candidate_case`, held at `UserTurnStarted`.
- `scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main) & test(/^parking::/)'`.
- `--stress-count 30` of the test under `taskset -c 0-3` beside 4 busy loops.

## Decisions

- Fix the test, not the product: suppressing the stall check-in during a running turn is the
  intended behavior (the agent is answering), so typing it anyway would be the regression.
  Rejected: waiting for `turn_closed_ms` (not public, and its source is the agent's record
  clock); a fixed sleep or a longer timeout (does not wait on the condition).
- Keep the hold in the test permanently: the window is a few store writes wide and only load
  opens it, so without the hold the test would not guard its own wait.
