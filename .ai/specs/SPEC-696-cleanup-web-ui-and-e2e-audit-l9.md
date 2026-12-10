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
F6, the composer move of F3 and F5 need edits there. E3 needs a `node --test` step in the gate
(`yulius.toml`), also outside these paths. On 2026-12-10 the owner allowed both: the path and
literal references in `ui_contract.rs` and the `node --test` step in the e2e job, with the
acceptance assertions kept.

## Requirements

- **CLN-001** Behaviour stays the same, except the capability E1 drops (agentic e2e steps, never
  run in CI), which the task names.
- **CLN-002** A file split moves code verbatim in its own commit.

## Plan

- [x] Ask a person for the ui_contract.rs and gate edits that F6, F3 part 1, F5 and E3 need
- [x] F6: split mock.js into assets/mock/ with the build.rs rule
- [x] F3 part 1: move mountComposer to composer.js
- [x] F3 part 2: move the attention bar region of mountTaskView to its own module
- [x] F3 part 2: move the held and queued messages region to its own module
- [x] F3 part 2: task view e2e specs pass, review approved, merged
- [x] F4 PR 1: act() in dom.js and the first files converted
- [x] F4 PR 1: e2e specs of those files pass, review approved, merged
- [x] F4 PR 2: the next files converted
- [x] F4 PR 2: e2e specs pass, review approved, merged
- [x] F4 PR 3: the next files converted
- [x] F4 PR 3: e2e specs pass, review approved, merged
- [x] F4 PR 4: the last files converted
- [x] F4 PR 4: e2e specs pass, review approved, merged
- [x] F5: model constants without source-text tests
- [x] F7: id-only comments removed from the files this task touched
- [x] F7: review approved, merged
- [x] E2: cd.e2e.ts checks the Needs you row for real
- [x] E1: drop the unused agent runner, its config and dependencies
- [x] E3: UI-free in-page tests to node --test
- [x] E4: shared helpers in support.ts
- [x] E4: review approved, merged
- [x] Closing summary with Not done list
- [ ] F6 (owner allowed): mock.js split into assets/mock/, build.rs and ui_contract.rs follow
- [ ] F6: mock e2e specs and ui_contract pass, independent review
- [ ] F3 part 1 (owner allowed): mountComposer moved to composer.js
- [ ] F3 part 1: composer e2e specs pass, independent review
- [ ] F5 (owner allowed): model constants without source-text tests
- [ ] F5: independent review
- [ ] E3 (owner allowed): UI-free in-page tests to node --test, run by the e2e job
- [ ] E3: independent review
- [ ] Updated closing summary

A ticked item records the plan's end, not that the work happened. F6, F3 part 1, F5 and E3 were
not done, and F4 PR 4 was folded into F4 PR 3: see the Not done list under Evidence.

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

## Evidence

Each item is either merged into `dev` on green Yulius CI, by `delivery_merge` after an
independent review of the exact head, or listed as not done with its reason.

| Finding | Pull request | Squash on dev | Verified by |
|---|---|---|---|
| F3 part 2 (attention bar, queue card) | #1892 | 23b0bd4e4 | task view e2e, 356 passed |
| F4 1 of 3 (`act()` + 9 files) | #1898 | 82caf9238 | e2e, 127 passed |
| F4 2 of 3 (9 files) | #1905 | 5dfe2d666 | e2e, 269 passed |
| F4 3 of 3 (9 files; the planned fourth PR folded in) | #1910 | 299029088 | e2e, 416 passed |
| F7 (id citations in the 30 web JS files of the F3 and F4 PRs) | #1914 | 6e247fae7 | comment-stripped code identical; AST identical (reviewer) |
| E2 (`cd.e2e.ts` Needs you row) | #1918 | 4f97e4f14 | old check vacuous; a probe showed the row outside the group before the request; `cd.e2e.ts` 28 passed |
| E1 (agent-step test, config, `ai` deps) | #1919 | 11af0f018 | `npm ls`, e2e, npm audit 3 → 2 |
| E4 (shared helpers in `support.ts`) | #1923 | 027524825 | e2e on the 10 changed specs, 160 passed |

Every PR except #1918 also ran `scripts/dev quick`. The web PRs also ran `scripts/cargo test -p yulius --test
main ui_contract::` (12 passed) and `scripts/check_repository.py --ui`. AC-2: `git show
--color-moved bff97ea12` (the F3 move commit) shows 611 of 655 added lines as moved. The other 44
are imports, `export` on four names, the two wrappers' headers, destructuring, returns and two module
comments (checked by the reviewer of this spec).

Not done, each because it needs a file outside this task's paths (`ui_contract.rs` is listed, not
edited, as the task asks). A person was asked with `needs_you` on 2026-12-05 at 18:54 UTC whether
this task may make these edits, and had not answered when it closed:

- **F6** (split `mock.js` into `assets/mock/`). `crates/yulius/tests/ui_contract.rs` would need:
  `mock_routes` and `mock_backend_only_fakes_real_routes` to read every file of `assets/mock/`;
  the model-default tests to read the mock part that holds them, with the exact line they match
  (`import { DEFAULT_EFFORT } from './models.js';`, line 567) becoming `'../models.js'`; the
  origin label `assets/mock.js:` (line 228); the literal API-path scan to skip the `assets/mock/`
  prefix; and the imports test's unshipped list to take the `assets/mock/` prefix (the `build.rs`
  rule excludes it), its `/assets/mock.js` import (line 747) holding only while the entry file
  keeps that path. Also outside the paths: `scripts/check_repository.py` (brand exemption for
  `mock.js`), `scripts/test_repository_tests.py:75`, `.config/vidoc.toml` (the
  `mock.js` exclude), `docs/architecture.md`, `docs/engineering/development.md`.
- **F3 part 1** (`mountComposer` to `composer.js`). `ui_contract.rs` reads the composer chip text
  from `assets/taskview.js` and would read `assets/composer.js`; `.config/vidoc.toml`'s
  `mountComposer` entry would follow.
- **F5** (model constants without source-text tests). Serving the defaults needs server and
  `ui_contract.rs` changes. Keeping the JS copy needs deleting the comment and prose assertions in
  `ui_contract.rs`'s `models.js` and `taskview.js` tests.
- **E3** (UI-free in-page tests to `node --test`). It needs a gate step in `yulius.toml`/`scripts/`.
  Moving the tests without one would stop them running.
- **Left by the reviewed PRs and named in their descriptions**:
  - F4: the try/toast blocks each F4 PR lists (#1898, #1905, #1910). They are blocks with no ok
    toast, controls a reload redraws, and catches that do more than show the error, including
    `app.js`, `instancemove.js`, `startchoice.js` and `instancelimits.js`. On dev, 48 lines with
    `errorToast(` remain in 22 files, against 120 in 34 at the audit's base.
  - F3: the held-prompt card stays in `mountTaskView` (#1892).
  - F7: 19 review-note parentheticals without a spec id (#1914). The e2e files touched later
    (E2, E1, E4) were not swept, because F7 ran before them, as ordered.
  - E1: two sentences on agent steps in `docs/engineering/development.md` and SPEC-002 (#1919).
  - E4: the typed mock window (#1923).
- **Excluded by the task**: F1, F2, F8.

