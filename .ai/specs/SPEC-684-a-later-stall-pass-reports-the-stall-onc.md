---
yulius-task: b150689e-19c1-4641-9fe3-c22de13444c7
status: done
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
- Two checks read the agent as working and suppress the stall: `decide`
  (`crates/yulius-app/src/pr_watch.rs`) needs `!facts.working`, which `refresh_notice_activity`
  sets from `runtime.turn_in_progress()`; and the notice's admission rereads the task through
  `armed_notice_recipient`, whose `working` is the stored activity `Working`.
- The test restarts the server between seeding and the check (`restore_owner`), and the restored
  app listens on a new port (`Live::start(data, 0, …)`). The reattached fake agent's hooks still
  address the first server, so no prompt or Stop hook reaches the restored app. The agent writes
  the diagnosis turn's user record, prints `ECHO:` and writes the turn's end at once. The session
  watcher (`supervisor/watch.rs`) reads them on its next 1 s round: `Observation::UserTurn` runs
  `start_turn` and writes `Working`; `Observation::TurnComplete` runs `end_turn`. With no hook
  seen, nothing settles the task back to `Waiting`: it stays `Working` for good.
- So the stall pass could only report while the watcher had not applied the diagnosis turn yet.
  The test waited for `ECHO:` and `Waiting`; that `Waiting` was always the one from before the
  diagnosis turn. A pass that raced the watcher's round returned `[]`.
- Probes (task #668, 2026-11-29):
  - A test-only race point held right after `start_turn`: the old wait passed and the stall pass
    returned `[]` with `expected bounded stall check-in: [] (left 0, right 1)`, the gate's
    message, on every run (`decide` saw `working = true`).
  - Waiting instead until the turn was read and closed (two more transcript rounds after the
    echo, `!turn_in_progress()`): `decide` chose the stall (`working=false`), but the admission
    saw `recipient_working=true` and refused it (`Conflict("the notification is no longer
    due")`); the task's status stayed `(Running, Working)` for 30 s.
  - Task #662's load runs never hit the window because the stall pass usually finishes before
    the watcher's next round.
- The product is right: a stall check-in is not typed while the agent's turn runs or the task
  reads Working. Non-goals: no change to `decide`, `pr_facts`, the session watcher, or the
  restart fixture's port (all `ColdCandidate` cases share it).

## Requirements

- **STL-001** The stall case runs its stall pass while the agent is idle by both checks: it holds
  the session watcher at the existing `race::Point::UserTurnRead` for the diagnosis turn (its
  prompt read, nothing of the turn applied), waits for the agent's `ECHO:` of the diagnosis,
  runs the stall pass, then releases the watcher. The order is fixed by the hold, not by load.
- **STL-002** The case still asserts exactly one stall notice naming the candidate, without the
  diagnosis' failing job or duration.
- **STL-003** No product code changes; the other `ColdCandidate` cases are unchanged.

## Plan

- [x] Reproduce the gate failure with a probe hold after the watcher's `start_turn`
- [x] Commit the hold point and the held stall test, failing without the fix
- [x] Run the stall pass while the watcher holds the diagnosis turn unapplied
- [x] Stress the test beside busy loops and run the whole test binary
- [x] Evidence recorded and the change handed to independent review

## Acceptance criteria

- With the watcher held after `start_turn` the old test fails with the gate's message (probe,
  first commit); with the final test it passes.
- It passes under `--stress-count 30` pinned to 4 CPUs beside 4 busy loops.
- All `parking::` tests and the whole `yulius::main` binary pass.

## Test plan

- Regression: the stall case of `cold_candidate_case`
  (`parking::candidate::a_later_stall_reports_the_singleton_status_without_retyping_its_diagnosis`).
- `scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main) & test(/^parking::/)'`, then
  the whole `yulius::main` binary.
- `--stress-count 30` of the test under `taskset -c 0-3` beside 4 busy loops.

## Decisions

- Fix the test, not the product: suppressing a stall check-in while the agent's turn runs, or
  while the task reads Working, is the intended behavior; typing it anyway would be the
  regression.
- Pin the pass before the watcher applies the diagnosis turn, the state every passing run of
  this test already had. Rejected: waiting until the turn is read and closed (the task never
  leaves Working in this fixture, so the admission refuses the stall; shown by probe); restarting
  the fixture on the first server's port so the Stop hook settles the turn (changes every
  `ColdCandidate` case and can collide with another test's ephemeral port); a sleep or a longer
  timeout (does not decide the order).
- The probe's race point after `start_turn` (first commit) is removed again: the final test does
  not need it, and an unused point is dead code.

## Evidence

- Probe, held after `start_turn` with the old wait (commit `b9ddab7aa`):
  `scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main) & test(=parking::candidate::a_later_stall_reports_the_singleton_status_without_retyping_its_diagnosis)'`
  failed with `the wait passed while the watcher holds the diagnosis turn open`; with that hold
  and no extra assertion the stall pass returned `[]` and the test failed with
  `expected bounded stall check-in: []` (`left: 0, right: 1`), the gate's message.
- Probe, waiting until the turn was read and closed: `decide` printed `working=false` and chose
  the stall; the admission printed `recipient_working=true` and the typing was refused with
  `Conflict("the notification is no longer due")`; `status_of` stayed `(Running, Working)` for
  30 s, through rounds 3 to 21.
- Final test (`57a050c6f`): passes (3.9 s); `--stress-count 30` under `taskset -c 0-3` beside 4
  busy loops on the same CPUs: `30/30 stress run iterations: 30 passed`.
- `parking::` tests: `173 tests run: 173 passed`. Whole `yulius::main` binary:
  `2864 tests run: 2864 passed (6 slow), 26 skipped`.
- No product code changes, so `docs/changes.md`, the architecture and the product summary are
  unchanged.
