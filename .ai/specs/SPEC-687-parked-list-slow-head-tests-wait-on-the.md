---
yulius-task: 7faec099-b265-4725-ad5e-8751df9f8c56
status: done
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
- Watcher tests reproduced under load (8 CPUs, 32 busy loops, 43 test threads):
  `a_later_stall_reports_the_singleton_status_without_retyping_its_diagnosis` (6 of 9 rounds)
  waited for the diagnosis's echo on screen and the task reading Waiting. Waiting was the
  activity from before the diagnosis: the fake agent echoes before the session watcher reads
  that turn, and the reattached agent's hooks name the first (stopped) server, so once the
  watcher reads the answer the owner reads Working for good (as `candidate.rs` already notes
  for a sibling test). Probed: unloaded, the stall pass ran before the watcher read the turn and
  passed by being early; loaded, the watcher read it first, the pass met the turn beginning
  ("no longer due") and every later pass met an owner still Working, with no hook arriving. `a_compound_done_rule_rechecks_its_first_owner_after_reading_the_second`
  (1 of 9) checked the rule while the owner's turn for the watch's news still ran.
  `a_replacement_merge_is_refused_while_the_reader_settles_a_close` (1 of 9) failed in the shared
  `with_idle_candidate` cleanup: it read the status, then stopped a task whose released close
  came to rest in between ("task is closed").
- What else the cause could touch: every other test that times parked reads in real time
  (`parked_lists_share_one_budget_for_unreadable_pr_heads`, 750 ms;
  `parked_needs_you_list_gives_two_stalled_rows_the_whole_remaining_window`) keeps the real clock
  on purpose: they prove the bound in real time. The second also verifies healthy rows in two
  earlier real-time windows, so like the first it can still fail when the runtime is starved
  far enough (see Evidence).

## Requirements

- **PLD-001 One read clock.** The parked reads take their monotonic time from the injected
  `Clock` port: `Clock::read_instant` (now) and `Clock::read_deadline` (a future that ends at a
  deadline). Their defaults are tokio's `Instant::now` and `sleep_until`, so production behavior
  is unchanged. Every parked budget site uses it: `status_deadline`, `fair_batches`,
  `list_briefs`' batch shares, the read's own timeout, the follow-up discovery's lookups and a
  parked detail's conflict check. A read whose future is ready is not cut off by a deadline that
  passed meanwhile (the future is polled first, as `timeout_at` does), and the deadline is polled
  outside the task's cooperative budget, so a read that spends it still ends at its deadline.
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

- **PLD-004 The watcher tests wait for what they assume.** The stall test is SPEC-684's (task
  #668, merged into dev meanwhile, same cause: it holds the session watcher at
  `race::Point::UserTurnRead`); this change keeps dev's version. The compound rule test holds
  the session watcher at `UserTurnRead` for the owner's news turn until the rule is decided (the
  owner would otherwise read Working for good, as above). The replacement-merge test waits for
  the close it released to settle before the shared cleanup looks at the task.

## Plan

- [x] Reproduce the failures under CPU contention at 43 test threads
- [x] Parked reads measure their budget on the injected clock's read time
- [x] The harness offers a held read clock a test moves past a held read's deadline
- [x] Both slow-head tests cut the held read off on the held clock
- [x] The stall check-in test waits for the diagnosis turn to close (dev's SPEC-684 kept)
- [x] The compound done-rule test is stable under load
- [x] Loaded runs pass and a broken fixture ends at its bound
- [x] Independent review approved (round 1 at `cc976ed40`; #1865 merged as `4f916c0a8`)
- [x] Follow-up: the park helper names a cut pass only when a park pass began
- [x] Follow-up: the chained-successor test holds the watcher for the owner's news turn
- [x] Follow-up review approved

## Acceptance criteria

- Under 4 CPUs shared with busy loops and 43 test threads, the two tests failed on dev before the
  change and pass in the same rounds after it.
- Breaking the deadline sharing (the first batch takes the whole budget) fails both tests; a
  healthy read that never ends fails within the 30 s bound.
- `parked_lists_share_one_budget_for_unreadable_pr_heads` still proves the 750 ms real-time bound.
- The three watcher tests pass in the same loaded rounds.
- The whole `yulius::main` agent_hooks file and the parking tests pass.

## Test plan

- Loaded reproduction (scripts in the ignored `target/t671/`): A) `agent_hooks::parked*` pinned
  with 64 busy loops to one CPU, B) those and `parking::candidate::*` with 32 loops on 8 CPUs,
  `--test-threads 43`, built unpinned first; rounds before and after.
- Mutations by hand: `fair_batches` giving the first batch the whole remaining time; the held
  clock passing before the healthy reads finished; a healthy head held forever.
- `scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main) & test(/^agent_hooks::/)'`
  and the yulius-app unit tests of `read_within` and `fair_batches` (`sandboxes::overview_tests`).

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

