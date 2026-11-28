---
yulius-task: 3e3a2d70-18e4-420c-b606-ad8007936763
status: in-progress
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
2. The Details card broke "MrFishPL" into "Mr / Fi / sh / PL". Its grid is
   `max-content minmax(0, 1fr)`, so the widest label ("Subscription switches") fixes the label
   column, and `.ti-columns` puts Plan and Details side by side until `@media (max-width: 900px)`,
   again the viewport. Details gets about a third of a 600 px page, the value column a few dozen
   pixels, and `.ti-kv dd { overflow-wrap: anywhere }` breaks the name anywhere.

The same header classes are used by the Git task review (`gittask.js`: title and "Go to task")
and a session's page (`sessions.js`: title and its actions). Pages are size containers named
`page` (`.page`, `.watch`, UI-046); `.ti-body` is an unnamed one (`.ti-facts`, `.ti-sessions`).

## Requirements

- **TIN-001 The title keeps room.** In `.gt-title-row` the buttons go to the next line whenever
  the title would get narrower than 20rem beside them; the title then takes the whole row. On a
  page narrower than 768 px (the page container's width, not the window's) the title takes its own
  line, as phones did before.
- **TIN-002 Plan and Details stack by the overview's width.** `.ti-columns` puts Plan and Details
  one above the other when the overview (`.ti-body`) is narrower than 860 px, whatever the window.
- **TIN-003 Names stay whole.** The Author and Owner names stay on one line beside the avatar; a
  name too long for the card ends with an ellipsis and carries its full text in a `title`.
- **TIN-004 Labels give way to values.** The Details label column is at most 40 % of the card, a
  longer label wrapping at its spaces, so a value keeps room.
- **TIN-005 Only layout.** No text, link, button or behaviour changes, other than the name's
  `title`.

## Plan

- [ ] Write the failing Chromium test: a narrow column in a wide window (title vs buttons, names on one line)
- [ ] Wrap the header by the title's room and the page's width (TIN-001), checked on the Git task review and a session
- [ ] Stack Plan and Details by the overview's width, keep names whole, cap the label column (TIN-002..004)
- [ ] Before and after screenshots at 1600–2000 px with and without the Superagent panel and at phone width
- [ ] Independent review approves the change, findings answered

## Acceptance criteria

- At 2000, 1800 and 1600 px with the sidebar and the Superagent panel open, and at 2000 px with it
  closed, the overview's title is at least as wide as the buttons row or the buttons sit below it,
  and no Details name wraps; the same on the Git task review's header.
- At 390 px the title takes its own line above the buttons, as before.
- `responsive.e2e.ts` passes, including its 768 and 390 px overlap checks.

## Test plan

- New test in `e2e/tests/responsive.e2e.ts`: a 2000 px viewport with the Superagent panel widened
  until the page is about 600 px; a long title and a long login set through the mock
  (`touchTask`); asserts the buttons sit below the title (their top below its bottom), the title
  spans the row, and each `.ti-person` is one line high; the same for the Git task review's
  header. It fails before the change.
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
- `npx e2e run` of responsive, fork, git, sessions, times, steps, loading-shapes, phone and layout:
  95 passed; codex, antigravity, claude-code, model-fallback, parked, ownership and handoffs:
  181 passed.
- `scripts/dev quick`: exit 0.
- Not tested: real phones and Safari or Firefox (Chromium only); the security scan is disabled for
  this project (Vidoc off), so it did not run.
