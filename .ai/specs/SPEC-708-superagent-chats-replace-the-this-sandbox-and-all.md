---
yulius-task: 446602c8-7a41-40cb-aad5-f4ee40d47663
status: done
---

# SPEC-708: Superagent chats replace the This sandbox and All sandboxes tabs

Status: done
Date: 2026-12-10
Owner: Yulius task #692
Scope authorization: task #692 (`/goal`): "Replace “This sandbox” and “All sandboxes” with
independent chats. Each chat can work in every sandbox its owner may access. Let the owner start,
name, pin, switch, resume and archive chats. After reload, each chat retains its history. Enforce
current permissions on every target and preserve existing conversations."
Changes the web UI of [SPEC-428](SPEC-428-this-2-superagents-thingy-should-be-some.md) (the two
tabs) and the one-per-person rule of [SPEC-427](SPEC-427-there-should-be-2-superagens-global-and.md)
GSA-001/GSA-005; decided in
[ADR-0490](../../docs/decisions/0490-superagent-chats-are-global-superagent-sessions-with-own-folders.md).

## Goal

The Superagent panel holds a person's **chats** instead of the two tabs This sandbox and All
sandboxes. A chat is an independent conversation that works in every sandbox its owner can
access, through Yulius's tools, with the owner's rights at the moment of each call. The owner
starts a chat, names it, pins it, switches between chats, resumes an earlier one and archives
it. A chat keeps its history: after a reload, a server restart or a usage-limit move it shows
and continues the same conversation. The conversations people already have, the Global
Superagent's and each sandbox Superagent's, become chats.

## Context

- The Global Superagent (SPEC-427, ADR-0271, `global_superagent.rs`) is already a session that
  works in every sandbox of its person: plain Claude Code without built-in tools, served the
  remote MCP's tools (`gs_` bearer), each project tool checked per call against the person's
  current access, vault, deploy and merge tools withheld. It is one per person: a Cockpit shell
  marked `global`, seat `Seat::Global`, working folder `users/<id>/superagent/work`, config in
  `users/<id>/superagent/.claude`, resuming the newest transcript of that folder's Claude
  project directory. It is hosted (registered) under a sandbox the person can work in.
- A sandbox's Superagent (SPEC-021/035, `cockpit.rs`) is one per (person, sandbox): Claude Code
  with file and shell tools in that sandbox's repository and containment, config in the person's
  home (`users/<id>/home/.claude`, which their task runs can write), transcripts keyed by the
  repository path. It also runs scheduled checks (SPEC-487 slice 9b) and asks for the person's
  approval on its panel (SPEC-335). A session with file and shell tools runs inside one
  sandbox's containment (ADR-0003), so it cannot work in every sandbox.
- The panel (`agent.js`, SPEC-428) shows This sandbox and All sandboxes as tabs; one Global view
  serves the page (SAT-004); the tab in front is remembered per browser (`yulius.superagentTab`).
- Shell records (`shell.json`) let a restarted server adopt a running Cockpit; a Global record has
  version 2, which a Yulius from before SPEC-427 removes instead of adopting.
- Shells without a viewer end after a day (`SHELL_IDLE_MS`); a Cockpit's conversation stays in
  its transcript, so the next open resumes it.

## Requirements

- CHT-001: a person has chats, stored server-side (table `superagent_chats`): an id, a title
  (1-80 characters after trimming, no control characters; "New chat" until named), whether it is
  pinned, when it was archived, created and last opened, its folder and, for a conversation
  brought over from a sandbox's Superagent, that sandbox. Only its owner lists, opens or changes
  it: anyone else's id is not found. At most 200 chats that are not archived per person.
- CHT-002: the API, for a signed-in person who can work in some sandbox (else 409 as GSA-001):
  `GET /api/superagent/chats[?archived=1]` lists their chats not archived (or only the archived
  ones), pinned first, then by last opened, newest first, each with `running`;
  `POST /api/superagent/chats {title?}` starts a new chat (201); `PATCH
  /api/superagent/chats/{id} {title?, pinned?, archived?}` renames, pins or unpins, archives or
  restores it; `POST /api/superagent/chats/{id}/open` returns its running session or starts it,
  resuming its own conversation, and marks it last opened. An archived chat is not opened (409
  "Restore this chat first").
- CHT-003: each chat's session is a Global Superagent session (GSA-002 to GSA-004 unchanged: no
  built-in tools, only Yulius's, its config in `users/<id>/superagent/.claude`) whose working
  folder is the chat's own (`users/<id>/superagent/chats/<chat id>`), so its Claude Code
  conversations are its own: it resumes the newest one there, after `/clear` its successor. Its
  seat is (person, chat): concurrent opens of one chat start one session; two chats run side by
  side. Hosting, the move after a lost host, usage-limit moves, update refreshes and adoption
  after a server restart (GSA-005) keep the chat. Its shell record has version 3 and names the
  chat, so a Yulius from before this change removes it instead of adopting it as a Global
  Superagent.
