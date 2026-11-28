---
yulius-task: 3e3a2d70-18e4-420c-b606-ad8007936763
status: done
---

# SPEC-679: A task's overview in a narrow column keeps its title and its people's names readable

## Goal

A task's overview (Tasks → a task) and the Git task review read well in a narrow main column
inside a wide window, e.g. a 2000 px window with the sidebar, the Superagent panel and the rail
open, leaving the page about 600 px: the title takes the full width with the buttons on the next
line, and the Details card's Author and Owner names stay whole on one line. Only the layout
changes.

## Context

The repository owner reported it with a screenshot ("broken ux, fix"):

1. The header row (`.gt-title-row`) kept the title, "Review changes", "Fork…" and "Go to task" on
   one line, squeezing the title into about 150 px, so a long title wrapped to one or two words per
   line beside the buttons. `styles.css` lets the row wrap only under
   `@media (max-width: 767px)`, a viewport query: a narrow column in a wide window never matches.
2. The Details card broke "MrFishPL" into "Mr / Fi / sh / PL". `.ti-columns` puts Plan and
   Details side by side until `@media (max-width: 900px)`, again the viewport, so Details gets
   about a third of a 600 px page. Its grid is `.kv`'s `auto 1fr` (the `.ti-kv` columns and row gap
   lose to `.kv`, declared later with the same specificity), the widest label ("Subscription
   switches") fixes the label column, and `.ti-kv dd { overflow-wrap: anywhere }` breaks the name
   anywhere in the few dozen pixels left.

The same header classes are used by the Git task review (`gittask.js`: title and "Go to task")
and a session's page (`sessions.js`: title and its actions). Pages are size containers named
`page` (`.page`, `.watch`, UI-046); `.ti-body` is an unnamed one (`.ti-facts`, `.ti-sessions`).

## Requirements

- **TIN-001 The title keeps room.** In `.gt-title-row` the buttons go to the next line whenever
  the title would get narrower than 20rem beside them; the title then takes the whole row. On a
  page narrower than 768 px (the page container's width, not the window's) the title takes its own
  line, as phones did before, short titles included.
- **TIN-001a The buttons keep together.** The overview's buttons (Review changes, Fork… with its
  reason when it is off, Go to task) leave the title's row as one group and wrap among themselves
  only when alone on a line; Fork's reason stays beside Fork.
- **TIN-002 Plan and Details stack by the overview's width.** `.ti-columns` puts Plan and Details
  one above the other when the overview (`.ti-body`) is narrower than 860 px, whatever the window.
- **TIN-003 Names stay whole.** The Author and Owner names stay on one line beside the avatar; a
  name too long for the card ends with an ellipsis and carries its full text in a `title`; it
  never widens the value column past the card.
- **TIN-005 Only layout.** No text, link, button or behaviour changes, other than the name's
  `title`.

## Plan

- [x] Write the failing Chromium test: a narrow column in a wide window (title vs buttons, names on one line)
- [x] Wrap the header by the title's room and the page's width (TIN-001), checked on the Git task review and a session
- [x] Stack Plan and Details by the overview's width, keep names whole (TIN-002, TIN-003)
- [x] Before and after screenshots at 1600–2000 px with and without the Superagent panel and at phone width
- [x] Answer the independent review's findings, test-first (round 1: grouped buttons, cut names, a guard per rule)

## Acceptance criteria

- At 2000, 1800 and 1600 px with the sidebar and the Superagent panel open, and at 2000 px with it
  closed, the overview's title is at least as wide as the buttons row or the buttons sit below it,
  and no Details name wraps; the same on the Git task review's header.
- At 390 px the title takes its own line above the buttons, as before; a login too long for the
  card ends in an ellipsis on one line, whole in its `title`.
- On pages of 768, 850 and 950 px a task whose Fork is off keeps its buttons and Fork's reason on
  one line: under the title at 768 px, beside it at 850 and 950 px.
- `responsive.e2e.ts` passes, including its 768 and 390 px overlap checks.

## Test plan

- New tests in `e2e/tests/responsive.e2e.ts`: a 2000 px viewport, wide and then with the
  Superagent panel widened until the page is about 600 px, a long title and the login set through
  the mock (`touchTask`): the buttons beside the title and Plan beside Details when wide; below
  it, in one line, Plan above Details and each name on one uncut line at 600 px; the same header on
  the Git task review; a 39-character login at 390 px cut by an ellipsis with its `title`. A second
  test opens a task whose Fork is off at pages of 768, 850 and 950 px, and one whose Fork is off
  after "Review changes" (an Antigravity task) at 390 and 320 px, where the reason goes beside
  Fork and then under it. Each changed rule, reverted alone, fails one of them.
- Run `responsive.e2e.ts`, `fork.e2e.ts`, `git.e2e.ts`, `sessions.e2e.ts` and the overview suites
  that read `.ti-kv` in full.
- Screenshots before and after with playwright-core against the mock, attached to the pull request.

## Decisions

