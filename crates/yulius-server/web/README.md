# Yulius web UI

Static single-page UI for `yulius serve`. It implements the workspace interface from
[SPEC-001 §6](../../../.ai/specs/SPEC-001-yulius-product.md) against the HTTP/WebSocket
contract in [docs/api.md](../../../docs/api.md). Per SPEC-002 ADR-01 it is plain ES modules
with vendored xterm.js: no framework, no build step and no Node toolchain at runtime.

## Serving contract (for the Rust server)

- Serve `index.html` at `/` **and** for every UI path (history API routing): `/setup`,
  `/signin`, `/join`, `/device`, `/archived`, `/settings`, `/design`, `/admin/*` and `/s/*` (including `/s/<slug>/sessions[/<id>]`) — except anything under `/api/`.
- Serve `assets/**` at `/assets/...` with the usual content types (`.js` and `.mjs` as
  `text/javascript`, `.css`, `.png`). Assets are referenced by absolute `/assets/` paths.
- Nothing is loaded from other origins: no CDNs, remote fonts or external images (a brand font is
  self-hosted under `assets/fonts/`). The server sends a strict `Content-Security-Policy`, kept in
  one file, [`src/content-security-policy.txt`](../src/content-security-policy.txt)
  ([ADR-0338](../../../docs/decisions/0338-the-web-ui-runs-under-a-strict-content-security-policy.md)):

  ```
  default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline';
  img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self' data:;
  connect-src 'self'; worker-src 'self' blob:; frame-src 'none'; object-src 'none';
  base-uri 'none'; frame-ancestors 'none'
  ```

  There are no inline scripts (`boot.js` is a file) and nothing is evaluated (Monaco and the shader
  library fall back when `eval` is refused). xterm and Monaco add `<style>` elements, hence
  `'unsafe-inline'` for styles; our own inline styles are set through the style object, with
  computed values only (bar widths, indentation). The editor (Monaco) needs `font-src data:` for
  its icon font and `worker-src blob:` for its language workers. The browser panel draws the
  sandbox Chrome's video (WebCodecs) and JPEG frames (`blob:`) on a canvas and opens preview
  origins only in new windows. The e2e server (`e2e/serve.py`) sends the same file (a lab page,
  `?lab=`, may also load Google Fonts), and `e2e/tests/support.ts` fails a test on any load the
  policy refuses in the page itself (not in a tab it opens or a worker). Attached recordings
  open from `blob:` URLs (`media-src`); the GitHub App's manifest is posted to GitHub from a
  tab the page opens, so there is no `form-action`; `boot.js` makes the app refuse to run inside
  any frame.
- `README.md` files are documentation and need not be embedded. The mock (`assets/mock.js` and
  `assets/mock/`) is not embedded either: it runs the e2e suite and local UI work from this directory, and a real instance answers
  a page link with `?mock=1` by redirecting to the same page without it (ADR-0206).

## Layout of the code

