---
yulius-task: fcd4f614-de6d-4c27-b243-955d3dcc1fb1
status: done
---

# SPEC-705 A Markdown file opens formatted in the Editor

## Goal

A `.md` file opened from the Editor's Files explorer shows a formatted preview by default:
headings by level, bulleted and numbered lists, bold text. One switch goes to the editable source
and back. Issue #1931.

## Context

- Symptom: opening `README.md` (or any `.md`) from the Files tree shows `# Title`, `- item`,
  `1. item` and `**bold**` as typed characters.
- Root cause: `createEditorView` (`crates/yulius-server/web/assets/editorview.js`) has one way to
  show a file, a Monaco model in `.ed-host`; nothing renders Markdown there. No test opened a
  Markdown file expecting anything but Monaco, so nothing missed a regression: the preview never
  existed.
- What exists: `mdeditor.js` (SPEC-001 UI-033) renders Markdown read-only from text nodes only
  (untrusted files: no HTML, only http(s), mailto and relative links), already used read-only by
  the new-task composer's preview (`taskview.js`). Its headings are styled by level (h1–h3, deeper
  levels as h3) and its lists by CSS counters and bullets.
- Monaco keeps the tab's model, live sharing (`livedoc.js`), presence and disk following; the
  preview only reads the model's text.

## Requirements

- R1 A tab whose Monaco language is `markdown` opens in preview: the Monaco host is hidden and a
  read-only `mdeditor` rendering of the model's text shows in its place (`Markdown preview`
  region).
- R2 The toolbar's Preview switch (eye, `aria-pressed`) shows only for a Markdown tab and toggles
  preview and source for that tab; a double-click on the preview goes to the source. Each tab
  keeps its own choice while open.
- R3 The preview follows the model: a teammate's step, the disk's version or the person's own
  typing in source shows when the preview is next in front, and live while it is.
- R4 Opening a Markdown file at a line (a terminal link) shows the source with the cursor there.
- R5 Read-only rendering gives each heading `role="heading"` and `aria-level` (the number of `#`),
  so the hierarchy is also there for assistive technology.
- R6 Other files are unchanged: Monaco as before, no Preview switch.
- R7 (review round 1) A Markdown file with no text yet (a new one) opens in its source, where it
  takes typing. Closing the last previewed tab or switching folder from one leaves the empty Editor
  with no preview and no switch.
