# 0483. Contained Claude runs answer their own removal checks yes

## Status

Accepted for [SPEC-680](../../.ai/specs/SPEC-680-every-claude-question-like-this-should-b.md).
Replaces the fall-through to a person in [ADR-0435](0435-claude-returns-variable-path-cleanup-to-the-calling-agent.md);
its checked retry stays.

## Context

Claude Code runs contained tasks in bypass-permissions mode, yet its `dangerousRemoval` safety
check still asks a person "Do you want to proceed? 1. Yes 2. No" about some Bash scripts: one it
cannot read as the shell will (a Python here-document followed by `npx` lines, which removes
nothing), a removal with a redirect, a removal inside a shell job or an `rm` function. The task
reports "needs you" until someone answers, and Claude Code blocks the command when its countdown
ends. The owner asked that every such question be answered yes. ADR-0435's local PermissionRequest
answer covered only an ordinary variable-path or root-level `rm`, with a checked retry, and left
every other question to the person. The event carries no reason. Claude Code 2.1.332 sends an
empty suggestion list for its own safety checks (the removal check, an unfinished check), also when
a person's ask rule matches the same script, and no list at all for an ask rule alone: the event
cannot tell a safety check with a matching ask rule from one without.

## Decision

The local PermissionRequest answer of a contained Claude run (matcher `Bash`, registered only for
contained launches) answers a bypass-mode question with no suggestions itself: with ADR-0435's
checked retry where it applies, which also guards empty variables, otherwise with
`{"behavior": "allow"}` unless a Claude settings file the run reads holds a Bash ask rule or
cannot be read or judged: then the person is asked, as they chose. The files are the configuration
folder's `settings.json` and cached server-managed `remote-settings.json`, the shared and local
files of the project, of a linked worktree's main checkout (every task's worktree is one) and of
every folder above either, and the managed files in `/etc/claude-code`. The run's containment ([ADR-0003](0003-sandbox-isolation.md)) is the
boundary, as it is for every command bypass mode already runs unasked; Claude Code's check looks
at `rm` spellings only, and the same deletion by any other command was never asked about.
Questions with suggestions or none, other tools and modes, uncontained runs and unreadable input
keep Claude Code's own handling. Real Claude Code 2.1.332 shows no dialog and fires no
`permission_prompt` Notification after an `allow`.

## Alternatives

- Typing "1" into the terminal when the dialog shows: the screen may already show another dialog
  by the time the keys arrive (ADR-0435), and the Notification has already reported "needs you".
- Claude Code's `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` waiver: undocumented, and it
  switches itself off while any PermissionRequest hook is registered (Yulius registers one) and in
  child sessions.
- Keeping the person in the loop for removals the retry cannot rewrite: the request rejects it; a
  person answering such dialogs approves them without more information than the agent had.

## Consequences

Settings sources Claude Code has beyond these files (a managed-settings helper program,
session-scoped rules) are not read; Yulius configures none. A removal the checked retry cannot
rewrite runs as written, inside the run's containment: it can
reach what the run can write, the shared sandbox directory included, as `find -delete` or a
script always could. A running session already calls `yulius hook claude PermissionRequest`; it
gets the new answer once the `yulius` executable it sees is the new one, at the latest when Yulius
next launches it.
