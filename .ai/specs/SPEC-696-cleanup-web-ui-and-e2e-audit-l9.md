---
yulius-task: d03ae833-5354-4a97-baed-75466f643005
status: in-progress
---

# SPEC-696: Cleanup: web UI and e2e (audit L9)

Task metadata only. The cleanup charter of 2026-11-25 asks for no spec for this chore. Yulius
starts no CI run for a branch that changes code without a valid task spec, so this file exists
for that reason alone. The design and the evidence are in each pull request's description.

## Goal

Carry out audit L9 findings F6, F3, F4, F5, F7 and E2, E1, E3, E4 in `crates/yulius-server/web/**`,
`crates/yulius-server/build.rs` and `e2e/**`, with no change in behaviour: less code, and files a
person can read.

## Context

The audit report and the charter are the owner's attachments (`audit-2026-11-25/L9-web-e2e.md`,
`CHARTER.md`). F1, F2 and F8 are excluded (the owner decides). `crates/yulius/tests/ui_contract.rs`
is outside this task's paths: four of its tests read `assets/mock.js` by name and require every
imported file to be served, and one reads the composer's chip text from `assets/taskview.js`, so
F6, the composer move of F3 and F5 need edits there that this task lists instead of making. E3
needs a `node --test` step in the gate (`yulius.toml` or `scripts/`), also outside these paths.

## Requirements

- **CLN-001** Behaviour stays the same, except the capability E1 drops (agentic e2e steps, never
  run in CI), which the task names.
- **CLN-002** A file split moves code verbatim in its own commit.

## Plan

- [ ] Ask a person for the ui_contract.rs and gate edits that F6, F3 part 1, F5 and E3 need
- [ ] F6: split mock.js into assets/mock/ with the build.rs rule
- [ ] F3 part 1: move mountComposer to composer.js
- [ ] F3 part 2: move the attention bar region of mountTaskView to its own module
- [ ] F3 part 2: move the held and queued messages region to its own module
- [ ] F3 part 2: task view e2e specs pass, review approved, merged
- [ ] F4 PR 1: act() in dom.js and the first files converted
- [ ] F4 PR 1: e2e specs of those files pass, review approved, merged
- [ ] F4 PR 2: the next files converted
- [ ] F4 PR 2: e2e specs pass, review approved, merged
- [ ] F4 PR 3: the next files converted
- [ ] F4 PR 3: e2e specs pass, review approved, merged
- [ ] F4 PR 4: the last files converted
- [ ] F4 PR 4: e2e specs pass, review approved, merged
- [ ] F5: model constants without source-text tests
- [ ] F7: id-only comments removed from the files this task touched
- [ ] F7: review approved, merged
- [ ] E2: cd.e2e.ts checks the Needs you row for real
- [ ] E1: drop the unused agent runner, its config and dependencies
- [ ] E3: UI-free in-page tests to node --test
- [ ] E4: shared helpers in support.ts
- [ ] E4: review approved, merged
- [ ] Closing summary with Not done list

## Acceptance criteria

- **AC-1** (CLN-001) The e2e specs each change touches pass, and Yulius CI is green on each pull
  request's head.
- **AC-2** (CLN-002) `git diff --color-moved` shows each move commit as moves only, apart from the
  wrapping function's header and return.

## Test plan

The existing e2e specs of the touched views, `scripts/dev quick`, and Yulius CI. No new behaviour,
so no new tests.

## Decisions

- This file is the minimum Yulius needs to run CI for a chore (see above). No ADR.