- R8 (review round 1) A link in the preview to a file of the folder (`../AGENTS.md`) opens it in the
  Editor; one to a heading (`#install-it`, GitHub's anchors) scrolls the preview there; web and
  mail links open a new tab as rendered; one leaving the folder says so.
- R9 (review round 1) Each tab keeps where its preview was scrolled; a person reading the preview
  shows teammates no caret (their presence carries no selection until they show the source); the
  read-only preview passes axe (a divider is a `separator`), and an empty heading shows no
  placeholder.

## Plan

- [x] Reproduce the raw Markdown in the Editor and find its cause
- [x] Markdown tabs open in a formatted preview with a Preview switch, e2e-tested
- [x] Existing editor e2e tests that type into Markdown files switch to source first
- [x] Docs: product summary and changes
- [x] Review round 1 findings: empty file, line link and close tests, links, axe, scroll, presence
- [x] Independent review

## Acceptance criteria

- Opening a `.md` with `#`, `##`, `###` headings, a bulleted list, a numbered list and `**bold**`
  shows headings at levels 1–3 in decreasing size, bullets and numbers before list items and a
  `strong` element; no Markdown marks are visible.
- The Preview switch shows the source (Monaco) and back; it is absent for `checkout.rs`.
- A change to the file's text shows in the preview.

## Test plan

- New e2e `editor.e2e.ts`: open a Markdown fixture written with `repoFile`; assert the preview's
  headings by role and level, list items' `::before` content (bullet and `1.`/`2.`), `strong`
  text, no visible `**`/`#`; toggle to source and back; a `.rs` file has no switch; a remote change
  (the mock's `repoFile` + disk look) shows in the preview.
- The test fails on dev (no preview region), passes with the fix.
- Run `editor.e2e.ts`, `live-editor.e2e.ts`, `terminal.e2e.ts`, `places.e2e.ts`,
  `filedrop.e2e.ts`, `menus.e2e.ts` in full.

## Decisions

- Preview replaces the source in place (GitHub, VS Code's "open preview" default) rather than a
  side-by-side split: the Editor panel is often narrow, and a split halves both. Rejected: a split
  view (cramped, and not "the preview by default"); a separate read-only viewer outside the Editor
  (a second way to open files, and no live text).
- The preview reuses `mdeditor.js` read-only instead of a Markdown library: it already renders the
  untrusted text safely and matches the composer's preview; a new dependency would bring an HTML
  sanitiser along. Tables and HTML stay as raw blocks, as in the composer.
- Choice per tab, not remembered across sessions: the request asks for the preview by default; a
  remembered "source" would hide it again for every later file.
- The Monaco model stays set while previewing, so live sharing and disk looks are unchanged; the
  person's presence sends no selection while they read the preview (a caret at the file's first
  character told teammates something false).
- A double-click on the preview shows the source, as VS Code's Markdown preview does
  (`markdown.preview.doubleClickToSwitchToEditor`, on by default) and as the composer's preview
  here does; it costs selecting a word by double-click there (a drag still selects). The source
  opens at Monaco's own cursor, not at the clicked block: blocks keep no source line.
- Each step redraws the whole preview, at most once per frame: 24 ms for `docs/api.md` (318 KB),
  about 0.7 s for a 1.4 MB file (review probe), and a selection in the preview is lost when a
  teammate types. An incremental render would be a renderer of its own; not worth it for the
  documents the Editor opens.

## Evidence

- Regression test first (commit 1256420fd, before the fix): `npx e2e run tests/editor.e2e.ts
  --grep "Markdown file opens formatted"` failed: `expect.poll(...).toBe(...) timed out … expected
  null to be 3` (no `Markdown preview` region).
- With the fix: the same test passes (headings `[[1,'Guide'],[2,'Steps'],[3,'Notes']]` with font
  sizes decreasing, `ol` items numbered by `counter(md-ol) "."`, `ul` items `•`, `strong` bold, no
  `**`, `# `, `1. `, `- ` in the text; switch, double-click, disk change, `.rs` without switch).
- Review round 1 (head a084995b4, request changes): tests added first (commit after it), the
  empty-file, links, axe and presence tests failing before the fix (`aria-pressed "true"`,
  `serious aria-prohibited-attr: div[data-type="hr"]`, bob still seeing `mkarp` at 0); the R4 and
  close tests pass, and fail with the reviewer's two mutations (line link left in preview; close
  leaving the region shown). With the fix: `editor`, `terminal`, `places`, `filedrop`,
  `live-editor`, `new-task`, `menus`, `loading`, `original-prompt` 177/177 passed.
- Review round 2 approved head 1113bfd3a (all round 1 findings fixed; 251 e2e tests and both
  mutations rechecked by the reviewer). Its minor fixed after it, test first: `[bad](./50%.md)` and
  `[frag](#100%)` threw `URIError: URI malformed` (2 page errors) and now look for the file as
  written; `[out](../../x.md)` toasts "is outside this folder"; a heading link scrolls only the
  preview. `editor.e2e.ts` and `terminal.e2e.ts` 76/76 passed. Left as nits, answered in the
  review: a double-click on a link to an open file shows its source, a link to a folder toasts
  "not found", repeated headings (`#again-1`) are not matched, a middle-click opens the raw link.
- Whole suites touched, 2026-12-10: `editor.e2e.ts` 36/36 passed; `places.e2e.ts` 22/22;
  `terminal.e2e.ts`, `filedrop.e2e.ts`, `live-editor.e2e.ts`, `menus.e2e.ts`, `playground.e2e.ts`,
  `attention.e2e.ts`, `loading.e2e.ts`, `terminals.e2e.ts`, `new-task.e2e.ts` passed (158 of 160
  with the two `places` tests fixed after). Before the test updates 9 editor and 2 places tests
  failed only because they typed into a Markdown file now shown as its preview.
- `scripts/dev quick` passed; `scripts/cargo test -p yulius --test main ui_contract::` 12 passed.
- Screenshots in both themes (playwright-core over `serve.py` on port 20107, kept in the ignored
  `target/shots/`): headings by size, numbers 1–3, nested bullets, bold and inline code, a quote.
- Not tested: a real `yulius serve` with a real browser (the mock serves the same files API
  shapes); very large Markdown files (each step redraws the whole preview once per frame).

