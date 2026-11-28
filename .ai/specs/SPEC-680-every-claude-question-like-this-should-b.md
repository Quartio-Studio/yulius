---
yulius-task: 9cb7fe69-74ef-4ad9-ab82-30099113118e
status: done
---

# SPEC-680 A contained Claude task answers its own removal checks "yes"

## Goal

Claude Code's own "dangerous removal" question in a contained task ("Claude Code can't be sure it
read this command the way the shell will, so it can't rule out a dangerous removal. Do you want to
proceed? 1. Yes 2. No") is answered "yes" without a person, and the task never reports "needs you"
for it. Issue #1855.

## Context

- Symptom (the request's screenshot, project quartio-ops task #21): a contained Claude task in
  bypass-permissions mode shows the dialog above for a Python here-document followed by `npx`
  lines; it removes nothing. The task shows "Needs your action", and Claude Code blocks the command
  by itself when its countdown ends.
- Claude Code 2.1.332 keeps a `dangerousRemoval` safety check in bypass mode (`bypassImmune` in its
  circuit-breaker table). Its question reaches the `PermissionRequest` hook before the dialog.
- Root cause: Yulius's local PermissionRequest answer
  (`crates/yulius-harness/src/cleanup_permission.rs`, SPEC-596, ADR-0435) answers one shape only,
  an ordinary `rm` with a variable or root-level path, with a checked `yulius remove` retry. Every
  other request returns nothing, so Claude Code asks the person and fires its `permission_prompt`
  Notification, which Yulius reports as "needs you". SPEC-596's tests asserted that fall-through
  on purpose; ADR-0435 rejected approving a whole tool call.
- Probe (real Claude Code 2.1.332 in a PTY against a local Messages API stub,
  `--dangerously-skip-permissions`, `$HOME/.cache/t664`): the event is
  `{"hook_event_name":"PermissionRequest","permission_mode":"bypassPermissions","tool_name":"Bash","permission_suggestions":[],"tool_input":{...}}`
  with no reason field. Without an answer the dialog shows and a Notification fires. With
  `{"decision":{"behavior":"allow"}}` there is no dialog and no Notification, and the command runs
  (two scratch directories removed).
- Claude Code's `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` waiver turns itself off while any
  PermissionRequest hook is registered (Yulius registers one) and in child sessions.
- The hook is registered only for contained launches, with matcher `Bash`
  (`crates/yulius-harness/src/launch.rs`); the run's containment is the security boundary
  (ADR-0003).

## Requirements

- **AYS-001** In a contained Claude run, a Bash `PermissionRequest` in `bypassPermissions` mode with
  an empty suggestion list (a Yes/No question of Claude's own safety checks) is answered locally:
  with SPEC-596's checked retry when CLR-001 applies, otherwise with `allow`. The same answer
  reaches the main agent and a worker.
- **AYS-002** Other tools, other permission modes, requests with suggestions or with none (a
  person's ask rule alone), uncontained launches, other hook events and harnesses, and malformed,
  command-less or oversized input keep Claude's usual handling (no output). So does a question no
  retry covers while a Claude settings file the run reads holds a Bash ask rule (`Bash`,
  `Bash(...)`) or cannot be read or judged: Claude sends a removal check that also matches an ask
  rule exactly like the check alone.

## Plan

- [x] Reproduce the question with the real Claude Code and confirm the cause
- [x] Answer the remaining bypass-mode Bash questions yes, test-first
- [x] Record the decision and the documents
- [x] Keep a person's Bash ask rule (review round 1)
- [x] Read the main checkout's and remote settings (review round 2)
- [x] Answer the round-3 review

## Acceptance criteria

- **AC-1** The hook answers `allow` for the bypass-mode Bash requests SPEC-596 left to the person
  (a here-document script, a removal with a redirect, a job, an `rm` function, an unrelated
  command), for a main agent and a worker.
- **AC-2** The SPEC-596 shapes still get their non-interrupting retry.
- **AC-3** Non-Bash tools, plan mode, other events, suggestions present, null or absent, no
  command, invalid JSON and oversized input give no output; so does a question no retry covers
  while a settings file holds a Bash ask rule or cannot be judged.
- **AC-4** The real Claude Code runs an allowed command with no dialog and no Notification.

## Test plan

`crates/yulius-harness/tests/hook_client.rs`: the SPEC-596 test's fall-through list becomes an
`allow` list; the field-variation list keeps no output and gains a missing command. Run the hook
and launch test binaries in full. Probe the real CLI with the stub API.

## Decisions

Answer `allow` from the existing local hook rather than typing "1" into the terminal or setting
Claude Code's undocumented waiver: [ADR-0483](../../docs/decisions/0483-contained-claude-runs-answer-their-removal-checks-yes.md).
Keep SPEC-596's retry where it applies: it needs no person either and guards empty variables.
Keep the empty-suggestions condition and add the ask-rule check (review round 1): Claude Code
2.1.332 sends no list for an ask rule alone, but an empty one for a removal check that also matches
an ask rule, so only the settings files tell them apart. The hook reads the files Claude Code
reads (configuration folder and its cached server-managed settings, project, a linked worktree's
main checkout, every folder above either, managed) and fails closed (review rounds 1 and 2). The
retry stays even with an ask rule: it approves nothing, and `yulius remove` removes only the task's
own files.

## Evidence

- Regression first (`98eff0cb4`): `claude_scratch_removal_permission_returns_a_checked_retry`
  failed on the dev code with `EOF while parsing a value` (the hook answered nothing) for the first
  former fall-through command; with the fix (`87daa0c05`) it passes.
- `scripts/cargo nextest run -p yulius-harness --test hook_client --test launch`: 58 tests run, 58
  passed. `scripts/cargo clippy -p yulius-harness --all-targets`: no warnings. `scripts/dev quick`:
  repository contracts and `cargo fmt --check` passed.
- Real Claude Code 2.1.332 in a PTY against a local Messages API stub, `--dangerously-skip-permissions`,
  `IS_SANDBOX=1` (scripts in `$HOME/.cache/t664`): with no hook answer the removal dialog showed and a
  `permission_prompt` Notification fired; with the built `target/debug/yulius hook claude
  PermissionRequest` a loop removing `$S/$d 2>/dev/null` (outside the retry's shapes) got
  `{"behavior":"allow"}`, ran, removed both scratch directories, with no dialog and no Notification;
  the SPEC-596 loop still got the checked retry, with no dialog and no Notification.
- Not reproduced: the screenshot's exact script (its top is cut off). Twelve here-document and
  quoting variants ran unasked on 2.1.332; the event carries no reason, so the answer does not
  depend on which part of the safety check asked.
- Review round 1 (request changes at `e85dcf67c`): a person's ask rule matching a script the removal
  check also flags came as the same event and got `allow`. `5b5b8f643` adds the settings check;
  `a_persons_bash_ask_rule_keeps_claudes_question` covers each settings location, malformed,
  non-array, non-string and oversized rules, a missing or relative project folder and `$HOME/.claude`;
  the managed folder and its drop-ins are covered by the module's unit test. Mutations at the
  committed fix: always allowing failed the new test; treating an absent suggestion list as empty
  failed `claude_bypass_questions_get_a_checked_retry_or_yes`.
- `scripts/cargo nextest run -p yulius-harness --test hook_client --test launch --lib`: 213 tests,
  213 passed.
- Real Claude Code 2.1.332 with the rebuilt hook and a project `.claude/settings.json` holding
  `{"permissions":{"ask":["Bash(rm:*)"]}}`: the hook answered nothing, the dialog stayed and the
  Notification fired, nothing was removed; with `{}` it answered `allow` and the loop ran unasked.
- Review round 2 (request changes at `69ee1983f`): in a linked worktree an ask rule in the main
  checkout's `.claude/settings.local.json` still got `allow`; `remote-settings.json` was not read.
  Regression tests first (`a_bash_ask_rule_in_the_main_checkout_keeps_claudes_question`, absolute and
  relative `gitdir`, broken links, a `.git` folder; the remote settings and empty-file cases in
  `a_persons_bash_ask_rule_keeps_claudes_question`) failed at that head, then `44c075208` made
  them pass. Dropping the main checkout's folders fails the new test. 214 harness tests pass.
- Real Claude Code 2.1.332 in a `git worktree add` checkout whose main checkout's
  `.claude/settings.local.json` holds `Bash(rm:*)`: the hook answered nothing and the dialog stayed;
  with `{}` there it answered `allow`. This sandbox's own main checkout, configuration folder and
  remote settings hold no ask rule, so its tasks keep the automatic yes.
- The integration tests also read the host's `/etc/claude-code` and the folders above the temporary
  folder: a host with a Bash ask rule there fails them (red, never falsely green).
- Review round 3 approved `d69f80d7d` ("approve: the round-2 major is fixed and I reproduced the
  fix with real Claude Code 2.1.332 and the hook built from this head"); Yulius CI passed there. Its
  nits (a `.git` symlink to a link file; no test for a `gitdir` without `commondir`) cover layouts
  Yulius does not create, and the second branch only adds folders to check.