## Evidence

All runs on this sandbox (128 CPUs), `--test-threads 43`, busy loops pinned with the tests by
`taskset`, the test binary built unpinned first.

- Before, dev `e61c2eb7e`: A) `agent_hooks::parked*` on 1 CPU with 64 loops:
  `parked_list_and_home_classify_a_green_head_while_the_first_is_slow` failed 3 of 3 at
  `agent_hooks.rs:6288` (`left: Some(true)`, `right: Some(false)`: the healthy task read Needs
  you). Loads of 16, 6 or 3 CPUs with loops passed. B) `agent_hooks::parked*` and
  `parking::candidate::*` on 8 CPUs with 32 loops, 9 rounds: the stall test failed 6, the
  compound rule test 1 (`left != right`, peer `Chained`), the replacement-merge test 1
  (`stopping the task: task is closed`).
- Test-first: the slow-head tests on the held clock failed at their 30 s bound before the parked
  reads used it (`the held PR's read was not the only parked read waiting within 30 s`), passed
  after (about 1 s each instead of 10.8 s and 12.4 s).
- Mutations: `fair_batches` giving the first batch the whole remaining time → the first test fails
  (`left: 10s`, `right: 5s`); `list_briefs` share zero → the MCP test fails at its 30 s bound; all
  heads held (`hold_checks()`, a broken fixture) → fails at the 30 s bound. The compound test
  without the hold, waiting for the owner to read Working first (what load did) → fails with the
  loaded run's `left != right`.
- After, merged head: A 3 of 3 rounds passed, B 5 of 5 (94 of 94 tests each); before the dev
  merge, B 6 of 6 with this branch's own stall fix.
- `scripts/cargo nextest run -p yulius -p yulius-app -E '(binary_id(yulius::main) &
  (test(/^agent_hooks::/) | test(/^parking/))) | package(yulius-app)'`: 1086 passed.
- `scripts/dev quick` passed; `scripts/cargo clippy -p yulius-app -p yulius --all-targets
  --all-features -- -D warnings` clean; `cargo doc -p yulius-app` with `-D warnings` clean.
- `parked_lists_share_one_budget_for_unreadable_pr_heads` (real 750 ms bound) passes unchanged.
- Review round 1 (approve at `cc976ed40`), answered:
  - `read_within` now polls its deadline unconstrained. `a_read_that_spends_its_budget_still_ends_at_its_deadline` failed first (`Err(Elapsed)` at its 10 s outer bound), then passed. Unit tests also cover a ready read with a passed deadline, a pending read ending at its deadline, and the `fair_batches` shares (5 s, then 10 s).
  - `past_the_held_read` returns the list's own result when the list ends first.
  - The MCP test asserts each list's share (3 s each: 6, 9, then 12 s).
  - Its lists that read no held PR now have the same 30 s real bound.
  - The `HeldReadClock` docs now say pending deadlines are counted, not reads, and that the caller bounds `pass_when_waiting`.
  - `a_park_whose_session_has_not_ended_is_reported_as_begun`: the reviewer saw it fail 2 of 15 rounds under load B. Its stopped-task look was given 2 s, which did not fix it (see review round 2).
- Limit: `parked_lists_share_one_budget_for_unreadable_pr_heads` keeps its real-time 4 s bound on purpose (the task brief keeps it as the real-clock check). The reviewer saw it fail 1 of 4 rounds of load A at 64 loops on one CPU, where each thread gets about 1.5% of a CPU, and pass 3 of 3 at 32 loops. A real-time bound cannot hold at any load.
- After the review answers (`90a9e6438`): A 3 of 3 rounds and B 5 of 5 passed; 1090 tests of
  agent_hooks, parking and yulius-app passed; `scripts/dev quick` and clippy clean.
- Review round 2 (request changes at `8192f6ba5`, after #1865 had merged), answered in a follow-up:
  - **Park test.** The 2 s bound did not help: the reviewer saw it fail 1 of 16 rounds, with "a pass was still running at the deadline after 0 pass(es)".
    - Cause: `parked_within` reported any look its deadline cut as a running pass, even one that only read the status.
    - Fix: it now says so only when the cut look was inside a park pass, and the bound is back to 200 ms. The test accepts either "no pass ran" message.
    - Probe: a 300 ms delay per look outside a pass failed with the old helper (that exact message) and passed with the new one.
  - **`a_chained_successor_waits_until_the_live_owners_failure_is_cleared`** (pre-existing, 1 of 16 rounds): same cause as the compound rule test, and the same `UserTurnRead` hold.
    - Probe: waiting for the owner to read Working before the check failed with the loaded run's `left != right`.
  - **Unit test.** The ready-read test repeats its call 64 times; with `biased;` removed it fails.
  - **After the follow-up (`d04d465d3`):** load B passed 8 of 8 rounds; 1090 tests passed.