- CHT-004: at most 3 chat sessions of one person run at a time. Opening another ends the one of
  theirs opened least recently whose turn is not open (its conversation stays and resumes on its
  next open); when all 3 are in a turn, the open is refused (409 "Three chats are working: wait
  for one to finish its turn, or archive one").
- CHT-005: current permissions on every target: every project tool a chat calls is checked
  against its person's access at that moment (GSA-003); a chat's bearer stops working once the
  chat is archived (its session ends), its person is disabled or can work in no sandbox. A chat
  brought over from a sandbox's Superagent opens only while its person can still see that
  sandbox (else 403 "You no longer have access to the sandbox this conversation began in"); its
  listing says so (`origin_access: false`). Once that sight is lost, a running session of it
  ends at its next open or listing, and meanwhile its bearer and terminal are refused and it is
  not adopted after a restart. A failed GitHub lookup is that error, not a lost sight.
- CHT-006: existing conversations are kept. When a person's chats are first read after this
  change, the Global Superagent's folder (`work`) becomes their chat "Global Superagent", which
  resumes its conversation (a Global Superagent running then is adopted as that chat). In
  CHT-007's change, each sandbox Superagent conversation becomes a chat too.
- CHT-007: when a person's chats are listed, each sandbox they can work in whose Superagent has a
  conversation of theirs and that was not brought over before becomes a chat "<sandbox name>
  Superagent": its newest transcript (a regular file, not a link, at most 16 MiB) is copied into
  the chat's own conversations, so the chat resumes it. Each (person, sandbox) is brought over
  once (an archived or renamed one is not brought back). The sandbox's Superagent itself is not
  changed: its scheduled checks and requests (SPEC-335, SPEC-487) work as before.
- CHT-008: `POST /api/superagent` (the `/superagent` link, earlier clients) opens the person's
  chat opened last, starting "New chat" when they have none (concurrent calls start one);
  `POST /api/superagent/attachments` takes images while any chat of the caller runs, into the
  person's Global Superagent folder, which every chat of theirs reads at the same path.
- CHT-009: the web UI: the Superagent panel (title "Superagent") has no tabs any more, in a
  sandbox or outside one. Its head is a chat bar: the chat in front's title as a button that
  opens the chat list (pinned chats first with a pin icon, then the others by last opened, and
  "Archived chats", which lists those and restores one), "+ New chat", and a menu for the chat in
  front: Rename, Pin or Unpin, Archive. Under it the chat's note ("Works in every sandbox you can
  access, through Yulius: what runs where, tasks, CI, files and pull requests. Code work belongs
  in a task in its sandbox.") and its terminal, as the Global Superagent's (SPEC-430). Switching
  shows the other chat's session; the panel is the same in every sandbox and page (one view per
  page, as SAT-004).
- CHT-010: after a reload the panel shows the chat that was in front (remembered per browser,
  `yulius.superagentChat`; the chat opened last when that one is gone or archived), and its
  terminal shows its conversation: the running session's screen, or the resumed transcript.
- CHT-011: in a sandbox, requests of that sandbox's own Superagent (SPEC-335) still show in the
  panel above the chat until answered.

## Plan

- [x] Read the product context and related work, then write and validate the spec
- [x] A person's chats are stored with title, pin and archive and served by the chats API
- [x] Each chat runs its own Global Superagent session in its own folder and resumes its conversation
- [x] Chat sessions survive restarts, usage limits and updates, at most three per person
- [x] The Global Superagent's conversation is the person's first chat, and /api/superagent opens the chat opened last
- [x] Archiving a chat ends its session and refuses its bearer; chat tools check current access
- [x] Independent review of the chats server in a fresh session, findings fixed test-first
- [x] Each sandbox Superagent's conversation is brought over as a chat while its person can work there
- [x] Independent review of the brought-over conversations in a fresh session, findings fixed test-first
- [x] The Superagent panel shows chats instead of This sandbox and All sandboxes
- [x] The owner starts, renames, pins, switches, resumes and archives chats in the panel, and a reload keeps the chat
- [x] ADR, architecture, product, API docs and the changes log describe chats
- [x] Independent review of the chats panel in a fresh session, findings fixed test-first

## Acceptance criteria

- AC-CHT-1: alice creates two chats; both open at once into two sessions with distinct folders
  and bearers; each resumes its own conversation after its session ends; carol gets 404 for
  alice's chat; the listing puts the pinned one first; a fourth open with three in a turn is 409,
  with one idle it ends that one.
- AC-CHT-2: a server restart adopts a running chat with its chat id; a version 2 Global record is
  adopted as alice's "Global Superagent" chat, which resumes the old `work` conversation.
- AC-CHT-3: an archived chat's bearer is refused on `/mcp`; its open is 409; restored, it resumes
  its conversation. A chat's `task_create` in a sandbox alice lost is not found.
- AC-CHT-4: alice's sandbox Superagent transcript in `s1` becomes the chat "s1 Superagent" whose
  open resumes that conversation id; listed again, nothing is brought over twice; once alice
  cannot see `s1`, the chat's open is 403 and nothing more is brought over from there.
