---
yulius-task: 7faec099-b265-4725-ad5e-8751df9f8c56
status: in-progress
---

# SPEC-687: Parked-list slow-head tests wait on the deadline, not the wall clock

Fixes #1591.

## Goal

The two `classify_a_green_head_while_the_first_is_slow` tests of `agent_hooks` pass on a host
whose CPUs are shared with other builds, and still fail when the parked list's deadline sharing,
row order or Needs you classification regress. A broken fixture still ends within a bound.

## Context

- Symptom (#1591, task #569): with nextest's default 43 test threads beside two cargo-mutants
  builds, `parked_list_and_home_…` and `parked_list_home_and_mcp_…` returned the healthy task as
  waiting. Three `parking::candidate` tests timed out too; their waits became event waits in
  #1737, #1742 and #1747 (d26b42876, 90ec692d2, b33736862).
- Root cause: the parked list gives its reads a real-time budget (`parked_pr_read_ms`,
  `crates/yulius-app/src/sandboxes.rs` `parked_pr_deadline`, `fair_batches`; the Needs you MCP
  list's own batches in `coordination.rs` `list_briefs`), and every read ends with
  `tokio::time::timeout_at` on the unpaused tokio clock. Each test holds the slow PR's checks read
  forever, so its batch lasts until its share of the budget really passes (5 s of 10 s; 3 s of
  3 s), and the healthy reads of the same batch, and the next batch, must finish inside their
  wall-clock share. A starved runtime finishes them late: they are cut off and the healthy task
  reads as waiting. The tests missed it because they only ran on unloaded CPUs, where the reads
  take milliseconds.
- A paused tokio clock does not help: the store answers from its own thread over a oneshot
  (`yulius-store` `call`), so a current-thread runtime looks idle while a read waits on SQLite and
  auto-advances to the deadline, cutting the healthy reads off at once.
- What else the cause could touch: every other test that times parked reads in real time
  (`parked_lists_share_one_budget_for_unreadable_pr_heads`, 750 ms;
  `parked_needs_you_list_gives_two_stalled_rows_the_whole_remaining_window`) keeps the real clock
  on purpose: they prove the bound in real time and do not hold healthy reads to a share.

## Requirements

- **PLD-001 One read clock.** The parked reads take their monotonic time from the injected
  `Clock` port: `Clock::read_instant` (now) and `Clock::read_deadline` (a future that ends at a
  deadline). Their defaults are tokio's `Instant::now` and `sleep_until`, so production behavior
  is unchanged. Every parked budget site uses it: `status_deadline`, `fair_batches`,
  `list_briefs`' batch shares, the read's own timeout, the follow-up discovery's lookups and a
  parked detail's conflict check. A read whose future is ready is not cut off by a deadline that
  passed meanwhile (the future is polled first, as `timeout_at` does).
- **PLD-002 A held read clock for tests.** The test harness can build an app whose read clock
  stands still (`HarnessOptions::read_clock`, `support::HeldReadClock`). It counts the read
  deadlines still pending; `pass_when_waiting(n)` waits until only `n` of them remain, then moves
  the clock to the earliest. `elapsed()` says how far it moved.
- **PLD-003 The slow-head tests on the held clock.** Both tests run each list that reads the held
  PR through `past_the_held_read`: once the held read began (the fake GitHub's `checks_entered`)
  and `pass_when_waiting(1)` sees it is the only read still waiting, its deadline passes, never
  before. A healthy read alone in an earlier batch (the Needs you page of one) is thus not taken
  for the held one. The later manual consume of that signal goes: the helper consumed it. They keep their assertions (row order, Needs you, `needs_attention`, the
  MCP pages) and also assert the first list's held read was cut off exactly at its batch's share
  (half of 10 s; all of 3 s). Each such list has a real-time bound of 30 s, so a fixture whose
  healthy read never ends fails with a message instead of hanging.

## Plan

- [x] Reproduce the failures under CPU contention at 43 test threads
- [x] Parked reads measure their budget on the injected clock's read time
- [x] The harness offers a held read clock a test moves past a held read's deadline
- [x] Both slow-head tests cut the held read off on the held clock
- [ ] The stall check-in test waits for the diagnosis turn to close
- [ ] The compound done-rule test is stable under load
- [ ] Loaded runs pass and a broken fixture ends at its bound
- [ ] Independent review approved

## Acceptance criteria

- Under 4 CPUs shared with busy loops and 43 test threads, the two tests failed on dev before the
  change and pass in the same rounds after it.
- Breaking the deadline sharing (the first batch takes the whole budget) fails both tests; a
  healthy read that never ends fails within the 30 s bound.
- `parked_lists_share_one_budget_for_unreadable_pr_heads` still proves the 750 ms real-time bound.
- The whole `yulius::main` agent_hooks file and the parking tests pass.

## Test plan

- Loaded reproduction: `target/t671/repro.sh` (busy loops pinned with the tests to CPUs 64-67,
  `--test-threads 43`, `agent_hooks::parked*` and `parking::candidate::*`), five rounds before
  and after.
- Mutations by hand: `fair_batches` giving the first batch the whole remaining time; the held
  clock passing before the healthy reads finished; a healthy head held forever.
- `scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main) & test(/^agent_hooks::/)'`
  and the yulius-app unit tests of `fair_batches`.

## Decisions

- **The deadline's clock is injected, not the tokio clock paused.** Pausing tokio advances time
  whenever the runtime waits on the store's thread (above). Rejected too: a test-only gate that
  delays a read's timeout until the test opens it, because the batch shares would still be
  computed from real time, so a starved run would still change them and a broken share would go
  unnoticed. The `Clock` port already injects the wall clock; two default methods keep every
  existing clock and production wiring unchanged.
- **The held clock passes the earliest pending deadline once `n` remain**, instead of the test
  advancing by a computed amount: the test decides when (the healthy reads are done), the code
  under test decides where, and `elapsed()` then asserts the share.
- **`parking::candidate`**: fixed only if the loaded rounds reproduce a failure (task brief).