| File | Responsibility |
| --- | --- |
| `index.html` | Page shell; loads `assets/tokens.css`, `assets/styles.css` and `assets/app.js` (`type=module`) and preloads the terminal typeface (IBM Plex Mono, regular). xterm and its stylesheet load with the first terminal (`terminal.js`). |
| `assets/app.js` | Entry point: boot (setup → sign-in → workspace), route dispatch, composition of the layout, link handling. |
| `assets/api.js` | HTTP client (`X-Yulius-CSRF` on every non-GET, `{"error":{code,message}}` → `ApiError`, 30 s timeout) and the transport abstraction. |
| `assets/router.js` | Routes and links; history API paths, hash paths in mock mode; recognizes Yulius links. Remembers where each sandbox and sandbox page was left (`sessionStorage` `yulius.places`, this tab only, forgotten at sign-out and expiry); links marked `data-restore` go back there (SPEC-113). |
| `assets/store.js` | State store (sandboxes in the person's tab order, and the ones they hid from the tab row, `localStorage` `yulius.hiddenSandboxes.<user id>`, SPEC-703; tasks per sandbox, browser action requests, pull requests per sandbox from the Git overview) and the `/api/events` client. The pull requests the last overview read said are kept per user in `localStorage` (`yulius.pulls.<user>.<sandbox>`) and shown at once after a reload, for a sandbox a view watches, until the page's own read replaces them (dropped if it fails; SPEC-104); removed at sign-out and when the session expires. |
| `assets/termsocket.js` | WebSocket protocol code: binary frame parsing, `ReconnectingSocket` (backoff 0.5–10 s, bounded attempts, 4008 → immediate resync), `TerminalSocket`. |
| `assets/terminal.js` | Terminal views on demand: returns the view at once and loads `terminal-core.js`, xterm, `xterm.css` and the terminal typeface together with the first terminal (or on idle after sign-in, `preloadTerminal()`). |
| `assets/terminal-core.js` | xterm view: fit/resize, controller handover, read-only banner, floating reconnect notices, exit banners, web links and OSC 8 links. It appears once at its final size and font: fitted before connecting (`?cols=&rows=`), hidden under a placeholder until the first state and screen are drawn (F 2026-10-09). |
| `assets/layout.js` | Sandbox tab row (All sandboxes, the sandboxes, Hidden (N) — the sandboxes the person hid with the tab menu's Hide from tab row, each shown again from its list, SPEC-703 —, +, Status panel, notifications, tools toggle — the Superagent is first in the rail under it, SPEC-132) and the sidebar (wordmark, navigation — Tasks, Git, CI/CD, Secrets, Dashboard, then a More disclosure for Sessions, Workflows, Skills, Automations and MCP, SPEC-029 —, active task list — each row's state, task number `#N`, pull request chip `PR #N`, title and time, the time and then the chip giving way in a narrow sidebar (SPEC-122, ADR-0099) —, user menu at its foot, beside the superadmin's Update button from `updates.js`); the sidebar's width is dragged on its edge, kept per user and clamped so the rail and a 360 px centre stay in the window (with a panel open it gives way first, down to 200 px). |
| `assets/splitter.js` | Column splitters (UI-044) for the sidebar, the editor's explorer and the tool panel: a quiet grip that is a focusable separator (←/→, Shift for 64 px steps, Home/End; double-click resets), and the widths kept per user in `localStorage` (`yulius.layout.<user id>`: `sidebar` and `explorer` in px, `panel-<tool>` as a share of the work area). Phones have none. |
| `assets/pages/home.js` | Home (UI-045), the default view at `/`: every sandbox as a card (repository, running / needs you / queued, last activity from its tasks, Open and New task), Import and Create; with no sandbox, the first steps and the GitHub notes; without a usable Claude account, Connect Claude in their place (`claude.js`). |
| `assets/notifications.js` | Notification center (UI-020, UI-028): the bell, its panel with the All / Unread filter, entries derived from the event stream and the server's notices (`/api/me/notices`, `notice.posted`, `notice.removed`; SPEC-624); one entry per key, each with an expiry (`EXPIRES_MS` by kind, never while it waits for a decision), pruned at its time; kept per user in `localStorage`, bounded to 100; Clear dismisses the server's notices; optional OS notifications while the tab is hidden. |
| `assets/pages/gittask.js` | Git → a task's review (UI-031): Changes (file tree, unified or split diff, wrap), Commits, Branch and Go to task; reads `/api/tasks/{tid}/changes` and `/commits`. |
| `assets/pages/sessions.js` | Sessions (UI-049): the sandbox's task and imported Claude Code sessions with kind and person filters and full-text search (matches marked), and one session's read-only transcript printed as Claude Code's TUI (SPEC-075) — `>` prompts and slash commands, `⏺` messages and tool calls with `⎿` results folded to their first lines, edits as diffs, in a faded palette (`--session-*`) with a locked prompt box and a pixel-art spider web that sticks in the corner while its spider climbs, and a pixel-art cockroach that runs across now and then (SPEC-101; nothing moves under reduced motion), a search match opened at its line; Continue in a new task and Delete for imported sessions; "Add your sessions" explains `yulius onboard`. |
| `assets/agent.js` | A Superagent chat's session (`createChatSession`, SPEC-708): its terminal, opened or started on its first show (resuming the chat's conversation) by `POST /api/superagent/chats/{id}/open` and shown on the shell terminal protocol, typed into by its person alone (SPEC-430), followed to a new session after a usage-limit move or an update, Start again after it stops; images pasted or dropped on it go to the person's folder (`POST /api/superagent/attachments`, SPEC-433). Also the requests a sandbox's own Superagent leaves for its person (`createRequests`, SPEC-335, SPEC-442). |
| `assets/chats.js` | The Superagent panel (SPEC-708 CHT-009): the person's chats in every sandbox and page, with no tabs. A chat bar (the chat in front's title opening the list, pinned first, then by last opened, and Archived chats with Restore; + New chat; Rename, Pin or Unpin, Archive), the chats' note and the chat's session; one shared chats view moves to the panel that shows it, the chat in front is remembered per browser (`yulius.superagentChat`), and a chat begun in a sandbox the person no longer sees (`origin_access: false`) says so instead of opening. In a sandbox its own Superagent's requests show above the chat. |
| `assets/taskgraph.js` | The Tasks page's Graph view (SPEC-164, ADR-0135): from the task summaries, the queue in start order (supertasks first, then by `state_since`), the open tasks that still wait on a chain or a start rule (each `#N` it names; `chained` tasks only) or a supertask hold, laid out in columns by longest path (rows by barycenter, cycles ignored for the columns) as card links over SVG arrows (solid, dashed, dotted; faded for a task that is not open, a ghost for one not in the list), the prepared tasks and the rest. |
| `assets/pages/taskinfo.js` | Tasks → a task's overview (UI-032): state, times, plan, changes, usage, details and sessions, with Review changes and Go to task. |
| `assets/mdeditor.js` | A Notion-like block editor for Markdown (UI-033): formatted blocks, frontmatter as properties, "/" menu, Markdown shortcuts, selection toolbar, source view; untrusted text, no HTML parsing. Read-only, its headings are `role="heading"` at their Markdown level. |
| `assets/pages/skilledit.js` | A skill's page: its SKILL.md in the block editor with Save (⌘S), read-only where it may not be edited, and an unsaved-changes guard. |
| `assets/shortcuts.js` | Keyboard shortcuts (UI-029): platform key names (`NEW_TASK_KEYS`, `HOME_KEYS`, `SAVE_KEYS`, `WRAP_KEYS`, `IS_MAC`) and the ⌘/ sheet listing every shortcut — update it when a handler changes. |
| `assets/watchview.js` | A task someone else owns, as its watchers see it (SPEC-179): the session printed by the Sessions view's renderer (`transcriptEntries`) in the terminal's colours, the tail first and then the lines from `end` every 1.5 s while the task is live and the page shown (`GET /api/tasks/{tid}/transcript`), following the bottom through every change of height (a `ResizeObserver`, SPEC-185) until the reader scrolls up, then offering "New messages"; a `✻ Working… (1m 23s)` line that moves as Claude Code's spinner (frames turning in CSS, a light through the words, the time worked from `working_since`, SPEC-190) and a locked "@owner is at the keyboard · you are watching" line. |
| `assets/taskview.js` | Task view (step strip with the "Auto → Goal · Feature" label, terminal — or, for someone else's task, the live transcript with the control card above it — phone quick-input bar, the attention bar and the queue card). |
| `assets/composer.js` | The new-task composer (a tray of the uploaded files above the prompt, SPEC-150, where an image opens large, × removes a file and a tile drags into the text; rounded prompt box with mode and workflow — Auto by default — run after, model and effort pickers, Preview and the ↑ Start button; Enter adds a line, ⌘/Ctrl+Enter starts; the working status and the split card below the box). |
| `assets/taskview/attention.js` | The task view's attention bar over the terminal: what the task needs (a `needs_you` request, a browser request, or the reason of its `needs_attention` flag from the task's `attention`, SPEC-472), control of someone else's task, and the reply field. |
| `assets/taskview/queue.js` | The task view's queue card: messages queued into the request of a task that waits and has not started (SPEC-052), with files pasted or dropped into the box. |
| `assets/mdinput.js` | Markdown while typing in a plain textarea (UI-021): list continuation and ending on Enter, Tab / Shift+Tab indent (Esc, then Tab, leaves), ⌘B / ⌘I wrap, code fences close, ⌘/Ctrl+Enter submits; edits through the editing command so undo works; IME-safe. |
| `assets/drafts.js` | The new-task composer's drafts (SPEC-026): per user and sandbox, the prompt, attached files (with small stored thumbnails) and choices wait while the person visits other pages or reloads (`localStorage` `yulius.draft.<user>.<sandbox>`); cleared when the task starts and at sign-out. |
| `assets/promptinput.js` | The new-task prompt with its files inside the text (SPEC-124): a `contenteditable` text box whose pasted or dropped files land at the caret (the drop point) as inline atoms one line high (SPEC-150), an image as `Image N`, another file as a chip with its name; an atom edits as one character, moves by drag or by cut and paste, `place` puts a file at the caret or where a tray thumbnail is dropped (`PLACE_TYPE`) and `remove` takes a file's atoms out, and the box keeps its own undo history (files included). Plain text only; the Markdown keys of `mdinput.js`; `value` is the prompt with each file as `@'<path>'` where it sits. Also `placeFiles`, which puts files at their markers in formatted text (Preview, the original prompt). |
| `assets/promptparts.js` | Reads a prompt as the server does (`Request::parse`, SPEC-124): its text and attached files in order, an inline `@'<path>'` mention or an older `@path` line each a file. Used by the mock, the composer's drafts and the original prompt view. |
| `assets/intake.js` | Task intake (TSK-011..013): the split check, the split card (shimmering rows, then compact rows with collapsed prompts and one primary action), the working status line, "Run after" candidates and the held-prompt card. |
| `assets/quotes.js` | 52 quotes about building great things (well-documented authors only); one shows at random above the composer. |
| `assets/models.js` | Models (grouped by provider, each naming its harness) and effort levels the composer offers. |
| `assets/panels.js` | Right rail and resizable panel: Superagent (its chats, `chats.js`), Browser, Backlog (`backlog.js`), and under More at the rail's foot (open by the person's choice, `localStorage` `yulius.railMoreOpen`, or while one of its tools is open, SPEC-703) Editor, Shell (the user's own terminals in this sandbox as tabs: opens one at once, "+" for more, rename with F2 or a double-click; new ones start in the sandbox repository or the task worktree), Notes (`notes.js`); hosts the browser panel. There are no Messages (SPEC-028). One tool is open at a time (`aria-pressed`), remembered per sandbox; the Agent, Browser, Editor and Shell views of the 3 sandboxes used last survive a switch, hidden (SPEC-113); each tool's width is remembered per user (`splitter.js`) and re-fitted when the window narrows or the sidebar widens, so it never pushes the rail out of the window. |
| `assets/backlog.js` | The sandbox's Backlog in the tools rail (SPEC-703): `GET/POST/DELETE /api/sandboxes/{sid}/backlog`; a field (Enter or Add), the items oldest first with author and age, Start task (always a new draft of the composer holding the text, `drafts.js`; on the composer page the route refreshes in place; the item stays) and Remove; the keyboard keeps its place across re-renders; `emptyState`/`loadError`; readers see the list only; `backlog.changed` and a resync list the items again. |
| `assets/notes.js` | Notes in the tools rail (SPEC-041): the "This sandbox", "Team" and "Me" (the person's own, `/api/me/notes`, SPEC-103) notepads as tabs (the last one remembered per browser), saved 600 ms after typing and on blur, hide or `pagehide` (`PUT …/notes` with the revision the edit started from); a failed save retries with growing pauses; a teammate's `note.updated` reloads an idle notepad; a stale save (409) offers Keep mine / Use theirs; readers see sandbox notes read-only. |
| `assets/editorview.js` | The built-in editor (EDT-001..005): explorer (its width dragged on its edge and kept per user), tabs and Monaco over the files API; the text of an open file is one shared live document (`livedoc.js`, SPEC-411, ADR-0261), saved by the server about 1 s after typing stops and when the person leaves the file, ⌘S / Ctrl+S at once; word wrap is one toolbar toggle (or ⌥Z / Alt+Z, as in VS Code) for every open file, off by default and kept per user in this browser (`localStorage` `yulius.editorWordWrap.<user id>`). Like the notepads (SPEC-127): the selection is drawn rounded and gliding (`editorlayer.js`); the people who have the same file open (the sandbox's writers) see each other's caret, name and selection in the colour they have in Notes, live (`presence.js`, `PUT …/files/presence`, `file.presence`) and each other's typing before anyone saves; the open files' tabs move by drag, Alt+← / Alt+→ or the tab's menu (Move left, Move right, Close), kept with the open files in this browser tab. The file in front follows the disk (SPEC-181): looked at every 2 s while shown (and at once when the Editor or the page comes back) with `known=<sha256>`, answered 204 while unchanged; what teammates, agents or shells wrote replaces unedited text as one undoable edit of the changed part (the cursor stays with its text, no toast), and under unsaved text the status bar reads "Changed on disk" with Keep mine and Take disk version in every Editor, or "Deleted on disk" with Keep mine (SPEC-411). A Monaco worker ended while its script loads (the last file closed) reports no uncaught error; one in use still does (SPEC-235). A Markdown file (Monaco's `markdown` language) opens formatted, `mdeditor.js` read-only over its model's text (redrawn at the next frame after each step), with the model still in Monaco behind it; the toolbar's eye (`aria-pressed`, per tab) or a double-click on the preview shows the source, and an open at a line (a terminal link) shows the source there; a file with no text opens in its source, a link to a file of the folder opens it, one to a heading scrolls there, each tab keeps its preview's scroll, and a person reading the preview sends teammates no selection (SPEC-705). |
| `assets/editorlayer.js` | The Editor's drawn selections (SPEC-127 EDT-007): Monaco's own selection boxes (`.selected-text`, `roundedSelection: false`) and teammates' range decorations are made see-through and copied after each Monaco render (a `MutationObserver` on `.view-overlays`) into the notepads' rounded, gliding shapes, in a layer inside `.lines-content` (so it scrolls with the text); a teammate's caret and name tag are placed by `getScrolledVisiblePosition`. Monaco builds a view per shown model, so the layer re-attaches on each model change. |
| `assets/textlayer.js` | The notepads' drawn selections (SPEC-112 NOT-017): rounded shapes under the transparent text box, measured on a hidden mirror, and the shape painter (`createMarks`: shapes reused in order so they glide, teammates' carets and name tags in `peerColour(user id)`) shared with the Editor; `textEdit` and `mapPosition` map offsets through unsaved typing. |
| `assets/presence.js` | Presence in a shared text, for Notes and the Editor (SPEC-112 NOT-020, SPEC-127 EDT-010): one browser tab's id (`client`), updates at most every 100 ms (the last always), every 15 s while shown, `hello` on show and after `resync` (answered at most once a second), `null` on hide and with `keepalive` when the page goes, retries 1 s doubling to 15 s, one update in flight, a 45 s expiry of others. |
| `assets/tabdrag.js` | Dragging a tab along its strip (the sandbox row, Notes and the Editor): past 4 px the tab follows the pointer within its strip's tabs (past either end it gives at most 16 px, ever more slowly, SPEC-354), the others slide aside, it settles into place (FLIP) and Escape puts it back; `movedBy` for Alt+arrows and the tab menus. |
| `assets/livedoc.js`, `assets/livetext.js` | The Editor's shared text (SPEC-411, ADR-0261): one live document per open file over `…/files/live*` and `file.live`, one operation in flight, autosave after `AUTOSAVE_MS` (1 s); operations over UTF-16 units (apply, compose, transform), as the server's. |
| `assets/gatenotices.js` | The unowned integration failure notice (SPEC-612 GF-005, SPEC-622): each unresolved test of `gate_notices` with the revision and task that introduced it, on project CI and in the Status panel; writers get "Review and run again" (the latest affected run) and "Start a task", readers "Review the run". `mergeStopBanner`: the merge queue stopped by a red after-merge gate (`merge_stop`, SPEC-676 RGS-010) on project CI: its failures with revision and task, the armed merges it holds, and "Review and rerun the red run" (readers "Review the red run"). |
| `assets/connectionalert.js`, `assets/diskalert.js` | The warning pills: connection troubles (`GET /api/connections`, `connections.updated`, SPEC-361) and a low data disk (`GET /api/disk`, `disk.updated`, SPEC-276). |
| `assets/filedrop.js` | Dropped and pasted files (EDT-006, UI-048): files or folders dropped on the explorer go into the folder under the pointer, on the editor into the open file's folder (text files open); an upload button picks files on phones; a file already there is replaced only after asking. Files dropped on a terminal, or an image pasted into it, are uploaded as attachments and their paths typed in as a paste (xterm's bracketed paste), quoted when needed. Drop overlays, progress and errors; a file dropped elsewhere never makes the browser leave the app. Hook points: `attachEditorDrop` (editorview.js), `attachTerminalDrop` (taskview.js, panels.js); text pastes stay with the terminal. |
| `assets/browser.js` | Browser panel (ADR-15): the sandbox Chrome's tabs in the strip, address bar, back/forward/reload, the action-request banner, notices for agents acting in another tab, "Open live in a new window" for a sandbox dev server (ADR-14 preview origins). |
| `assets/browserstream.js` | The streamed sandbox Chrome: its socket and tab list, H.264 video decoded with WebCodecs onto a canvas (every frame acknowledged for the server's flow control and decoded, the newest drawn; JPEG frames as the labelled fallback), the shared viewport and its notice, pointer, wheel, touch and keyboard input (a hidden textarea for IME, dead keys and phone keyboards; ⌘ as Ctrl on macOS; paste and copy), the agent's cursor. |
| `assets/actions.js` | Task actions and dialogs: stop, continue, feedback, delivery details and deploy output (read-only: agents deliver, GIT-002), sandbox add/remove. No account choice: tasks are subscription-agnostic. |
| `assets/status.js` | Status → glyph/tone/label mapping and permitted actions per access level. |
| `assets/usage.js` | What a subscription's stored usage means at a moment (SPEC-473): whether the default model can run on it, which windows are used up with their resets, and how old the reading is. The subscription card, the Status panel's counts and "Run #N on…" all ask it, so they agree and follow a reset between two readings. |
| `assets/dom.js`, `assets/format.js` | DOM builder (text only, never `innerHTML` with data), icons, toasts, modals, menus; formatting helpers. |
| `assets/pages/*.js` | Pages: auth (setup, sign-in), tasks (+ archived, device approval), task overview (`taskinfo.js`), git and a task's review (`gittask.js`), CI/CD (`cicd.js`: one page with the Secrets page's tab strip, `sectionedPage` in `common.js`, SPEC-151; its CI tab `ci.js`: runs, job logs, repository hygiene, and its Security scan (Vidoc) card `cividoc.js`, SPEC-359; its CD tab `cd.js`, `?section=cd`, `/cd` an alias; a run is a view of its tab (`assets/runview.js`), under the Now summary `cinow.js`, SPEC-238), secrets (`secrets.js`: the Project, Global, Personal and Team secrets tabs, SPEC-245), workflows, skills, automations, MCP and their editors (`workflowedit.js`, `skilledit.js`, `skillnew.js`, `automationedit.js`, `mcpedit.js`), dashboard (`dashboard.js`, the same tab strip: its Overview tab, and the Pipeline (stages) tab `pipeline.js`, `?section=pipeline`, `/pipeline` an alias, SPEC-161), admin (users, accounts, GitHub, instance), settings, design. |
| `assets/spotlight.js` | The search dialog (Tasks page `/`): results with ↑/↓, Enter opens, ⌘/Ctrl+Enter goes to the task. |
| `assets/termkeys.js`, `assets/termlinks.js`, `assets/mousefilter.js` | Terminal key table per platform (copy, paste, interrupt), links in terminal output (web links, including a URL a program cut at the right edge and continued on the next rows, ADR-0230, and file paths to the editor), mouse-report filtering for read-only viewers (a writer's mouse is the program's when it asks for it, ADR-0079). |
| `assets/updates.js` | Instance updates (OPS-006..009, ADR-18): the calm banner (an update running for everyone; "Update available" and a failed update for the superadmin; "Reload" once the server runs newer code) and the superadmin's notification, from `GET /api/update` and `update.updated`; polls while an update runs. The superadmin's Update button in the sidebar foot (SPEC-133, ADR-0108) and the confirm-and-start shared with the instance page. |
| `assets/playground.js` | Playgrounds (SPEC-099): the project-folder drop zone of Home and the Add sandbox dialog (drop a folder or choose one with `webkitdirectory`); packs it in the browser into a gzip tar (ustar with PAX names, `files/` the working tree, `git/` only the history part of `.git`; dependency and build folders stay behind) read lazily from the files and gzipped by `CompressionStream`, uploads it to `POST /api/playgrounds` with progress (packing, uploading, setting up) and says why in place when it fails. |
| `assets/instancekeys.js` | The instance's Jev key (ADM-001/002) and Vidoc key (SPEC-195): the setup wizard's two optional last steps and the instance page's cards (set, replace, test, remove, save a configured key here); a key is never shown back. The Vidoc card also lists the projects with a switch each (SPEC-338) and holds the instance switch "Scan every project with Vidoc" (`PUT /api/admin/vidoc/enabled`, SPEC-356); the Add sandbox dialog's "Scan pull requests with Vidoc" box (`actions.js`) sends the choice with the create request. |
| `assets/telegram.js` | The personal Telegram channel (SPEC-498): the Telegram bot card of Settings → Administration for instance administrators (set, replace, remove; the token is never shown back) and the Telegram row of Settings → Notifications (Link Telegram with its single-use code and `t.me` link, checked every 3 s until linked or expired; the linked state with Unlink and the event choices). |
| `assets/sandboxdocker.js` | The instance page's "Sandbox Docker" card (SPEC-203): whether sandboxes get Docker and the fix in `yulius doctor`'s words, the base's rebuild and when it will be ready, sandboxes on their own Docker, the last update's re-check, and the smoke check run from the page with each check as it ends. |
| `assets/claudecode.js` | The instance page's "Claude Code" card (SPEC-461): the version sandboxes run and where it comes from, npm's `latest` and `stable` at the last check and what that check did, a danger banner with the fix while that version does not know the default model, a warning for another unknown offered model, a refused release or a failed check, "Check now", the release channel as a choice (stored, no restart), and the tasks whose running session still runs an older Claude Code. |
| `assets/pages/instance.js` | Settings → Instance (superadmin): the build, the update on offer with its commits, Update now with its confirmation (`confirmAndStartUpdate` in `updates.js`, shared with the sidebar's Update button), the progress (build → pause tasks → restart → resume) and the outcome with its one-line Docker re-check; then the Claude Code (`claudecode.js`), Resource limits (`instancelimits.js`), Sandbox Docker (`sandboxdocker.js`), Leftovers (`leftovers.js`) and Jev and Vidoc key (`instancekeys.js`) cards. |
| `assets/instancelimits.js` | The instance page's Resource limits card (SPEC-459): the host's size and, per limit, the value in force, its source (host-sized, unit, settings) and the host-sized formula; Save a number, Host-sized, Remove setting, and the notice for numbers pinned on a host of another size (Use host-sized values, Keep these numbers). |
| `assets/leftovers.js` | The instance page's Leftovers card (SPEC-215): the disk's usage and the reclaimable total, each item's path, kind, size, owner, reason and whether Yulius deletes it by itself; Refresh, Delete and Delete all safe, each confirmed with the size, followed while they run in the background. |
| `assets/claude.js` | Connecting a Claude account comes first (SPEC-246): `claude_connected`, the Connect Claude step shown in place of whatever would start an agent, and its toast action. |
| `assets/pages/apitokens.js` | Settings → Connect your local agent (SPEC-247): make an `operate` or `read` token (shown once, with its `claude mcp add` and `yulius remote login` commands), list tokens with scope and last use, revoke. |
| `assets/mock.js` | In-memory backend and fake WebSockets used with `?mock=1` when the UI is served from this directory (e2e, local work); not in the server binary (ADR-0206). The entry holds the fetch dispatch and the transport; its parts are in `assets/mock/`. |
| `assets/mock/` | The mock's parts: `base.js` (errors, JSON answers, the route table), `seed.js` (the seeded database), `helpers.js` (views and rules the routes share), `routes/*.js` (the faked API by area: tasks, sandboxes, git, ci, cd, secrets, admin, move and others) and `terminals.js` (fake WebSockets: terminals and the sandbox browser). Not in the server binary. |
| `assets/brand.js` | Brand identity in one place: product name, tagline and mark (the SVG path used by the sidebar, sign-in, favicon and tab title). |
| `assets/boot.js` | The only classic script: runs in `<head>` after the stylesheets and before the first paint, applies the stored theme (no dark flash for light or system) and sets the browser's theme colour from the tokens; notes when the page is framed, and app.js then shows only a notice (Yulius never runs inside a frame). |
| `assets/theme.js` | Theme choice (dark, light, system) per browser: sets `data-theme`, the colour-scheme and theme-color metas, and re-colours terminals and editors from the tokens. |
| `assets/tokens.css` | Design tokens: brand and palette, colour roles per theme (dark, light), derived tints, and the type, control, radius, elevation and motion scales. |
| `assets/styles.css` | Components and layout (including the phone layout < 768 px), using only roles and scales from `tokens.css`. A page is a size container (`container: page`), so its lists and cards follow the width the page has, an open tool panel included (UI-046); page content is centred up to its maximum width (UI-047). |
| `assets/vendor/` | Vendored xterm.js; see [vendor/README.md](assets/vendor/README.md). |
| `assets/logos/` | Logos of well-known services shown on the MCP page; sources in [logos/README.md](assets/logos/README.md). |

## Theming and branding

Everything visual is driven by tokens, so a new brand, palette or theme is a token edit — never a
component change. See it live at **`/design`** (Settings → Design system), which renders every token
and component in the current theme and computes contrast as you change things.

### Rebrand in three steps

1. **`assets/brand.js`** — product `name`, `tagline` and `mark`: SVG path data with its `markViewBox`
   and `markStyle` (`'fill'` for a solid logo such as the current one from
   `assets/brand/logo-lockup.svg`, `'stroke'` for a line drawing). The mark's colour is the
   `--brand-mark` token (monochrome by default). The wordmark is set like the composer's quote
   (ADR-0100): `--font-display` at 400 and `--fs-xl`, with its case and tracking in
   `--wordmark-case` / `--wordmark-tracking` (`none` and `0`: the name as written).
   The sidebar wordmark, sign-in/setup screens, browser tab title, favicon and every sentence that
   names the product follow (`BRAND.name`; the check rejects the name written anywhere else).
2. **`assets/tokens.css`, Layer 1** — the brand ramp `--brand-200 … --brand-800` and `--brand-ink`
   (text on a `--brand-500` fill), then the state palette. The current brand, **Roma — smoke and
   chalk**, has no accent hue: the ramp runs from chalk to smoke, chalk is the accent on the dark
   theme (primary buttons, focus, links, charts) and smoke ink on the light one; the themes' roles
   (Layer 2) hold the matte smoky black, its one lighter intermediate dark and the chalk inks. The
   state palette is Roman pigments — verdigris, yellow ochre, cinnabar, Egyptian blue ("your
   turn") and Tyrian purple — independent of the brand on purpose, so a brand never makes "your
   turn" read as a warning or an error. Terminal ANSI colours are a fixed palette on purpose
   (agents' output colours mean something). Each theme also sets `--texture` and `--light` (a fine
   grain and a soft light over the canvas, pages, sidebar and rail).
3. **Sync and check** — run `python3 scripts/check_repository.py --sync-brand`: it rewrites the
   brand parts of `index.html` (title, theme colour, favicon, no-script text — what shows before the
   app's scripts run) from `brand.js` and the dark tokens, and its `modulepreload` links from
   `app.js`'s static imports (so the browser fetches every start-up module in one wave; run it after
   adding or removing an import too). Then open `/design` in both themes and run
   `python3 scripts/check_repository.py --ui` (no Rust needed; `scripts/dev check` runs it too): it fails if `index.html` and the brand disagree, or if any text or control
   edge in any theme drops below WCAG contrast (text 4.5:1; state marks, focus, control edges 3:1),
   listing what to fix.

The assets are compiled into the server binary (`build.rs` embeds `web/`), so a rebrand ships with
the next server build and deploy.

### Brand details beyond tokens

A few shapes are the brand's own and live at the end of `styles.css` ("Brand details"): the mark
in an arched niche over the composer, the composer's quote set like an inscription, the sidebar's
group heads as softly rounded bands of spaced capitals. In the niche, `brandfx.js` lets smoke rise
(WebGPU, the vendored `shaders` library without its telemetry; only with a GPU adapter, never under
reduced motion or data saving, paused in hidden tabs). A brand-lab proposal can add its own details
keyed on `data-brand`.

### Brand lab: preview whole brand proposals

Open the app in mock mode with `/?mock=1&lab=1` and a panel restyles it live on the real screens,
in both themes, without a rebuild. The lab is a design aid of mock mode only: a real instance does
not ship `lab.js` or `lab-proposals.js` and ignores `?lab=` (it styles the page from the address,
which no page a signed-in person can be sent to should do):

- **Proposals** are complete brands: any tokens of `tokens.css` — both themes' colours, state
  colours, typefaces, type scale, control heights, radii, motion. Built-in ones live in
  `assets/lab-proposals.js` (`?lab=<id>` opens one). **Paste proposal…** previews a JSON proposal at
  once (kept in this browser); **Copy template** gives the JSON shape filled with the values in view,
  for a designer or an assistant to fill in.
- **Directions and sliders** generate a brand from a few values (accent hue, strength and
  brightness, the greys' tint, dark depth, typefaces, radius, wordmark).
- **Checks** measure the repository's contrast pairs (text 4.5:1, edges 3:1) in both themes as you
  go; directions also warn when the accent sits next to a state colour.

Typefaces come from Google Fonts in the lab only. **Copy settings** gives the tokens to write into
`tokens.css` (and the typefaces to self-host). `lab.js` loads only in mock mode when the URL asks
for it and is not part of the app's start-up.

### Brand typeface

Fonts are self-hosted (no CDNs). The brand's are Instrument Sans (UI text), Tenor Sans (titles and
the wordmark, for its Roman proportions) and IBM Plex Mono (code, terminals, the editor):
`.woff2` files from Fontsource 5.3.0 in `assets/fonts/` (Latin and Latin Extended, one per weight,
with their SIL Open Font License texts), declared at the end of `tokens.css`. To change one, put
its `.woff2` files in `assets/fonts/`, replace its `@font-face` rules, and put the family first in `--font` (UI text),
`--font-display` (page, dialog and sign-in titles and the wordmark; it follows `--font` until set)
and/or `--font-mono` (code, terminals and the editor read it too). Keep the weights the scale uses (400,
500, 600): a static font needs one `@font-face` per weight; a weight range is only for a variable
font (on a static file it makes every weight identical). Then check `/design`.

### How the tokens are layered (`assets/tokens.css`)

| Layer | What | Who edits it |
| --- | --- | --- |
| 1 · Brand and palette | Raw hues: `--brand-*`, `--green-*`, `--amber-*`, `--red-*`, `--violet-*` | Rebranding |
| 2 · Roles per theme | `:root, [data-theme="dark"]` and `[data-theme="light"]`: surfaces, lines, ink, accent, states, data, overlays, terminal and ANSI colours | New theme or a role tweak |
| 3 · Derived roles | `--accent-soft`, `--warn-border`, `--danger-track`… mixed from a role with `color-mix()`, so tints follow the brand and the theme | Rarely |
| Scales | Type, control heights, radii, elevation, focus, icon stroke, motion, layout | Design-system changes |

Components (`styles.css`, page modules) use **roles and scales only**. To add a theme, add a
`[data-theme="name"]` block that sets the Layer 2 roles and a choice in `theme.js`; terminals and the
editor re-colour from the same tokens (`theme.js` → `terminalColors()`, the Monaco theme).

### Scales

| Scale | Tokens | Rule |
| --- | --- | --- |
| Type | `--fs-xs/sm/(base)/md/lg/xl/2xl` with `--lh-*`: 11/16, 12/16, 13/20, 14/22, 16/24, 20/28, 24/32 | Captions, secondary, body, prose/item titles, section titles, page titles, display numbers; weights 400/500/600 only; `--font` and `--font-mono` only |
| Controls | `--control-sm/md/lg/xl`: 24, 28, 32, 40 | Small actions; default buttons, inputs, rows; top bar, pickers, nav; prominent and touch |
| Radii | `--radius-sm` 4, `--radius` 6, `--radius-lg` 10, `--radius-xl` 16, `--radius-full` | Small things; controls; containers; the composer and sign-in card; pills (circles use 50%) |
| Spacing | 2, 4, 6, 8, 12, 16, 20, 24, 32, 40, 48 px | Padding, margin, gap (a 1 px margin may nudge an icon) |
| Elevation | `--shadow-sm`, `--shadow`, `--shadow-raised`, `--focus` | L1 cards use borders only; L2 menus/popovers/toasts; L3 modals |
| Masks | `--mask-solid`, `--mask-faint` (25 %) | `mask-image` stops: only alpha counts, the same in every theme; a fade ends faint, not gone (a menu group's edges, SPEC-102) |
| Motion | `--duration-fast` 120 ms, `--duration` 200 ms, `--duration-slow` 300 ms, `--ease` | One rule turns all motion off under `prefers-reduced-motion` |
| Icons | `--icon-stroke` 1.4 px | Same optical stroke at every size (non-scaling) |
| Layers | `--z-raised`, `--z-sticky`, `--z-float`, `--z-drawer-scrim`, `--z-drawer`, `--z-panel`, `--z-popover`, `--z-menu`, `--z-toast` | Every `z-index`; modal dialogs use the browser's top layer above them |

### What the checks enforce

`scripts/check_repository.py` (`scripts/dev check`) rejects in `assets/styles.css`: colour literals
(hex, `rgb()`/`hsl()`/…, named colours), font sizes, line heights, families and weights outside the
type scale, radii outside the tokens, padding/margin/gap off the spacing scale, and literal transition
timings. It resolves `tokens.css` per theme and checks the contrast of every text/background role
pair and of state marks and control edges, and that buttons, inputs, selects and tabs use a
`--control-*` height (at least 24 px targets, WCAG 2.5.8). Scripts may not set fixed lengths or
colours in inline styles, nor show requirement IDs in UI text, nor write the product name in a
string (use `BRAND.name` from `brand.js`). For the scripts it checks that every imported name is
exported by its module and used, and (when Node is installed) the syntax of every file. There is no
JS linter or type checker yet: that would add an npm dependency, which is a project decision.

### Components

Shared building blocks live in `assets/dom.js`: `iconButton`, `toggle`, `badge`, `iconBadge`,
`statusMark` (task state icon + tone + label), `itemCard` (clickable list card with icon, badges,
description, controls), `meter`, `openMenu` (icons, descriptions, check marks, groups that show five rows and scroll the rest), `openModal`,
`toast`, and `act(controls, work, { ok, fail })`, which runs a request a control asked for: the controls off
meanwhile, an ok toast or the error after it, true when it went through. Prefer them to new one-off
markup; anything new should appear on `/design`.

One pattern per kind of state (SPEC-001 UI-050): `emptyState` for every empty list (with the action
that fills it), `loadError` for a failed load said in place (`loader(container, 'the users', …)` in
`pages/common.js` names what failed: "Couldn’t load the users: …"), `skeleton` while loading (shimmering
fields, never a spinner with "Loading…"; `placeholder(text, 'loading')` returns it; a spinner marks only an
action under way, ADR-0073; a picture being read is its tile shimmering with a turning ring, its `img` added once decoded, ADR-0265) in the shape of what loads (ADR-0097: `placeholder(text, 'loading', shape)` and
`loader(…, { shape })` draw `items`, `item-section`, `table`, `cards`, `form` or `editor` with the page's own
classes; a page with a layout of its own passes a function drawing it with `bar()`s (Sessions, CI, the
Dashboard) or wraps one in `skeletonOf()`, as the Git page and the task lists do), and
`notFound` (`pages/common.js`) for a missing page, sandbox, task or item: a heading and the way
back. Page headers come from `pageFrame`: a title, a subtitle that says what the page is for, and
actions; `createButton` is the primary "add" button with its "+". "Needs you" is `taskInfo`'s
group `needs` (`status.js`), the rule the server counts with too.

## Routes

| Path | View |
| --- | --- |
| `/setup` | Setup wizard (token, password twice, two non-recoverable-password confirmations). |
| `/signin?next=…&error=…` | Sign in with GitHub (`/api/auth/github/start?next=`) or the superadmin password; without a GitHub App (`github_configured` false in `/api/setup/status`) only the password, open (SPEC-422). |
| `/join?code=<code>` | A playground's guest link (SPEC-410, ADR-0260): who invited them and until when, a name, Join as guest. |
| `/` | Home: every sandbox as a card (the default view; ⌘⇧H / Ctrl+Shift+H, the logo or the All sandboxes tab return to it); empty state with Import/Create when there is none. |
| `/s/<slug>` | New-task composer. |
| `/s/<slug>/t/<number>` | Task: step strip + native terminal. |
| `/s/<slug>/browser?tab=<id>` | Opens the browser panel on that tab (Yulius links, BRW-004). |
| `/s/<slug>/tasks`, `/git`, `/ci`, `/workflows`, `/skills`, `/automations`, `/mcp`, `/dashboard` | Sandbox pages. `tasks?state=needs|working|done|stopped|closed&author=a,b&origin=automation&q=text` is a filtered task list (shareable). `ci?run=<id>` opens a CI run (the link of its `yulius/ci` commit status). `skills?source=instance` and `mcp?scope=instance` are the admin "Skills/MCP for every sandbox" entries. |
| `/s/<slug>/tasks/<number>`, `/s/<slug>/git/t/<number>` | A task's overview; a task's changes and commits. |
| `/s/<slug>/skills/<name>`, `/workflows/<id>`, `/mcp/<id>`, `/automations/<id>` | A skill, workflow, MCP server or automation in its editor (`new` for a new one). |
| `/archived` | Archived tasks across sandboxes, with restore. |
| `/settings` | Settings: your account, this browser's preferences, Connect your local agent (API tokens), administration tiles (user menu → Settings). |
| `/s/<slug>/secrets?section=agents\|global\|personal\|team`, `/secrets` | Secrets: the Project (`agents`, the default), Global, Personal and Team secrets tabs; `/secrets` (user menu) opens Team secrets. |
| `/design` | Design system: brand, colour roles with live contrast, type, spacing, radii, controls, elevation, motion, icons, task states and components, in the current theme (Settings → Design system). |
| `/device?code=<user_code>` | CLI device approval. |
| `/admin/users`, `/admin/accounts`, `/admin/github`, `/admin/instance` | Administration (superadmin / instance admin): Users, Subscriptions, GitHub connection, Instance. Like Home, Settings, Archived, Device and Design, these pages are outside any sandbox: no sandbox navigation or tools. |

## Run the mock locally

```sh
cd crates/yulius-server/web
python3 -m http.server --bind 127.0.0.1 8765
# open http://127.0.0.1:8765/?mock=1   (stop the server with Ctrl-C afterwards)
```

Only a static server of this directory runs the mock: `yulius serve` does not embed
`assets/mock.js` or `assets/mock/` and redirects `?mock=1` away (ADR-0206). `?mock=1` replaces the HTTP client and
every WebSocket with `assets/mock.js` and switches routing to `#/…` paths so a plain static server
can reload deep links. The protocol code
(request building, error parsing, binary frames, reconnect) is the same code used against
the real server. Options (combine with `&`): `setup=1` (setup required; token
`YUL-SETUP-1234`; with `recovery=1` setup issues a recovery code, as the server does), `signedout=1` (password `correct horse battery`), `role=member|admin`,
`role=superadmin` (the default), `contained=0` (shows "Not isolated"), `github=0` (GitHub App not configured), `guestlink=1|dead|mine` (a guest link to the playground `lab`, SPEC-410: signed out holding a live or an ended one, or signed in as its maker), `guest=1` (signed in as Carol, a guest of `lab`: the mock applies the server's guest fence and lists what it refused in `__yuliusMock.guestRefusals`), `github_linked=0`
(the account has no GitHub link: the superadmin still sees every sandbox, other roles see none and
the home page asks them to sign in with GitHub), `sandboxes=0` (a fresh instance without sandboxes: the
home screen's first steps, a playground first; `POST /api/playgrounds` keeps the names of the
archive it got in `__yuliusMock.playgroundUploads`; `POST /api/sandboxes/{sid}/purge` keeps the purged slugs in `__yuliusMock.purges` and waits for `__yuliusMock.purgeWaitsFor` when set, SPEC-171), `tasks=0` (sandboxes without tasks yet: no start rule to offer), `tasks=many` (30 more queued tasks in studio: a long "Run after" menu), `tasks=graph` (studio's tasks form a structure for the Graph view: a chain #12 → #15 → #16, a rule #17 over #12 and #16, a supertask #20 holding #8 and #21, prepared #18 and #19, a rule #22 naming the archived #1; with `graph=cycle` two tasks waiting for each other), `othercols=N&otherrows=M` (another, active viewer sets task terminals to
N×M until this one types or clicks into the terminal), `update=1` (a newer `main` is on offer; Update
now walks through its phases in about six seconds) or `update=fail` (the same, rolled back),
`helper=0` (no update helper), `browser=locked` (the sandbox browser refuses clicks and keys: the host's browser policy is missing, ADR-0318), `jev=config` (a Jev key file is configured), `callback=missing` or `callback=unknown` (GitHub refuses, or did not say whether it accepts, the instance's sign-in callback; SPEC-466), `callback=fixed` (refused in the first setup status and accepted from then on: the callback was added meanwhile), `moved=1` (the instance moved here: the Address card names the old URL and the tasks' return), `move=nohelper`, `key`, `planfail`, `fail`, `rollback`, `redirect`, `arrived`, `cli`, `lost`, `unanswered` or `refused` (the Move to another host card, SPEC-470: no move helper, a first plan that ends with the key line to add, a plan that finds a problem, a move that fails while preparing, one that freezes and comes back on the old instance, one after which this address redirects, an instance that arrived here by a move, a move run on the host, a move whose helper stopped reporting, a helper that never takes a request, one that refuses it; without it a move copies while the mock answers, then freezes it, and the new instance answers), `movepoll=<ms>` (how often that card reads a move in flight), `limits=moved` (a 64-CPU host whose unit pins 8 sessions and a 300 GB quota from a 12-CPU one), `vidoc=config` (a Vidoc key file is configured), `docker=rebuild` (the base lacks the host's `dockerd` and is rebuilt; a sandbox on its own docker.io; the update's re-check found a problem), `docker=kept` (the last host check failed items but kept Docker), `docker=legacy` (sandboxes not isolated), `smoke=fail` (the Docker smoke test's pull fails), `claude=incident` (sandboxes run a Claude Code that does not know the default model; a check installs one that does), `claude=ahead` (the newest release was refused for it too), `claude=gap` (another offered model is unknown, and moves stopped), `claude=failed` (the last check failed), `claude=unread` (the binary in use could not be read for its models), `claude=unmanaged` (nothing is kept current), `claude_channel_fail=1` (a channel change is refused), `claude_hold_read=1` (the Claude Code card's reads are answered late, once `__yuliusMock.claude.releaseRead()` is called), `leftovers=none` (a scan finds nothing), `gate_notice=1` (studio's integration branch has an inherited and a new failure nobody works on: the notice on CI and in Status) or `gate_notice=reader` (read-only `sandbox-3` has one from an untracked merge), `merge_stop=1` (a red after-merge gate stops studio's merge queue, holding two armed merges), `merge_stop=one` (one held merge without a pull request, a failure no task is named for), `merge_stop=none` (nothing held) or `merge_stop=reader` (read-only `sandbox-3`'s queue is stopped), `browserask=0` (no
sign-in request from studio's browser 5 s after the start, nor its toast), `still=1` (a task
terminal's mock agent prints no more of its script after the first screen), `blank=1` (the terminal
of a task that has not started is blank, as on the server, so the view says over it what the task
waits for), `ambient=0` (no ambient
activity at all: neither that request, which also moves #10 into "Needs you", nor studio's tasks
changing by themselves, #8 starting after about 12 s; a test that hovers a sidebar row needs it), `sessionlimit=<n>` (the session limit the Status panel
shows, default 8; studio runs 7 tasks with `ambient=0`), `sessionqueue=<n>` (that many more queued tasks in
the Status panel's count), `fail=<path>` (GET
requests of that exact API path answer 500, to see a view say what failed to load), `hold=<path>` (GET
requests of that path wait until `__yuliusMock.release()`, to see a view while it loads; `hold=frames` holds
the browser panel's picture) or `failpost=<path>`
(POST requests of that path answer 500, to see an action say it failed).

Add `&codex=1` to the mock URL for a usable Codex subscription.

The mock mirrors the real response shapes (it is the UI's offline test bed and
documentation; the [end-to-end tests](../../../e2e/README.md) run against it). It has sandboxes with admin, write and read access (`studio` with the Studio
preset, `product` with a custom profile whose `dev-vm` environment has a command, read-only
`sandbox-3` whose Git page shows a degraded-read note), tasks in every status, steps,
accounts with usage (some unknown), Git data and delivery stages, environment runs,
CI runs with job logs and repository hygiene (`studio` has jobs and runs, `product` has no CI and
leftover GitHub Actions workflows), workflows, skills, automations, MCP servers, analytics, the
superadmin recovery code (mock code `123456`) and the GitHub App connection. Importing a repository creates a
sandbox whose onboarding is `pending` with no task until Start onboarding (or a new task that
waits for it) creates the preparation task (SPEC-097); `GET …/onboarding/plan` gives the server's
plan (`mobile-app` already follows the format, so its task only sets up the environment): its new-task
page shows only the onboarding message with Start onboarding, and the mock marks it ready 9 s
later (a test sets `__yuliusMock.manualOnboarding` and calls `finishOnboarding(slug)` instead).
`&onboarding=preparing` starts with `product` being onboarded. Uploads report progress in steps, a dropped file lands in the editor's in-memory
repository and attachments get server-like paths and names. Task terminals print TUI-like ANSI output (with file references in every form the terminal links
to the editor, and some it must not), echo input and answer on Enter; type
`/exit` to close a task, `/lag` to force a 4008 reconnect, `/help` for the list. The
browser panel draws fake pages and sends them as video (VP8 through the browser's own
WebCodecs encoder; the real server sends H.264) or as JPEG frames when the browser cannot encode
or decode video; click "Sign in" on the AWS tab, type into its field.

## Contract with the server

The source of truth for paths and methods is the route table in
`crates/yulius-server/src/routes/mod.rs`; shapes are the DTOs in
`crates/yulius-contracts/src/api/` (documented in [docs/api.md](../../../docs/api.md)).

- **Checked automatically.** `crates/yulius/tests/ui_contract.rs` reads these sources at test
  time: every `/api/...` literal (HTTP calls, WebSocket `path:`s, links) must reach a real route with the method used (`api.get|post|put|patch|del`; WebSocket
  paths and links are `GET`), every route the mock (`assets/mock.js`, `assets/mock/`) fakes must exist on the server,
  every imported module but the mock must be embedded (the mock must not be), and UI routes must fall back to `index.html`.
  Keep API paths **literal** at the call site (``ctx.api.post(`/api/tasks/${enc(id)}/stop`)``):
  an interpolation may only fill a whole path segment, never choose the endpoint.
- **Known gaps.** None: every documented route the UI calls is routed (`KNOWN_UNROUTED` in the
  test is empty and fails if an entry goes stale).
- **Events.** The server sends `resync` (not `sandbox.updated`) after sandbox changes and does
  not push sandbox counters; the store reloads `/api/sandboxes` on `resync` and once
  (debounced) after task events, and leaves a sandbox that disappeared.
- **Unknown is not zero.** Usage, token and VM figures that the server reports as `null` render
  as "—" or "unknown"; analytics show runs without usage separately.
- **Errors.** `{"error": {code, message}}` becomes `ApiError` (`status`, `code`); bodies without
  it fall back to the status (`503` → `unavailable`). The editor panel (`editorview.js`, Monaco
  from `assets/vendor/monaco`) shows the 409 of an uncloned repository as a message.
- **Terminals.** Task terminals, sandbox shells and account logins share one protocol client
  (`termsocket.js`). Writers are controllers (the server sets `controller = can_write`); a
  4003 close (access revoked) is final; the login terminal renders the fixed 1000-column PTY and
  scrolls horizontally instead of resizing it; a shell's `exit` frame ends it for good.
- **Browser.** An `upstream` error followed by a 1011 close (Chromium missing or stopped) shows
  the reason with a Retry button instead of reconnecting in a loop.
- **Delivery.** Shown, never driven (GIT-002): agents open and merge pull requests and deploy the
  integration environments; a person releases on the CD page (ADR-0110). Next steps come from the
  server (`open_pr`, `merge`, `run_env:<name>`, `confirm_env:<name>`, `promote`) and show as status,
  `blocked` ones with their reason. Profile presets come from `GET /api/delivery/presets`; a running
  deploy's output is polled via `GET …/delivery/runs/{id}`.
- **Uploads.** `api.put|post(path, file, {onProgress})` sends a `Blob` as the raw body; the real
  transport uses XMLHttpRequest for upload progress (`transport.upload`), and the timeout then
  counts from the last progress. Dropped files use `PUT /api/sandboxes/{sid}/files/upload` and the
  attachment endpoints (docs/api.md); the limit is `instance.upload_max_bytes` from `/api/me`.
- **Browser input.** `button` is `left|middle|right|back|forward|none`; `modifiers` is the CDP
  bitmask (Alt 1, Ctrl 2, Meta 4, Shift 8); keys send `down`/`up` with `key` and `code`, composed
  text and pastes one `event: "char"` with the `text`; ⌘C/Ctrl+C also sends `copy`, and the
  `clipboard` answer goes to the user's clipboard.

Syntax check without a browser: `node --check` on each file (Node 24 detects ES modules).
