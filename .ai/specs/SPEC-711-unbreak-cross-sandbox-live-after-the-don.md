---
yulius-task: b23f2762-72c0-45b4-b5de-5b9f05895348
status: done
---

# SPEC-711: unbreak cross_sandbox_live after the done_when rule

Date: 2026-12-10
Owner: Yulius task #696
Scope authorization: user request: "Since #1943, sandbox_task_create needs done_when, so
cross_sandbox_live::a_prepared_task_of_another_sandbox_is_started_and_messaged_from_a_superagent
times out on dev: add "done_when" to its Create args. Test-only, no spec."

## Goal

The live cross-sandbox test passes on dev again.

## Context

Since #1943 a cross-sandbox `sandbox_task_create` without `done_when` never reaches the person's
panel. The live test in `crates/yulius/tests/cross_sandbox_live.rs` still sent Create without it,
so it waited for a panel request and failed with "timed out waiting for the request on the panel".
#1943 updated the other Create callers (`cross_sandbox.rs`, `scope_overlaps.rs`) but not this file,
and its pull request did not run the `test` job (merge-first: it runs on the merged revision), so
the miss showed only on dev (run `2147fb04`, the one failure among 6779 tests).

## Requirements

- CSL-1: the live test's Create arguments carry a `done_when`, like every other Create caller.

## Plan

- [x] Live cross-sandbox test passes with done_when
- [x] Review findings on the spec answered

## Acceptance criteria

- With fake-agent built, the test passes; no product code changes.

## Test plan

`scripts/cargo build -p fake-agent`, then
`scripts/cargo nextest run -p yulius -E 'binary_id(yulius::main) & test(/^cross_sandbox_live::/)'`.

## Decisions

- Test-only change; the product rule from #1943 is intended. The user asked for no spec, but
  Yulius opens the pull request only for a task with a valid spec, so this short one exists.

## Evidence

- Before (dev 65db00977): the test fails after 10.3 s, "timed out waiting for the request on the
  panel".
- After: 1 passed in 1.0 s. No other `CrossAction::Create` call in tests lacks `done_when` (grep).
- `scripts/dev quick` passed.
- Yulius CI run `41ecbe75` at `2f7515825` passed (test and e2e run on the merged revision).
- Independent review (Fable 5.2) approved `2f7515825`; its two spec findings (the cause in Context,
  process items in the Plan) are fixed here.
