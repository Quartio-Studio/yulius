---
yulius-task: 9352e7b3-e5f1-4d0b-9f72-f0a9f228ea91
status: in-progress
---

# SPEC-709: English task titles and briefs, whatever language the request is in

Status: in-progress
Date: 2026-12-10
Owner: Yulius task #693
Scope authorization: task #693 (`/goal`): "Write task titles and briefs in concise English
regardless of the request language. Keep the original request available. Translate Polish
documentation and source comments across this repository, preserving localized UI copy, quotes,
test data and identifiers. Test Polish intake and agent-created tasks." Amends SPEC-001 TSK-011
(split proposals) and the task title rule of `tasks.rs`.

## Goal

Every new task gets a concise English title and a short English brief, whether its request is
written in English, Polish or any other language. The person's request stays the task's
request, word for word: the agent receives it as before, and the task page, `task_get` and the
briefing still show it.

## Context

Confirmed against `dev` at cbd38e0c7.

- **Titles today.** A task created without a title is named by `title_from_prompt`
  (`crates/yulius-app/src/tasks.rs`): the request's first non-empty line, cut at 80 characters.
  A Polish request gets a Polish title; a long English one gets its first rambling line
  ("it doesnt seem real, verify. I think it's much bigger - we've been running codex…", #585).
  The branch (`branch_for(number, title)`) is set from that title right after the record is
  inserted (`lifecycle.rs`), and the spec file name takes the branch's slug
  (`allocate_spec_path`), so the Polish words also end up, transliterated, in the branch and the
  spec name (`zrob-sklep-internetowy-z-platnosciami`).
- **No brief exists.** The briefing's "Your task" section quotes the request as the goal; the
  task page and `task_get` show the request (`prompt`). Nothing says, in English, what the task
  is for.
- **Split proposals** (`crates/yulius/src/wiring/split.rs`): one headless `claude -p` run on the
  small model with a fixed system prompt and a JSON schema. Its titles have the form "Area:
  what" but no language is asked for; the prompts copy the request's items word for word, which
  `check_proposal` enforces, so they must stay in the request's language.
- **Agent-created tasks** (`task_create`, `sandbox_task_create`): the agent writes the prompt and
  usually a title; the tool says nothing about language.
- **Polish in the repository** (checked with `git grep` for Polish letters and common Polish
  words outside the vendored Monaco bundle): no documentation or source comment is in Polish. All
  Polish text is test data (`żółw`, `Zażółć gęślą jaźń`, `błąd-ekranu.mp4`, `Popraw literówkę`),
  people's names (Michał, Bartłomiej), and quotes of people's own words in specs (SPEC-001 U-04,
  SPEC-500), each of which must stay as it is. The web UI has no Polish copy. So the translation
  part of the request needs no change; this spec records that finding.

## Requirements

- **ENG-001 Namer.** A namer port (`TaskNamer`) turns a request into `{title, brief}` in
  English. Its adapter is one headless Claude Code run like the split proposer's (small model,
  no tools, no MCP, no session, request on stdin, private config directory, bounded time and
  output, killed and reaped on timeout). The domain checks the answer: the title is one line of
  1 to 80 characters, the brief 1 to 600 characters; anything else is no answer.
- **ENG-002 When it runs.** Every task created through task creation (UI, API, MCP,
  automations, intake splits), except a fork, is named in the background right after its record
  is stored, on a Claude subscription of the pool. A task given a title keeps it and gets only
  the brief. No Claude subscription, a failed run or an unusable answer leaves the title derived
  from the request and no brief: creation never fails or waits for it.
- **ENG-003 Branch and spec follow the English title.** A task whose title is replaced before
  its first launch gets the branch of the new title (`feat/<n>-<english-slug>`), so its spec
  file is named in English too. The launch of a task waits for its naming (at most
  `NAMING_WAIT`, 45 s) before it creates the worktree; once a launch stopped waiting, the namer
  no longer changes the branch. A title a person changed meanwhile is never overwritten.
- **ENG-004 The original request stays.** The request (`prompt`) is never rewritten: the agent
  gets it as its first message as before, the task page and `task_get` show it, and the
  briefing quotes it as the goal. The brief is shown beside it: in the briefing's "Your task"
  section, in `task_get` and on the task page.
- **ENG-005 Polish intake.** The split proposer is asked for English titles whatever the
  request's language, while each task's prompt keeps its items word for word in their original
  language. A Polish request split this way passes `check_proposal`.
- **ENG-006 Agent-created tasks.** `task_create` and `sandbox_task_create` ask the agent for a
  concise English title and an English prompt whatever language the person writes in, with the
  person's own words quoted where they matter.
- **ENG-007 Edited request.** When a person changes a task's request (`task_edit`), its brief is
  made again from the new request; its title stays.

## Plan

- [ ] Namer domain check and port, with a Polish answer test
- [ ] Headless Claude runner shared by the split proposer and the namer adapter
- [ ] Task brief storage (migration 0097) and store methods
- [ ] Background naming at task creation, launch waits for it, branch follows the title
- [ ] Brief in task_get, the briefing and the task page; edited request renamed
- [ ] English titles in split proposals and in agent-created tasks
- [ ] Polish intake and agent-created task tests through the HTTP and MCP surface
- [ ] Real Claude probe with Polish requests, docs, ADR-0491 and changes
- [ ] Independent review approved and findings answered

## Acceptance criteria

- AC-1: A task created from the Polish request "Popraw literówkę w stopce strony głównej" with a
  namer answering `{"title": "Fix the typo in the home page footer", ...}` is titled in English,
  has the English brief, keeps the Polish request as its prompt, and its branch is
  `feat/<n>-fix-the-typo-in-the-home-page-footer`.
- AC-2: Without a namer, or when it fails or times out, the task keeps the title derived from the
  request, has no brief, and starts.
- AC-3: A launch that started while naming runs creates its worktree on the English branch; a
  title a person set meanwhile is kept.
- AC-4: A task created by an agent through `task_create` with a title keeps that title and gets a
  brief; one without a title is named like a person's.
- AC-5: A Polish request split into two tasks gets English titles and Polish prompts that carry
  every item word for word.
- AC-6: `task_get`, the briefing and the task page show the brief and the original request.

## Test plan

- Domain unit tests: the namer answer check (lengths, one line, Polish input untouched).
- Adapter unit tests with a fake `claude` script: request on stdin, parsed answer, timeout kill,
  bad answers.
- Store test: brief upsert and the conditional title/branch rename.
- Integration tests (`crates/yulius/tests/task_naming.rs`) with a fake namer: Polish request via
  `POST /api/sandboxes/{sid}/tasks`; failure fallback; launch waiting; person-edited title kept;
  MCP `task_create` from an agent; Polish split proposal through `/intake/proposal`.
- A real probe: `claude -p --model haiku` with the namer's system prompt and schema on Polish,
  English and mixed requests, results kept in the Evidence.

## Decisions

- **Name in the background, launch waits** (ADR-0491). Naming before the record is stored would
  add the run's seconds to every Enter; letting the task's own agent retitle itself comes after
  the branch and spec are named and never happens for prepared tasks. The background run with a
  bounded wait at launch keeps creation instant and names the branch in English.
- **The brief is a separate table** (`task_briefs`), not a `tasks` column: `TaskRecord` has 31
  literals across the workspace, and the brief is read only by a task's detail views.
- **A given title is kept.** A person's or an agent's title is their choice; the tool text asks
  agents for English titles instead.
- **No translation commit.** The repository holds no Polish documentation or comments; Polish
  test data, names and quotes stay as they are.
