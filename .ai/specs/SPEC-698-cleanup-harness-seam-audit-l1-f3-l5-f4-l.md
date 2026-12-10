---
yulius-task: abe332b5-9b50-4d00-9446-060c50978996
status: done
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
- [x] PR 3a: tests, quick checks, review approved, merge armed
- [x] PR 3b: one adapter per CLI in yulius-harness behind the port
- [x] PR 3b: tests, quick checks, review approved, merge armed
- [x] Closing summary with Not done list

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

## Evidence

Each pull request was reviewed independently on its exact head, with Fable 5.2 (`yulius-reviewer`), and merged into `dev` on green Yulius CI. Its description gives the finding, the lines before and after, the behaviour, what was run and what is not done.

| Step | Pull request | Merged at |
|---|---|---|
| L5 F5a: hook, MCP and session helpers; `plan_cockpit` built from `plan_claude`'s helpers | #1891 | ed610c995 |
| L5 F5b: `SessionMode`, `SessionFork` and `PlannedFile` in yulius-domain | #1900 | 662e4e204 |
| L1 F3 steps 1-2: `Harness::default_model`, one `transcript_path` | #1907 | 1c5936c96 |
| L1 F3 step 3: one `refreshed_credential` port method | #1913 | b81966ac5 |
| L1 F3 step 4: `provide_cli` and `api_key_credential` take a harness | #1917 | 1f3fd4b97 |
| L5 F4a: `Harness` capability methods | #1922 | 7f13e0529 |
| L5 F4b: `CliAdapter` per CLI; workflow-agent parser in yulius-harness | #1929 | by the merge queue after this file (see `delivery_status`) |

- Launch plans: a differential test compared the old and new planners over 65,664 launch and Cockpit requests and found the same argv, environment and files for each. The reviewers added about 5 million random requests. The scaffolding was never committed.
- Each pull request: clippy on the touched crates with all targets, `scripts/dev quick`, and the touched test binaries in full. The largest run was 5,135 tests (`-p yulius-domain -p yulius-app -p yulius`). No assertion was changed or removed; the one deleted test covered `PlannedFile::write`, deleted with it, whose only caller was that test.
- Security scan: Vidoc is turned off for this project. It was not run, so it did not pass.
- Not testable here: nothing beyond what the suites cover. No behaviour changed, so no real CLI run was needed.

### Not done

- **One credential write-back routine for Codex and Antigravity (L1 F3 step 2, second half).** The two routines differ in what they compare with (the account's current credential versus the one given to the run), in retries (a swap loop versus one try) and in where the file lives (a shared home under the launch lock versus the run's directory). One routine would change behaviour, so it is left to the owner.
- **`LaunchPlan` stays two types.** The app's plan holds `containment`, which uses app types the domain cannot name.
- **Three planned-file writers stay.** They have different guarantees, and two of them are in #680's files.
- **The `CliAdapter` (#1929) adds about 164 product lines.** The port did not lose its per-CLI methods, which is where the audit's saving was to come from.
- **12 harness-named `HarnessPort` methods remain (16 before).** They take different arguments or results, or answer one CLI's own question inside per-CLI flows in `supervisor/**`.
- **Antigravity goal sessions get no idle rest on a move,** although nothing is typed into them. `goal_restart_opens_with_turn` keeps this behaviour and its doc says so. Changing it would change behaviour, so it is the owner's decision.
- **Outside the task:**
  - L1 F3 step 4 of the audit (`holds_credential` and `take_credential` in `accounts.rs`) and step 5 (the `transcripts.rs` display parsers) were not among the requested steps.
  - The supervisor computes the sandbox's Codex sessions and Antigravity brain folders itself (#680's files).
  - The planners keep the `DEFAULT_*_MODEL` constants.
  - `capacity::task_model` keeps its `Option` type, because changing it would need an edit in `supervisor/watch.rs`.
- **Conflicts with #680:** one, when merging dev for #1922. #1921's comment strip clashed in three comment hunks of `supervisor/launch.rs`. The resolution kept #680's wording.
- **Not done, already done:** none of the requested findings was already done on dev.
