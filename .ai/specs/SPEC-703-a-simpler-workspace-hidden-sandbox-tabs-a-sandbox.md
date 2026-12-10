---
yulius-task: f5aed4ba-f7a2-4cc4-993c-2ea77ef8b31d
status: done
---

# SPEC-703: A simpler workspace: hidden sandbox tabs, a sandbox Backlog, tools under More

## Goal

The owner asked (task #689, in Polish): simplify the workspace. A person hides chosen sandboxes
from the top tab row and brings them back from a list. The tools rail on the right gets a
sandbox **Backlog**, where a thing to do is written down without starting a task. Editor, Shell and
Notes move under **More** at the rail's foot. A browser test proves the Backlog keeps what was
saved across a reload and that the tools under More are still reachable.

## Context

- The top tab row is `createTabRow` in `web/assets/layout.js`: Home ("All sandboxes"), one tab per
  sandbox (drag or the tab menu reorders them; the order is `localStorage` `yulius.sandboxOrder`
  in `store.js`), "+", Status, notifications and the tools toggle. Phones show a `<select>`
  instead of tabs.
- The tools rail is `createPanelHost` in `web/assets/panels.js`: Superagent, Browser, Editor,
  Shell, Notes as buttons (`KINDS`), one panel open at a time, remembered per sandbox.
- The sidebar already has a More disclosure (SPEC-029: a toggle, the group below it, the choice
  kept per browser, opened while one of its pages is in view). The rail's More follows it.
- A task can already wait as **prepared** (SPEC-105), but that is a task: a branch, a workflow, a
  model, a place in the task list. The Backlog is lighter: a line of text the team keeps per
  sandbox, which later becomes a task when someone chooses to.
- Notes (SPEC-041) are the closest stored, per-sandbox, team-shared thing: `notes` table,
  `yulius-app/src/notes.rs`, `routes/notes.rs`, `note.updated` events. The Backlog mirrors their
  layering with its own items.
- Task #681 holds `web/**` and `e2e/**` for its audit cleanup and splits `mock.js`; this task keeps
  its `mock.js` additions in one block and follows the split after it merges.

## Requirements

### Hidden sandbox tabs (HID)

- **HID-001** A sandbox tab's menu has **Hide from tab row**. A hidden sandbox's tab leaves the
  top row; the sandbox itself, its tasks and its Home card stay.
- **HID-002** While any sandbox is hidden, the row ends with a **Hidden (N)** button. It opens a
  list of the hidden sandboxes; choosing one shows its tab again, and **Show all** shows every one.
- **HID-003** The hidden set is per person in this browser (`localStorage`
  `yulius.hiddenSandboxes.<user id>`), survives a reload, and drops ids of sandboxes that are gone.
- **HID-004** The sandbox in view always has its tab, also when hidden (marked as hidden in its
  title), so the row never loses where the person is.
- **HID-005** The phone dropdown keeps every sandbox: it takes no room, and on a phone it is the
  only quick switch.

### Tools under More (MOR)

- **MOR-001** The rail shows Superagent, Browser and Backlog at the top and a **More** toggle at
  its foot; Editor, Shell and Notes sit in the More group, shown above the toggle when it is open.
- **MOR-002** More's open state is kept per browser (`yulius.railMoreOpen`). A tool of the group
  that is open (pressed) keeps the group shown while it is, without changing the kept choice.
- **MOR-003** Every way a tool opened before still opens it (links, `ctx.openFile`, a sandbox
  switch bringing its tool back); the buttons keep their names, `aria-pressed` and read-only marks.

### Sandbox Backlog (BKL)

- **BKL-001** `GET /api/sandboxes/{sid}/backlog` (read) lists the sandbox's items, oldest first:
  `{id, text, created_by, created_at}`.
- **BKL-002** `POST /api/sandboxes/{sid}/backlog {"text"}` (write) stores an item and answers it
  (201). The text is trimmed; empty or over 2,000 characters is 422; past 200 items in a sandbox
  is 409.
- **BKL-003** `DELETE /api/sandboxes/{sid}/backlog/{id}` (write) removes one (204; 404 for an
  unknown id or another sandbox's).
- **BKL-004** Each change publishes `backlog.changed {sandbox_id}` to the sandbox's viewers; an
  open Backlog panel reloads on it. A removed sandbox's items go with it: unreachable once it is
  removed (removal is soft, like its notes) and deleted with its row (`ON DELETE CASCADE`).
- **BKL-005** The Backlog panel: a field (Enter or **Add** saves), the items with their author and
  age, **Start task** (opens the composer in a new draft holding the item's text; the item stays
  until someone removes it) and **Remove**. Readers see the list without the field and actions.
- **BKL-006** Saving starts nothing: no task, branch or agent.

## Plan

- [x] Read the product context and related work, then write and validate the spec
- [x] Sandboxes hide from the tab row and come back from its Hidden list
- [x] Editor, Shell and Notes move under More at the foot of the tools rail
- [x] Tab row and rail: docs, changes log, independent review approved
- [x] Backlog items stored per sandbox behind an API, with integration tests
- [x] Backlog panel in the tools rail: add, list, start as a task, remove
- [x] Browser test: the Backlog keeps its items across a reload, tools under More open
- [x] Independent review in a fresh session, findings fixed test-first
- [x] Every gate green, docs and the changes log updated
- [x] Repair of dev's after-merge gate: the live cross-sandbox test gives done_when
- [x] Repair of dev's after-merge gate: the terminal file-link test waits for the repaint
- [x] The terminal file-link helpers name why a link was not found

## Acceptance criteria

- Hiding a sandbox from its tab menu removes its tab; after a reload it is still hidden; Hidden (N)
  lists it and choosing it brings the tab back.
- The rail shows Superagent, Browser, Backlog and More; More opens Editor, Shell and Notes, each
  opens its panel; after a reload More stays as it was left.
- An item added in the Backlog is listed after a reload, Start task opens the composer with its
  text, Remove takes it away; no task was created by adding it.
- The API answers 422, 409, 404 and 403 as BKL-002/003 say.

## Test plan

- e2e (mock): `hidden-sandboxes.e2e.ts` (HID-001..004), `rail.e2e.ts` (MOR-001..003),
  `backlog.e2e.ts` (BKL-005/006 with a reload; the tools under More reachable). The existing
  specs that open Editor, Shell or Notes go through one `openTool` helper in `support.ts`.
- Rust: `yulius-store` unit test of the backlog table; integration tests
  `crates/yulius/tests/backlog.rs` over HTTP: add, list, delete, 422, 409, 404, reader 403,
  `backlog.changed`, items gone with their sandbox.

## Decisions

- **A playground's guests use its Backlog.** A guest works in the playground (write access to its
  tasks, notes and files), and the Backlog is part of that work, so `backlog` joins the guest
  fence's sandbox pages (`GUEST_SANDBOX_PAGES`). Rejected: hiding the tool from guests like the
  Superagent (the Superagent configures; the Backlog does not), and a read-only Backlog for guests
  (they could start the tasks but not write down the next one).
- **Start task always opens a draft of its own.** On the composer page the route is refreshed in
  place (no second history entry); a prompt being written stays as another draft. Rejected:
  filling the current draft when it is empty (a mounted composer keeps showing its own text).
- **Hidden tabs live in the browser, per person, like the tab order.** The order is already a
  per-browser `localStorage` choice; a hidden tab is the same kind of view preference. Rejected:
  a server-side per-user setting (a migration and an API for a choice no other device asked for);
  hiding for the whole team (one person's clutter is not the team's).
- **More is a disclosure in the rail, not a popup menu.** The sidebar's More works this way, the
  buttons keep their names and states for keyboards and screen readers, and a pressed tool stays
  visible. Rejected: a popup menu (the open tool is not visible in the rail, two clicks every
  time); dropping the three tools from the rail (Editor and Shell are used daily).
- **The Backlog is its own small table, not a prepared task or a notepad.** A prepared task makes
  a branch and a task row with a workflow and model; a notepad is free text with no items to start
  or remove. Items are only added and removed (no editing): a typo is removed and written again.
- **Start task keeps the item.** The composer may be left without starting; removing is one click.
- Agents get no Backlog tool in this change: the request is for people's to-dos.

## Evidence

First pull request, #1936 (hidden tabs, More), merged into dev as 332554f36 from head a33c68276
after its own Yulius CI run passed:
- e2e, whole suite at beb48c0ba: 1398/1398. After the review fixes, `rail hidden-sandboxes
  global-superagent responsive`: 56/56.
- Mutation check: dropping `withShownOrder` from the drag commit fails the drag test.
- yulius-reviewer round 3 approved 2d61d0ca5. Round 1 found the phone top bar covered at 360 px,
  `.tab-hidden` alignment, and untested drag and pruning. Round 2 found an empty phone rail outside
  a sandbox. Each was fixed with a test that failed before.

Second pull request, #1945 (Backlog):
- `nextest -p yulius-store -p yulius-app -p yulius-server -p yulius-contracts`: 1058/1058.
- `nextest -p yulius -E 'test(/guest|backlog/)'`: 26/26, including the backlog integration tests
  (CRUD, limits, 422, a removed sandbox's 404, the event's scope) and a guest's add, list and
  remove.
- e2e `backlog rail playground-guests drafts hidden-sandboxes notes global-superagent responsive`:
  134/134. After the round-2 fixes, `backlog playground-guests rail`: 26/26.
- Mutation check: dropping the mock's sessionStorage write fails the reload test.
- yulius-reviewer round 2 approved 0c6aafe89. Round 1 found Start task doing nothing on the
  composer page and guests refused the Backlog. Round 2 found two focus cases (the only item
  removed, the field focused during a removal). Each was fixed with a test that failed before.

Dev's after-merge gate at 65db00977 (the Backlog merge, run 2147fb04) failed in
`cross_sandbox_live::a_prepared_task_of_another_sandbox_is_started_and_messaged_from_a_superagent`.
The cause was not the Backlog: 53c2da111 (#1943) made a Superagent's Create require `done_when`
and updated `cross_sandbox.rs` but not this live test. A probe showed the request refused with
"give done_when". The test now gives it; it failed on every run before and passed 3/3 with
`--stress-count 3`, and `test(/cross_sandbox|cd_rollback/)` passed 56/56.

The next gate on dev (run 1ef8ba67 at 93a14b069) failed in `terminal.e2e.ts › file paths in the
task terminal open the editor at the file and line`: README.md#L3 was not on the screen 8 ms after
Close panel. Closing the panel resizes the terminal, and the program's repaint for the new size
arrives later on a busy runner. With the mock's repaint delayed 400 ms the test failed the same
way. `hoverLink` now waits until the text is drawn and points at it again on each look. With the
repaint delayed 400 ms and 1.5 s it passes; the editor still opens at line 3. `terminal terminals
editor` passed 92/92. After the review, `hoverLink` reports what each look found, so a text that
is never drawn fails with "expected \"not on the screen\" to be \"a link\"", as `pointAt`'s own
message did before; `pointAt` keeps the point it found.

Not tested:
- The CI security job is skipped: Vidoc is switched off for this project. It did not pass.
- A guest's Notes panel asks for the team notes, which the guest fence refuses. This was already
  on dev, so it is filed as #1947 and the guest e2e leaves Notes out.
