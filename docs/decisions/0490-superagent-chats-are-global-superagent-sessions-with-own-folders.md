# 0490. Superagent chats are Global Superagent sessions, each in a folder of its own

## Status

Accepted. Specified in [SPEC-708](../../.ai/specs/SPEC-708-superagent-chats-replace-the-this-sandbox-and-all.md);
task #692 ("Replace “This sandbox” and “All sandboxes” with independent chats. Each chat can work
in every sandbox its owner may access"). Changes the one-per-person rule of
[0271](0271-a-global-superagent-acts-in-every-sandbox-of-its-person-through-yulius-tools-only.md)
and the two tabs of [0272](0272-the-two-superagents-are-tabs-of-one-panel.md); everything else
0271 decided (no built-in tools, the remote MCP's tools checked per call, withheld tools, its own
root) holds for every chat.

## Context

People want several independent conversations with Yulius, not one per sandbox plus one across
them: a chat about a release, another about keeping two clients in sync, each kept, named and
found again. Each must work in every sandbox its owner can access. A session with file and shell
tools runs inside one sandbox's containment (ADR-0003), so only a session that acts through
Yulius's tools can reach every sandbox; the Global Superagent is that session, one per person,
its conversation found as the newest transcript of its working folder. Claude Code keys its
transcripts by working folder.

## Decision

- **A chat is a Global Superagent session.** Each chat (table `superagent_chats`: title, pin,
  archive, folder) runs as a Cockpit shell marked `global` whose seat is (person, chat): the start
  lock, hosting, usage-limit moves, update refreshes and adoption after a restart work per chat.
  Its record (`shell.json` version 3) names the chat; a Yulius from before chats removes it.
- **One working folder per chat**, `users/<id>/superagent/chats/<chat id>`, under the same root
  and Claude Code config as before. "Its newest conversation" is then the chat's own: resume and
  `/clear` work as they did, and Yulius never has to tell Claude Code a session id. The Global
  Superagent's old folder `work` becomes the person's chat "Global Superagent" the first time
  their chats are read, so its conversation continues; a version 2 record is adopted as it.
- **Three chat sessions per person at most.** Opening a fourth ends the one opened least
  recently whose turn is not open (its conversation stays and resumes); with all three in a turn
  the open is refused. Two hundred chats not archived per person.
- **Access is checked where it is used.** Every project tool a chat calls is checked against its
  person's access at that moment, as before; its bearer also needs its chat not archived, read at
  every call, and archiving ends its session. A sandbox Superagent's conversation brought over
  as a chat is a copy, read from its person's home through folder handles that follow no link
  (ADR-0174); that chat opens, answers and is shown only while its person still sees the
  sandbox it began in.

## Alternatives

- **One session that switches conversations with `/resume`.** One process per person, but
  switching would cut a running turn, two chats could not work at once, and Yulius would have to
  drive Claude Code's menu to switch, which it cannot see reliably.
- **Name each chat's conversation with `--session-id` in one shared folder.** No folder per chat,
  but `/clear` inside a chat makes a new id Yulius would have to discover among every chat's
  transcripts, and the newest-transcript rule that resume, limit moves and checks rely on would
  stop meaning "this chat".

## Consequences

- A person can run up to three chats at once, each a Claude Code process on a pool subscription.
- `POST /api/superagent` (the `/superagent` link) opens the chat opened last, so earlier clients
  keep working.
- The sandbox Superagent is unchanged on the server (its checks and approval requests); only the
  panel stops offering it (SPEC-708 CHT-009). With its tab go the panel's view of its terminal,
  the banner for its lost link to Yulius and its Restart button; its requests show above the chat
  in its sandbox. The panel is the same in every sandbox and page and stays open across them.
