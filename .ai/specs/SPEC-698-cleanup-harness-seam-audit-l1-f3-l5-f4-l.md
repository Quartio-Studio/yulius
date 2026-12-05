---
yulius-task: abe332b5-9b50-4d00-9446-060c50978996
status: in-progress
---

# SPEC-698: Cleanup: harness seam (audit L1 F3, L5 F4, L5 F5)

Task metadata only. The cleanup charter of 2026-11-25 asks for no spec for this chore. Yulius
starts no CI run for a branch that changes code without a valid task spec, so this file exists
for that reason alone. The design and the evidence are in each pull request's description.

## Goal

Carry out audit L5 F5 (launch planner helpers, shared launch types), L1 F3 steps 1-4 (one default
model, one transcript path, one credential write-back, `HarnessPort` normalised) and L5 F4
(`Harness` capability methods, one adapter per CLI behind the port), with no change in behaviour:
less code, and one seam between the core and the three agent CLIs.

## Context

The audit reports and the charter are the owner's attachments (`audit-2026-11-25/L5-runtime-adapters.md`,
`L1-supervision-core.md`, `CHARTER.md`). Task #680 owns `crates/yulius-app/src/supervisor/**` and
the other supervision files at the same time: this task edits them only in functions #680 does
not change, and lists any conflict.

## Requirements

- **CLN-001** Behaviour stays the same: the same argv, environment and files for every launch,
  the same credential handling (nothing sealed differently or elsewhere).
- **CLN-002** A move of code between files is verbatim in its own commit.

## Plan

- [x] PR 1a: hook table and hook entry helpers for the three CLIs, shared constants renamed
- [x] PR 1a: Yulius MCP entry and session-mode helpers
- [x] PR 1a: plan_cockpit built from plan_claude's helpers (credential, settings, model, environment)
- [x] PR 1a: launch tests, quick checks, review approved, merge armed
- [x] PR 1b: SessionMode, SessionFork and PlannedFile in yulius-domain, used by harness and app; LaunchPlan stays two types (Not done)
- [x] PR 1b: field-by-field copies in wiring removed; tests, review approved, merge armed
- [x] PR 2a: one default model per harness and one transcript path
- [x] PR 2a: tests, quick checks, review approved, merge armed
- [x] PR 2b: one refreshed-credential port method; one write-back routine would change behaviour (Not done)
- [x] PR 2b: tests, quick checks, review approved, merge armed
- [x] PR 2c: HarnessPort methods take a harness instead of naming a CLI (provide_cli, api_key_credential; other shapes Not done)
- [x] PR 2c: tests, quick checks, review approved, merge armed
- [x] PR 3a: capability methods on Harness replace scattered comparisons
- [ ] PR 3a: tests, quick checks, review approved, merge armed
- [ ] PR 3b: one adapter per CLI in yulius-harness behind the port
- [ ] PR 3b: tests, quick checks, review approved, merge armed
- [ ] Closing summary with Not done list

## Acceptance criteria

- **AC-1** (CLN-001) `scripts/cargo nextest run -p yulius-harness` and the touched test binaries
  pass with their assertions unchanged, and Yulius CI is green on each pull request's head.
- **AC-2** (CLN-002) `git diff --color-moved` shows each move commit as moves only.

## Test plan

The existing launch-plan contracts (`crates/yulius-harness/tests/launch.rs`), the harness and
app unit tests, the `yulius` integration tests the change touches, and Yulius CI. No new
behaviour, so no new tests beyond those pinning a shape the change relies on.

## Decisions

- This file is the minimum Yulius needs to run CI for a chore (see above). No ADR.
