---
yulius-task: fcd4f614-de6d-4c27-b243-955d3dcc1fb1
status: in-progress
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

## Plan

- [x] Reproduce the raw Markdown in the Editor and find its cause
- [ ] Markdown tabs open in a formatted preview with a Preview switch, e2e-tested
- [ ] Existing editor e2e tests that type into Markdown files switch to source first
- [ ] Docs: product summary and changes
- [ ] Independent review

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
- The Monaco model stays set while previewing, so live sharing, presence and disk looks are
  unchanged.
