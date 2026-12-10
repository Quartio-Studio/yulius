---
yulius-task: b23f2762-72c0-45b4-b5de-5b9f05895348
status: in-progress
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
The other cross-sandbox tests (`cross_sandbox.rs`) were updated in #1943; this one runs only with
fake-agent built, so it was missed.

## Requirements

- CSL-1: the live test's Create arguments carry a `done_when`, like every other Create caller.

## Plan

- [x] Live cross-sandbox test passes with done_when
- [ ] Independent review approves the change
- [ ] Green Yulius CI and merge into dev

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
