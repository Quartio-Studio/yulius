---
yulius-task: 2ee6a62e-0885-4478-b7a7-8a70a02bcacb
status: done
---

# SPEC-710: Selected "Working…" words stay readable

## Goal

A person reported "colors get broken on selecting" with a screenshot: a step list whose
in-progress line shimmers, and the part of it under the selection highlight is not painted at all.
Selected text must stay readable wherever Yulius paints text that way. Fixes #1937.

## Context

- The screenshot's own page is not Yulius's: none of its strings ("Kroki", "Szukam w internecie",
  or their English "Steps", "Searching the web") is in the web UI, the transcripts or imported
  sessions, its colours (`#edebe5` canvas, `#525b3b` heading, `#d1d5c4` highlight) are in no
  theme, and Yulius injects no styles into the pages its browser panel streams. That page cannot
  be fixed from this repository.
- Its failure is a known CSS mechanism, and Yulius has one instance of it: the watch view's
  "Working…" words (`watchview.js`, SPEC-190) are painted with `color: transparent` and a
  gradient clipped to the glyphs (`background-clip: text`) for the shimmer. The `::selection`
  rules (`styles.css`: the page's and `.ss-tui ::selection`) set only a background, so the
  selected glyphs keep the transparent colour and the highlight covers the clipped gradient.
- Reproduced in headless Google Chrome with the real `tokens.css` and `styles.css` and the
  view's markup, light theme, a range from "Working…" into the next line: the words vanished,
  "12s" and the next line stayed (screenshot in the task's `target/t695/before.png`).
- The other `color: transparent` text is `.btn.busy`, whose label is hidden on purpose while
  its spinner shows (it stays hidden when selected, as intended), and the loading notes'
  placeholder, which cannot be selected.
- Why the tests missed it: the e2e tests of the Working line (SPEC-190) check its frames, sweep
  and reduced motion, never a selection.

## Requirements

- **SEL-001** Selected "Working…" words are painted in an opaque colour with at least 4.5:1
  contrast against the transcript's selection colour (`--term-selection`), in the dark and the
  light theme.
- **SEL-002** Unselected, the words shimmer as before (SPEC-190's tests keep passing).

## Plan

- [x] Reproduce the defect and find its root cause
- [x] Write the fix spec and the regression test that fails
- [x] Fix the cause until the regression test and every gate pass
- [x] Independent review in a fresh session, findings fixed test-first

## Acceptance criteria

- `e2e/tests/watching.e2e.ts` "selected Working words stay readable…" fails on `dev` (no
  `::selection` rule gives the transparent glyphs a colour) and passes with the fix.
- The other Working-line tests in `watching.e2e.ts` pass unchanged.

## Test plan

- New e2e test in `watching.e2e.ts`: open a watched working task, read the computed
  `::selection` colours of `.watch-working-text` in both themes; assert the words are clipped
  transparent glyphs, that an author `::selection` rule matching them sets `color`, that text and
  highlight are opaque and that their contrast is at least 4.5:1. Chrome's computed
  `::selection` colour alone does not show the defect: it reports an inherited opaque colour
  while it paints the element's transparent one (measured: `rgb(229, 225, 217)` dark,
  `rgb(31, 28, 26)` light, on `dev`).
- Run `watching.e2e.ts` in full.
- Re-run the headless Chrome reproduction and look at the screenshot.

## Decisions

- **Give the selection a text colour on the shimmering words only**
  (`.watch-working-text::selection { color: var(--session-fg); }`): the smallest change at the
  cause, in the transcript's own foreground, which the theme test already holds AA on the
  session background. Rejected: dropping `background-clip: text` while selected (no selector
  can say "while selected" for the element's own background); a page-wide `::selection` colour
  (changes every selection's text colour to fix one element, and fights the drawn selections of
  SPEC-112).

## Evidence

- Reproduction, headless Google Chrome (`google-chrome --headless --screenshot`), the real
  `tokens.css` and `styles.css` served on 127.0.0.1:20113, a range from "Working…" into the next
  line: on `dev` the words are not painted (highlight and "12s" only); with the fix they show
  in both themes.
- Regression test first (commit 2399c1f58): `npx e2e run tests/watching.e2e.ts --grep "selected
  Working"` failed at "a ::selection rule gives the selected words a colour" (the words are
  clipped transparent glyphs; no rule colours their selection).
- With the fix (commit 6d1f9d82e): `E2E_TELEMETRY_DISABLED=1 npx e2e run tests/watching.e2e.ts`:
  29 passed (29), including SPEC-190's Working-line tests.
- `scripts/dev quick`: exit 0 (repository contracts, UI design tokens, `cargo fmt --check`).
- Not tested: Firefox and Safari (the e2e runner has Chromium only); both honour a `::selection`
  `color`, so the rule applies there too.
- Review round 1 (Fable 5.2, fresh session): approved 949db3089. It re-ran the test without the
  fix (fails at the rule check) and with it (29/29) and the Chrome screenshots. Answered: the
  test's colour reader now fails on a non-`rgb()` value instead of reading it as opaque, and a
  selector it cannot match counts as no match; it still checks the one clipped-glyph text Yulius
  has. Dim transcript text ("12s") on the selection is below AA in the live palette
  (pre-existing, readable, outside this change).