- AC-CHT-5 (e2e): the panel shows the chat bar and no This sandbox or All sandboxes tab; + New
  chat, rename, pin, switch, archive and restore work; after a reload the same chat and its
  terminal are in front; in a sandbox a request of its Superagent shows above the chat.

## Test plan

- Store unit tests (`yulius-store`): the chat rows, ordering, the bound, the import marks.
- Integration (`crates/yulius/tests/superagent_chats.rs`, reusing the `cockpit` fixture and the
  fake `claude`): AC-CHT-1 to AC-CHT-4 through the router and the real ptyhost;
  `global_superagent.rs` keeps passing with `POST /api/superagent` opening a chat.
- e2e (`e2e/tests/superagent-chats.e2e.ts`) against the mock: AC-CHT-5; `global-superagent`,
  `agent-panel` and `superagent-requests` updated for the panel without tabs.

## Decisions

- **A chat is a Global Superagent session, not a sandbox Superagent.** Only a session without
  file and shell tools can work in every sandbox: file and shell tools run inside one sandbox's
  containment (ADR-0003). The Global Superagent already acts in every sandbox with per-call
  checks of the person's current access, so a chat reuses its launch, tools and bearer checks.
- **One folder per chat.** Claude Code keys its conversations by working folder, so a chat's own
  folder makes "its newest conversation" its own (resume and `/clear` unchanged) without telling
  Claude Code a session id; the old Global folder `work` becomes the first chat as it is.
- **Copy a sandbox conversation, do not move or link it.** The sandbox's Superagent keeps running
  its checks and requests on its own transcript; a copy taken once, of a regular file, size
  bounded, makes the chat's conversation its own. It comes from the person's home, which their
  task runs can write, as the sandbox Superagent already reads it; the chat's tools are still
  checked per call and withhold merges, deploys and the vault.
- **Three live chats per person.** Each chat is a Claude Code process on a pool subscription;
  a bound keeps one person from holding many, and an idle chat loses nothing by ending.
- **The sandbox Superagent stays on the server.** Its scheduled checks and approval requests are
  their own features; only its panel tab goes.

## Evidence

Delivered in three pull requests: #1942 (the chats server, CHT-001 to CHT-006 and CHT-008), #1959
(sandbox Superagent conversations brought over, CHT-007, and the origin rule of CHT-005), and the
chats panel (CHT-009 to CHT-011, #1966). #1942 and #1959 merged on their own green Yulius CI runs
after an independent review approved their heads; #1966 is delivered the same way.

- Server (#1942, #1959): `cargo test -p yulius --test main` with `superagent_chats.rs` covering
  AC-CHT-1 to AC-CHT-4 through the router, the real ptyhost and the fake `claude`; the whole
  `yulius` test binary passed (3745 tests) and `yulius-app` (791) before #1959's review. Mutations
  of the origin checks (runtime chat, shell open, listing end, adoption, open's end, the viewer
  recheck, an unconfirmed loss counted as lost), of `opened_at`, the anchored walk and the cleanup
  each failed a test.
- Panel: the full e2e suite passed (1321 tests in 108 files) at 36bd0fb0f; after review round 1,
  `npx e2e run` of `superagent-chats` (21), `agent-panel`, `global-superagent`,
  `superagent-requests` and `places` passed (98 tests; AC-CHT-5: chat bar without tabs, + New chat,
  rename, pin, switch, archive and restore, the chat in front and its conversation after a reload,
  a request of the sandbox's Superagent above the chat, a chat whose sandbox was lost not opened).
  Before the rewrite the full e2e run had 50 failures in those four files, all on the removed tabs.
  Mutations of `chats.js` (not remembering the chat in front, no lost-origin branch, the opened-last
  choice taking a lost chat, pin not sent, archive keeping the chat listed) each failed a test, and
  after review round 1 eleven more (opened last as the first listed, no busy guard on + New chat, no
  release of the earlier terminal on a switch, Unpin sending `true`, no Undo, the chat shown on load
  not stored, no re-read after an archive, no focus on + New chat, no refresh after a refused open,
  the list opening after the keyboard moved on, the loading state inside the archived list), and
  after round 2 three more (the list opening only on a focused switcher, Undo offered before the
  archive's read, a refused open ignoring a lost origin).
- `npm run unit` (e2e/unit): 95 passed. `cargo test -p yulius --test main -- superagent
  global_superagent cockpit ui_contract` after merging dev: 176 passed.
- `python3 scripts/check_repository.py --sync-brand`, `--ui` and the default checks passed.
- Security scan: Vidoc is disabled for this project (`yulius security-scan` prints "Security scan
  disabled"); it did not run.
- Not tested: a live model session in a chat (the fake `claude` and the mock stand in for it) and a
  contained bubblewrap run of a chat on a real host.
- Follow-up: chats do not get the scheduled-check tools of the sandbox Superagent, which the web UI
  no longer opens; checks set earlier keep running. Managing checks again is issue #1968.
- Unrelated flake met on the way: the `test_compile_cache` Ctrl+Z test failed one `quality` run of
  #1959 and passed on rerun (issue #1960).