- **A flex basis plus a page container query, not only a container query.** The row wraps when
  the title's 20rem and the visible buttons do not fit, which follows what is actually in the row
  (the Git review has one button, the overview three, plus the Fork reason when Fork is off).
  A container query at one fixed width alone, as the report suggested, would still squeeze the
  title beside a long Fork reason on a page of 900 px. The 768 px page query keeps phones as
  they were. Rejected: a container query alone (above); `flex-basis: max-content` for the title
  (a long title would always push the buttons down, even on a wide page).
- **Ellipsis with a title for names, not wrapping between words.** A login has no spaces; one
  line with the full text on hover reads as the avatar row it is.
- **The buttons are one group** (`.gt-actions`, Fork and its reason in `.gt-fork`): wrapping item
  by item split them around the title on 768-1000 px pages (review round 1).
- **The dead `.ti-kv` columns stay as they were.** Making them effective would also switch on
  their 8 px row gap, a visible spacing change outside this fix; `min-width: 0` on the value
  (`.ti-kv dd`) is what keeps a long name from widening the card.
- No ADR: a layout fix, nothing someone would reverse as a build or run choice.

## Evidence

- Reproduced before the fix with playwright-core against the mock (`?mock=1&ambient=0`, task #12
  given the reported title and the login `MrFishPL`) in a 2000 px window with the Superagent panel
  widened to leave a 607 px page: the title was 156 px wide and 280 px tall beside the three
  buttons, the Details card 187 px wide and each name 36 px high (two lines). At 1600 px with the
  panel at its default width (627 px page) it was 176 px and 252 px.
- After: at the same 607 px page the title is 537 px wide (the whole row less its 6 px margin),
  84 px high, with the buttons on the line below; the Details card is 509 px wide below Plan and
  each name is one 20 px line. The Git task review: the title spans the row with "Go to task"
  below. 2000 px without the panel and 390 px measure the same as before (title 829 px beside the
  buttons; title on its own line at 390 px).
- Details at the narrowest two-column overview (1230 px window, no panel, card 322 px) and at
  390 px: every row reads by words; only branch, spec and worktree paths break inside, as before.
- New test `responsive.e2e.ts` › "a task overview in a narrow column of a wide window keeps its
  title whole above the buttons and its names on one line": failed before the fix with
  `{"titleFillsRow":false,"buttonsBelow":false,"nameLines":[3,3]}`, passes after.
- Review round 1 (Fable 5.2, request changes at `3eb6da7ac`): the buttons wrapped one by one and
  split around the title on 768-1000 px pages with Fork off; the `.ti-kv` columns never applied
  (`.kv` wins), so TIN-004 was dropped; the test left four rules unguarded. Answered in `9bc64ddc9`:
  the buttons are one group with Fork's reason beside Fork; `.ti-kv dd { min-width: 0 }` keeps a
  39-character login from widening the card at 390 px (it overflowed the column before), ending in
  an ellipsis; the narrow-window test now also checks Plan beside or above Details, uncut and cut
  names with their `title`, the wide layout; a new test opens task #8 (Fork off) at 768, 850 and
  950 px pages. The splitter drag is one helper, `drag` in `support.ts`, also used by
  `layout.e2e.ts`.
- Review round 2 (Fable 5.2, request changes at `a41acc653`): the `.gt-fork` wrapper had no
  failing test (without it the reason left Fork on a phone with "Review changes" shown), and
  neither had `.ti-person .avatar { flex: none }`; `max-width: 100%` on `.gt-actions` and
  `vertical-align: top` on `.ti-person` changed nothing. Answered: the Fork-off test adds task #12
  as an Antigravity task at 390 px (reason beside Fork) and 320 px (reason under Fork); the names
  check reads the avatar's width (20 px); the two no-op declarations are gone, and so is the avatar
  rule, which repeats `.avatar`'s own `flex: none` (reverting it changed no width).
- Each changed rule reverted alone fails one of the two tests (run on the committed head, restored
  after each): `.ti-columns` back to `@media (max-width: 900px)`, no `.ti-person-name` rule, no
  `min-width: 0` on the value, `.gt-title` back to `flex: 1`, `.gt-actions` as `display: contents`,
  `.gt-fork` as `display: contents`, no 767 px page rule; the reviewer's runs add `.gt-title-row`
  without wrap and `.ti-person` without `max-width`.
- `npx e2e run` of responsive, layout, fork, git, sessions, phone, times, steps, loading-shapes,
  codex, antigravity, claude-code, model-fallback, parked, ownership, handoffs, places and
  navigation after round 1: 18 files, 310 passed.
- After round 2: `npx e2e run` of responsive, layout, fork, git, sessions, phone, text-fits,
  antigravity, codex, claude-code, model-fallback, parked, ownership, handoffs and loading-shapes:
  15 files, 293 passed.
- `scripts/dev quick`: exit 0.
- Not tested: real phones and Safari or Firefox (Chromium only); the security scan is disabled for
  this project (Vidoc off), so it did not run.
