# 0491. New tasks are named in English in the background

## Status

Accepted (2026-12-10). Specified in
[SPEC-709](../../.ai/specs/SPEC-709-english-task-titles-and-briefs-whatever-language.md); task
#693 ("Write task titles and briefs in concise English regardless of the request language. Keep
the original request available."). Amends SPEC-001 TSK-011 (split proposals) and the title rule
of `tasks.rs`.

## Context

- A task created without a title was named by its request's first line, cut at 80 characters: a
  Polish request got a Polish title, a long English one its first rambling line. The branch
  (`feat/<n>-<slug of the title>`) and the spec file (`SPEC-NNN-<branch slug>.md`) follow that
  title, so the Polish words also landed, transliterated, in branch and spec names.
- Nothing said in English what a task was for: the briefing, the task page and `task_get` show
  the request as the person wrote it.
- Yulius already runs one headless Claude Code run per split proposal (small model, no tools, no
  MCP, no session, request on stdin, bounded, ADR-16 of SPEC-002).
- The branch is set right after the task record is stored, and a queued task's launch can start
  at once; the worktree is created from that branch.

## Decision

- **A task namer** (port `TaskNamer`, adapter `wiring/naming.rs`) is one headless Claude Code run
  of the same kind as the split proposer, sharing its runner: it turns a request in any language
  into a concise English title (at most 80 characters) and a brief (at most 600 characters). The
  domain's `check_name` refuses anything else. It runs on a Claude subscription of the pool, like
  a split proposal, whatever harness the task itself runs on. At most two namer runs go at once;
  later namings wait for a run in creation order, at most eight of them and each at most 15 s. A
  naming refused at either bound is no name, like a failed run.
- **Every new task but a fork is named in the background** right after it is stored. Creation
  never waits and never fails because of it. The title is replaced only while it is still the one
  derived from the request; a title a person or an agent gave stays, and gets only the brief. A
  person's new request (`task_edit`, or a message queued before the start) gets a new brief; its
  title stays. A newer naming of a task supersedes an older one still running, which then writes
  nothing, so the newest request's brief is kept whichever namer answers last.
- **The start waits for the name** that may retitle its task, until 45 s after the task's first
  naming began (the namer's own bound is 30 s), before it takes the launch lock, so other starts go
  on meanwhile; it follows a newer naming of a replaced request, and a naming that only briefs is
  not waited for. Under the lock, before the worktree is created, the task is read
  again: the branch and the spec are named after the English title. A naming still running then
  is marked abandoned under its lock, and a late namer changes the title and brief but never the
  branch.
- **The request is never rewritten.** The agent gets it as its first message, the briefing
  quotes it as the goal after a `Brief:` line, `task_get` shows `brief` beside `prompt`, and the
  task overview has a Request card with the brief and the original request folded under it. The
  brief is the request's words: another person's personal task withholds it like its request
  (SPEC-625 PSV-004), and in a tight briefing it shrinks, then drops, before an optional part
  loses its heading.
- **The brief is its own table** (`task_briefs`, migration 0099, removed with the task).
- Split proposals ask for English titles while each task's prompt keeps its items word for word
  in the request's language; `task_create` asks agents for an English title and prompt.

## Alternatives

- **Name the task before it is stored.** Rejected: a headless Claude run takes seconds, and every
  Enter in the composer, every agent's `task_create` and every automation would wait for it, or
  fail when Claude does.
- **Let the task's own agent retitle itself** (a `task_rename` tool and a briefing rule).
  Rejected: the branch and the spec are named before its first turn, a prepared or chained task
  shows the raw title until it starts, and every agent would spend a turn of its larger model on
  it.
- **Translate the request and give the agent the translation.** Rejected: the person's own words
  are the specification; a translation can lose a detail, and the request asks to keep the
  original available.
- **Detect the language and name only non-English requests.** Rejected: a long English first line
  is no better a title, and a language guess on short or mixed text is unreliable.

## Consequences

- Each new task costs one small-model run on a Claude subscription, as a split proposal does.
  Without a Claude subscription, or when the run fails, the task keeps the title its request
  gives and has no brief.
- A queued task's first launch may wait up to 45 s for its name; normally a few seconds.
- The request of a Codex or Antigravity task also goes to Anthropic to be named, as a split
  proposal's does; requests Yulius writes itself (onboarding, imported sessions, automation runs)
  are named too.
- Namings live in the server's memory: a task created just before a restart keeps its derived
  title and has no brief.
- To reverse it: drop `.with_namer(...)` in `serve.rs`; titles come from requests again and no
  brief is written, while stored briefs stay shown.
