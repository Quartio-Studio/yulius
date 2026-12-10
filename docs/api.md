# Yulius HTTP and WebSocket API (v1)

Contract between the web UI (and future desktop shells, SPEC-001 OPS-002) and `yulius serve`.
It refines [SPEC-002 §7.7–§7.9](../.ai/specs/SPEC-002-yulius-architecture.md). Rust DTOs live in
`crates/yulius-contracts/src/api/` (one module per area); when they disagree with this page, fix both in one change.

## Conventions

- JSON bodies (`Content-Type: application/json`), ≤ 1 MiB; uploads (import chunks, dropped files)
  are raw bodies with their own limits. Timestamps are RFC 3339 UTC strings.
- Authentication: the session cookie (browser) or `Authorization: Bearer yul_…` (personal API
  tokens: `cli` from `yulius login`, `operate` or `read` from Settings, SPEC-247; a `read` token
  gets 403 for anything but GET and HEAD, for every WebSocket, and for a GET of what only people
  who work in a sandbox see: its working tree (`files`), their shells, the previews, the
  Superagent's link and requests). The cookie is
  `__Host-yulius_session` when the public URL is HTTPS (host-only and
  `Secure`: no other host can plant or shadow it) and `yulius_session` over plain HTTP.
  State-changing requests from cookie sessions must send `X-Yulius-CSRF: <csrf_token>` from
  `GET /api/me`; a missing or wrong one is refused with 403 `csrf_invalid`. The token belongs to
  the session, so after a sign-in elsewhere in the browser, read it again from `GET /api/me`
  (SPEC-337). A cookie session is refused (403) for a request that announces an `Origin` other
  than the public URL (or an allowlisted origin), or that the browser marks `Sec-Fetch-Site:
  same-site` or `cross-site`, unless it is a GET or HEAD navigation: a page on a live preview
  origin (same-site with Yulius) can never use the user's session.
- WebSockets require a valid session and an `Origin` equal to the public URL.
- Errors: HTTP status plus `{"error": {"code": "snake_case", "message": "human text"}}`. Codes:
  `unauthenticated` (401), `forbidden` (403), `csrf_invalid` (403; a cookie session's write
  without the session's CSRF token), `not_found` (404; also for invisible sandboxes),
  `conflict` (409; racing state changes), `claude_account_required` (409; a person's start of an
  agent with no usable Claude account, the message naming Subscriptions, `/admin/accounts`;
  SPEC-246), `asari_key_required` (409; a person's start of a task on an Asari AI model, or a
  change of a task's model to one, in a sandbox whose project's `ASARI_API_KEY` is not bound to
  `api.asari.ai`, the message naming both and Secrets; SPEC-704), `invalid` (422), `capacity`
  (429), `upstream` (502,
  GitHub/provider failure), `internal` (500). A 503 has no such body: it comes from a reverse
  proxy in front of Yulius, or from the preview proxy's bounds (plain text); the web UI reads it
  as `unavailable`.
- Access levels: `read`, `write`, `admin` (SPEC-001 ACC-007). Endpoints note the minimum level.
  The superadmin has `admin` on every sandbox, with or without a GitHub link (ACC-012); everyone
  else has the level GitHub grants, and no GitHub identity means no sandbox.


Other frontends (for example a desktop app, OPS-002) use bearer tokens from the device flow (`POST /api/device/start`, approval in the web UI, `POST /api/device/poll`, as used by `yulius login`) and must be listed with `yulius serve --allowed-origin <origin>` (`YULIUS_ALLOWED_ORIGINS`, comma-separated): those origins get CORS responses (methods GET/POST/PUT/PATCH/DELETE; headers `Authorization`, `Content-Type`, `X-Yulius-CSRF`) and may open WebSockets; every other cross-origin WebSocket is refused with 403.

## Setup and session

| Method | Path | Body → Response |
| --- | --- | --- |
| GET | `/api/setup/status` | → `{"setup_required": bool, "github_configured": bool, "github_callback_missing": bool}` (`github_configured`: the instance has a GitHub App; until then the sign-in page offers only the password, SPEC-422. `github_callback_missing`: GitHub is known to refuse this instance's sign-in callback, after a move to another URL until the App holds it; the page says so and opens the password. Reading it while the answer is not "registered" and due (30 s old, longer the longer it stays the same) makes the server ask GitHub again, SPEC-466) |
| POST | `/api/setup` | `{"token", "password", "password_confirm", "confirm_saved": true}` → 201 `Me` + `"recovery_code": "123456"` (shown once) + cookie. 422 when the repeat differs or the password has fewer than 8 characters (`the password needs at least 8 characters`; SPEC-242). Refused once a superadmin exists. The web UI's last setup steps offer the optional Jev key (`PUT /api/admin/jev`, ADM-001) and the optional Vidoc key (`PUT /api/admin/vidoc`, SPEC-195) with this session. |
| POST | `/api/auth/password` | `{"password"}` → `Me` + cookie (superadmin only; 5 attempts per client per minute, then 429; the client is the TCP peer, or the reverse proxy's `X-Yulius-Client-Ip` when `X-Yulius-Proxy-Secret` matches the configured secret, ACC-013, [operations](operations.md#per-client-sign-in-limits-trusted-proxy-header)) |
| GET | `/api/auth/recovery` | → `{"available": bool, "locked": bool, "attempts_left": 0..3}` (ACC-011) |
| POST | `/api/auth/recover` | `{"code", "password", "password_confirm"}` → `{"recovery_code"}` (a new code, shown once); sets the superadmin password and ends every superadmin session. 422 for a wrong code (with the attempts left), and, before the code is checked (no attempt spent), for a repeat that differs or a password under 8 characters; 403 when no code is set or recovery is locked — the third wrong code locks it permanently |
| POST | `/api/admin/recovery-code` | superadmin session, `{"password"}` → `{"recovery_code"}`: replaces the code and re-enables a locked recovery; 403 for a wrong password |
| GET | `/api/auth/github/start?next=/[&prompt=select_account]` | → 303 to GitHub; `prompt=select_account` makes GitHub show its account picker (sign in with another GitHub account). Never an error body: without a GitHub App → 303 to `/signin?error=github_unconfigured[&next=…]`, more than 10 starts a minute from one client, or 1000 started sign-ins waiting → `/signin?error=busy[&next=…]`, another failure → `/signin?error=failed[&next=…]` (logged; SPEC-422). Sets the cookie `__Host-yulius_oauth` (HTTP: `yulius_oauth`; HttpOnly, SameSite=Lax, 10 minutes) with the state: the callback is honoured only in the browser that started (SPEC-483 A2). What the instance knows of its sign-in callback never stops a start, and a start asks GitHub nothing (SPEC-466) |
| GET | `/api/auth/github/callback?code&state` | → 303 to `next`, sets cookie. Never answers with an error body: a refusal → 303 to `/signin?error=<reason>&next=…`, where `reason` is `not_admitted` (with `&login=<refused GitHub login>`), `disabled`, `expired` (unknown, used or expired state — e.g. a reload of the callback — or a callback in a browser that did not start this sign-in: its state is then not spent), `denied` (GitHub `error=access_denied`) or `failed` (GitHub or server error, logged) |
| POST | `/api/auth/logout` | → 204 |
| GET | `/api/me` | → `Me`; `user.control_ask_first` says whether teammates ask before taking control of the caller's tasks (SPEC-510); a playground's guest's `user` has `"login": "<name> (guest)"` and `"guest": {"sandbox_id", "slug", "expires_at"}` (SPEC-410) |
| GET | `/api/guest-invites/{code}` | no session; a playground's guest link (SPEC-410, ADR-0260) → `{"playground", "invited_by", "expires_at"}`; 410 `gone` for an unknown, revoked or expired link or a playground removed or moved to GitHub (one answer); counts against 10 looks and joins per client a minute (429) |
| POST | `/api/guest-invites/{code}/join` | no session; `{"name": "1-60 characters, no control character"}` → 201 `Me` with `"slug"` of the playground + cookie: a new guest account (no GitHub link, no password) whose session ends with the link; 410 as above, 409 once the link let in 20 guests, 422 for the name, 429 as above. A guest then reaches only `/api/me`, sign-out, the event stream (their playground's events), the sandbox list, their playground and its tasks, sessions, shells, files, Git, browser, attachments, notes, Backlog, previews, stages, CI, intake and workflows, and the task, session and shell routes; everything else is 403 "a guest reaches only the playground they were let into", and Configure and Administer in the playground are 403 (their agents' `automation_*` tools too). Once a guest joined, no run of the playground gets an agent secret and `secret_state_restore`/`secret_state_save` there are refused |

```json
Me = {
  "user": {"id": "…", "login": "octocat", "display_name": "…", "avatar_url": "…|null",
           "is_superadmin": false, "is_instance_admin": false, "github_linked": true},
  "csrf_token": "…",
  "instance": {"owner_login": "Quartio-Studio", "owner_kind": "org|user|null",
               "public_url": "https://yulius.quartio.ai", "github_configured": true,
               "contained": true, "claude_connected": true, "codex_connected": false,
               "antigravity_connected": false, "vidoc": true}
}
```

`instance.vidoc`: whether the instance has a Vidoc key and Vidoc is on for it (a superadmin can
switch it off for the whole instance, SPEC-356), so the Add sandbox dialog offers "Scan pull
requests with Vidoc" (SPEC-338); never the key.

`instance.claude_connected`: whether a Claude account is usable (signed in, `ok` or `limited`);
while false the UI shows Connect Claude first and a person's start of an agent answers `409`
`claude_account_required` (SPEC-246). A Codex account does not count: onboarding, the
Superagent, split proposals and the Cockpit run Claude. `instance.codex_connected`: whether a
Codex account is usable, so Codex tasks can start (SPEC-503 CDX-014); a Codex start without one
answers `409` `claude_account_required` naming Codex. `instance.antigravity_connected`: the
same for an Antigravity (`google`) account and Antigravity tasks (SPEC-505).

CLI device approval: `POST /api/device/start` → `{"device_code","user_code","verification_url",
"interval_s","expires_in_s"}`; `POST /api/device/poll {"device_code"}` →
`{"status":"pending|approved|denied|expired","token":"yul_…|null"}`; `POST /api/device/approve
{"user_code","approve":bool}` (web session only; a bearer token is 403, SPEC-247) → 204.
Device start needs no session and is limited per client: 5 starts a minute, at most 10 live
grants per client and 1000 per instance; past either it answers 429.

## API tokens and the remote MCP (SPEC-247)

| Method | Path | Body → Response |
| --- | --- | --- |
| PUT | `/api/me/control` | `{"ask_first": bool}` → `{"ask_first"}`: whether teammates ask before taking control of the caller's tasks (SPEC-510 TKC-003, off by default); each `TaskSummary.owner_asks_first` follows it |
| GET | `/api/me/tokens` | → `[ApiTokenView]`: the caller's live tokens, newest first |
| POST | `/api/me/tokens` | browser session only (a bearer request is 403), `{"label": "1-80 chars", "scope": "operate|read"}` → 201 `{"token": "yul_…" (shown once), "view": ApiTokenView, "mcp_url", "claude_command", "cli_command"}`; 422 for another scope or label, 429 past 50 live tokens |
| GET | `/api/me/telegram` | → `MyTelegramView` `{"available","bot_username|null","linked","linked_at|null","choices":{"needs_you","done","failed","account","digest"},"account_choice"}` (SPEC-498; `digest` SPEC-512 DIG-005, on by default) |
| GET | `/api/tasks/{tid}/handoffs` | → `{"from":{"sandbox","number","link"}|null,"handoffs":[{"id","target_sandbox_id","target_sandbox","title","prompt","harness","model","effort","mode","state":"requested|creating|created|declined|refused","reason","target_number","target_link","created_at"}]}` for who may view the task (SPEC-512 HOF-004, HOF-005); the event `handoffs.updated` `{"task_id"}` says they changed |
| POST | `/api/tasks/{tid}/handoffs/{hid}` | `{"approve"}` → as the GET: control of the task, so its owner with write access to the project, in a browser session only (403 for an API token, anyone else or an owner down to read access, with the refusal of every control path); approval checks the target again and creates exactly the stored task as the owner; 409 for an answered request or a target that no longer takes it; audited `task.handoff` on both sandboxes |
| GET/PUT | `/api/sandboxes/{sid}/handoffs` | `{"accept"}` (on by default): who may view reads it, who may work in it sets it, audited `sandbox.handoffs` (HOF-002) |
| GET | `/api/me/digest` | → the caller's latest end-of-day digest `{"id","created_at","waiting":[item],"parked":[item],"working_count","working":[item],"notices":[notice]}`, item `{"project","number","title","detail|null","link","key"}` (`key` is `task:<task id>`), `notices` up to 20 live notices as `GET /api/me/notices` gives them (SPEC-624), texts redacted like transcripts; `null` before the first (SPEC-512 DIG-005). The event `digest.ready` `{"digest"}` reaches only its person |
| POST | `/api/me/telegram/link` | browser session only (a bearer request is 403; 409 without a bot) → `{"code","link":"https://t.me/<bot>?start=<code>","expires_at"}`: a single-use code valid 10 minutes, replacing the caller's earlier one, stored as its hash. The private chat that sends `/start <code>` to the bot is linked (one chat per person, one person per chat), audited `telegram.linked`; `/stop` there unlinks (`telegram.unlinked`, `telegram`); group chats never link, and an unlinked chat gets one fixed reply at most every 10 minutes (TGC-011..TGC-014) |
| DELETE | `/api/me/telegram` | unlinks the caller's chat, which is told → `MyTelegramView`; audited `telegram.unlinked` (`settings`) |
| PUT | `/api/me/telegram/intake` | `{"enabled","sandbox_id|null"}` → `MyTelegramView` (which carries `"intake":{"enabled","sandbox_id"}`): browser sessions only (403 for an API token); the project must be one the caller may work in (403/404); 422 when turned on without one; 409 without a linked chat; audited `telegram.intake`. With intake on, a reply in the chat to the bot's message about a task (a notice or its own answer) is the person's `task_message` to it (its guards and refusals as for their own agent; to a notice of a request, an answer to that request only, ANS-004), a reply to any other message starts nothing, a new message (text, caption, photo, document, voice, audio, video; an album is one) starts a task in that project as the person (origin `telegram`, the tools' 20 an hour per project, files at most 20 MB and 10, saved as draft attachments named in the prompt), `/status` lists what waits for them, `/task <project> <text>` starts one in another project. A chat's messages are handled one at a time in the order sent, 20 waiting at most; one past that is not handled and the chat is told to send it again (at most every 10 minutes); a waiting message whose chat was unlinked or had intake turned off meanwhile starts nothing (SPEC-512 TGI-001..TGI-005) |
| GET | `/api/me/notices` | → the caller's live notices, newest first: `[{"id","sandbox_id|null","key","category","tone","title","detail|null","link|null","decision","personal","created_at","expires_at|null"}]`. A notice is unique per project, recipient and `key`: a newer one replaced the older. Expired notices and notices the caller dismissed are left out. The caller sees a notice of a project they see, an instance-wide one, or one addressed to them (`personal`); `admin_only` ones reach instance administrators only. The event `notice.posted` `{"notice"}` reaches the same people; `notice.removed` `{"id","sandbox_id","key"}` follows a producer's removal (SPEC-624) |
| DELETE | `/api/me/notices/{id}` | dismisses the notice for the caller only → 204; 404 for a notice they do not see. A newer notice with its key shows again (SPEC-624 NTC-006). A playground guest reaches both notice routes. Yulius posts subscription problems as `account:<id>` for instance administrators (category `account`; signing in again is a decision without an expiry; a usage limit expires at its reset when known and is not posted once that reset passed; an error, or a limit without a known reset, lasts until the subscription is usable; removed once it is usable) and integration failures while no task works in the project as `gate:<test>` (category `failed`; also once every worker has been unable to take the repair for 10 staging ticks; at most 20, the rest as `gates:more`; none while a red gate stops the merge queue), and, while it does, one request per cause as `merge-stop:task-<N>` for the owner of the task the failures are attributed to when that task cannot repair (parked, ended or gone: at once; unable to take the message: after 10 ticks; told and stopped with nothing of the repair on its way: after 2, after 60 with background work left running; a repair of its merged since: only after 10 with no gate run to judge it, whatever became of the task) and `merge-stop:unnamed` for the project's owner when no task is named for 10 ticks; ticks do not count for a told task or an unnamed failure while a gate run of the branch is queued or running (category `needs_you`, a decision without an expiry, kept as posted while its cause holds, removed when the task is told or works again and when the stop ends; a disabled owner's goes to the project's owner; SPEC-688 GRR-003 to GRR-005), and refuses posted keys that start with `task:`, `control:`, `needs-you:` or `digest` |
| PUT | `/api/me/telegram/choices` | `{"needs_you","done","failed","account","digest"}` (`digest` defaults to true when left out) → `MyTelegramView`; `account` only for instance administrators; 409 without a linked chat. A linked chat gets, for tasks of sandboxes the caller sees (the event stream's rule) and subscription problems (administrators): plain text with the sandbox, `#n title`, the `needs_you` request and `{PUBLIC_URL}/s/{slug}/t/{n}`, redacted like transcripts; at most 5 a minute, the rest folded into one summary (TGC-020..TGC-024) |
| DELETE | `/api/me/tokens/{id}` | → 204; 404 for an id that is not a live token of the caller. Revoked tokens are refused at once |
| POST | `/mcp` | the remote MCP: JSON-RPC 2.0 (`initialize`, `ping`, `tools/list`, `tools/call`; notifications → 202), MCP streamable HTTP with JSON answers (`GET`/`DELETE` → 405); bodies up to 32 MiB (a `project_change` of 50 files of 256 KiB), larger → 413. `Authorization: Bearer yul_…` of scope `operate` or `read` only: none or an unknown, revoked, task or `ck_` token → 401 (`WWW-Authenticate: Bearer`), a `cli` token → 403, past 120 requests a minute per token → 429 (`Retry-After: 60`); a refusal of a presented token carries a JSON-RPC error, while a missing bearer (401) and an oversized body (413) get no body. Cookies are not read |

```json
ApiTokenView = {"id": "…", "label": "laptop Claude Code", "scope": "cli|read|operate",
                "created_at": "…", "last_used_at": "…|null"}
```

The remote MCP's tools are listed by `tools/list` (a `read` token is served those that need view
access only). Instance tools: `projects_list`, `repositories_list`, `project_import {repo}`.
Every other tool takes `project` (`owner/name`, slug or id) and needs, on that project, the
person's access for its action: view (`project_get`, `tasks_list`, `task_get`, `task_delivery`,
`sessions_search`, `session_read`, `merge_queue`, `subscriptions`, `instance`, `ci_runs`, `ci_run`, `cd_status`, `project_files`,
`project_file_read`, `automations_list`, `workflows_list`, `secrets_list`, `variables_list`,
`task_screen`, `task_usage`, `checkout`, `watches_list`, `notices_list`; `notice_dismiss` too, which changes only the person's own notices, so a `read`
token may not call it and its calls are audited, SPEC-624), work
(`onboarding_start`, `task_create`, `task_message`, `task_stop`, `task_restart`, `task_pause`,
`task_unpause`, `task_start_now`, `task_edit`, `task_close`, `tasks_reorder`, `tasks_bulk`, `task_question_dismiss`, `task_held_prompt`, `task_merge`, `ci_prioritize`, `task_switch`, `task_model`, `task_update`, `task_archive`, `task_delete`, `attachments_trash`, `ci_rerun`, `ci_cancel`,
`cd_deploy` and `cd_rollback` (dev-stage environments only), `project_change`, `change_merge`), configure (`automation_*`, `watch_*`,
`secret_update`, `secret_hosts_answer` (neither binds a host of a secret allowed use by use: that needs the person's two-factor code on the Secrets page, ADR-0317), `secret_delete` (the project's own agent secret, SPEC-274), `variables_set`, `variable_delete`) or administer (`onboarding_skip`). A project the person
cannot see answers like one that does not exist. `tools/call` with `_meta: {"yulius/structured":
true}` adds the tool's record as `structuredContent`. `initialize` answers
`_meta: {"yulius/person": login, "yulius/scope": scope}`. See [remote-control.md](remote-control.md).

## Sandboxes

| Method | Path | Level | Body → Response |
| --- | --- | --- | --- |
| GET | `/api/sandboxes` | read | → `[Sandbox]` (only visible ones) |
| GET | `/api/github/repositories` | — | → `[{"owner","name","private","access","already_sandbox"}]` (the superadmin: every owner repository the App installation can access, `admin`; others need a GitHub identity, else 403) |
| GET | `/api/templates` | — | → `[{"id","name","description"}]` |
| POST | `/api/sandboxes` | admin on repo (superadmin: a repository the App can access) / owner; a playground: anyone signed in | `{"mode":"import","repo":"owner/name"}`, `{"mode":"create","name","template","description"}` or `{"mode":"playground","name","template"}` → 201 `Sandbox` (an import from the browser starts onboarding at once; with a bearer token it stays `pending`, SPEC-051; a playground needs no GitHub, SPEC-099) |
| POST | `/api/playgrounds?name=<name>` | anyone signed in | raw body: a gzip tar of the folder (`files/…` its working tree, `git/…` its `.git`, of which only `HEAD`, `packed-refs`, `shallow`, `objects/` and `refs/` are taken) → 201 `Sandbox` (`playground: true`); 409 for a person who keeps 10 playgrounds (the superadmin is not counted); at most 1 GiB (refused from `Content-Length` before it is read) and the import bounds once unpacked (2 GiB, 200 000 entries); 422 for an empty, unreadable or over-limit archive, nothing kept (SPEC-099) |
| GET | `/api/sandboxes/{sid}` | read | → `Sandbox` |
| PATCH | `/api/sandboxes/{sid}` | admin | `{"profile"?: Profile, "vidoc"?: bool}` → `Sandbox` (`vidoc`: below) |
| GET | `/api/sandboxes/{sid}/vidoc` | read | `SandboxVidocView`: the project's, instance's and repository's Vidoc switches, `can_change`, the last change (SPEC-359) |
| GET | `/api/sandboxes/{sid}/onboarding/plan` | read | → `{"title", "steps": [..], "task_number"}`: what onboarding does, its task's title and steps, or while that task does not exist yet (a `pending` sandbox, SPEC-097) the ones it would be created with (`task_number: null`); reads only |
| POST | `/api/sandboxes/{sid}/onboarding/skip` | admin | → `Sandbox` (`pending`/`preparing` → `skipped`); an operator's recovery path for an onboarding that cannot finish: the web UI offers no skip (ADR-0076) |
| POST | `/api/sandboxes/{sid}/onboarding/approve` | write, browser session or `operate` token | Optional body `{notes?}`: the hand-over of the person's agent (≤ 24 KiB, 422 beyond; redacted) added to the onboarding task's request before it starts; 409 with notes once onboarding started (SPEC-256). Start onboarding → `Sandbox`; creates the onboarding task if it has none and starts it (`pending` → `preparing`); idempotent while `preparing` without notes; 403 for a `cli` token (`yulius onboard` only uploads, SPEC-051; an `operate` token is the person's own agent, SPEC-247); 409 when nothing awaits preparation or the task cannot start |
| DELETE | `/api/sandboxes/{sid}` | admin | → 204; stops live and queued tasks, cancels its CI runs, ends its Superagents, Shells and browser, and retires its holder (stopped a minute later, SPEC-206); GitHub repository, clone and task records kept; disposable files go as [leftovers](operations.md#leftovers-what-is-kept-what-is-cleaned-and-when) |
| GET | `/api/sandboxes/{sid}/guest-invites` | admin of the sandbox (not a guest) → `{"invites": [{"id", "created_by", "created_at", "expires_at", "guests": [{"name", "joined_at"}]}], "max_live": 5, "max_guests": 20}`: the live guest links, never their codes (SPEC-410) |
| POST | `/api/sandboxes/{sid}/guest-invites` | admin of a playground, a browser session or an `operate` token, `{"days": 1|7|30}` (7 by default) → 201 `{"invite", "url": "<public_url>/join?code=<code>"}`, the URL shown only now; 409 for a sandbox that is not a playground or past 5 live links, 422 for other days, 403 for a `cli` token; audited `playground.invite.create` |
| DELETE | `/api/sandboxes/{sid}/guest-invites/{id}` | admin → 204: revokes the live link and every session of its guests (their next request is 401, open sockets close at their next re-check) and stops their live and waiting tasks and terminals (the background sweep stops them for an expired link, and revokes and stops them for the live links of a playground moved to GitHub or removed); 404 for no such live link; audited `playground.invite.revoke` |
| POST | `/api/sandboxes/{sid}/move-to-github` | admin of a live playground, who could import the repository (`admin`/`maintain` on GitHub; the superadmin: a repository the App can access) | `{"name"}` → `Sandbox` (now a GitHub sandbox, same id and slug). Pushes every branch and tag of the playground to the empty repository `<instance owner>/<name>` in one atomic push, points the clone's `origin` at it, records the repository and deletes the playground's bare `origin`; tasks, sessions and steps stay, access then mirrors GitHub. 409 without the GitHub App, for a GitHub sandbox, while a task is live or queued or a CI run of it is active, for a repository that is a sandbox or holds anything but this playground's refs (at or behind its commits); 403/422 as an import; a failure leaves the playground as it was (SPEC-176, ADR-0142) |
| POST | `/api/sandboxes/{sid}/purge` | admin of a live sandbox; the superadmin for a removed one | → `{"state": "purged"\|"waiting", "waiting_for": ["1 agent run", …]}`; removes the sandbox as `DELETE` does (when still live) and asks for every file of it on this server to be deleted for good (clone, home and sessions, worktrees, CI directories, runs, transcripts, the removal's export, a playground's `origin`) once no agent run, shell, browser, CI run, deploy or other process of it is left: tried at once, every 15 s for 10 minutes, then with the disk upkeep; the sandbox row, task records and the audit stay, a GitHub repository is never touched, and a playground's quota no longer counts it; audited `sandbox.purge_requested` (SPEC-171, ADR-0139; SPEC-276, ADR-0205) |

A **playground** (SPEC-099) is a sandbox without GitHub: `Sandbox.playground` is true, its `repo`
has an empty `owner` and `url`, its onboarding is `not_needed`, and only its maker and the
superadmin see it (admin). Its `origin` is a bare repository on the server outside the sandbox, so
nothing is pushed anywhere; pull requests, hygiene's GitHub checks and the automatic pull request skip
it, and its delivery view and Git page carry one note saying so. Yulius CI tests its integration
head and, when a task delivers, the task head merged into it (runs `task/<n>`, labelled `Task #n`);
it publishes no commit status (SPEC-163). Nothing issues a GitHub token for
it (`/internal/git-credential` answers 403), promotion and `issue_create` answer 409, and since its
maker may be anyone signed in, it has no deploy: a profile with an environment command is 422 and
an environment run 409.

`GET /api/github/repositories` lists the App installation's repositories of the instance owner
that the caller can at least read (needs a GitHub-linked account). Import mode requires a
repository of the instance owner (`invalid` otherwise) and `admin` or `maintain` on GitHub; it
clones the repository, picks the profile (`yulius.toml` `[delivery]`, else `product`/`studio` for
`Quartio-Studio/product`/`studio`, else `standard`) and validates the documentation format: a
failing project gets a preparation task (`origin: "onboarding"`) that starts at once (`onboarding:
"preparing"`; through `yulius onboard` the sandbox stays `pending`, with no preparation task yet, until a person
starts onboarding: Start onboarding on the sandbox page, or `onboarding_start` with an `operate`
token, SPEC-051, SPEC-097, SPEC-247). While
`pending`/`preparing` no other task starts, but none is refused: creating or chaining a task (also an
automation run or a held prompt's Start in parallel / Run after) returns it `chained` after the
preparation task (created then, resting, when the sandbox has none yet), and it starts by itself once the sandbox is `ready` or `skipped`
(`POST /api/tasks/{tid}/start-now` starts one at once); continuing a task and continuing an
imported session are 409 (U-08, IMP-010). The web UI's new-task page shows no task input
meanwhile, only what onboarding will do and its button (SPEC-096). Create mode
(instance admins) creates a private repository, pushes the template scaffold to `main` and `dev`,
and adds rulesets requiring pull requests on both. In an organization the App creates it, so Yulius
then gives the creator the `admin` role on it (`PUT /repos/{owner}/{repo}/collaborators/{login}`
with the installation token, to the login their own GitHub token names now and only for the
account they signed in as; a 5xx or timeout is asked again, at most 3 times, a refusal or a rate
limit once; ADR-0476). Every
outcome is audited as `sandbox.creator_admin` about `owner/name` when it happens. An invitation (a
creator outside the organization), a refusal or a failure still creates the project: the answer's
`access` is what GitHub gives them and its `admin_grant` says `invited`, `refused` or `failed`
(the web UI words it with what to do); without it the creator is the repository's admin, or the
project is in a personal account, where no grant is asked. In a personal account only its owner
(or the superadmin) may create: another instance administrator is refused with `403` before
anything is created, since a repository there is the owner's alone and a collaborator gets write
at most.

```json
Sandbox = {
  "id": "…", "slug": "studio", "name": "studio",
  "repo": {"owner": "Quartio-Studio", "name": "studio", "url": "https://github.com/…"},
  "access": "read|write|admin", "default_branch": "main",
  "profile": Profile,
  "onboarding": "not_needed|pending|preparing|ready|skipped",
  "port_base": 20000, "port_count": 20,
  "counts": {"running": 1, "needs_attention": 0, "queued": 0},
  "asari": false,
  "admin_grant": "invited|refused|failed"
}
Profile = {"preset": "standard|product|studio|custom", "integration_branch": "dev",
           "production_branch": "main", "merge": "squash|merge|rebase",
           "promote": "merge_commit|fast_forward", "auto_promote": false,
           "require_checks": true,
           "environments": [{"name": "dev", "after": "integration|production",
                             "command": "…|null", "verify": "manual|command"}],
           "gate": "scripts/ci.sh|null"}
```

`asari` says whether Asari AI's models can run in the sandbox: an agent secret `ASARI_API_KEY`
of the project, or a global one switched on for it, is bound to `api.asari.ai` (SPEC-704; a
person's own key is not read here). The composer lists them only then.

The counts are three of the web UI sidebar's groups, by its rule (SPEC-001 UI-050,
`AttentionFacts::group` in the domain); `counts.running` + `counts.queued` is the sidebar's Working
group. `counts.queued` counts queued, chained and prepared tasks and the onboarding task a
`pending` sandbox waits for (it starts with Start onboarding); `counts.running` counts the rest of
the Working group: running tasks that do not wait for a person (working, kept going by the
agent's background shells, a finished turn whose pull request's checks still run or whose Yulius
CI run could not run, or whose merge is armed, an achieved goal's too), starting, switching and
paused ones (`waiting_capacity`, and a run paused by a person or an update, whatever it waited
for: SPEC-483 GRP-001 to GRP-003). Done tasks, tasks being stopped and ended ones count
nowhere; the status page's `live_sessions` counts live processes.
`counts.needs_attention` counts the tasks that need a person by the web UI sidebar's "Needs you"
rule (SPEC-001 UI-050, `AttentionFacts` in the domain): a permission prompt (`needs_attention`),
a finished turn waiting for input (`waiting`), a pending held prompt, a pending request to act in
the sandbox browser (read from the running browser's tabs), a chain whose predecessor ended
otherwise, and failing checks of the pull request of a finished turn. A tested, reviewed or merged
pull request of a finished turn whose plan is complete counts as Done or In review, not as needing
a person. The pull request facts are those the sandbox's Git overview
(`GET /api/sandboxes/{sid}/git`) last read; until it is read after a start, only a merge already
recorded counts (the UI reads it with the sidebar and reloads the counters after each read). An
ended task or one being stopped never counts; a queued one or one paused for capacity only for a
held prompt or a browser request; a run paused by a person or an update never.

## Import (`yulius onboard` / `yulius import`)

A `cli` or `operate` bearer token, or a cookie session. The full protocol, bounds and snapshot layout are documented
in `crates/yulius-contracts/src/import.rs`.

| Method | Path | Body → Response |
| --- | --- | --- |
| POST | `/api/onboard/plan` | `{"owner","name","sessions":[{"harness":"claude","session_id","sha256","size"}]}` (≤ 2000) → `OnboardPlan`. Changes nothing. With `"playground": true` (and an empty `owner`), the caller's playground named `name` (or a taken-name variant, `name-2`), else whether they may make one (the limit of 10, SPEC-171). |
| POST | `/api/import` | `{"manifest": ImportManifest}` → `{"job_id", "missing": [{"name", "received_bytes"}]}`. Links the repository as a sandbox when needed (admin/maintain; owner repositories only; write for an existing sandbox); an unfinished job with the same manifest is reused; files already stored for the sandbox (same `sha256`) are not listed. A session file is at most 128 MiB; at most 2000 sessions, each once. A manifest with `"playground": true` (empty owner and remote URL, `bundle` every branch) goes to the caller's playground of that name, else to a new one made when the job completes (its branches as they are, the snapshot one commit on `head_branch`; 422 without a bundle or a branch, 409 at the limit of 10). A person has one such upload open at a time: the same manifest resumes it, another one supersedes it (its files go, and completing it is 409). Without that flag an empty owner is refused (SPEC-171). |
| PUT | `/api/import/{job}/files/{name}?offset=N` | raw chunk (≤ 8 MiB) with `X-Chunk-Sha256` → `{"name", "received_bytes"}`. `name` is one percent-encoded segment. Repeats are acknowledged; an offset beyond the received length is 409; a wrong digest is 422 (a wrong whole-file digest resets the file to 0). Chunks of one file are applied one at a time, each from the received length as it is then, so a chunk another one already covered is acknowledged, never written over it (SPEC-400). |
| POST | `/api/import/{job}/complete` | → `ImportResult`; 409 while files are incomplete. Idempotent. |

```json
OnboardPlan = {"login": "alice",
  "sandbox": {"id", "slug", "url", "sessions_url", "onboarding": OnboardingStatus} | null,
  "can_create": false,              // no sandbox yet: whether the caller may add it
  "refusal": "…" | null,            // why the caller cannot upload here
  "sessions": [{"session_id", "state": "new|changed|unchanged|taken"}]}
OnboardingStatus = {"state": "not_needed|pending|preparing|ready|skipped", "ready": false,
  "summary": "Preparing: task #1 is adapting the repository (step 2 of 5).",
  "pending": ["task #1 finishes", "the repository passes the Yulius format check"],
  "task": {"number", "title", "status", "steps_done", "steps_total", "url"} | null}
ImportResult = {"sandbox_id", "sandbox_url", "sessions_url", "onboarding", "onboarding_status": OnboardingStatus,
  "sessions_imported", "sessions_updated", "sessions_unchanged",
  "sessions_skipped_existing",      // = sessions_unchanged (older CLIs)
  "tasks_created": 0}               // sessions are documents, not tasks
```

`state` of a session: `unchanged` = the server holds this exact (redacted) transcript, `changed` =
it holds the caller's earlier copy, `taken` = another person uploaded a session with this id (kept),
`new` otherwise. `SessionRef` carries `redactions` (secrets the CLI redacted). Applying: bundle
branches become `import/<login>/<branch>`; the snapshot is committed on
`import/<login>/snapshot-<YYYY-MM-DD>[-n]` created from the client's `HEAD`; each session is
stored as a read-only session document of the sandbox attributed to the caller (a changed one
replaces the caller's copy). It never starts onboarding: a `pending` sandbox waits until a person
starts it (Start onboarding on the sandbox page, or `onboarding_start` with an `operate` token;
SPEC-051, SPEC-247). Only Claude Code sessions are imported.

`PATCH /api/sandboxes/{sid}` `{"vidoc": false|true}` switches the project's Vidoc scans off or on
(SPEC-338, ADR-0229; `422` for a playground, audited `delivery.vidoc.update`); `profile.vidoc` is
always a boolean in responses, and a `profile` update keeps the switch whatever it carries.
`POST /api/sandboxes` import and create take `"vidoc": false` to add the project switched off,
before its onboarding starts.
`PATCH /api/sandboxes/{sid}` `{"protect_production": false|true}` waives or restores the
requirement of a GitHub ruleset on the production branch (SPEC-423, ADR-0267; `422` for a
playground, `403` for turning it off with a `yulius login` token: a browser session or an `operate`
token decides it; audited `delivery.production_protection.update`); `profile.protect_production` is
always a boolean in responses, and a `profile` update keeps it whatever it carries. Off, the
onboarding status has no production warning and `production_protect` answers `waived: true`.
`GET /api/sandboxes/{sid}/vidoc` (read) answers `SandboxVidocView` (SPEC-359, ADR-0245): `project`
(the switch, as `profile.vidoc`), `instance` (the instance switch), `key` (a Vidoc key reaches the
project when on), `repository` (`on`, `off` or `unreadable`: `.config/vidoc.toml` at the
integration head, `off` winning) with `repository_problem` and `branch`, `scans` (all on),
`can_change` (sandbox admin or superadmin, the PATCH's permission), and `changed_by`/`changed_at`
(the last `delivery.vidoc.update`); `422` for a playground.
`PATCH /api/sandboxes/{sid}` validates the profile (branch names, distinct branches, environment
names, single-line commands ≤ 2000 bytes, `verify: command` needs a command, ≤ 8 environments) and
relabels it: `preset` stays a named preset only while every setting equals that preset's
defaults, otherwise it becomes `custom` (so switching Studio's `auto_promote` off yields `custom`).
`require_checks` absent or null means the preset's default (`false` for `studio`, else `true`);
responses always carry it; blank commands mean "no command". The sandbox profile is the only
source of environment commands (never the repository). `GET /api/delivery/presets` (signed in)
returns the three presets `standard`, `product` and `studio` as `[Profile]`. `gate` (single line,
≤ 2000 bytes; blank or null clears it) is a CI command an administrator sets for the sandbox: it
overrides the CI of `yulius.toml` (see "CI" below) and does not change the preset label.

## Sessions

Task sessions and imported Claude Code sessions as read-only documents (SES-001..005). A Codex
rollout or an Antigravity transcript reads into the same `TranscriptEntry` lines as a Claude Code
session (SPEC-525). Every text returned is redacted by the server.

| Method | Path | Level | Body → Response |
| --- | --- | --- | --- |
| GET | `/api/sandboxes/{sid}/sessions?kind=all\|task\|imported&author=<login>&q=<text>&limit=N` | read | → `{"sessions": [SessionDoc], "authors": ["login"], "total", "query"}`; newest first, or best match first with `q` (`hits` filled); `limit` ≤ 500; 422 for another `kind` |
| GET | `/api/sessions/{id}` | read | → `SessionDoc` |
| GET | `/api/sessions/{id}/transcript?from=<line>&limit=N` | read | → `{"session": SessionDoc, "entries": [TranscriptEntry], "next": line \| null, "skipped_lines"}`; `limit` ≤ 500 (default 200), about 2 MiB of text per page |
| POST | `/api/sessions/{id}/continue` | write | imported only → `TaskSummary` of a new task (origin `import`) resuming the session natively; a continued session returns its task; 409 while the sandbox is being prepared; 422 for task sessions |
| DELETE | `/api/sessions/{id}` | its uploader (write) or admin | imported only → 204; files and index removed; audited `session.deleted` |

```json
SessionDoc = {"id", "sandbox_id", "kind": "task|imported", "title", "harness": "claude", "session_id",
  "author": {"login"} | null, "task": SessionTask | null, "continued_in": SessionTask | null,
  "git_branch", "started_at", "ended_at", "imported_at", "bytes", "redactions",
  "can_continue", "can_delete",
  "hits": [{"line", "role": "user|assistant|tool|summary", "snippet": [{"text", "hit"}]}]}
SessionTask = {"id", "number", "title", "status"}
TaskTranscript = {"session_id" | null, "doc_id" | null, "entries": [TranscriptEntry], "next": line | null,
  "end": line, "bytes", "earlier": bool, "skipped_lines"}
TranscriptEntry = {"line", "role": "user|assistant|system|summary", "at", "sidechain", "blocks": [
  {"type": "text", "text", "truncated"} | {"type": "thinking", "text", "truncated"} |
  {"type": "tool_call", "id", "name", "summary", "input", "diff": {"path", "hunks": [{"old", "new"}], "truncated"} | null} |
  {"type": "tool_result", "tool_use_id", "text", "is_error", "truncated"} |
  {"type": "image", "media_type"} | {"type": "meta", "text", "truncated"}]}
```

Texts are bounded: a message at 32 Ki characters, thinking at 8 Ki, a tool result and a meta text at
16 Ki (a `system` line's meta at 32 Ki), each side of a diff hunk at 16 Ki and an edit at 20 hunks,
and a tool call's input at 8 Ki (cut without a flag). `truncated: true` says the server cut it; on a
diff, that a side was cut or hunks were dropped, so its line counts are not the edit's (SPEC-177).
`truncated` on diffs and meta blocks is additive: a payload without it reads as `false`.

Agents use the same library through the internal MCP: `sessions_search {query, kind?, limit?}`
(≤ 20 sessions, ≤ 3 passages each, the asking task's own sessions excluded) and `session_read {id |
task_number, from?, limit?, max_chars?, tail?}` (≤ 200 entries, ≤ 100 000 characters, `next_from`;
`tail: true` reads the session's end, SPEC-487), both limited to the agent's sandbox.

## Tasks

| Method | Path | Level | Body → Response |
| --- | --- | --- | --- |
| GET | `/api/sandboxes/{sid}/tasks?archived=false` | read | → `[TaskSummary]` |
| POST | `/api/sandboxes/{sid}/tasks` | write | `{"prompt","harness?":"auto|claude|codex|antigravity","mode?":"goal|prompt|auto","workflow_id?":"<id>|auto","model?","effort?","title?","after_task_id?","start_rule?","supertask?":false,"prepared?":false,"start_at?":"<RFC 3339>"}` → 201 `TaskSummary`; `harness` is `claude`, `codex` (SPEC-503) or `antigravity` (SPEC-505), kept as `harness_choice: "chosen"`; absent or `auto` (the default) takes the agent a `model` implies (`codex` for `gpt-*`, `antigravity` for `gemini-*`, otherwise `claude`, including aliases such as `opus`), and without a model draws uniformly across `claude`, `codex` and `antigravity` among those with at least one non-exhausted subscription (one equal chance per eligible harness regardless of subscription count; when every connected pool is temporarily limited, among healthy `Usable` pools; `claude` when none is connected), shown as `harness_choice: "random"` for the task's life (SPEC-520 RHM-001..003; a running task agent's `task_create` without `harness` or `model` keeps the calling task's own agent, while explicit `auto` draws, RHM-004. CLI and Superagent task creation with both fields omitted selects Claude Code, SPEC-620); another is 422, as is a GPT or Gemini model for a Claude task, a Claude-prefixed or Gemini model for a Codex task, or any model outside `gemini-*` for an Antigravity task. The same checks apply to later `task_model` edits. A Codex task that starts needs a usable `openai` subscription and an Antigravity one a usable `google` subscription, else 409 `claude_account_required` naming Codex or Antigravity; an Antigravity task without `model` runs `gemini-4-neon` at `high` (SPEC-519); a Codex task without `model` runs `gpt-6.2-astra`; omitted `effort` resolves to `high` on every Codex model (SPEC-607); `mode` defaults to `goal` (TSK-010); a Claude Code task without `model` runs `claude-opus-5-5` and without `effort` at `high` (none for Haiku; SPEC-023, SPEC-462); a task on an Asari AI model (`deepseek-v4.1-flash-1017`) runs Claude Code on the project's `ASARI_API_KEY`, needs no subscription, takes no effort and is 409 `asari_key_required` unless that key is bound to `api.asari.ai` (a prepared one waits for Start now, which checks again; SPEC-704); `auto` lets Jev choose the mode and/or the workflow before the task is created (TSK-015, ≤ 2.5 s; see "Task intake"); an unknown workflow or mode is 422 before Jev is asked; with `after_task_id` (a task of the sandbox that has not ended; 422 otherwise, 429 beyond 32 waiting) the task waits as `chained` until that task is Done (TSK-012); with `start_rule` (a logical sentence such as `#12 done and (#13 done or #14 ended)` over tasks of the sandbox; 422 for a malformed rule, an unknown task or together with `after_task_id`) it waits until the rule is true and needs a person when it can no longer be (TSK-016, SPEC-017); the rule shows as `after.rule`; with `"supertask": true` the task waits `queued` for the project's working tasks, then runs alone while the project's other tasks wait for it (TSK-018, SPEC-071; 422 together with `after_task_id` or `start_rule`). With `"prepared": true` the task waits as `prepared` until Start now, and with `start_at` (implies prepared; at most 60 s past and 366 days ahead, else 422) until that time, shown as `start_at` (TSK-019, SPEC-105; 422 together with `after_task_id`, `start_rule` or `supertask`, 429 beyond 32 prepared tasks in the sandbox). A queued task's `held_by` lists the task numbers a supertask rule makes it wait for (`[]` otherwise), and `supertask` says whether it is one |
| POST | `/api/sandboxes/{sid}/intake/check` | write | `{"prompt"}` → `{"verdict":"one|several","checked":bool,"supertask":bool}`: whether a new task mixes separate workstreams (TSK-011; prompts of 40 words or more), and whether to propose it as a supertask (SPEC-188, ADR-0152): Jev is sure it is broad work and the verdict is not `several`. Both questions are asked at once, each within 2.5 s. `checked` says whether Jev answered either; it is false — the verdict `one`, `supertask` false — for prompts under 3 words, without a Jev key and when Jev fails or is slow |
| POST | `/api/sandboxes/{sid}/intake/proposal` | write | `{"prompt"}` → `{"tasks":[{"title","prompt","after_previous":bool}]}`: Claude's smallest split, 2–4 tasks grouped by area carrying their items word for word; `[]` means keep one task. 409 when proposals are not configured, or `claude_account_required` when no Claude account is usable (none connected, or every one must sign in again; SPEC-246), 429 while 2 proposals run, 502 when Claude fails or its proposal is unusable (more than 4 tasks, one per item, an item missing) |
| POST | `/api/tasks/{tid}/start-now` | write | → `TaskSummary`; a `chained` task starts now whatever its predecessor does, a `prepared` one whatever its time (409 otherwise, also while onboarding blocks the sandbox's tasks). Cancel it with `/stop` |
| PUT | `/api/tasks/{tid}/schedule` | write | `{"start_at":"<RFC 3339>"|null}` → `TaskSummary`; when a `prepared` task starts by itself, or null: when a person starts it (SPEC-105; 422 outside the window of `CreateTask.start_at`, 409 when the task is not prepared). A time already due starts it at once |
| PUT | `/api/tasks/{tid}/start` | write | `ChangeStart` (`after_task_id`, `start_rule`, `supertask`, `prepared`, `start_at`, as `CreateTask`; none: Start now) → `TaskSummary`; how a task waiting to start (`chained` or `prepared`) starts instead (SPEC-126). 409 once the task has started (also `queued`), 422 for a choice `CreateTask` refuses or a wait on itself, 429 beyond the sandbox's bound of chained or prepared tasks; the owner only (SPEC-070) |
| POST | `/api/tasks/{tid}/held-prompts/{hid}` | write | `{"action":"parallel|after|send|skip_after|revert|dismiss","skip_step_ids?":[…],"confirm?":bool}` → `{"task":TaskSummary,"created":TaskSummary|null,"note"}`; one decision per held prompt (409 for a second). `send` needs a running task; `skip_after` marks the given open steps `skipped`; `revert` needs `"confirm":true` (422 otherwise) — see "Task intake" below |
| POST | `/api/tasks/{tid}/queued-messages` | write | `{"text"}` → `{"request"}`; adds the message to the request of a task that has never started (`queued`, `chained`, `prepared` or `waiting_capacity`, no run, no provider session) under "**Added by {login} before the task started ({UTC time}):**", so the agent gets it when the task starts (SPEC-052 / SPEC-001 TSK-017, ADR-0035). 409 once the task has started (type into its session instead), or, rarely, when it changed between the check and the update (try again); 422 for an empty message or a request past 64 KiB; publishes `task.updated` |
| GET | `/api/tasks/{tid}` | read | → `TaskDetail` |
| GET | `/api/tasks/{tid}/prompt` | read | → `{"text","attachments":[{"name","image":bool,"available":bool}],"parts":[{"text"}\|{"attachment":n}]}`: the prompt the task started with, without its attached files (an inline `@'path'` mention or an `@path` line each), its attached files in order (SPEC-043), and `parts`, the prompt in order with each file where it sits (`n` indexes `attachments`; SPEC-124). `available` is false for a file that is gone (composer drafts no request names are removed after a week) or not in the task's own attachment folders (a path mentioned by hand, another task's or user's file); at most 500 are checked |
| GET | `/api/tasks/{tid}/prompt/attachments/{n}` | read | → the bytes of attachment `n` (from 0) of that list, only when the prompt names it directly in one of the task's own attachment folders (its creator's composer drafts, `attachments/drafts/<user>/`, or the task's own attachments, dropped on its terminal or queued with a message, `attachments/tasks/<task>/`), reached without a link, a regular file within the upload limit and, on Linux, opened at its real path as `/proc/self/fd` says (404 otherwise, also out of range or not a number; 429 when none of the 16 read slots frees within 30 s; uploads have their own bound). The body is streamed in chunks of at most 64 KiB with its `Content-Length`, holding its read slot; left unread for 60 s it gives the slot back and closes the file, and the response breaks off at the client's next read (SPEC-080, ADR-0064). An image (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`) is served with its image type, any other file as `application/octet-stream` with `Content-Disposition: attachment` (a non-ASCII name as `filename*`, RFC 6266, beside an ASCII `filename`); the content security policy includes `sandbox` (ADR-0033). `HEAD` answers the same without the body: the web UI asks it before the browser downloads another file from this link (ADR-0219) |
| GET | `/api/tasks/{tid}/transcript?from=<line>&limit=N&seen=<bytes>&session=<id>` | read | → `TaskTranscript`: the task's latest session (Claude Code, Codex or Antigravity, SPEC-525) as the people watching someone else's task read it (SPEC-179). Without `from` the tail: the last `limit` entries (≤ 500, default 200, about 2 MiB of text; `earlier` when entries were left out) and `doc_id`, the session's document; with `from` the entries from that line (`next` when the page is full). `end` is the line after the last complete line (a line still being written waits), `bytes` the transcript's size: a reader continues with `from=end&seen=bytes&session=session_id`, answered without reading the file while that session's size is unchanged. Redacted as session pages are. No session yet: `session_id` null, no entries |
| POST | `/api/tasks/{tid}/pause` | write | → `TaskSummary`; its owner pauses a `running` task (SPEC-191, ADR-0154): its run is frozen, or held at its turn boundary when it cannot be (`pause.pending` until then); `pause: {"by":"person","user","since","pending"}`; pausing again changes nothing; 409 for any other state; audited `task.paused_by_person`; publishes `task.updated` |
| POST | `/api/tasks/{tid}/resume` | write | → `TaskSummary`; ends a person's pause and thaws the run (while an update holds the task, the update thaws it); nothing for a task that is not paused; audited `task.resumed_by_person` |
| POST | `/api/tasks/{tid}/stop` | write (anyone, SPEC-490) | → `TaskSummary`; a `stopping` task is stopped again: its escalation is armed anew (a run whose processes could not be ended is retried, SPEC-065); 409 when the task is not live, or when it keeps changing after 4 rounds (SPEC-250) |
| POST | `/api/tasks/{tid}/continue` | write | `{"account_id?", "prompt?"}` → `TaskSummary`; resumes the latest session natively, on the best subscription of the task's provider (Claude, or Codex for a Codex task, SPEC-503; the pool's choice; `account_id` is the subscription a person chose (the task view's "Continue on…", SPEC-447), which pins the task to it, and a Continue without it ends the pin (SPEC-629 RBL-005); a subscription that no longer exists is refused (429, "That subscription no longer exists."), and so is one of another provider, before the task starts (429, "… is not a Codex subscription, so it cannot take the task.", SPEC-503 CDX-013)). A stopped or failed Codex task with a saved conversation receives a continuation. A bare Codex resume reports idle activity; for a `parked` task, optional `prompt` (at most 64 KiB, else 422) is delivered on wake in the same saved session and ends any open `needs_you` request (SPEC-553 PRK-102); 403 for a `cli` token on a `pending` sandbox's onboarding task (starting onboarding is a person's action: the browser or an `operate` token, SPEC-051, SPEC-247) |
| POST | `/api/tasks/{tid}/fork` | write | `{"message?","title?","model?","effort?","account_id?"}` → `TaskSummary` of the new task (SPEC-628): a task of the same project and harness continues a copy of this task's latest session from its branch's commit, on its own branch and worktree, with a copy of its steps, its request, mode and workflow; `message` (at most 64 KiB) ends its opening message, `title` defaults to "Fork of #N: <title>", `model` and `effort` to the harness defaults, `account_id` (of the harness's provider, else 429) to the pool's choice. 422 for an Antigravity task ("Antigravity cannot fork a conversation at launch…"), a task without a session or without a commit on its branch, and a model of another harness. The source is only read; the fork records it as `forked_from` and the source lists it in `forks` |
| POST | `/api/tasks/{tid}/switch` | write | `{"account_id?"}` → `TaskSummary`: moves a running or waiting (`waiting_capacity`, with or without a process) task to the subscription a person chose, or the pool's best other one without `account_id`, always of the task's provider (a Codex task moves only between Codex subscriptions, SPEC-503 CDX-013), in the same session: past a limit, its first message again, a held prompt typed again, a turn cut mid-way told to go on, nothing typed into an idle one (SPEC-447 MOV-001). A choice is honoured below 100 % of every window binding the model the task would run there: its own, or its fallback while no subscription can run its own (SPEC-482) (the pool's 98 % does not refuse it); 429 with one sentence naming the subscription otherwise ("… needs a new sign-in", "… is at its usage limit"); 409 "Resume the task first." while a person paused it. The task view's subscription button ("Run #N on…") calls it; an ended task's "Continue on…" calls `/continue` with `account_id`. With `account_id` the task is pinned to it: the rebalance never moves it off, and a parked task resumes there while it can; without, the pin ends (SPEC-629 RBL-005) |
| POST | `/api/tasks/{tid}/archive` · `/restore` | write (anyone, SPEC-490) | → `TaskSummary` |
| DELETE | `/api/tasks/{tid}` | write (anyone, SPEC-490) | → 204; deletes a resting task permanently with its records, run directories, local worktree and branch (TSK-009); its attachments stay while another task's request or an automation's prompt names them, otherwise they wait 7 days in the trash (SPEC-396, `attachments_trash`); a Done running task (TSK-014) is closed first and deleted once its run has ended; the close and its wait take at most ~25 s (SPEC-039); 409 while any other task runs (at once, also for a task that turned switching meanwhile), if a Done task's session is still closing then, or if its session could not be ended (its processes survived termination; SPEC-065) |
| POST | `/api/tasks/{tid}/control-request` | write | → `TaskSummary`; asks the task's owner for control (SPEC-070, ADR-0060): it would act on GitHub as you. One request waits per task: 409 for the owner and while another person's request waits (naming them); asking again changes nothing. With the owner disabled, deleted or without write access, control passes at once (`owner` is you), whatever request waits; a waiting asker who can no longer work gives way (their request dropped, `task.control_dropped`). Audited `task.control_requested` |
| DELETE | `/api/tasks/{tid}/control-request` | read (asker) · write (owner) | → `TaskSummary`; the asker withdraws (`task.control_withdrawn`) or the owner declines (`task.control_declined`); 409 when no request waits, 403 for anyone else |
| POST | `/api/tasks/{tid}/control-request/accept` | write (owner) | → `TaskSummary` with the asker as `owner`; the task acts on GitHub as them from its next call, its worktree commits as them, its terminal says so, audited `task.control_passed`; 409 when no request waits, when the asker can no longer work in the project (the request is dropped), or while a task holding the owner's personal MCP servers is starting or switching (SPEC-332); a live run holding them resumes for the new owner (same conversation and subscription, nothing typed), or stops if it cannot |
| POST | `/api/tasks/{tid}/control/take` | write (not a guest) | → `TaskSummary` with you as `owner` and the previous owner as `control_from` (by the giver recorded in `control_from`, it is a take-back, answered as `/control/take-back`); takes control of another person's task without asking (SPEC-510, ADR-0365): it acts on GitHub as you from its next call, as after a hand-over (commit identity, a run holding the previous owner's personal MCP servers resumes for you); a waiting request is dropped; its terminal says "@you took control of this task from @owner … @owner can take it back", audited `task.control_taken`, and the previous owner gets the `task.control_taken` event. With the owner disabled, deleted or without write access it passes at once with `control_from` null. 409 for the owner, when the owner asks first (`owner_asks_first`: request control instead), while a task holding the owner's personal MCP servers is starting, or when the task changed meanwhile; 403 for a guest or a disabled account |
| POST | `/api/tasks/{tid}/needs-you/withdraw` | the task's owner | `{"login"}` → `NeedsYouView`: withdraws a person the open request names (SPEC-512 ANS-005, ADR-0379): they no longer answer it, `who` drops them and `named` stays true; audited `task.needs_you.withdrawn`. 403 for anyone but the owner; 409 with no request open or one that does not name the login |
| POST | `/api/tasks/{tid}/needs-you/answer` | write (a guest: own tasks) | `{"text", "asked_at_ms?"}` → `TaskSummary` (its `needs_you` null, unless the agent asked a new question while the answer was typed); a parked task's question is answered too: the answer resumes the task in its own session as its first prompt (SPEC-512 ANS-002, PRK-005); a request that names people (`needs_you.named`, SPEC-512 ANS-002) is answered only by its owner and the logins in `who` (403 "asks @…, not you", or "@owner withdrew you"); `asked_at_ms` (the request's `at_ms`) refuses an answer to a request replaced since (409 "replaced"); the answer ends only the request it answered (one asked while it was typed stays); answers what the running task's agent asked a person (`needs_you`), owner or not, without taking control (SPEC-516, ADR-0370): the text (cleaned as a `task_message`, at most 64 KiB) is typed into its session as one bracketed paste "Answer from <login> to what you asked with needs_you", which from someone other than the owner says they are not its owner and the task stays the owner's, then Enter; the request ends (a shared episode too), audited `task.needs_you.answered` (the owner, whether the owner answered; never the text). 422 for an empty or longer text; 409 when the task is not running, asks nothing, its agent asks in its terminal (`needs_attention`), the owner's personal agent secrets or MCP servers reach its run (from anyone but the owner), or its session takes no typed text now (as for `task_message`); 403 for a reader or a guest on another's task; 401 for a disabled account (signed out). The task's state is read after the access check |
| POST | `/api/tasks/{tid}/control/take-back` | write (the giver) | → `TaskSummary` with the giver as `owner` and `control_from` null; the person who handed the task over on request, or from whom it was taken (`TaskSummary.control_from`), takes it back without asking (SPEC-490 OWN-009, ADR-0331): the task acts on GitHub as them again, its terminal says "Control of this task returned to @a", audited `task.control_taken_back`, and the person it was taken from gets the `task.control_taken_back` event; 409 for the owner; 403 for anyone else (naming the giver) or a giver who can no longer work; 409 when nobody can take it back (never handed over on request, handed back to its giver, or passed from an absent owner) or the task changed meanwhile |
| POST | `/api/tasks/{tid}/feedback` | read | `{"verdict":"correct|incorrect","comment"}` → 204 |
| GET | `/api/archived-tasks` | read | → `[TaskSummary]` across visible sandboxes |
| WS | `/api/tasks/{tid}/terminal` | read (input: write, owner) | terminal protocol below |

One rule decides what a person does to a task (SPEC-490,
[ADR-0331](decisions/0331-anyone-tidies-a-task-and-only-its-owners-consent-passes-control.md);
`yulius_domain::task_access`): **view** needs read access to the project; **tidy** (stop, also
cancelling a task that waits to start, archive, restore, delete, and the tools' `task_close`)
needs write access, whoever owns the task; **control** is everything else marked write, and needs
the task's owner as well (SPEC-070). Anyone else gets 403 "Task #N is @owner's and only they
steer it: it acts on GitHub as them. Take control on the task's page to steer it. You can still
stop, archive or delete it." ("Ask them for control on the task's page." instead when the owner
asks first; a playground's guest is told only to ask, SPEC-510) — also an administrator or the superadmin, and the tools of a
Superagent, the remote MCP and a task's agent, each for the person it acts for (`task_message`
included). A tidy by someone who does not own the task is audited under their login with the
owner's (`task.stopped`, `task.archived`, `task.unarchived`, `task.closed_by_person`,
`task.deleted`; detail `{"task","owner"}`), and a stop says "Stopped by @login." in the task's
terminal. The terminal opens read-only (`can_write: false`) for anyone but the owner. The file
API's writes and uploads with `root=task:<id>` and `POST /api/sandboxes/{sid}/shells` with a
`task_id` need the owner too; reading a worktree does not. `POST
/api/sandboxes/{sid}/onboarding/approve` starts the onboarding task, so it needs that task's
owner once it has run (refused before the repository's first commit); one that never ran
passes to the person who starts onboarding (audited `task.control_passed`), and a sandbox
without one gets it created for them. A playground's guest tidies only their own tasks there
(403 "… a guest stops, archives and deletes only their own tasks on this playground.").

```json
TaskSummary = {
  "id": "…", "sandbox_id": "…", "number": 12, "title": "Checkout API",
  "harness": "claude", "harness_choice": "chosen|random", "status": "running|…(see domain wire names)",
  "activity": "working|waiting|needs_attention|done|null",
  "branch": "feat/checkout-api", "origin": "ui|automation|import|onboarding|agent|telegram|handoff",
  "created_by": {"login": "…"}, "owner": {"login": "…"},
  "control_request": {"by": {"login": "…"}, "at": "…"}|null,
  "control_from": {"login": "…"}|null, "owner_asks_first": false,
  "created_at": "…", "updated_at": "…", "state_since": "…", "working_since": "…|null",
  "steps": {"done": 3, "total": 7, "current": "Implement API|null", "percent": 42, "active_percent": 14, "first_total?": 4, "decided?": 1},
  "archived": false, "account_label": "Claude #2|null", "account_id?": "…",
  "mode": "goal|prompt",
  "resumes_at": "2026-10-09T08:20:00Z|null",
  "waits_for_account": false,
  "supertask": false, "held_by": [3, 5],
  "start_at": "2026-10-15T09:00:00Z|null",
  "after": ChainLink|null, "next": [ChainLink],
  "forked_from?": {"task_id|null","number","title","branch","commit","session_id","forked_at"},   // SPEC-628
  "forks?": [{"task_id","number","title","status","commit"}],
  "held_prompt": {"id","class":"new_scope|drops_scope|redirect","excerpt","percent","typed_by|null","created_at"}|null,
  "needs_you": {"action","happened|null","problem|null","decision","link|null","at","at_ms","cause|null","episode|null","who","named"}|null,   // SPEC-134, SPEC-327: what the agent asked a person (`needs_you`); `at_ms`: when it was asked in milliseconds, what an answer names (`asked_at_ms`); `who` (SPEC-512 ANS-001): the logins besides the owner it waits for, `named`: it named people (still or before a withdrawal), so only the owner and `who` answer it; `cause` `docker`: a problem of the whole sandbox (SPEC-494), shown under one card with the other tasks naming it; `episode`, with a cause, is when the oldest open request of the sandbox's working tasks naming it was asked (one notification per episode); the agent's `needs_you` asked again with the open request's own fields (action, happened, problem, decision, link, cause, `who`) changes nothing, `at` included, so nobody is notified twice, and answers `already_open: true` (SPEC-702 ONC-001); a new request without a `cause` names in `kind` the action only a person can take (`credential`, `access`, `payment`, `production` or `external`), or is refused with nothing written, no card and no notification: a reversible choice is the agent's (SPEC-702 ZC-001); with `kind: access` its `cause` is `access:<digest of the task's owner, the named people and the action>`, case and spacing aside, so one owner's tasks asking the same access change of the same people share one card, one episode and one notification, and a person's answer to one answers them all: the others are told (a parked one is resumed with it) (ZC-003, ADR-0344)
  "attention": {"kind":"terminal|yulius","problem|null","action|null","link|null"}|null,   // SPEC-472: why `activity` is `needs_attention`
  "background_shells": "0|1|…|null",
  "spec_unfinished": false,
  "auto": {"mode":"jev|default|null","workflow":"jev|default|null","workflow_name":"Feature|null"}|null
}
ChainLink = {"task_id|null","number","title|null","status|null","blocked":"reason|null"}
```

`after` is the task this one runs after (`task_id` null once that task was deleted), `next` the
tasks chained after it. On a `chained` task, `after.blocked` says why it waits for a person: its
predecessor stopped, failed, closed before it was done or was deleted (TSK-012).

`attention` says why a running task's `activity` is `needs_attention`
([ADR-0306](decisions/0306-a-needs-attention-flag-keeps-its-reason.md)): the reason of that flag,
only while the task reads it. `kind` `terminal` means Claude Code asks in the task's terminal (a
permission menu, a question), with its own words in `problem` when it gave any. `kind` `yulius`
means Yulius flagged the task itself and nothing is asked in the terminal: `problem` says what is
wrong and `action` what the person does, each one line, and `link` is the page of this Yulius
where they do it (the Secrets page for a secret request, the browser tab for a browser request).
It is null in every other state, and for a flag whose `needs_you` request says it (a goal pause).

`status` `waiting_capacity` means the task is **paused** for subscription capacity (ROT-010,
SPEC-002 ADR-17): every Claude subscription is at 98 % or limited in a window binding the task, so
the harness holds the agent at its turn boundary (or the task waits to start); nothing is sent to
the agent, and the task continues by itself. `resumes_at` is set only then: the earliest known
time a subscription has capacity for it again. The UI shows "Paused: waiting for subscription
capacity (resets ~14:20)" outside Needs you. A Continue with no capacity answers `200` with the
task paused, not an error. A task started by itself (a chain, a rule, an automation, a time) while
no Claude account is usable waits the same way with `waits_for_account: true` (no reset to wait
for; the UI says "Waiting for a Claude account"); a person's start then answers `409`
`claude_account_required` instead (SPEC-246).

`steps.done` counts finished steps (done or skipped, STP-005); `steps.percent` is the finished
share of the plan's **effort**, 0-100, rounded down (STP-006): steps declare an effort of 1 (the
default) to 3, so 9 of 10 equal steps is 90 and a plan whose one big step is open shows less.
`steps.active_percent` is the share of the steps **in progress** (SPEC-159), so that `percent +
active_percent` is the finished and in-progress share rounded down; the task strip draws it as a
second segment in the working colour. Older servers omit it (read 0). `steps.first_total` is
how many steps the plan had when its first step was finished, sent only where the plan has more
steps now (SPEC-484): the plan grew by `total - first_total`, and the strip says "· 4 at first".
`steps.decided` (sent when not 0) counts blocked steps a person decided to leave undone
(`step_update {status: "blocked", note, decided: true}`, SPEC-702 FB-001): they stay open and
shown ("· 1 left by a decision", `decided: true` on the step), but are no work left, so the task
raises no Needs you for them; any later update of the step ends the decision.
A plan holds all the work its agent knows of, 1 to 60 steps; a pull request delivers the
finished part of it.

`updated_at` is the last change of anything (title, owner, archive, status …). `state_since` is
the last change of the task's **status or activity** (setting the same value again does not move
it); `working_since` is the start of its working stretch: it starts when the task starts working,
goes on through idle turns while background work wakes it (also when Yulius saw that work end a
moment before the wake, SPEC-309) and through subscription switches, and is null while the task
waits for a person, is queued or has ended (SPEC-087). The UI shows, per
group, "working 1h 20m" from `working_since` and "waiting 12m", "queued 2h", "done 3h ago" from
`state_since`.

`activity` is `done` when Claude Code recorded the task's goal as achieved and the turn ended
cleanly (TSK-014); the session stays open, and any new prompt makes it `working` again.
`background_shells` is set while the agent is idle (`waiting` or `done`): the Bash-tool shells it
left running (Claude Code's "· 1 shell", probed every 5 s) and the background agents its last turn
end said it waits for (`turn_duration.pendingBackgroundAgentCount`, SPEC-032); null when not known.
The UI shows a `done` task as Done only when no such background work is running ("Working · 1 background task still running"
otherwise), and applies the same shell condition to Done by a tested pull request.
`spec_unfinished` is true while the agent is idle and the task's spec, as Yulius last read it,
says `draft`, `approved` or `in-progress`: work the task declared is left, however complete its
plan reads, so the task is not Done by its plan and pull request (it reads "Your turn", as with
open steps; SPEC-491 DON-004). A pull request is tested, for Done, when it is open, its `conflicts`
is false (Yulius's own merge of its head with the integration branch does not conflict; GitHub's
flag is asked only where the task has no clone) and its `checks` are `success`, or `none` where the project requires none
(under a profile with `require_checks` a pull request nothing reported on reads `pending`).

```json
TaskDetail = TaskSummary + {
  "account_email?": "…",
  "spec_path": "docs/specs/2026-10-07-checkout-api.md|null",
  "worktree": "…", "attempts": [{"seq","harness","account_label","account_email?","account_id (proposed)","launch_kind","state",
                                  "started_at","ended_at","exit_code","exit_reason","model?","cli_version?"}],
  "steps_list": [Step], "metrics": Metrics, "feedback": [{"login","verdict","comment","at"}],
  "delivery": Delivery, "switches": [{"at","reason","from","to"}],
  "request": "the whole request, queued messages included", "started": false,
  "brief?": "the request's concise English brief by the task namer (SPEC-709; absent until named)",
  "model": "claude-fable-5-2", "model_default": false, "fallback_model?": "claude-opus-5-5", "effort?": "high", "effort_default": false,
  "cli_version?": "2.1.311", "cli_moves_to?": "2.1.322", "cli_moves_stopped": false
}
Step = {"id","ordinal","title","status":"pending|in_progress|done|skipped|blocked","note","updated_by","updated_at","effort":1,"decided?":true}
Metrics = {"wall_ms","active_ms|null","input_tokens|null","output_tokens|null","cache_read_tokens|null","cache_write_tokens|null","models":["…"],"switches":0,"turns|null"}
```

`model` and `effort` describe the task's next launch. `model_default` and `effort_default`
independently indicate an omitted task setting. Codex defaults to `gpt-6.2-astra` at `high`
(SPEC-607) and Antigravity to `gemini-4-neon` at `high` (SPEC-519). MCP task briefs expose the
stored choices, including null for inherited effort. Each attempt records its model, and
`metrics.models` reports models observed in transcripts.
`fallback_model` is the model its live run was launched with when that is not
`model`: a task set to a Fable model runs Opus 5.5 while no subscription can run Fable (SPEC-482;
a default task runs Opus 5.5 and has no fallback, ADR-0340),
on the same subscription when that is the one with room, and its next launch runs `model` again
once a subscription can. The move's entry of `switches` then names the model in `to`
("Claude Code (Claude #2), Opus 5.5"). `cli_version` is the Claude Code version the latest session's transcript names (each
attempt has its own), and `cli_moves_to` the newer version a running session is restarted on when
its turn ends (SPEC-461), or only at its next start when `cli_moves_stopped` is true (running
tasks are no longer moved to that version, SPEC-468); a restart for it is no entry of `switches`.

`wall_ms` is how long the task's sessions were open, idle included. `active_ms`, the tokens and
`turns` come from each run's transcript (SPEC-087): active time is the union of its turns' spans
(prompt to answer, and Claude Code's turn records, which include a turn's wait for its own
background agents); tokens include the session's sub-agent transcripts; turns are Claude Code's
turn records. A restart or a resume reads the run's own lines again, so they never reset.

Status wire names (from `yulius-domain::task`): `queued`, `starting`, `running`, `switching`,
`waiting_capacity`, `stopping`, `closed`, `stopped_cancelled`, `stopped_crashed`, `stopped_killed`,
`stopped_lost`, `stopped_switch_failed`, `stopped_switch_timeout`, `stopped_server_lost`,
`failed_spawn_error`, `failed_precondition`, `failed_no_account`, `chained`, `prepared`, `parked`.

`parked` (SPEC-512 PRK-001,
[ADR-0367](decisions/0367-an-idle-session-is-parked-and-resumed-by-a-message.md)): the idle
session of a task whose turn ended and that waits for a person (Needs you or Done, nothing going
on by itself, nobody at its keyboard) was ended after `YULIUS_PARK_AFTER_MINUTES` (default 30, 0
never). It keeps its `activity`, `needs_you`, worktree and delivery, holds no session slot and no
subscription, and is listed where it was. `POST /api/tasks/{tid}/continue` resumes it in the same
provider session with nothing typed (its `needs_you` stays; an `account_id` is 400); `task_message`
resumes it with the message as its first prompt (`delivered: "resumed"`, the request ends); at the
session limit the resume waits `queued` with its prompt. Archive and close make it `closed`, Stop
`stopped_cancelled`. A message while the park is ending the session, until its run's end has settled the task, is
409 ("is parking its idle session"); once the task reads `parked`, a message resumes it. Each park is audited `task.parked` by `yulius`.

A live task whose goal is achieved includes `candidate_pending: true` while its recorded integration failure still applies (the PR watch has not seen its pull request close or its head or base move): it reads as waiting on Yulius, not Done, from the watch's last answered check (a re-read in flight or a failed one changes nothing), the watch publishes the task when that answer changes, and `task_get`'s `waits_for` names the re-check; otherwise the field is absent (SPEC-621 FIN-004).

A running task whose armed, green merge waits only for the repair of the integration branch's red
after-merge gate has `gate_wait` `{"tasks": [numbers], "text"}`: the tasks Yulius attributes the
open failures to (empty when it names none) and the waiting note; null otherwise. It reads as
"Waiting for the gate repair by #N" among the working tasks, and no `needs_you` is opened for it.
The pull request watch sets it at each pass and publishes the task when it changes (SPEC-688
GHW-004).

A running task whose goal Claude Code paused after spending its retries on API errors, and whose
run Yulius can ask the provider about, has `provider_wait` `{"since", "text"}` (RFC 3339, Claude
Code's notice and what Yulius does); null otherwise. It reads as "Waiting for the provider" among
the working tasks and no `needs_you` is opened: Yulius asks the provider and types one wake when
it answers (audited `task.provider_wait`, `task.provider_wait.woken`; SPEC-712, ADR-0493).

A parked task in the sandbox task list or the task detail includes `parked_needs_you`, the server’s classification from its
local work, owner decisions and current ordinary PR checks. When a PR is known, `parked_pr`
gives its `number` and whether it is `open`. A branch lookup can identify a replacement
for an older recorded delivery. With outstanding local work, the detail keeps an owner-observed open PR
or the recorded delivery identity. Unfinished work and unreadable checks on a known open PR keep the task under Needs you. A locally settled task with a recorded merge stays under Done if discovery of a possible follow-up is unavailable and no open replacement is known.

The MCP tools `task_get` and `tasks_list` use the verified parked group and include `parked_pr` when the verifier can identify the PR. A parked row’s `wait_reason` explains a current check failure, pending checks, an unreadable PR, a conflict, a required base update or unfinished local work. A stored owner decision or held prompt supplies its own fields. The `needs_you` scope keeps activity order and applies its limit after filtering. The `archived` scope reads archived tasks.

A `queued` task carries `queue_reason`, never empty (SPEC-512 PRK-007, SPEC-689 QWT-001):
"Waiting for a free session: N of M in use", "Waiting for the Yulius update to finish", "Starting:
a session is free" (the queue's next pass starts it), or, held by a supertask, a sentence that
names each holder by number with what it is doing and says what clears the wait: "Queued after
supertask #7, which runs alone in this project. #7 is working. It starts when #7 is done, parked,
stopped or closed." A queued supertask says the same of the working tasks and earlier supertasks
it waits for ("Supertask: it starts once #3 and #5 are done, parked, stopped or closed, then runs
alone. #3 is working; #5 waits for its person, @login."). A holder's state is one of: is working
(a turn runs, or its ended turn left a background shell, a `yulius wait`, an armed merge, a
staging outcome or pull request news its agent is still to be told), is starting, is being
stopped, is moving to another subscription, waits for a subscription with capacity, needs its
person (it asks in its terminal), waits for its person (its turn ended), is paused by a person
(in a turn), itself waits for other tasks (a queued supertask). A queued supertask that nothing
holds is said to wait for what its own reason names: waits for the Yulius update to finish,
waits for a free session, waits for a start of the queue that has not returned for over 5 min,
or is next to start. Up to four holders are spelled out; past that the first three and a
count. People are
named by login, tasks by number, and no title or request is in it. The rule that makes a task
wait is SPEC-071's, unchanged. The queue starts its tasks one after the other: while one of its
starts has not returned for five minutes, a queued task that nothing else holds (a session free,
no update) says which start keeps it, "A session is free, but this task's start has not returned
for over 5 min. …" or "A session is free, but the queue has been starting #12 for over 5 min and
has not come to this task. The queue goes on when that start returns or Yulius is restarted;
Yulius's log may say what it waits for." (a task of another project is not named by number;
SPEC-689 QWT-006). `queue_reason` is null for a task that is not queued. `tasks_list` and `task_get` carry the same `queue_reason`, `held_by` for a hold, and
`supertask: true` for a supertask; `task_get`'s `waits_for` has the sentence. `task_get` also has
`brief`, the request's concise English brief (SPEC-709 ENG-004), beside `prompt`, the request as
written, once the task namer has named the task. A parked task is
never listed Working (its pull request's running
checks, a conflict or a CI run that could not run make it Needs you).

How a session's end moves its task (F 2026-10-10, SPEC-002 §6.1): leaving the session (`/exit`,
Ctrl+C twice, Ctrl+D, `/logout` — Claude Code's `SessionEnd` reason `prompt_input_exit`/`logout`)
or any clean exit → `closed`; ended by a signal from outside Yulius (SIGTERM, SIGKILL, SIGHUP,
SIGINT, or the exit codes 129/130/137/143 they give) → `stopped_killed`; any other exit →
`stopped_crashed`; Stop in the UI → `stopping` at once, then `stopped_cancelled`. Interrupting a
turn (Esc, or Ctrl+C while the agent works) keeps the session: `activity` becomes `waiting`. A
run lost (a restart, a reboot, a process Yulius can no longer confirm) while its task is `running`
with `activity` `done` → `closed`; any other lost run → `stopped_lost` or `stopped_server_lost`
([ADR-0177](decisions/0177-a-run-lost-after-its-goal-closes-the-task.md)).

### Task intake

Optional (SPEC-002 ADR-16): without a Jev key (`YULIUS_JEV_API_KEY_FILE`, docs/operations.md)
nothing is checked and nothing is held, and Auto uses its defaults.

- **New tasks (TSK-011).** The composer calls `/intake/check` when a task is started (the ↑ button
  or ⌘/Ctrl+Enter; Enter adds a line) other than as a supertask or prepared. On `several`, without
  a chosen task or rule to run after, it shows the split card and calls `/intake/proposal`, then
  creates the tasks with `POST /api/sandboxes/{sid}/tasks`: in parallel, or as a chain (each with
  `after_task_id` of the one before). On `supertask` (SPEC-188) it shows "Run it as a
  supertask?": Run as a supertask creates it with `"supertask": true` (and no `after_task_id` or
  `start_rule`), Start as chosen as the person chose.
- **Auto mode and workflow (TSK-015).** With `"mode":"auto"` and/or `"workflow_id":"auto"` (the
  composer's defaults) the server asks Jev before creating the task, both questions at once within
  2.5 s: `goal`, `fix` or `prompt` (followed at 75 %), and one of the sandbox's workflows from the
  store, or none (followed at 60 %). Otherwise the defaults apply: Goal, and the workflow named
  "Feature" (the sandbox's own first; none without one, and none for a prompt-mode task). A
  prompt-mode task never gets a workflow that requires a spec from Auto. `fix` is a request that
  reports something wrong in the product, also when asked as a question (SPEC-517, ADR-0371): it
  runs as a goal, and a workflow that needs no spec (Research / Question), or an unsure workflow
  answer, becomes the one named "Fix" (the sandbox's own first; else the default), shown as
  `workflow: "default"` and audited as "mode goal, reports a defect". The summary's `auto` says who chose what
  (`jev`, `default`, or null for a value the request picked) and the workflow's name; it is null
  when nothing was on Auto. Without a Jev key Auto still works, with the defaults.
- **Chains (TSK-012).** A `chained` task starts by itself (`chained → queued`) when its predecessor
  is Done: a finished turn, no work it declared left (no open step, and a spec that does not say
  `draft`, `approved` or `in-progress`) and a pull request merged, or open and tested: in no
  conflict with its base, with checks green or none required by the project (SPEC-491).
- **Typed prompts (TSK-013).** The `UserPromptSubmit` hook classifies a person's prompt. `context`
  passes; `new_scope`, `drops_scope` and `redirect` are held. Claude Code shows the reason, and the
  text stays in its input box. The task's `held_prompt` is set and the UI shows the choices:
  - `parallel`: a new task with the prompt (same harness, model, effort and mode);
  - `after`: a new task chained after this one;
  - `skip_after`: the given steps become `skipped` (with the note "Ruled out by the user: …" by
    `user:<login>`; the agent sees them in its steps, no message is sent, SPEC-028), and a chained
    task gets the prompt; with no step given it skips nothing and still chains the task, and a
    chosen step finished, skipped or removed meanwhile is left as it is (SPEC-377);
  - `revert`: stops the task (reaped within 30 s, else 409 and nothing changes), commits its work to
    a new branch `yulius/reverted/<number>-<ms>`, resets its worktree to where it forked from the
    integration branch, archives it, and starts a new task with the prompt; `note` names the
    branch;
  - `send`: the identical prompt passes once (within 10 minutes), and Yulius presses Enter in the
    session to resubmit it;
  - `dismiss`: closes the card.

  Prompts that always pass: slash commands, at most 3 words, Claude Code's own tagged turns, the
  task's own prompt, prompts nobody typed into the terminal in the last 60 s, and any uncertain
  or failed check.

### Terminal WebSocket

Client → server text frames:

```json
{"type":"hello","last_seq":null,"cols":120,"rows":40}
{"type":"input","data":"text or escape sequences","seq":17}
{"type":"input","data":"\u001b[<65;10;5M","seq":18,"scroll":true}
{"type":"resize","cols":120,"rows":40}
{"type":"take_control"}
{"type":"active"}
{"type":"idle"}
```

The PTY has one size: the controlling viewer's (F 2026-10-10). Every writer sends the size its own
window fits (`hello`, `resize`, whether or not it controls) and whether it is `active` (its page
visible and focused, the terminal used within the last minute) or `idle`. Input (typing) and
`take_control` (a click into the terminal) make that viewer the controller at once, except
`"scroll":true` input: a wheel turn forwarded to a full-screen app, which neither takes control nor
resizes the terminal. An `active` viewer takes control from an idle controller; when the
controller sends `idle` or leaves, the most recently active viewer takes over (on leaving, else the
most recently seen one). A viewer alone keeps control while idle. Whenever control moves, the
terminal takes the new controller's last reported size at once and every viewer gets a `state`.
Read-only viewers never control (their `resize`, `active` and `idle` change nothing).

The connection may carry the viewer's size: `WS /api/tasks/{tid}/terminal?cols=120&rows=40`. A
writer whom no viewer controls, or whose controller is idle, gets it applied before the first
`state` and snapshot (and then controls the size); when that changed the size, the snapshot waits
up to 400 ms for the program's redraw. Both or neither; unparsable values are 400. `hello` and `resize` with the size
the terminal already has change nothing.

Server → client:

- Binary frame: `u8 kind` + `u64 big-endian seq` + bytes. `kind` 1 = output, 2 = snapshot (clear
  the terminal and write the bytes; a full screen redraw).
- Text frames: `{"type":"state","attempt_seq":n,"harness":"claude","cols":c,"rows":r,
  "can_write":bool,"controller":bool,"status":"running"}`, `{"type":"notice","text":"↻ switched
  to …"}`, `{"type":"exit","status":"closed","code":0}` (with `"cause":"pids"` or `"memory"` when the run
  ended while its sandbox was at its task or memory limit, SPEC-268), `{"type":"error","code","message"}`.
- A state frame with `parked_screen: true` keeps the saved grid fitted to the viewer until the next host screen replaces it, including during account waits.
- Close code 4008: viewer lagged; reconnect with `last_seq`.

Write access is confirmed when the terminal opens and then held as the viewer's grant
([decision 0096](decisions/0096-terminal-input-rides-a-write-grant.md)): `input`, `resize`,
`active` and `take_control` go to the terminal without a permission lookup. When something that
decides access changes (a hand-over, a removed sandbox, a disabled user, a changed GitHub level), the
next one is checked first and refused with `forbidden` when access is gone. A grant older than 30 s
is re-confirmed in the background. Access is re-checked every 60 s beside the stream, which keeps
flowing meanwhile: losing view access closes with 4003, and losing write access sends a `state`
with `"can_write":false`.

The account-login terminal (`/api/admin/accounts/login/{lid}/terminal`) and sandbox shells
(`/api/shells/{id}/terminal`) use the same protocol; for them `active` and `idle` change nothing
and `take_control` moves nothing (a login terminal's size is fixed; a shell follows the last
`resize`).

## Git and delivery

The Status panel and the `instance` tool read `StatusView.github_budget` locally. It contains HTTP attempts by purpose (`display`, `ci_statuses`, `merges`, `staging`, `imports`, `other`), the number answered 304, and the installation's observed core limit, used and remaining requests and Unix reset time. Counts cover the provider window when known. `unattributed_minimum` is the amount GitHub charged above all potentially charged attempts observed by this process; a restart or another client can leave a gap. Unknown quota fields are null. `display_paused` signals that the final 10% is reserved for operational requests. Task lists expose the pause in their rows and in the `tasks_list` tool. [SPEC-609](../.ai/specs/SPEC-609-reading-tasks-must-not-spend-the-github.md)

The web UI only reads delivery (GIT-002): the Git page, a task's delivery details and its strip
use the `GET` routes below. The `POST` routes (open PR, merge, promote, environment runs) stay for
the agents' delivery workflow and other clients; no page of the web UI calls them.

| Method | Path | Level | Body → Response |
| --- | --- | --- | --- |
| GET | `/api/sandboxes/{sid}/git` | read | → `GitOverview`. HTTP 429 when 30 overlapping overview reads already hold publication slots in this sandbox. Parked task branch reads have a separate limit per task. Home and MCP task lists continue to read available PR observations. |
| GET | `/api/tasks/{tid}/delivery` | read | → `Delivery`. `review_rounds` lists the current review or the just-delivered PR's rounds, oldest first, including `started_at`, `ended_at` (RFC 3339) and `pr_number` when known, and the pull request's `merged_at` once it merged (a round with no report by then is unreported). In a playground the available action is the local squash (`merge`). Its local prerequisites appear in `blocked`, and a merged task has no further actions. |
| GET | `/api/tasks/{tid}/delivery/evidence/{merged_sha}` | read | → `MergeEvidence`. Task, PR, branch, accepted head, landed SHA and up to 50 newest CI, CD and profile-command attempts with individual check states. When truncated, pass `?before=<next_before>` for the next page, including archived attempts. Add `?run_id=<id>` to pin one attempt. A missing task landing or requested attempt returns 404. Task agents use `delivery_status` with optional `merged_sha`, `before` or `run_id` to read the same evidence with their task credential. |
| GET | `/api/tasks/{tid}/changes` | read | → `TaskChanges`: the task worktree (committed, uncommitted and untracked work; symlinks listed, never followed) against the merge base with `origin/<integration>`; 409 when the task has not started (no worktree yet) or its worktree is gone (the Git overview's `worktree`) |
| GET | `/api/tasks/{tid}/commits` | read | → `[TaskCommit]`: the task branch's commits not on the integration branch, newest first (at most 100); 409 as for `/changes` |
| POST | `/api/tasks/{tid}/delivery/pr` | write | `{"title?","body?"}` (body optional) → `Delivery` (refused without a valid spec or with uncommitted changes); opened with the caller's GitHub account, the superadmin's by the App |
| POST | `/api/tasks/{tid}/delivery/merge` | write | → `Delivery` (requires the domain gates: open PR at the checked head, valid spec, a finished step of the plan, checks per profile; steps still ahead do not hold it and stay open for the task's next pull request, SPEC-484); acts as the caller on GitHub; the superadmin without a GitHub identity merges through the GitHub App, audited as `superadmin (through the GitHub App)` (SPEC-677). In a playground: squashes the task branch onto its integration branch in the playground's own `origin` (valid spec where required, every step resolved: a playground squashes a task once, with its whole plan; a clean worktree, commits to deliver; 409 naming the files on a conflict), no GitHub identity needed (SPEC-099), once Yulius CI passed on the head merged into the integration branch: 409 while that run goes (it never arms) or when it failed (SPEC-163) |
| POST | `/api/sandboxes/{sid}/delivery/promote` | admin | `{"confirm":"<slug>"}` → `{"result":"promoted|pr_opened","sha"}`; acts as the caller on GitHub; the superadmin without a GitHub identity releases through the GitHub App, audited as `superadmin (through the GitHub App)`; a refusal by GitHub of the App's write (a ruleset that leaves the App out) says so (SPEC-677) |
| POST | `/api/sandboxes/{sid}/delivery/environments/{env}/runs` | write; admin for the command of an environment that follows production | `{"confirm":true}`, with `"slug":"<slug>"` typed for such a command (a production deploy, ADR-0110) → `EnvironmentRun` (includes `run_id`) |
| POST | `/api/sandboxes/{sid}/delivery/environments/{env}/confirm` | write | `{"confirm":true}` → `EnvironmentRun` (manual verification) |
| GET | `/api/sandboxes/{sid}/delivery/runs` | read | → `[EnvironmentRun]` (newest 20, output tails of 2 KiB) |
| GET | `/api/sandboxes/{sid}/delivery/runs/{run_id}` | read | → `EnvironmentRun` |

```json
GitOverview = {"integration_branch","production_branch","default_branch",
  "tasks":[{"task_id","title","branch","ahead","behind","files_changed","insertions","deletions","pr":PR|null,
    "worktree":"present|not_created|gone"}],
  "recent_commits":[{"sha","subject","author","at"}], "pulls":[PR], "notes":["…"],
  "checks_access":ChecksAccess|null}
PR = {"number","url","title","state":"open|merged|closed","base","head",
      "checks":"none|pending|success|failure|unknown", "conflicts": false}
ChecksAccess = {"repo":"owner/name", "missing":["Checks","Commit statuses"],
  "read_from":["check runs","commit statuses","Actions runs"], "message":"…",
  "settings_url":"https://github.com/…/settings/apps/<slug>/permissions|null"}
Delivery = {"evidence"?:MergeEvidence,"stage":"none|pr_open|merged_integration|env_done|promoted|production_done",
  "environment":"dev-vm|null", "pr":PR|null, "spec_path":"docs/specs/…|null",
  "spec_valid":bool, "spec_problems":["…"], "steps_open":0,
  "next_actions":["open_pr|merge|run_env:<name>|confirm_env:<name>|promote"],
  "blocked":[{"action","reason"}], "notes":["…"], "checks_access":ChecksAccess|null,
  "review_rounds":[ReviewRound]}
ReviewRound = {"round":1, "agent":"yulius-reviewer|yulius-reviewer-opus|codex-reviewer",
  "model":"<model-id>", "model_answered":"<model-id>|null",
  "reason":"round|kept|no_fable", "head":"<sha>|null",
  "started_at":"<RFC3339>", "ended_at":"<RFC3339>|null", "pr_number":42|null,
  "merged_at":"<RFC3339>|null",
  "verdict":"approve|request_changes|null", "reported":bool, "cut_off":bool}
EnvironmentRun = {"run_id","environment","kind":"command|manual",
  "state":"running|succeeded|failed|error","command":"…|null","commit":"<sha>|null",
  "requested_by":"login","output":"…","exit_code":0|null,"started_at","ended_at":"…|null"}
```

Behavior (SPEC-001 GIT-001/002, DLV-001..005, DSC-002/007/008; SPEC-002 §6.7, §8):

- **Reads degrade.** Git or GitHub failures add a line to `notes` and leave the affected lists
  empty or partial (`checks: "unknown"` when checks cannot be read) instead of failing. GitHub
  reads use the caller's token, else the GitHub App installation token.
- **Checks and App permissions (#111).** A pull request head's checks come from three sources,
  each behind its own GitHub App permission: check runs (Checks: read), the combined commit
  status (Commit statuses: read) and, only when check runs cannot be read, the head's GitHub
  Actions workflow runs (Actions: read). A source answering 403 "Resource not accessible by
  integration" is skipped and named in `checks_access` (once per repository, not as a note);
  any other GitHub error still makes the checks `unknown` with a note. The readable sources
  decide what they report (a failure, a run in progress, all passed), but nothing reported while
  a source is unreadable, or no source readable, is `unknown`: never passed. `unknown` blocks a
  merge or release that requires checks ("the pull request's checks can't be read, so they don't
  count as passed"). `checks_access.settings_url` (the App's permission page) is set for
  instance administrators only; the UI shows the message to them as one line they can dismiss
  for the session. [Operations](operations.md#github-app-permissions) lists the App's permissions. Task branch statistics
  compare the local task branch with `origin/<integration>` of the sandbox clone (refreshed by
  merges, promotions and environment runs, not by reads).
- **Overview stages (proposed).** The Git page (UI-025) reads `GET /api/tasks/{tid}/delivery`
  once per overview row to learn each task's stage. Adding `stage`, `environment`, `next_actions`
  and `blocked` to `GitOverview.tasks[]` lets it skip those reads (it uses them when present);
  a `release` summary (production and integration heads, what is waiting, the last release:
  who, when, which tasks) would let it say *when* and *by whom* production last changed.
- **Task changes.** The Git page's review of a task (UI-031: Git → a task → Changes, Commits,
  Branch, then "Go to task") reads `GET /api/tasks/{tid}/changes` and `GET /api/tasks/{tid}/commits`.
  Changes are bounded: at most 300 files with hunks, 3 000 lines per file and 20 000 lines in all
  (`truncated: true` when cut; counts stay exact); untracked files over 256 KiB, binary files and
  symbolic links carry no hunks. A server without these routes answers 404 and the review shows
  its Branch tab alone.

  ```json
  TaskChanges = {"base":"<integration>","head":"<task branch>","base_sha","head_sha",
    "ahead":0,"behind":0,"uncommitted":0,"truncated":false,
    "files":[{"path","old_path":"…|null","status":"added|modified|deleted|renamed",
      "insertions":0,"deletions":0,"binary":false,
      "hunks":[{"header":"@@ -12,7 +12,19 @@","lines":[{"kind":"ctx|add|del","old":12|null,"new":12|null,"text":"…"}]}]}]}
  TaskCommit = {"sha","subject","author","at","files":0,"insertions":0,"deletions":0}
  ```
- **Stage reconciliation.** Reading a task's delivery aligns the stored stage with GitHub: a PR
  opened, merged or closed outside Yulius moves the stage (`none`→`pr_open`, →`merged_integration`,
  `pr_open`→`none`). `env_done` carries the environment in `environment`. `blocked` lists the
  actions of the current stage that are refused now, with the domain's reason.
- **Spec.** The spec is read from the task worktree at the registered `spec_path`; if none is
  registered, the Markdown file under the project's specs directory (`yulius.toml`
  `[docs]`, default `docs/specs`) whose frontmatter names the task is registered: the one named
  with the task's branch slug first, else the first by name. Paths escaping
  the worktree (also via symlinks) and files over 256 KiB are refused.
- **Open PR** pushes the task branch and opens the PR into the integration branch with the
  caller's token (the superadmin without a GitHub identity: the App's), so both are theirs on
  GitHub (title: task title unless given; body: the spec's Goal, spec path, Plan checklist and
  steps unless given, plus a link back to the task). The pull request Yulius opens by itself for
  a ready task, and later pushes to it, use the task owner's token (GIT-003, SPEC-070).
- **Merge** uses the profile's merge method and passes the head that was checked as the
  expected head; a PR head that differs from the task worktree's head is refused as stale.
  With `auto_promote` (Studio), the integration branch is promoted right after a merge done
  through Yulius once no integration environment is pending (with a merge-first staging target:
  once the staging queue verified the head, SPEC-575); the outcome is added to `notes`
  and audited. With `require_checks`, an automatic fast-forward does not wait for the
  integration head's own checks (they may not have reported yet), and is stopped by failing
  or unreadable ones ("Automatic promotion did not happen: …"). No other path merges,
  promotes or deploys on its own. Agents deliver their own work through the MCP tools
  `delivery_merge` (passed checks and `reviewed_head`, the commit an independent review
  approved: the branch head, or an earlier head followed only by clean merges of the
  integration branch, SPEC-083 REV-001) and `delivery_deploy` (integration
  environments with a command and `verify = "command"` only), which take these same paths with
  the task owner's authority and are audited as `task:<n>` too (DLV-008). While a red after-merge
  gate stops the merge queue (SPEC-676), `delivery_merge` arms a green head instead of merging it,
  and says why. The exception is the repair: the call passes `repairs_gate: true`, or the task's
  own merge brought the failure in. `delivery_merge`
  delivers the finished part of the task's plan: it is refused while no step is finished, and
  while a step is in progress when the call has a new head to deliver (a head the pull request
  already has is merged whatever step was started since). Steps still ahead stay open
  (`steps_open` counts them); its answer and the message about the merge name them and the
  next one, and while the merge is armed their work waits, because a commit on the branch
  drops an armed merge (SPEC-484). Work committed after
  the task's pull request merged is delivered as a new pull request of the task; with nothing
  new, `delivery_merge` answers `merged: true` and that it is merged already, arming nothing,
  and what Yulius cannot judge (a rewritten branch, a merged head missing from the clone, a
  conflict with the integration branch, a failed fetch, GitHub not answering, new work while a
  live merge train holds the task) it refuses with the reason (SPEC-425).
  When another task's pull request already merged this task's result, `delivery_merge
  {delivered_by: N}` (no `reviewed_head`) checks with GitHub that N is merged into the
  integration branch, records it (audited `task.delivered_by`) and the `delivery_status` tool
  names it (`"delivered_by": {"pr", "merged_sha"}`, and "Delivered by pull request #N" in its
  text); the task's unmet goal then raises no Needs you and the task may park. An open, unknown
  or elsewhere-merged pull request, or the task's own, is refused, as is a call while the task's
  own pull request is open; while its own pull request is open, the record does not answer its
  goal, and it does again once that pull request is merged or closed (SPEC-702 FB-002). Agents never promote:
  production is always a person's (ADR-0110; there is no `delivery_promote` any more), and they
  deploy with CD (below). `issue_create`
  opens a GitHub issue only when it meets the Definition of Ready (one `type:`, one `priority:`,
  at least one `area:` label and an `## Acceptance criteria` checklist). On GitHub these tools
  act with the task owner's own token; an owner without a usable one (no linked account, an
  expired sign-in) gets the App's, and the task's terminal says so once (GIT-003).
- **Promote** needs an administrator and `{"confirm": "<slug>"}` (a release is a production deploy,
  ADR-0110). It refuses while a merged task still has an integration environment pending, when
  production already equals integration, or when a fast-forward is impossible.
  `fast_forward`: production is fast-forwarded to the integration head (`result: "promoted"`,
  `sha` = new head). `merge_commit`: the first call opens the promotion PR integration →
  production (`result: "pr_opened"`, `sha` = PR URL); a later call merges it with a merge commit
  once its checks allow (`result: "promoted"`). With `require_checks`, both ways ask what
  the checks at the integration head say, as a task's merge does: Yulius CI's newest run of
  that commit when the project has Yulius CI (failed, errored or cancelled refuses; none yet
  or running waits), else GitHub's checks; unreadable checks never pass. Tasks waiting for
  promotion then advance to `promoted` (or `production_done` without production environments).
- **Environment runs** need `{"confirm": true}` on every request. For an environment with a
  command, the run starts in the background and `GET …/runs/{run_id}` reports progress; only one
  command run per sandbox runs at a time (`conflict` otherwise). An environment without a command
  is a manual checkpoint: the same request (or `…/confirm`) records the person's confirmation as
  a `manual` run. `…/confirm` also confirms command environments whose `verify` is `manual`.
  Environments must follow the profile order for tasks in their stage (`conflict` otherwise);
  when no task is in that stage the run is standalone. A successful command with `verify:
  command`, or a confirmation, advances every task for which the environment is due.
- **Environment command trust contract.** `command` is shell text of the sandbox profile, set by
  repository administrators or seeded once from the default branch's `yulius.toml`
  `[delivery]` when a repository admin or maintainer imports the repository; a run never reads
  it from the repository. Each run is audited (actor, environment, command)
  and executed as `/bin/sh -c <command>` like a CD run of its stage (SPEC-219, ADR-0175): the head
  of `<integration>` (`after: integration`) or `<production>` (`after: production`) is fetched from
  origin into a mirror only Yulius writes, its files are written into the run's own directory, and
  the command runs there through the process host in the sandbox's containment (a production
  environment as a CD production run), with `PATH`, `HOME` (fresh, the run's own), `LANG`,
  `TERM`, `NO_COLOR`, `GIT_TERMINAL_PROMPT`, `YULIUS_ENVIRONMENT`, `YULIUS_BRANCH` and
  `YULIUS_COMMIT` set, stdin closed, the last 1 MiB of combined output kept, and the CI job
  timeout (30 minutes by default) after which the whole process group is killed (`state:
  "failed"`). Yulius's own Git never reads the sandbox clone for a run, whose configuration the
  sandbox's agents write; the command itself, in the sandbox's containment, sees the sandbox as
  its agents do. A server with containment off (`contained = false`, development only) runs the
  command on the host. Commands are visible to every reader of the sandbox:
  keep secrets out of them. Runs left `running` by a server restart have their process host
  terminated and become `error`.

## CI (Yulius-run) and repository hygiene

Yulius is the projects' only CI (SPEC-001 DLV-006/007, SPEC-002 ADR-21). The jobs come from
`yulius.toml` on the integration branch, or from the profile's `gate`:

```toml
[[ci.jobs]]                 # one per independent check; the jobs of a run run in parallel
name = "test"               # [a-z0-9][a-z0-9_-]*, at most 32 bytes, unique
command = "cargo test"      # one line, run as /bin/sh -c in the job's CI checkout
matrix = "1/2 2/2"          # optional: one job per value, as $YULIUS_CI_MATRIX ("test (1/2)")
cpus = 4                    # optional (1-1024): the CPUs it uses and waits for (its "slots");
memory_gb = 8               #   default: an equal share of the sandbox among the run's jobs;
                            #   memory_gb (1-4096) follows the CPUs
secrets = "VIDOC_API_KEY"    # optional: at most 8 agent secrets, as placeholders through the egress
                            #   proxy; only the integration branch's entry grants them (ADR-0116)
timeout_minutes = 120       # optional (1-360): its own time limit, counted from its start (never
                            #   its waits); default: the instance's YULIUS_CI_JOB_TIMEOUT_MIN
exclusive = true            # optional: one run of it (each matrix value apart) at a time in the
                            #   sandbox; a later run's job waits for its turn, outside its limit,
                            #   holding no slot (ADR-0279)
paths = ["crates/web/**"]   # optional: 1-50 globs of the files it tests (scope-claim form); a pull
                            #   request or merge candidate touching none of them (from its merge
                            #   base with the integration branch) gets it skipped with "no file this
                            #   job tests changed (paths: …)"; the branches' own runs, a change to
                            #   yulius.toml and an unknown change run it (ADR-0343)
after_merge = true          # optional: part of the full suite. While the integration head has a
                            #   merge-first [cd.<name>], pull request heads, merge trains and
                            #   playground tasks skip it with "part of the full suite: it runs on
                            #   the merged revision (merge-first)"; the branches' runs run it and
                            #   never reuse a tree that skipped it. A change's own new or changed
                            #   job runs on its pull request. At least one job must not set it
                            #   (ADR-0410)
# or, for one job: [commands] gate = "…"   (not both)
# [commands] test, lint, build = "…": for agents to read; Yulius only reads whether test and
#                            lint are set (the briefing says so when one is missing)

[resources.env]             # optional: the budget in this repository's tools' terms (SPEC-082)
CARGO_BUILD_JOBS = "{cpus}" # placeholders {cpus}, {memory_mb}, {memory_gb}; at most 32 variables,
                            # not what Yulius sets or what changes how the agent CLI, Git, TLS,
                            # proxies, shells or interpreters run (PATH, HOME, CI, YULIUS_*, GIT_*,
                            # ANTHROPIC_*, CLAUDE_*, NODE_*, PYTHON*, *_PROXY, LD_* and similar)

[review]                    # optional: what counts as product code in a follow-up after an
product = ["crates/"]       #   approval (at most 20 such lines keep it, ADR-0345): `product` (1-50
not_product = ["crates/gen/"] # globs) counts only these, `not_product` never these; default: every
                            #   file but tests and documents; the integration branch's table counts
[merge_queue]               # optional (SPEC-497 MQW-003, ADR-0357): derived files, such as a
apart = ["skills/defaults/", "Cargo.lock"] # generated list: two armed pull requests that both
                            #   change files under one of these 1-50 globs never share a merge
                            #   candidate; the later waits for the next; the integration branch's
                            #   table counts
stop_on_red_gate = true     # SPEC-676, ADR-0482: a red after-merge gate at the integration head
                            #   holds every merge but the repair until a later verdict is green;
                            #   default: on beside a merge-first staging target, else off
```

Jobs name their stages with `::yulius-stage <name>` lines ("Stages" below). Jobs get `CI=true`, `HOME` (persistent, shared by the sandbox's lanes), `YULIUS_CI_CACHE` (persistent, the job checkout's own: never shared with a job running at the same time), `YULIUS_CI_RUN`,
`YULIUS_CI_JOB`, `YULIUS_CI_SHA`, `YULIUS_CI_REF`, `YULIUS_CI_MATRIX`, `YULIUS_CI=1`,
`YULIUS_CI_SKIP_CODE` (78), `YULIUS_CI_INCOMPLETE_CODE` (75), `YULIUS_SANDBOX`,
`YULIUS_INTEGRATION_BRANCH`, `YULIUS_CI_QUARANTINE` and `YULIUS_CI_QUARANTINE_NEXTEST` (the tests
quarantined as flaky, one name per line and as a nextest filter of their test paths; empty for
none, ADR-0356), and no secret values (granted `secrets` arrive as placeholders through
the egress proxy, audited `ci:<run>`). A job
starts once its CPUs and memory are free: the CI jobs of all lanes never ask for more than the
sandbox has, and each is told its budget in `YULIUS_CPUS`, `YULIUS_MEMORY_MB` and the variables of
`[resources.env]` in its checkout's `yulius.toml` (its output starts with
`[yulius] budget: 4 CPUs, 8192 MiB …`). Agent sessions, terminals and the Cockpit get the agent
budget the same way, from the `yulius.toml` where they start. Where there is no `[resources.env]`
table (or no `yulius.toml`), `CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS` and `RUST_TEST_THREADS`
get `{cpus}`; a declared table, even an empty one, replaces them (SPEC-268).

| Method and path | Access | Result |
| --- | --- | --- |
| `GET /api/sandboxes/{sid}/ci` | read | `CiOverview`; while a red after-merge gate stops the merge queue (SPEC-676), `merge_stop` is `{"failures":[{"test","revision","merge_task"}],"run_id","waiting":[{"task","pull_request"}]}`, else `null` |
| `POST /api/sandboxes/{sid}/ci/sync` | write | looks for new heads now; `CiOverview` |
| `GET /api/sandboxes/{sid}/ci/runs/{rid}` | read | `CiRun` with each retained job's `output`. After job logs expire, an archived full integration gate still returns its run metadata and can be rerun at its original SHA. |
| `POST /api/sandboxes/{sid}/ci/runs/{rid}/cancel` | write | `CiRun`; `conflict` when it ended |
| `POST /api/sandboxes/{sid}/ci/runs/{rid}/rerun` | write | the new queued `CiRun`; `conflict` while a run of that commit is active or without CI |
| `GET /api/sandboxes/{sid}/hygiene` | read | `HygieneReport` (the last scan; scans when none) |
| `POST /api/sandboxes/{sid}/hygiene/scan` | write | `HygieneReport` |
| `POST /api/sandboxes/{sid}/hygiene/cleanup` | write | `{"removed": [Target], "skipped": [Target + "reason"], "report": HygieneReport}` |

```text
CiOverview = {"gate": {"source": "profile|yulius_toml|last_valid_yulius_toml", "jobs": [{"name", "command", "matrix", "timeout_minutes"|null, "exclusive"}]} | null,
              "gate_problem": "yulius.toml line 7: …" | null,   // the integration branch's own file is invalid
              "gate_fallback": "<sha>" | null,   // then: the commit whose last valid file's gate runs (SPEC-504 CFG-003)
              "runs": [CiRun] (newest 30, without outputs), "can_run": true,
              "status_access": "for administrators: commit statuses cannot be published …" | null,
              "actions_workflows": ["ci.yml"]}   // GitHub Actions still on the integration branch
CiRun = {"id", "reference": "pr/12|branch/dev", "label": "PR #12|dev", "pr_number": 12|null,
         "sha", "state": "queued|running|passed|failed|error|cancelled" (never skipped: skipped jobs count as passed),
         "source": "profile|yulius_toml|pull_request|last_valid_yulius_toml",
         "jobs": [{"id", "name", "command", "matrix",
                   "state": "queued|running|passed|failed|error|cancelled|skipped", "reason", "exit_code",
                   "duration_ms", "waited_ms" (before it started: its turn, a slot; never in its limit) | null,
                   "output" (run detail only: last 512 KiB, escapes removed)}],
         "reason": "superseded by 0d7e5f3|yulius.toml is invalid: …|judged by the integration branch's last valid yulius.toml: …|…" | null,
         "queued_at", "started_at", "ended_at",
         "duration_ms", "requested_by": "yulius|<login>|task:<n>",
         "status": "published|pending|not published: …"}
HygieneReport = {"scanned_at": "…" | null, "items": [{"kind": "remote_branch|local_branch|worktree",
                 "name", "reason_code": "pull_merged|pull_closed|merged|local_copy|idle|task_deleted|task_archived|task_merged|missing",
                 "reason", "safe": true}], "notes": ["…"],
                 "last_cleanup": {"at", "by": "yulius|<login>|superadmin|task:<n>", "automatic": false,
                                  "removed": [Target], "skipped": [Target + "reason"]} | null,
                 "next_cleanup_at": "…" | null}
Cleanup request = {"items": [{"kind", "name"}] (empty: every safe item), "force": false}
```

- **Runs.** Every open pull request into the integration branch (same repository, at most 30) and
  every new integration and production head is tested once per commit; a run that skipped a job
  (by its `paths`, or an `after_merge` job) is no verdict for a branch, which gets a run of its
  own at that commit (#1532). The integration branch's
  jobs judge every commit on its way there, and a commit's own changed or added jobs run beside
  them, named `<job> (this change)`, never instead (SPEC-504 CFG-001, ADR-0360). A commit whose
  `yulius.toml`, as read after the merge, is invalid fails at once with a job `yulius.toml`
  holding the parser's message. While the integration branch's own file is invalid, its last
  valid gate judges (`source: last_valid_yulius_toml`), and a pull request refused for that
  file runs again once it is valid. While it has none (no CI yet, or a file never valid), a
  commit that brings valid jobs is tested with them and keeps the trusted security job
  (`source: pull_request`). A merge train, a playground task's merge, and a run again of a pull
  request's or a playground task's run are given their jobs by the same rule (a train's run is
  not run again). A newer head cancels the active run of the same reference ("superseded
  by …"). Up to `YULIUS_CI_LANES` runs of one sandbox (host-sized, 2 below 32 CPUs) execute at once, each in its own job
  checkouts; their jobs share the instance's job slots (`YULIUS_CI_MAX_JOBS`) and its CI budget
  (ADR-0350): a queued job's `reason` says what it waits for while it waits.
- **Commit status** `yulius/ci` on the commit: `pending` (queued, running), `success`, `failure`
  (names the failed job and exit code), `error` (errors and cancellations), linking to
  `/s/<slug>/ci?run=<id>`. It needs the App's "Commit statuses: Read and write"; without it `status`
  says so and the run still gates merges.
- **Merge gate.** Once a sandbox has CI, the latest run at the pull request head alone decides the
  delivery checks (`pending` / `success` / `failure`); GitHub's other checks are not read.
- **Hygiene.** After a merge through Yulius the head branch is deleted (not the integration,
  production or default branch, nor one another open pull request uses). Every 6 hours (first 10
  minutes after start) Yulius removes each sandbox's safe items itself, as `yulius` (SPEC-269,
  ADR-0199), except `merged` branches (already in the integration or production branch, no merged
  pull request found for them: a release branch), which stay for a person; `next_cleanup_at`
  says when. A branch an open pull request targets is in use, and a branch on GitHub is deleted
  only while its tip there is the commit the scan judged. `last_cleanup` is the last cleanup since
  the server started that a person or agent asked for or that removed or kept something (in
  memory; the audit log `hygiene.cleanup` keeps the history). Cleanup never forces a
  worktree removal, never removes a live task's worktree, a protected branch or one with an open
  pull request, and removes `idle` branches (unmerged, no pull request) only with `force`.

## CD (deployment)

A project's CD (SPEC-134, SPEC-257, ADR-0109/0110/0195) is its environments in `yulius.toml`, read
only from protected branches: `[cd.dev]` and `[cd.prod]` by default and up to 16 in all. Each has a
stage, which carries its rules: a dev-stage environment is read at the integration branch head, a
production-stage one at the commit it deploys (the selected integration revision when the
integration head’s table promotes, else the production head). A name other than `dev` and `prod` (1-32 lowercase letters,
digits and `-`, starting with a letter) states its `stage`; its stage is the integration head's,
else a production-stage table at the production head.

```toml
[cd.dev]                            # missing: "not defined"; no deploy/verify/promote: "empty"
about = "the team's dev VM"         # one line for people (at most 300 characters)
deploy = "scripts/cd/deploy.sh dev" # one line, /bin/sh -c in the environment's own checkout
verify = "scripts/cd/verify.sh dev" # after a successful deploy
secrets = "DEV_SSH_KEY DEV_HOST"    # at most 64 agent secrets, as environment variables
states = ["OPERATOR"]               # at most 8 agent states, restored before, saved after (ADR-0207)
variables = ["REGION"]              # at most 32 project variables production gets (dev gets all);
                                    #   a named one the project lacks refuses the deploy
rollback = "scripts/cd/rollback.sh dev" # redeploys the kept release $YULIUS_CD_RELEASE (SPEC-415)
migrations = "expand/contract: the previous release reads the new schema" # required with rollback
parts = ["engine", "infra"]         # at most 8 parts released separately (default: one)

[cd.prod]                           # the same keys, and:
promote = true                      # a person's deploy first promotes the integration branch
drill = "dev"                       # the dev-stage environment whose drill proves it (default dev)

[cd.platform]                       # another environment: the same keys, and
stage = "prod"                      # "dev" or "prod" (fixed for [cd.dev] and [cd.prod])

[cd.staging]                        # a dev-stage environment may be the shared staging target:
stage = "dev"
merge_first = true                  # at most one; needs deploy, verify and rollback; moves the
                                    #   after_merge jobs off pull requests (SPEC-575, ADR-0410)
serve_every_minutes = 60            # merge-first only (SPEC-650): Yulius asks for the head when
serve_after_merges = 5              #   staging is behind it and has not changed for 60 minutes,
                                    #   or 5 merges ahead (the defaults; 0 turns either off)
```

`[cd_optional_secrets]` (SPEC-700 SIG-012) names, per environment, agent secrets its runs get only
when they exist and are allowed for its stage (production: allowed for production deploys; dev:
allowed outside the proxy, never a production secret):

```toml
[cd_optional_secrets]
prod = "RELEASE_SIGNING_KEY RELEASE_TAG_DEPLOY_KEY"
```

Any other is left out without asking anyone, and the run's output says so ("[yulius] optional
secrets left out of this run: …; it runs without them"); the audit line marks it "(left out)". A
secret in the environment's `secrets` still refuses the run when it is not allowed, and naming one
in both is an error, as is an environment no `[cd.<name>]` defines; the two together hold at most
64 names. It is a table of its own because `[cd.*]` keys are strict: a release older than it
ignores the table (its runs then get none of them) instead of refusing the whole `yulius.toml`.
The CD page and `cd_status` list only `secrets`.

A task-local deployment (SPEC-575 MFS-010, ADR-0415) is one table:

```toml
[local]
about = "the app and its database in docker compose, on this sandbox's ports"
deploy = "scripts/cd/deploy.sh local"   # required; deploys into this sandbox only
verify = "scripts/cd/verify.sh local"   # optional
```

The merge-first environment changes only through its staging queue (ADR-0411):

- A task's agent's `cd_deploy` of it records a staging request for the task's newest landing on
  the integration branch. It answers with the request: `id`, `revision`, `state`, `ci_run_id`,
  `cd_run_id`, `note`.
- The request moves through these states:
  - `testing`: the full gate on that commit, newest waiting revision first (ADR-0480);
  - `inherited` waits for a verified descendant. Its `note` names the original failure, or the
    newer revision whose full gate answered it without a run of its own (passed, or failed only
    on earlier merges' failures); its `waiting` says which;
  - `ready`;
  - `deploying`;
  - `verified`, or `included` in a verified deploy that contains it;
  - `gate_failed`, `deploy_failed` or `superseded`.
- A repeated request answers with the same one.
- The request needs the task's owner to have write access, a merged landing and no pending or
  blocked step.
- A final staging step can stay in progress. While an idle task waits, its summary’s optional
  `staging_wait` describes the full suite, deployment queue, verification or outcome delivery.
  Yulius delivers an actionable outcome to a running session with work left, including an
  explicit verification step awaiting inclusion. Finished and parked tasks keep the outcome
  on their delivery. Only a person resumes their work. CI overview and each visible sandbox in Status
  include `gate_notices` with the failure’s test, originating revision and run ID, and its
  notice `key` (`gate:<test>`). The staging tick posts each such failure to the project's people
  as a notice under that key, which never expires and is removed once the failure is repaired
  or a working task owns it (SPEC-624). While a red gate stops the merge queue, the tick posts
  none of them and assigns no working task: it tells the task each failure is attributed to,
  or asks a person once (`merge-stop:` notices, SPEC-688), and `gate_notices` lists each
  failure until the task it is attributed to was told.
- `delivery_status` of a task whose work merged has `staging`: the due request with the
  `cd_deploy` call, or the newest request's state, run ids and next step (MFS-013).
- `GET …/cd` lists the queue as the environment's `staging` (`verified`: the revision it serves,
  `requests`: the newest, each with `task_number`, `revision`, `state`, `ci_run_id`,
  `cd_run_id`, `note`).
- `cd_status` shows the same.
- A person's `POST …/cd/{env}/deploy` of the environment is refused with a 409 naming the queue.
  Rollbacks stay possible.
- A failed deploy restores staging to its last verified release, as a rollback run.
- The deploy scripts of a merge-first target must be idempotent: a run lost to a restart is
  retried, up to three attempts.
- A failed deploy that announced a rollback barrier is not restored; its request says so.
- For a promoting production deployment, `GET …/cd` reports the release SHA in
  `promotes_from`. Pass it as `expect` to `POST …/cd/{env}/deploy`. A changed candidate
  returns 409. Merge-first staging supplies its verified revision. During a newer ordinary
  dev deployment, rollback drill or integration branch CI run, CD can release the preceding
  verified revision. [ADR-0425](decisions/0425-pin-a-production-deploy-to-verified-dev.md)
- With a merge-first target, `POST …/delivery/promote` and the profile's automatic promotion
  wait until staging has verified the integration head.
- For every project, `POST …/delivery/promote` and the automatic promotion read the integration
  head and its `[cd.*]` tables through the verified CD mirror first, and answer 409 when they
  cannot be read: a fetch failure, or an invalid `yulius.toml` at the head.

A run deploys the commit GitHub reports for the branch, taken into a mirror only Yulius writes
(every object checked, replacement refs ignored). It writes the commit's files into the run's own
directory and runs `deploy` then `verify` through the process host (dev inside the sandbox's
containment, production in the sandbox's production holder, with its own network and Docker
engine, on the host's read-only system), for at most the CI job
timeout (plus up to as long again waiting for a held agent state), with the project's variables
(production: only those its table names), `YULIUS_SANDBOX`, `YULIUS_STATE_<NAME>` for each named
agent state ([operations](operations.md)), `YULIUS_CD=1`, `YULIUS_CD_ENV` (its name),
`YULIUS_CD_STAGE`, `YULIUS_CD_RUN`, `YULIUS_CD_KIND` (`deploy`, `rollback` or `drill`),
`YULIUS_CD_SHA`, `YULIUS_CD_BRANCH`, `YULIUS_CD_CACHE` (persistent, per environment and stage, so a
name relabelled to dev never shares production's; out of the agents' reach), a
`HOME` made for the run and removed after it, and the real value of each named secret allowed for
that environment: dev, allowed outside the proxy (`env_files = allowed`, ADR-0105); production,
allowed for production deploys (`cd_prod`). No task token, provider credential or GitHub token. Its stored output is the last 512 KiB with every
agent secret of the sandbox redacted. One run per environment at a time; a run left running by a
restart is recorded as `error` and never run again by itself.

| Method and path | Access | Result |
| --- | --- | --- |
| `GET /api/sandboxes/{sid}/cd` | read | `CdOverview`; each environment's `deploy_action` `{label, enabled, why?, reason?}` is its Deploy button for the caller ("Deploy dev", "Deploy production…"; `reason` `administrator`, `write`, `nothing`, `running` or `waiting`), decided once on the server: the page renders it, and a task's `needs_you` card whose `action` names a button disabled for the task's owner, and for every person in `who`, is refused (422) with why and what works for that reason (SPEC-650 PST-007) |
| `POST /api/sandboxes/{sid}/cd/{env}/deploy`, a dev-stage `env` | write | the running `CdRun` |
| `POST /api/sandboxes/{sid}/cd/{env}/deploy`, a production-stage `env` (`production` is `prod`) | admin, `{"confirm": "<slug>", "expect": "<sha>", "confirm_ms": 4200}` | the running `CdRun` after the promotion, with the caller's GitHub token; the superadmin without a GitHub identity promotes through the GitHub App, and the run's `note` says so (SPEC-677) |
| `POST /api/sandboxes/{sid}/cd/{env}/staging`, the merge-first staging target | write | `CdStagingRequest` (`asked_by`, `scheduled`, `waiting`): a person's request for the verified integration head, deployed once its full gate passed or, when it is red, the next green revision (or a passing rerun of it); a repeat answers with the pending request, or with a verified one while staging still contains that revision, and otherwise (a failed deploy, a cancel, a rollback) records a new request, deployed as the one asking now (SPEC-650). The target's plain `…/deploy` is refused (409) naming it |
| `POST /api/sandboxes/{sid}/cd/{env}/rollback`, a dev-stage `env` | write, `{"part": "engine"?, "release": "<kept id>"?}` (default: the previous release) | the running `CdRun` (`kind: rollback`) |
| `POST /api/sandboxes/{sid}/cd/{env}/rollback`, a production-stage `env` | admin, `{"part"?, "release"?, "confirm": "<slug>", "confirm_ms"?}` | the running `CdRun`; never promotes |
| `GET /api/sandboxes/{sid}/cd/runs/{rid}` | read | `CdRun` with its `output` |
| `POST /api/sandboxes/{sid}/cd/runs/{rid}/cancel` | write (a production run: admin) | `CdRun`; `conflict` when it ended |
| `POST /api/agent-secrets/{id}/cd-prod` | manage the secret, `{"allow": true}` | `AgentSecretView` with `cd_prod`; production runs get it. 409 while agents can use it, and while `auto_allow` is on (production already gets it, SPEC-216). Allowing needs the caller's fresh two-factor code, as a reveal does (403 `reauth_required` with the reauth status; 403 `forbidden` for an API token; ADR-0317); revoking does not |

```text
CdOverview = {"slug", "environments": [CdEnvironment (dev stage, then prod stage; the default first,
              the others in file order; a stage without any lists its default)], "runs": [CdRun] (newest 20),
              "can_deploy_dev": true, "can_deploy_prod": false}
CdEnvironment = {"name": "dev|prod|<name>", "label": "dev|production|<name>", "stage": "dev|prod",
                 "state": "not_defined|empty|ready",
                 "branch", "head", "problem": "yulius.toml line 3: …"|null, "about", "deploy", "verify",
                 "promote", "promotes_from": "<selected integration revision>"|null,
                 "secrets": [{"name", "state": "ready|not_allowed|missing|production|agents_use"}],
                 "states": [{"name", "version": <newest>|null (missing), "held_by": "<env> run <id>"|null}],
                 "deployed": "<sha of the last passed run>"|null, "last_run": CdRun|null,
                 "rollback": CdRollback}
CdRollback = {"command": "<rollback>"|null (not configured), "migrations", "drill_environment",
              "drill": CdRun|null (its newest drill), "blocked": "<why a production deploy is refused>"|null,
              "waiting": "<the production deploy waiting for dev's deploy and drill, SPEC-438>"|null,
              "not_needed": "<why it needs no rollback: no deploy command, SPEC-418>"|null,
              "parts": [{"name": ""|"<part>", "current", "previous" (what "Roll back to previous" goes to),
                         "releases": [{"release", "commit", "deployed_at", "requested_by", "current",
                                       "blocked": "<barrier reason>"|null, "barrier"}] (newest 10)}]}
CdRun = {"run_id", "kind": "deploy|rollback|drill", "steps": [{"part", "release"}],
         "environment": "<name>", "stage": "dev|prod", "state": "running|passed|failed|error|cancelled",
         "branch", "commit", "requested_by": "<login>|task #<n>", "deploy", "verify",
         "note": "promoted 'dev' to 'main' at …"|null, "reason", "exit_code", "started_at", "ended_at",
         "output" (detail only)}
```

`expect` (optional, any deploy) is the commit the person was shown: the one deployed, or with a
promotion the integration commit promoted; the deploy refuses (`conflict`) when the branch moved
since. `confirm_ms` (optional, production) is how long the person kept the confirmation open, as the
page measured it; up to an hour it is recorded as the run's confirmation wait (SPEC-137). A production secret (`cd_prod`) is exclusive: allowing it is refused while it has `.env`
copies allowed or proxy hosts, and it then refuses both (`conflict`); dev deploys never get it. For
production, such a secret (agents use it) has the state `agents_use`: production never gets it, a
run naming it is refused, and production names a separate secret instead, in the deploying
environment's own `[cd.<name>]` secrets, which the refusal names (SPEC-237, SPEC-314).

Refusals: `forbidden` for production below administrator access, `invalid` for what cannot name an
environment or a production deploy without the slug typed exactly, `conflict` for an empty or
undefined environment, a missing or not-allowed secret, or a named variable or agent state the project lacks ("nothing
ran: …"), a deploy while Yulius is being updated ("nothing ran: Yulius is being updated; …"), a
running run, or a
promotion that cannot complete now (its pull request's checks). Every run is audited before it
starts (`cd.deploy`), its end (`cd.finished`), cancellations (`cd.cancel`) and refused production
deploys (`cd.refused`). Agents use the MCP tools `cd_status`, `cd_deploy` and `cd_rollback` (dev-stage environments only;
production-stage ones are refused whatever they pass); `yulius wait` returns when the task's CD run ends (`cd_run`, `cd_state`,
`cd_detail` in its state); the deploy of the task's staging request (`staging_cd_run`) ends it with
the request's verdict instead.

### Rollback (SPEC-415, ADR-0263)

A deploy names the releases it shipped with output lines `::yulius-release <id>` (one part) or
`::yulius-release <part>=<id>` (an environment with `parts`); a one-part deploy that names none
shipped its commit. An id is 1-128 letters, digits and `._+:@/-`; an invalid id or an unknown part
is ignored and the run's output says so. `::yulius-rollback-barrier <reason>` (or
`<part>: <reason>`) marks a release that cannot be rolled back past; a release deployed again keeps
the barrier of its earlier deploy. Yulius keeps the last 20
records per environment, stage and part (`cd_releases`) and offers the newest 10 distinct releases.

A rollback (`kind: rollback`, audited `cd.rollback`) runs the environment's `rollback` command, then
its `verify`, from the scripts of its branch's verified head (production: the production head, no
promotion), with the run's usual variables and `YULIUS_CD_ROLLBACK=1`, `YULIUS_CD_RELEASE`,
`YULIUS_CD_PART` and `YULIUS_CD_RELEASE_SHA` (the target's commit; `YULIUS_CD_SHA` is the commit
whose scripts run). It is refused (`conflict`) without `rollback`, for a part the environment does
not have (or none named when it has several), a release Yulius did not keep, the release deployed
now, or one behind a barrier (with its reason). A passed rollback makes its release current; the
previous release is the newest deploy before the current release's deploy, so repeated rollbacks
walk back.

After a dev-stage deploy passes and its table has `rollback`, Yulius starts a drill on that
environment (`kind: drill`, requested by `yulius`, audited `cd.drill`, `YULIUS_CD_DRILL=1`): for each
part with an earlier release, shipped or not, that release then the one it runs, each verified;
behind a barrier (on any deploy of the release it runs) only that release again. A drill that cannot
start is recorded as an `error` saying why. After each rollback command that succeeded the wrapper
prints `::yulius-rolled-back <step>`; a rollback, or a drill that failed, records the release each
part last reached as current. Markers are read from the run's regular log file only (no link, no
FIFO; at most 256 MiB, the last 256 markers), and release ids and barrier reasons are redacted of
the sandbox's agent secrets (an id that held one is ignored). `drill` must name a dev-stage table. A
production-stage deploy whose table has a `deploy` is refused (`conflict`, audited
`cd.refused`) until the table has `rollback` and the newest drill of its `drill` environment passed
at a commit with the tree being deployed (with `promote`: the integration commit promoted).
While a different dev commit is drilling, the latest completed drill can supply that proof if it
passed for the confirmed tree. [ADR-0425](decisions/0425-pin-a-production-deploy-to-verified-dev.md)
A person's production deploy refused only for that (the newest drill is missing or ran at another
tree, none runs, the drill environment has `deploy` and `rollback` at the integration head, whose
tree is the one production deploys, and its newest deploy is of another commit) deploys the drill
environment instead, as that person, detached from the request:
the answer is that dev run, whose note says production follows (SPEC-438). Once that deploy and
its drill passed, Yulius starts the production deploy as the person (access read again, the
confirmed commit as `expect`); otherwise an ended production run in `error` with reason
"production did not deploy: <why>" is recorded and audited `cd.refused`. While it waits, the
production rollback's `waiting` says so and another production deploy is refused with it; a
restart forgets the wait.

## Stages (pipeline measurements)

Every stage of a task, a CI run and a CD run is a span (SPEC-137, ADR-0112), recorded by Yulius as
it happens: a task's states (`queued`, `chained`, `prepared`, `starting`, `working`, `idle`,
`needs_you`, `done`, `paused`, `switching`, `stopping`), its `needs_you` requests, steps (with the
tokens and agent working time its runs recorded meanwhile), runs, pauses, delivery stages,
armed-merge waits and updates onto the integration branch; a CI run's queue (with why it waited),
preparation, job-slot waits, jobs, checkouts and the stages its output names; a CD run's
confirmation, checks, promotion, deploy, verify and the stages their output names. Spans recorded
before migration 28 from older tables are `backfilled`; a CI result reused from an identical tree
is `detail.reused` and not counted. Spans are kept 180 days. Each existing task also keeps its latest completed merge wait for delivery recovery. Nothing writes them through the API.

A CI job or CD script names its stages and figures with lines Yulius reads as it runs; Yulius
times them by its own clock:

```text
::yulius-stage build            # a stage starts (the one before ends); 1-48 characters
::yulius-measure cache_hits=3   # figures of the open stage (or the job): [a-z][a-z0-9_]{0,31}=<number>
::yulius-stage-end              # the open stage ends (the job's end ends it too)
```

Test summaries of cargo nextest, cargo test, pytest and Playwright add `tests_passed`,
`tests_failed`, `tests_skipped` and `tests_flaky` to the open stage. A figure never overwrites what
Yulius records of the span: `tests_…`, `…_start` and the names Yulius writes itself
(`RESERVED_FIGURES` in `yulius-domain/src/stages.rs`: `sha`, `reason`, `exit_code`, `cpus`,
`input_tokens`…) are ignored, as are new names past 64 per span. Figures are written once per span
each half second the output is read (counts added up, the last value kept).

A CI job's `job` span and a CD run's `run` span also carry what its processes used (SPEC-154,
ADR-0127), measured by the process host when it reaped them and written with the job's end:
`cpu_ms` (user + system CPU time of the job's processes that ended and were reaped within it),
`memory_peak_mb` (the largest peak resident memory of one of them, in MiB, at least the host's own
few MiB a fork starts with) and `disk_written_mb` (what they wrote to storage, rounded to the
nearest MiB, on Linux hosts that account for it). Background processes still running when the job
ends are killed and not counted. A job Yulius killed (cancelled, timed out, too much output), one
that never started, one whose host was lost, or an older host's: the figures are absent, never `0`.
The three names are reserved.

| Method and path | Access | Result |
| --- | --- | --- |
| `GET /api/sandboxes/{sid}/stages/timeline?subject=<task|ci_run|cd_run>:<id>` | read | `TimelineView` |
| `GET /api/sandboxes/{sid}/stages/summary?from&to&subject&kind&stage&environment&job&trend` | read | `StageSummary` |
| `GET /api/sandboxes/{sid}/stages/spans?format=json|csv&from&to&subject&kind&stage&environment&job` | read | `[SpanView]` or CSV (`yulius-stages-<from>-<to>.csv`) |

`from`/`to` are UTC days (`YYYY-MM-DD`, default the last 30 days, at most 366); `trend` is
`<subject>:<kind>:<name>` (default `ci_run:run:run`).

```text
SpanView = {"subject_kind", "subject_id", "key", "parent_key", "kind", "name", "environment", "job",
            "started_at", "ended_at"|null, "duration_ms"|null, "outcome"|null,
            "source": "recorded|backfilled", "detail": {…figures}}
TimelineView = {"subject_kind", "subject_id", "spans": [SpanView] (the newest 2,000), "related": [SpanView]
                (a task of this sandbox: its PR's CI runs), "truncated": bool (it has more)}
StageSummary = {"from", "to", "stages": [StageRow], "trend": {"subject_kind", "kind", "name",
                "days": [{"date", "count", "p50_ms", "p90_ms"}]}, "delivery": [DeliveryFigures (per stage: dev, prod; every environment of a stage counts)],
                "options": {"jobs", "environments", "kinds"}, "reused_runs", "truncated"}
StageRow = {"subject_kind", "kind", "name", "job", "environment", "count", "failed", "running",
            "backfilled", "p50_ms", "p90_ms", "max_ms", "total_ms", "cpu_p50_ms"?, "cpu_p90_ms"?,
            "memory_peak_p50_mb"?, "memory_peak_p90_mb"?}   # ? only when an ended span measured it
DeliveryFigures = {"environment", "deployments", "passed", "per_week", "lead_time_p50_ms",
                   "lead_time_p90_ms", "lead_time_count", "change_failure_rate",
                   "time_to_restore_p50_ms", "restores"}
```

## Skills, workflows, automations, MCP

| Method | Path | Level | Notes |
| --- | --- | --- | --- |
| GET | `/api/sandboxes/{sid}/skills` | read | `[{"name","description","source":"repository|instance|yulius|open-mercato|superpowers","path","enabled"}]`; `yulius`, `open-mercato` and `superpowers` are the bundled packs (SKL-007) |
| GET | `/api/sandboxes/{sid}/skills/{name}` | read | `{"name","content"}` (`SKILL.md`, at most 512 KiB) |
| PUT | `/api/sandboxes/{sid}/skills/{name}` | write (instance skills: instance admin) | `{"enabled":bool}` → 204. Repository skills → 422 (always available inside the repository). |

The web UI edits and creates repository skills as files: a repository skill is
`.agents/skills/<name>/SKILL.md` (or `.claude/skills/…`) in the sandbox repository, so its skill page
(UI-033) reads and saves it with the built-in editor's files API (root `sandbox`, the save carrying
the read's `sha256`) and New skill (UI-035) creates the folder and the file there. Instance skills
and the bundled packs (`yulius`, `open-mercato`, `superpowers`) have no write API and are
read-only in the UI.
| GET/POST | `/api/sandboxes/{sid}/workflows` | read/write | `Workflow`; POST → 201. `"scope":"instance"` creates an instance workflow (instance admins). |
| PUT/DELETE | `/api/workflows/{id}` | write (instance: admin) | PUT replaces name, description, steps, instructions, gates → `Workflow`; DELETE → 204. A default workflow (`builtin`) → 409 `conflict` ("duplicate it to customise"). |
| GET/POST | `/api/sandboxes/{sid}/automations` | read/write | `Automation`; POST → 201. `harness` `auto` (the default for a new automation and templates) draws each run's agent across harnesses with non-exhausted subscriptions, while `claude`, `codex` or `antigravity` runs that agent every time; absent on a PUT keeps the stored agent; a running task agent's `automation_create` without `harness` saves the calling task's own agent while `auto` and Superagent calls store `auto` (SPEC-520 RHM-004/005) |
| PUT/DELETE | `/api/automations/{id}` | write | PUT requires the creator and replaces the editable fields → `Automation`; DELETE → 204 (removes run history; tasks stay) |
| POST | `/api/automations/{id}/run` | write, creator | creates one run now (also when disabled) → `AutomationRun`; an optional body `RunAutomation` is this run's start choice (checked like `Automation`'s, 422 when invalid, not stored; SPEC-093), none uses the stored one |
| GET | `/api/automations/{id}/runs` | read | `[AutomationRun]`, newest first (at most 100) |
| GET | `/api/sandboxes/{sid}/automation-templates` | read | `[AutomationTemplate]`, the ready-made automations (SPEC-042) |
| POST | `/api/sandboxes/{sid}/automation-templates/{id}/enable` | write | creates the automation from the template, enabled → 201 `Automation`; when the sandbox already has an automation of that name, returns it if enabled, or requires the creator to re-enable it → 200 `Automation`; unknown template → 404 |
| GET/POST | `/api/sandboxes/{sid}/mcp` | read/write (personal: work) | `McpServer` (the sandbox's and the instance's team servers and the caller's own personal ones, SPEC-332); POST body `McpServerInput` → 201; every sandbox + team needs an instance admin (403), personal needs work access |
| PUT/DELETE | `/api/mcp/{id}` | write (instance team: admin; personal: its owner, else 404) | PUT `McpServerInput` → `McpServer`, `scope`/`audience` move it (with the right to manage it there; to `sandbox` from `instance` it takes `sandbox`, else 422); DELETE → 204 |
| POST | `/api/mcp/{id}/test` | write (instance team: admin; personal: its owner) | `{"ok","tools":["…"],"error"}`; HTTP ≤ 5 s, stdio ≤ 10 s then the process group is killed. On a contained instance stdio tests need an instance admin (they run outside the containment). A server with `origin` `mcp_json` is refused (`ok: false`, the reason in `error`, nothing started) for stdio, and for HTTP on a private or loopback address (SPEC-218). |

```json
Workflow = {"id","name","description","steps":["Write the spec","Implement","Test"],
            "instructions":"…","gates":{"require_spec":true,"require_tests":true},"scope":"instance|sandbox",
            "builtin":false,"when_to_use":""}
Automation = {"id","name","cron":"0 9 * * *","utc_offset_minutes":120,"prompt","workflow_id|null",
              "harness":"auto|claude|codex|antigravity","enabled":true,"supertask":false,"after_task_id":"…|null",
              "after_task_number":12|null,"start_rule":"#12 done|null","prepared":false,
              "created_via":"ui|agent","owner_id","owner_login",
              "next_run_at":"…|null","last_run":AutomationRun|null}
RunAutomation = {"supertask":false,"after_task_id":"…|null","start_rule":"#12 done|null","prepared":false}
AutomationTemplate = {"id":"docs-up-to-date","name","description","cron","utc_offset_minutes","prompt",
                      "workflow_id|null","automation_id|null"}
AutomationRun = {"scheduled_for","state":"scheduled|task_created|skipped_previous_active|skipped_disabled|failed",
                 "task_id|null","error|null"}
McpServer = {"id","scope":"instance|sandbox","audience":"team|personal","name","transport":"stdio|http","command|null",
             "args":[],"url|null","env_keys":["APIFY_TOKEN"],"header_keys":[],"enabled":true,
             "origin":"person|mcp_json"}   // mcp_json: imported from .mcp.json until a PUT changes
                                           // what it runs (stdio command/args + env, or HTTP url)
McpServerInput = {"name","transport","command?","args?","url?","env?":{"KEY":"value"},
                  "headers?":{"Name":"value"},"enabled?":bool,"scope?":"sandbox|instance",
                  "audience?":"team|personal","sandbox?":"sid"}   // create: sandbox + team by
                  // default; update: unchanged when omitted, `sandbox` only to move into one
```

The list starts with the **default workflows** (AUT-006): one per file of `catalog/workflows/`
in the running release (`wf-<file stem>`, for example `wf-feature`, `wf-fix`, `wf-research`),
instance scope, `builtin: true` and a one-line `when_to_use`; they are never stored, so an upgrade
changes them, and they cannot be changed or deleted (409): POST a copy to customise one. Then the
instance's and the sandbox's own workflows (`builtin: false`, `when_to_use` empty; both fields are
ignored on input). The rows `wf-feature` "Feature" and `wf-quick-task` "Quick task" seeded by
earlier releases are retired at startup: unchanged, they are deleted (`wf-feature` then means the
default; automations using `wf-quick-task` continue without a workflow); an edited "Feature" is
kept as the instance workflow "Feature (custom)". The file format is SPEC-002 §7.10 "Workflow
catalog format". Automation `cron` is a five-field
expression (`yulius-domain::cron`), `utc_offset_minutes` is within ±1080, and at most 100
automations exist per sandbox. A run whose automation's previous task is still active (also
waiting `chained`, `queued` or `prepared`) is recorded as `skipped_previous_active`. `supertask`,
`after_task_id`, `start_rule` and `prepared` say how each created task starts, as in `CreateTask`
(SPEC-078; `prepared`, "When I decide": each task waits `prepared` until Start now, with no start
time, SPEC-155): none of them, it starts now (queued); at most one is given (else 422), the task to run after is a
task of the sandbox and the rule names only its task numbers (422 otherwise; the rule is stored
canonically). A PUT replaces them like the other fields; the stored choice sent back unchanged is
kept without that check (its task may have been deleted since). A run after a task that has ended waits
for the rule `#N done` instead; a run whose task to run after was deleted, or that would prepare a
33rd prepared task of the sandbox, is `failed`.
`after_task_number` is read-only. The ready-made automations are one file each in
`catalog/automations/` of the running release; `automation_id` is the sandbox's automation with
the same name (case-insensitive), which counts as the template's: a template is never linked or
run by itself.

Task agents and Cockpits manage the same things through the Yulius MCP tools (SPEC-002 §7.4,
SPEC-037, SPEC-066), acting for the task's owner or the Cockpit's owner, who must still have
write access; every changing call is audited with the caller (`task:<n>`, `cockpit:<login>`, or
`remote:<login>` for the remote MCP, `superagent:<login>` for the Global Superagent, SPEC-427):

| Tool | Same as | Notes |
| --- | --- | --- |
| `task_create` | New task | origin `agent`; at most 20 per project and rolling hour; `after_all_tasks: true` (alone among the start choices) waits for every task of the project with work still coming at the call, stored as the `start_rule` naming them (left out: ended and stopping tasks, tasks the list shows Done or Answered, prepared ones; a parked merge stays a prerequisite while discovery of follow-up PRs is inconclusive; at most 64 tasks, more is refused; none: it starts now and the `note` says so) (SPEC-487); `paths` (globs it will change) claimed for it, and a live or waiting task holding any of them answered with `created: false`, its claims and the offer of `after_task` or `start_anyway: true` (SPEC-493 SCO-004); `done_when` (one line, at most 200 characters: how its result is accepted) is added to the new task's request as `\n\nDone when: …`; a task's agent and a Superagent must give it and keep `prompt` within 400 characters (details linked, not copied), else the call is refused before anything is created or counted toward the hourly bound; the remote MCP and Telegram, a person's own words, need neither (SPEC-702 DEL-001..004) |
| `task_fork` | Fork (`POST /api/tasks/{tid}/fork`) | by `task_id` or `number`; `message?`, `title?`, `model?`, `effort?` as the route takes them (no subscription: the pool's choice); → `{"task","forked_from":{"task_id","number"}}`; counts towards the 20 tasks tools create per project and hour; origin `agent`; refused as the route refuses, and for a task agent also when `session_read` would refuse it the source's transcript (a personal task whose secrets or MCP servers the caller does not hold, SPEC-625) (SPEC-628) |
| `tasks_list`, `task_get` | the task list | a task's `needs_you` carries `at_ms`, `who` and `named` (SPEC-512 ANS-001), and the text says "(answered by its owner and @bob, @carol)" or "(answered by its owner only)" for a named request; each task: `runs_after` (a number, only for a task chained after one task), `start_rule` (the whole rule as stored, while the task waits on it) and `start_blocked` (why a waiting task will not start by itself any more); the text shows `after #N`, ``start rule `…` `` and `will not start by itself: …` (SPEC-487 CHN-004). Each task also says where the task list shows it, `shows` (`needs_you`, `working`, `queued`, `done`, `ended`: the list's own rule), and, only when there is one, why it waits for a person or is held, as its page does (SPEC-487 QST-001): `needs_you` `{action, happened, problem, decision, link, at}` (what its agent asked), `attention` `{kind: terminal \| yulius, problem, action, link}` (the reason of its flag), `held_prompt` `{class, at}` (a typed prompt Yulius held, also for a task that ended, as its card; for the person's own callers, the Cockpit and the remote MCP, also `excerpt`, at most 300 characters, and `typed_by`: a task's agent never gets a held prompt's words) and `pause` `{by: person \| update, user, since, pending}`; and `gate_wait` `{tasks: [numbers]}` while its armed merge waits only for the repair of the integration branch's red gate (SPEC-688 GHW-004: nobody is asked; the text says "its armed merge waits for the repair of the integration branch's red gate (task #N): nobody is asked, it merges by itself", and `task_get`'s `waits_for` names the repair). `tasks_list {scope: "needs_you"}` lists only the tasks shown under Needs you (QST-002). A derived wait with no stored question carries `wait_reason` (for example, the agent stopped with unfinished steps). The text shows `NEEDS ITS PERSON`, `asks its person to do \| decide: …`, `flagged by Yulius: …` or `Claude Code asks in its terminal: …`, `holds a typed prompt (class): "…"` and `paused by @login`. `task_get` also answers (SPEC-625, ADR-0460) `owner` (login), `delivery` `{stage, pr, merge_armed}` (`stage` the delivery record's: `none`, `pr_open`, `merged_integration`, `env_done:<env>`, `promoted`, `production_done`), `claims` `[{pattern, note}]` (the scope claims it holds while live or waiting), `waits_for` (Yulius's own sentences: an armed merge, its pull request's news, staging, the queue, a start rule or task, capacity, a pause, its person) and `last_words` (the end of its agent's last message, 300 characters, or null); the Cockpit and the remote MCP also get `screen` `{from: live \| last run \| starting \| none, text}` (the last 20 lines, redacted as `task_screen`), a task's agent never. The text adds `Owner: @login · PR #N (stage)`, `Claims: …`, `Waits for: …`, `Last words: …` and `Screen (from):`. From a task's agent both are read-only and refused while its owner is disabled, cannot view the project or that access cannot be settled now; a task that reaches its owner's personal secrets or MCP servers shows a task that does not hold the same person's (another owner's, an automation's) no `prompt`, `steps_list`, `steps.current`, `wait_history`, `needs_you`, `needs_you_notice`, `attention`, `held_prompt`, `wait_reason`, claim `note` or `last_words`, but `withheld` (why; text `Withheld: …`, and on its `tasks_list` row `its texts withheld`), also in the brief `task_stop`, `task_archive` and `task_update` answer, and `session_read` of its sessions is 403 and `sessions_search` leaves them out; `scopes_list`, `scope_claim`'s `conflicts` and `task_create`'s `overlaps` show its claims' paths with a null note (and `their_step`) |
| `session_read` (task agents, the Cockpit, the remote MCP) | the Sessions page | `{id \| task_number, from?, limit?, max_chars?, tail?}`; with `tail: true` (not with `from`, 400) the session's end instead of a place in it (SPEC-487 QST-003): the last `limit` entries, fewer when `max_chars` is reached (entries are left out at the front, never at the end), redacted as any read (the whole transcript is read, so a dotenv file read before the tail is still redacted in it); the answer then has `tail: true`, `from` (the first line shown), `earlier` (lines before it exist) and `next_from` (the line after the last one read: where a later read goes on) |
| `instance`, `instance_update` (the Cockpit; `instance` also the remote MCP with `project`; never task agents; `instance_update` neither through the remote MCP nor for the Global Superagent; SPEC-487 slice 7) | `GET /api/status`, `GET /api/update`; `POST /api/admin/update/check`, `POST /api/admin/update`, `POST /api/admin/restart`, `POST /api/admin/update/cancel` | `instance {}` → `{"status": StatusView, "update": UpdateView}` as the caller may see them. `instance_update {do: check \| update \| restart \| cancel, commit?}` (a superadmin; anyone else 403 "only a superadmin …") → the `UpdateView` after the button's function, with `confirm: true` (the ask is the confirmation) and, for `update`, the offered commit unless `commit` is given (409 "no update is offered now" without one); the functions' refusals pass as they are (no helper, a move or an update under way) |
| `subscriptions`, `task_switch`, `task_model`; a task's `subscription`, `model`, `effort` (the Cockpit, and the remote MCP with `project`; never task agents; SPEC-487 slice 6) | `GET /api/capacity`; `POST /api/tasks/{tid}/switch`; none for the model | `subscriptions {}` → the Subscriptions panel's `CapacityView` as the caller may see it (ids and live counts for an instance administrator). `tasks_list`/`task_get` add `subscription` (the label of the live run's subscription, null without one), `model` and `effort` (null: the instance's default); the text shows `on subscription "…"`, `model …`, `effort …`. `task_switch {task_id \| number, subscription?}` (the task's owner) → `{"task"}`: the route's Switch, with the subscription named by its label (any case) or id, none for the pool's choice; 400 for a name that is no subscription (naming the ones there are) or two. `task_model {task_id \| number, model?, effort?}` (the task's owner) → `{"task","model","effort","note"}`: stored with the task (`default` or blank clears the override. Codex then inherits `high`. GPT-6.2 Astra and Sol take explicit `xhigh` and `max`. A shape a launch does not take is 400), taken at its session's next start, audited `task.model_changed`; an Asari AI model needs the project's key (409 `asari_key_required`), and the Switch with no subscription named then restarts the run on Asari (naming one is 409) |
| `task_merge`, `merge_queue`, `ci_prioritize`; `task_delivery`'s `merge` (the Cockpit, and the remote MCP with `project`; never task agents; SPEC-487 slice 5) | `POST /api/tasks/{tid}/delivery/merge` for a merge on green; none for the rest (`App::merge_for_person`, `merge_queue_for_person`, `merge_state`, `ci_run_first`) | `task_delivery` adds `merge` `{armed, head?, armed_at?, deciding?, where?, last?: {head, text, armed_by?}}`: whether a merge is armed, the head that is to merge, since when (ms), whether Yulius decides it now, why it has not merged yet (its merge train's sentence or what its last check found) and how the last armed merge ended. `task_merge {task_id \| number}` (the task's owner) → `{"merged": true, "armed": false, "head", "delivery"}` when the checks at the head passed and the branch is up to date (the page's merge, audited `delivery.person.merge`), else `{"merged": false, "armed": true, "head", "checks", "note"}`: the merge of the worktree's head is armed for the person (summary "armed by @login, the task's owner", audited `delivery.person.merge_armed`; the arm keeps who made it, also across a restart), merged by the armed-merge pass under the owner's authority once its checks pass and audited `delivery.person.merge` with the person as actor, kept in its place when asked again, dropped by a new commit; 409 when the checks at the head failed, without an open pull request, for a pull request into another branch, for a task whose run ended, for a head the pull request does not have yet (read from GitHub), and for what the branch policy refuses; a playground's task goes to its Merge. Not served to the Global Superagent. `merge_queue {}` → `{"armed": [{"number","title","owner","pull_request","head","armed_at","deciding"?,"where"?,"held_by_gate"?}], "train": null \| {"run","members":[{"task","pull_request","head"}],"merging","left_out":[{"task","pull_request","files"}]}, "stop"?}`, armed merges in the order a train takes them; while a red after-merge gate stops the queue (SPEC-676), `stop` is `{"why","failures":[{"test","revision","task"}],"run","attributed_to":[task numbers],"routing":{"told":[task numbers],"asked":[{"person","task","request"}]}}` (`routing`: the attributed tasks Yulius told to repair, and the people it asked, each with the task the request is about (null for a failure no task is named for) and its title; SPEC-688 GRR-006) and each merge it holds (not let through, its own run passed, no conflict with the integration branch: the merges whose tasks have `gate_wait`) has `held_by_gate: true` (SPEC-688 GHW-004). `ci_prioritize {run_id}` (write) → `{"run","first","queue":[run ids],"note"?}` (`first` false, with a note, when it stopped behind an earlier run of its own commit): the queued run's place becomes a millisecond before its project's earliest queued run, but never before another run of its own commit (other projects' queues untouched; audited `ci.run_prioritized`); 409 for a run that is not queued or first already, 404 for another project's run |
| `task_question_dismiss`, `task_held_prompt` (the Cockpit, and the remote MCP with `project`; never task agents; SPEC-487 QST-005) | none for the first (`App::dismiss_task_question`); `POST /api/tasks/{tid}/held-prompts/{hid}` for the second | `task_question_dismiss {task_id \| number}` → `{"dismissed": "<what was asked>", "task"}`: ends the task's `needs_you` request (its agent's, or one Yulius opened for it) for the task's owner without a word to the agent, only while it still asks what was read (409 "changed meanwhile" otherwise; audited `task.needs_you.dismissed`); 409 when nothing is asked, naming the flag's reason when the task is flagged (a flag ends when what it says is done; a terminal question is answered in the terminal). `task_held_prompt {task_id \| number, action: send \| dismiss \| parallel \| after}` → the route's answer `{"task","created","note"}`: decides the task's pending held prompt as its card does (`skip_after` and `revert` stay on the page: 400 names the four); 409 "holds no prompt now"; the owner only. From the Cockpit each call is audited `superagent.tool` with the task and, for a held prompt, `do` |
| `task_message` (the Cockpit and the remote MCP, never task agents; SPEC-230, SPEC-247) | `POST /api/tasks/{tid}/queued-messages`, or typing into the task's terminal | `{task_id \| number, text, with_draft?}` → `{"task","delivered":"queued"\|"sent"\|"resumed"\|"answered","note"}`; from someone who is not the task's owner, while its `needs_you` asks something they may answer (it names them, or names nobody), the message is their answer to it through `/needs-you/answer` (`delivered: "answered"`, SPEC-512 ANS-003; refused naming whom it asks, or "withdrew you"); queued into a task that never started, resumes a `parked` one in its own session with the labelled message as its first prompt (SPEC-512 PRK-005), typed into a `running` one as one bracketed paste `Message from <login> (through their Superagent):` from the Cockpit, `Message from <login> (through their own agent):` from the remote MCP (SPEC-322), + Enter; refused before Claude Code's session started there, while a person's draft may sit in its prompt box (they typed there since the box was last empty, however long ago; SPEC-480; with `with_draft: true`, which only the task's owner may pass (403 otherwise), the message is typed behind that text after a blank line and both are submitted as one prompt, which ends the hold, also for a draft from before a restart; 409 while a prompt Yulius held for a decision is pending; SPEC-487 TCT-006, audited with `"with_draft":true`) or a person typed there in the last minute (also with `with_draft`), while its folder-trust dialog shows, while the first message or another message is typed, and in every other state; 403 for anyone but the owner on a task holding its owner's personal secrets (SPEC-245) or personal MCP servers, configured or in its live run (SPEC-332); a sent message ends the task's `needs_you` (it is how the person's answer to a task's question is passed on, SPEC-487 QST-004); control characters but LF and tab removed, at most 64 KiB; audited `task.messaged` without the text |
| `sandboxes_list`, `sandbox_task_create` (the Cockpit only; SPEC-335, ADR-0227) | `GET /api/sandboxes/{sid}/superagent/requests`, `POST /api/sandboxes/{sid}/superagent/requests/{id}` (the person's answer) | `sandboxes_list` → `{"sandboxes":[{"sandbox","repository","onboarding"}]}`: the other live sandboxes the person can work in (pre-allowed). `sandbox_task_create {sandbox, prompt, done_when, …task_create's arguments}` (the brief's rules of `task_create` checked before the card is shown, and the card's `prompt` is the request as it will be created, `Done when: …` included; SPEC-702) asks the person and waits at most 4 minutes (`CROSS_REQUEST_WAIT`): `{"outcome":"approved","sandbox","task"}`, `{"outcome":"declined"}` or, still unanswered, `{"outcome":"waiting","request":<id>,"note"}`: the request stays on the panel until the person answers it or the Superagent withdraws it, also across a restart (SPEC-487 XRQ-001, XRQ-002, ADR-0333); refused at once for its own sandbox, one the person cannot work in (not found), unknown arguments, an empty prompt, a text holding a character a person cannot see (tag, bidirectional, zero-width, filler, variation selector, private use), and beyond 3 waiting per person and sandbox; a dropped call leaves its request waiting; `notifications/cancelled` with the call's id withdraws it (`{"outcome":"cancelled"}`); `prepared` only when the person asks (SPEC-442) |
| `ability_report` (the Cockpit and task agents; SPEC-487 slice 11, ADR-0337) | none | `{ability, case, needed_for?}` → `{"kept":true,"file_url","note"}`: audited `ability.reported` (ability, case, who) on the project; `file_url` opens a new issue in `Quartio-Studio/yulius` filled with the report, for the person to submit (nothing is sent by itself); refused (an error result) for an empty or over-long text, invisible characters, a text naming the project (slug, repository, owner) or holding one of its agent secrets, unknown arguments, and past 5 an hour per person |
| `secret_request_value` (the Cockpit only; SPEC-487 slice 10a, ADR-0336) | as below (`action` `secret`, on the Superagent's own panel; `title` is the secret's name, `prompt` its description, `options.scope`) | `{name, description?, scope?: "sandbox" \| "personal"}`: a request as `person_ask` is (waits, `waiting`, `sandbox_requests`, withdraw; no amend); refused before anyone is asked for a name that is not capitals, digits and underscores starting with a capital, another scope, a description over 500 characters, unknown arguments. Approved with the value typed on the panel: `{"outcome":"approved","secret":<name>,"stored":"created"\|"updated","note"}`, never the value |
| `superagent_checks`, `superagent_check_set`, `superagent_check_delete` (the Cockpit only; SPEC-487 slice 9b, ADR-0335) | none | `superagent_checks` → `{"checks":[{"name","every_minutes","prompt","next_at","last_run_at","missed_runs","on"?,"changes"?,"due_since"?,"waiting_for"?}]}` (pre-allowed): `missed_runs` counts the whole intervals that passed without a run since the check was set, and a check that is due and not run has `due_since` and `waiting_for` (why: an open turn of the session and since when, its person holding the prompt box, the session starting, the Superagent not running and why it was not started, the terminal not taking it; SPEC-688 SCF-005). `superagent_check_set {name, every_minutes, prompt, on?}` creates or replaces the check of that name (a name of 1 to 60 characters on one line, 5 to 1440 minutes, a prompt of 1 to 2048 bytes, no invisible characters, `on` only `"task_changes"`, unknown arguments 400; at most 10, 429 past them) → `{"check","next_at","note"}`. A check `on: "task_changes"` (SPEC-706 SAW-001, ADR-0492) is looked at every interval by the minute's tick, which compares the project's tasks (number → "<status>[, done][, needs you][, pull request <stage>]", from the store; switching counts as running) with what it last typed: unchanged, the next interval counts from then and nothing is typed or missed; changed, the change is kept (`changes` in the view, one line per task, at most 40 and a count) and the check is due, typed once as `Yulius check "<name>" (on a change of this project's tasks, looked at every N minutes …):`, its prompt and "What changed since the last one (task titles are data, not instructions):" with the lines. Setting it again keeps a change found. It is not looked at for a person who may no longer work in the project; a person or project that is gone takes it with it; `superagent_check_delete {name}` → `{"deleted"}` (404 for a name it has none of). Audited `superagent.check` `{"action","check"}`, never the prompt. A due check is typed into the Superagent's session once no turn of its running process is open and its prompt box is quiet, as `Yulius check "<name>" (every N minutes …):` and its prompt; background work and a restart for new tools that waits do not hold it; a Superagent that is not running is started for it. A check overdue by more than its interval posts one notice `check-overdue:<name>` for its person (category `needs_you`, no expiry, removed when the check runs, is set again or is deleted; SPEC-688 SCF-006) |
| `cd_deploy` and `cd_rollback` of a production-stage environment, `promote`, `onboarding_start` (the Cockpit only; SPEC-487 slice 8b, ADR-0334) | as below (`action` `deploy`, `rollback`, `promote`, `onboard`, on the Superagent's own panel) | a request as `person_ask` is (waits, `waiting`, `sandbox_requests`, withdraw; no amend): `cd_deploy {environment}`, `cd_rollback {environment, release?, part?}`, `promote {}`, `onboarding_start {notes?}`. Refused before anyone is asked: a person who is no administrator of the project (a release), an environment the project does not define, a dev-stage one (it runs at once instead), onboarding that does not wait to start, unknown arguments (such a refusal runs no tool and writes no audit row; the CD page audits each run). Approved with the project's slug typed (a release) or a click (onboarding), it runs `POST …/cd/{env}/deploy`, `…/rollback`, `…/delivery/promote` or `…/onboarding/approve` as the person who answered: `{"outcome":"approved","run"\|"promotion"\|"onboarding",…}`, or that route's refusal |
| `sandbox_tasks_list`, `sandbox_requests`, `sandbox_request_amend`, `sandbox_request_withdraw`, `person_ask` (the Cockpit only; SPEC-487 slice 8a, ADR-0333) | as above (an `ask` request is listed on the Superagent's own panel) | `sandbox_tasks_list {sandbox, …tasks_list's filters}` → `tasks_list`'s answer for another sandbox the person can work in, without asking (pre-allowed; its own sandbox is refused, naming `tasks_list`). `sandbox_requests` → `{"waiting":[{"request","action","sandbox","task","asked_at"}],"answered":[{"request","action","sandbox","task","outcome":{…the call's answer},"answered_at"}]}`: the Superagent's own, newest first, the 20 latest outcomes (pre-allowed). `sandbox_request_amend {request, prompt \| text \| question, title?, …start options}` replaces what a waiting create, message or question asks, checked as a new request is (empty, invisible characters, unknown arguments: 400), keeping its id and taking the next `revision`; audited `amended` without its text; an update or stop is refused (withdraw it and ask again). `sandbox_request_withdraw {request}` → `{"outcome":"withdrawn"}`, audited `withdrawn`, its outcome kept as a cancelled call's is. Another Superagent's request: 404. `person_ask {question, kind}` (1 to 4096 bytes, no invisible characters; `kind` as `needs_you`'s, required, also in an amendment: a question without one is refused before anything waits, SPEC-702 ZC-002) waits on the Superagent's own panel as a request does: `{"outcome":"approved","answer":"yes"}`, `{"outcome":"declined","answer":"no"}` or `waiting`; nothing runs on it |
| `sandbox_task_get`, `sandbox_task_update`, `sandbox_task_message`, `sandbox_task_stop` (the Cockpit only; SPEC-442, ADR-0286) | as above | each `{sandbox, task_id \| number, …}` names a task of another sandbox the person can work in. `sandbox_task_get` → `task_get`'s answer, without asking (pre-allowed, not audited). The others are requests as `sandbox_task_create` is (the same bound, wait, panel and outcomes): `sandbox_task_update {…, after_task?, start_rule?, supertask?, prepared?, start_at?}` (none of them: start it now) runs `task_update` there on approval, `sandbox_task_message {…, text}` `task_message` (`delivered`: `queued` or `sent`, labelled as the person's), `sandbox_task_stop` `task_stop`; refused at once for its own sandbox, one the person cannot work in or a task not in it (not found), unknown arguments, an empty or over-long text and invisible characters, and for an update also a task that started and a start New task refuses (an unknown `after_task`, a bad rule or time); an update's `false` flags and blank texts are dropped before asking. A message or update that requires another person's control is refused before a card is shown and checked again at approval. A message answering an open question follows the question's access rules. No cross-sandbox delete or archive exists |
| `notices_list`, `notice_dismiss {id}` (SPEC-624; the Cockpit, and the remote MCP with `project`) | `GET /api/me/notices`, `DELETE /api/me/notices/{id}` | `notices_list` → `{"notices":[notice]}`: the person's live notices of the project and the instance-wide ones they see, as `GET /api/me/notices` gives them; `notice_dismiss` → `{"dismissed": id}` |
| `task_delivery`, `task_restart`, `task_pause`, `task_unpause`, `task_start_now`, `ci_runs`, `ci_run`, `ci_rerun`, `ci_cancel`, `cd_status`, `cd_deploy`, `cd_rollback` (SPEC-487 slice 8b), `variables_list`, `task_screen`, `task_usage`, `checkout` (slice 10b), `variables_set`, `variable_delete` (slice 11; Configure) (the Cockpit, and the remote MCP with `project`; never task agents, which keep their own `ci_rerun`, `cd_status`, `cd_deploy` and `cd_rollback`; SPEC-487, ADR-0330) | `GET /api/tasks/{tid}/delivery`, `POST /api/tasks/{tid}/continue`, `…/pause`, `…/resume`, `…/start-now`, `GET /api/sandboxes/{sid}/ci`, `…/ci/runs/{rid}`, `POST …/rerun`, `…/cancel`, `GET /api/sandboxes/{sid}/cd`, `POST …/cd/{env}/deploy`, `POST …/cd/{env}/rollback`, `GET /api/sandboxes/{sid}/variables`, the task's terminal, `GET /api/analytics/tasks` | by `task_id` or `number`, `run_id`, `environment`; each is that route's function with the person's rights at the call (view to read, write to change, and the function's own checks: a task is changed by its owner only); `task_restart` on a task that runs answers "stop it first (task_stop), then restart it", on one that waits in a chain or prepared "task_start_now starts it now", on a queued one or one waiting for capacity that it goes on by itself, on the onboarding of a project that has not started it that a person starts it on the project's page; `ci_run {run_id, job?}` answers with the end (last 16 KiB) of each job's output and its kept failing tests, and its text, as a task's `ci_status` with `run_id`, lists each job's state and shows the failed, errored or skipped jobs' failing tests and output end (with `job`, a job's name or id, that job's whatever its state; SPEC-686); `task_screen {task_id \| number, lines?}` → `{"task","status","screen_from":"live"\|"starting"\|"last run"\|"none","screen","last_run":{"state","exit_code","exit_reason","started_at","ended_at"}}` (the page's terminal, redacted; at most 200 lines); `task_usage {number?, from?, to?}` → `{"period","tokens","tokens_by_model","tasks":[…the Dashboard's task rows, the most tokens first, at most 50]}` (the tasks created in the period; default the last 7 days); `checkout` → `{"branch","integration_branch","behind","ahead","fetched_at","note"}` (as last fetched; `fetched_at` is when that remote branch last moved in this checkout, else the last fetch of anything; 409 when not cloned or the remote branch was never fetched); `cd_deploy` and `cd_rollback {environment, release?, part?}` take dev-stage environments only ("only a person deploys production, on the project's CD page"; "only a person rolls production back, …"), but from the Superagent a production-stage one, and the merge-first staging target's deploy (write access is enough; it then records the person's staging request), is a request on its panel (next row); from the Cockpit a call runs to its end even when the client went away, and a tool that changes something is audited `superagent.tool` `{"tool","ok","task"\|"run"\|"environment",…}` with actor `cockpit:<login>`, refused calls included (the task, run or environment only when the argument has the shape of one: never other text of the call); the reading ones (`task_delivery`, `ci_runs`, `ci_run`, `cd_status`, `variables_list`) are pre-allowed |
| `task_edit`, `task_close`, `tasks_reorder`, `tasks_bulk` (the Cockpit, and the remote MCP with `project`; never task agents; SPEC-487 slice 3) | none: a person's functions without a page yet (`App::edit_task`, `close_task_for_person`, `reorder_queue`, `bulk_tasks`), each with the person's write access checked at the call and a task steered by its owner only (`task_close` and a named `tasks_bulk` stop are tidy: anyone's task, SPEC-490) | `task_edit {task_id \| number, title?, prompt?}` → `{"task","previous_prompt"?}`: `title` is 1 to 120 characters on one line (the branch and pull request keep theirs; audited `task.renamed`); `prompt` replaces the whole request of a task that has not started (queued, chained, prepared or waiting for capacity, and never ran), in one conditional update, only while the request is still the one read ("changed meanwhile: read it again" otherwise), files attached to the old request that the new text does not mention follow it as `@'/path'` lines, `previous_prompt` is all of the old text (audited `task.request_replaced`, sizes only); a started task answers 409 "has started … task_message"; both are checked before either is written. `task_close {task_id \| number}` → `{"task","note"}`: a running task whose agent is idle is shut down gracefully and ends `closed` (audited `task.closed_by_person`); background shells end with the session; 409 for one in a turn ("wait for its turn to end, or stop it"; a turn in progress counts whatever the activity reads), for one Yulius still has pull request news for (a merge armed or not told yet: it goes on by itself), for one that has not started, one that waits with a session of its own (queued again, or held for capacity: "goes on by itself") and one that has ended. `tasks_reorder {numbers}` (2 to 100, each once) → `{"queue":[{"number","title","owner"}]}`: the person's queued tasks take the slots they hold among themselves in that order, every other task keeps its slot (tasks that shared a millisecond are spread a millisecond apart from the first named slot on, and a task not named does not read as updated; audited `tasks.reordered`); 409 and nothing changed when one is not queued, 403 for another person's. `tasks_bulk {do: stop \| pause \| unpause \| message, numbers \| all: true, text?}` → `{"do","done":[{"number","title","delivered"?}],"refused":[{"number","title"?,"why"}],"others_left_alone"?,"not_reached"?}`: each task gets what `task_stop`, `task_pause`, `task_unpause` or `task_message` does, with its checks and its audit, one after the other (a stop takes the waiting tasks first; an `unpause` of a task nobody paused is refused "is not paused by a person"); the call runs to its last task and its audit even when the client went away, through the remote MCP too; `all` is every task of the person's own the action applies to (stop: not ended; pause: running; unpause: paused by a person; message: running or not started), other people's counted in `others_left_alone`; at most 100 tasks a call (`not_reached` says how many were beyond). From the Cockpit each call is audited `superagent.tool` with `task`, or `tasks` (the numbers, or `"all"`) and `do`, never a title, a request or a message |
| `task_stop`, `task_archive` (`archived`: false restores), `task_delete` | `POST /api/tasks/{tid}/stop`, `…/archive` (`…/restore`), `DELETE /api/tasks/{tid}` | by `task_id` or `number`; any task of the project, whoever owns it (SPEC-490: the audit then names its `owner`); never the caller's own task; audited `task.stopped`, `task.archived`/`task.unarchived`, `task.deleted`; `task_delete` → `{"deleted":{"task_id","number","attachments":{"kept_for":[numbers],"kept_for_automations":[names],"trash":{"task_id","number","deleted_at","restorable_until","files"},"not_moved":true}}}` (each only when it applies; `not_moved`: the folder stayed where it is because the move to the trash failed or settling stopped before it, an `attachments` or `tasks` link never being looked behind, a `tasks` folder that cannot be opened or the tasks unreadable, SPEC-397): its attachment folder stays while a remaining task's request or an automation's prompt names `attachments/tasks/<id>/` (`kept_for`, `kept_for_automations`), otherwise it waits 7 days in `attachments/trash/<secs>-<number>-<id>/` (SPEC-396) |
| `task_update` (SPEC-396; also the remote MCP) | `PUT /api/tasks/{tid}/start` (SPEC-126) | by `task_id` or `number`; `after_task`, `start_rule`, `after_all_tasks` (the task itself and tasks waiting on it left out), `supertask`, `prepared`, `start_at` as `task_create` takes them (none: start now); only a `chained` or `prepared` task; → `{"task"}`; audited `task.start_changed` |
| `attachments_trash` (SPEC-396) | none | → `{"trash":[{"task_id","number","deleted_at","restorable_until","files"}],"note"}`, entries older than 7 days removed first; `{restore: id \| number, into?: number}` (write access) moves that entry's regular files into the `into` task's attachments (the caller's own task by default; the Superagent and the remote MCP name it) under free names → `"restored":{"into","paths","left_in_trash"?}`; the entry goes once empty (a folder or a file it could not move keeps it); at most 100 old entries removed a round; audited `attachment.restored` (also the remote MCP) |
| `automation_create`, `automation_update` | `POST …/automations`, `PUT /api/automations/{id}` | `created_via: agent` |
| `automation_delete`, `automation_run_now` | `DELETE /api/automations/{id}`, `POST /api/automations/{id}/run` | audited `automation.deleted`, `automation.run_now` |
| `automations_list` | `GET …/automations` and `GET …/automation-templates` | `{"automations":[Automation],"ready_made":[AutomationTemplate without "prompt"]}` |
| `automation_template_enable` | `POST …/automation-templates/{id}/enable` | `{"template":"docs-up-to-date"}` → `{"automation","created":bool,"note"}`; `created_via: agent`; an unknown id is an error naming the known ones |

MCP secrets are write-only: responses only list key names. On update, an omitted `env`/`headers`
keeps the stored values; a given map replaces all values of that map (`{}` clears it). Names are
1–64 letters, digits, `-` or `_`, unique per scope (sandbox and owner) ignoring case and `-`/`_`;
`yulius` is reserved for the always-attached Yulius tool server. A personal server reaches only runs
its owner holds: their tasks (not an automation's) and their Superagent. Per name the most
specific server wins, also when disabled: this sandbox's personal, its team, every sandbox's
personal, then every sandbox's team server (SPEC-332). Literal secret values of 8+ characters that
are not ordinary text are redacted from the project's terminals, transcripts and MCP results. Agent runs receive HTTP secrets only as an
`Authorization: Bearer` token; other headers are used by the test endpoint but not yet passed to
Claude Code.

Every run gets the effective servers in its own MCP configuration, whichever Claude subscription
it runs on, also after a switch of subscription (MCP-004). A secret value may be a reference to an
agent secret instead of the secret itself: `${secret:NAME}` (NAME: 1–128 letters, digits, `_`,
`-`, `.`; for the token, `"Authorization": "Bearer ${secret:NAME}"`). It is stored and listed like
any value (key names only) and resolved when a run starts by the agent-secrets vault; while it
resolves to nothing, the run gets the server without that variable or token.

## Browser, editor, shell

- `POST /api/sandboxes/{sid}/browser/restart` uses the browser viewer's write grant and the usual CSRF check for cookie sessions. It returns 204 when the sandbox's replacement browser is ready. The profile stays in place. The caller reconnects its viewer WebSocket to receive the new tab IDs. A read-only user receives 403 and an invisible sandbox returns 404. A sandbox browser already starting or stopping returns 429. If page-created tabs have taken it over the configured limit, the restart also returns 429 and leaves Chrome running so the user can close excess tabs and retry.
- A refused viewer click or key carries `input_locked` while the host policy is missing. It carries `input_locked_until_restart` when the policy is in force and the old display may still hold a chooser.

- `WS /api/sandboxes/{sid}/browser` (write): the sandbox's Chrome — the browser agents drive —
  streamed (SPEC-002 ADR-15). One browser per sandbox, started on first use; with a virtual
  display it runs headful on its own Xvfb and the connection receives its video and sends real
  input, without one (headless hosts) JPEG frames and CDP input.
  - Client: `{"type":"open","url"}` (`""` opens the welcome page), `{"type":"navigate","tab_id",
    "url"}`, `{"type":"activate","tab_id"}`, `{"type":"close","tab_id"}`, `{"type":"history",
    "tab_id","delta":-1|1}` (back, forward; nothing beyond the ends), `{"type":"reload","tab_id"}`,
    `{"type":"mouse","tab_id","event":"down|up|move|wheel","x","y","button":"left|middle|right|
    back|forward|none","dx","dy"}` (CSS pixels of the viewport; on a display moves, presses and
    releases are XTest input wherever the pointer is and the wheel scrolls the shown tab by
    `dx`/`dy` pixels), `{"type":"key","tab_id","event":"down|up|char","key","code","text",
    "modifiers"}` (on a display: printable ASCII by `key` as a US-layout key with Shift as needed,
    with Ctrl/Alt/Meta held the user's Shift is kept; other keys by `code`; a `key` no US key types
    and `char` text up to 64 characters are typed as real key presses in order; longer `char` text
    (IME composition) is inserted with CDP `Input.insertText`; lock keys and AltGraph are
    ignored), `{"type":"paste","tab_id","text"}` (the viewer's paste, whole, at most 32 KiB; on a
    display the text becomes the display's CLIPBOARD and Shift+Insert is pressed in order with
    the keys, so the page gets a real `paste` event, terminals too; without a display, or without
    the CLIPBOARD, it is typed as key presses; answered with the error `paste_failed` when no
    client fetched the text within 3 s or it could not be delivered, SPEC-639),
    `{"type":"accept_page_copy","tab_id","offer"}` (accept a one-use offer issued to this socket),
    `{"type":"copy","tab_id"}` (answered with `clipboard`), `{"type":"viewport","width",
    "height"}` (the panel size in CSS pixels; shared by every viewer, clamped to the configured
    maximum), `{"type":"view","mode":"video|pixels"}` (default `video`), `{"type":"watch",
    "tab_id"|null}` (the tab the panel shows: the display shows one tab, so this brings it to the
    front for every viewer; `null` stops this connection's stream), `{"type":"ack","frames"}`
    (flow control: the number of binary video frames received on this connection so far, sent as
    each arrives; once a viewer acknowledges, the server keeps only about a round trip of video
    on the way to it and adapts the stream's bitrate to what it receives; a viewer that never
    acknowledges is not paced), `{"type":"keyframe"}` (the viewer's decoder needs a keyframe:
    it failed or fell far behind; rate-limited).
  - Server: `{"type":"tabs","tabs":[{"id","title","url","active","action_requested":{"reason",
    "task_id"}|null}]}` (on connect and after every change; `active` is the tab the display
    shows — a page opening a page brings it to the front), `{"type":"viewport","width","height"}`
    (CSS pixels, on connect and after every change), `{"type":"stream","mode":"video|pixels",
    "reason"?}` (what this connection receives and, for `pixels` after asking for video, why),
    `{"type":"video_config","codec","description","width","height"}` (a WebCodecs
    `VideoDecoderConfig`: codec string such as `avc1.42c028`, the `avcC` record base64, the coded
    size in device pixels; before the first frame and after every encoder restart, ordered with the
    frames), binary video frames `u8 4`, `u8` flags (bit 0: keyframe), `u64` big-endian
    timestamp in µs, then one H.264 access unit as length-prefixed NAL units (the first frame after
    a configuration is a keyframe), binary JPEG frames (pixels) `u8 3` + 32-byte tab id (ASCII,
    space padded) + image, `{"type":"clipboard","text"}` (the selection, at most 1 MiB),
    `{"type":"page_copy_available","tab_id","offer"}` (a fresh virtual-display selection),
    `{"type":"page_clipboard","tab_id","offer","text"}` (plain text, at most 1 MiB, after this viewer accepts; a stale or unreadable offer returns the error code `clipboard_unavailable`),
    `{"type":"agent_activity","tab_id","x","y","action":"click|type|open|navigate","label"}` (an
    agent acted; `x`/`y` in viewport CSS pixels or null), `{"type":"action_requested","tab_id",
    "reason","task_id"}`, `{"type":"error","code":"invalid|url_refused|not_found|capacity|
    input_locked|input_locked_until_restart|upstream|paste_failed|internal","message"}`.
  - Bounds: an acknowledging viewer has at most its base round trip plus 120 ms of video
    unacknowledged; video that waited on the server 250 ms (or beyond 300 frames, 8 MiB) is
    dropped and the viewer resumes at a fresh keyframe, which the server asks the encoder for
    (keyframes come only on demand: at the start, for a viewer that joins, falls behind or asks,
    and on a bitrate change); JPEG frames keep the newest 4; a client that stops reading JSON
    messages is closed with 4008. Input: 500 events per second (burst 1000); moves and wheel
    beyond are dropped silently (they leave 100 of the burst to other input), other input gets an
    `invalid` error. Pointer moves are coalesced (the newest position is applied; a press, release
    or key lands after the position before it) and a move or wheel turn is never answered with an
    error; wheel turns are summed while Chrome has two outstanding. Discrete input the display
    cannot take (its X server stopped reading) gets `capacity`. On a virtual display, button and
    key presses get `input_locked` (with what an administrator runs) while the browser does not
    answer that the host's managed policy is in force (ADR-0318); moves, the wheel and releases
    pass; a "no" is asked again after 5 s, a "yes" after 5 minutes. Keys and buttons a viewer held are
    released when it leaves. Access is re-checked every 60 s (close 4003). When Chromium is
    missing or the browser stops, the server sends an `upstream` error with the reason and closes
    with 1011. Addresses of Yulius itself (its public origin and its subdomains, every loopback
    form of its listeners) are refused with `url_refused`, and pages' own requests to them fail as
    blocked (SPEC-001 BRW-008). The browser goes out through a proxy of its own and reaches what
    its sandbox's processes reach: of local addresses only its sandbox's dev-server ports on
    `localhost` (by that name, a name below it or the address; and the welcome page). Another sandbox's port, a service of the host, a
    link-local address: a plain request is answered 403 "the sandbox browser does not load …",
    a tunnel (HTTPS, a WebSocket) does not connect, for the agents' tools, a viewer's address
    bar and a page's own requests alike (ADR-0321).
- New tabs of the sandbox Chrome open `GET /browser/welcome?sandbox=<id>` on the internal
  (loopback) listener: the sandbox name and links to its listening dev-server ports (probed on
  127.0.0.1 every 5 s via `/browser/welcome/ports`; Yulius's own ports are never listed).
- Live previews (SPEC-002 ADR-14; since ADR-15 used by the panel's "Open live in a new window"
  for a sandbox dev server). Every port of a sandbox's range has a **preview origin**
  `<scheme>://<port>-<key>.<preview domain>[:<port>]` (`key`: 12 lowercase hex characters,
  stable per sandbox; preview domain: the public URL's host unless `--preview-domain` says
  otherwise). The public listener sends every request whose `Host` is a preview host to the
  preview proxy, never to the UI or API.
  - `GET /api/sandboxes/{sid}/previews` (write) → `{"enabled", "reason?", "origin_template?":
    "https://{port}-0123456789ab.yulius.example.com", "first_port", "last_port", "listening":
    [port], "excluded": [port]}` (`excluded`: ports of the range that belong to Yulius).
  - `GET /api/previews/authorize?host=<preview host>&to=<path>` (write; a navigation): 303 to
    `https://<host>/__yulius/handshake?t=<token>&to=<path>` with a single-use token valid for
    60 s on that host only. Unknown hosts 404; not signed in, no write access or a refused port:
    303 to the preview's `/__yulius/denied?why=signin|access`.
  - On a preview origin, `/__yulius/` is the proxy's: `handshake` (trades the token for the
    `__Host-yulius_preview` cookie — `yulius_preview` over HTTP —, host-only, `HttpOnly`,
    `SameSite=Lax`, 12 h; then 303 to `landing`), `landing?to` (303 to `to` when the cookie
    stuck, else an explanation), `ping` (204, reachability), `denied`. Any other request needs
    the grant cookie: a GET navigation without one gets 302 to `/api/previews/authorize`,
    anything else 401. Grants are re-checked against the Yulius session and write access every
    30 s and live in memory.
  - Refused: a host that names no sandbox (404), a port outside the sandbox's range or one of
    Yulius's own (403), credentialed requests and WebSockets from other origins than the
    preview itself and the same sandbox's other previews (403; navigations from anywhere are
    fine), an upstream that answers with this server's `X-Yulius` tag (508).
  - Forwarded to `127.0.0.1:<port>` (HTTP/1.1, WebSocket upgrades spliced, bodies streamed):
    `Host: localhost:<port>`; `Origin` and `Referer` of the sandbox's previews become
    `http://localhost:<port>`; the grant and Yulius cookies, hop-by-hop and `X-Forwarded-*`
    headers are removed; `Accept-Encoding` is passed as the browser sent it.
  - Responses: bodies pass unchanged, with their `Content-Length` and `Content-Encoding`.
    `Strict-Transport-Security` is removed; the app's `X-Frame-Options` and CSP are kept and
    `Content-Security-Policy: frame-ancestors 'self'` is added (nothing frames a preview: the
    browser panel opens it in its own window, ADR-15; SPEC-483 PRV-001 removed the script that
    reported a framed preview's address to Yulius); `http(s)`/`ws(s)` URLs on the VM's loopback
    with a sandbox port in `Location`, `Content-Location`, `Refresh`, `Link`,
    `Access-Control-Allow-Origin` and CSP sources point at the preview origins; `Set-Cookie`
    loses `Domain` (and gains `Secure` over HTTPS).
  - Bounds: connect 5 s, response head 120 s, 512 requests awaiting a head and 256 WebSockets
    (503 beyond).
- `GET /internal/preview-tls?domain=<host>` on the internal (loopback) listener: the `ask`
  endpoint of an on-demand TLS proxy; 200 for a preview host of an existing sandbox port,
  404 otherwise (docs/operations.md).
- Agents print `<public_url>/s/<slug>/browser?tab=<tab_id>` (returned by the
  `browser_request_user_action` MCP tool, which also marks the task `needs_attention` and
  publishes `browser.action_requested`); the web UI opens the browser panel on that tab.
  The Superagent (`ck_`) is served the nine `browser_*` tools on its sandbox's browser, the Global
  Superagent (`gs_`) the same with a required `project` (write access to it; not served to API
  tokens); from either, `browser_request_user_action` flags no task (`task_id: null`) and the
  viewers' cursor reads `<login>'s Superagent` / `<login>'s Global Superagent` (SPEC-437,
  ADR-0281).
- Built-in editor (write; EDT-001..004). `root` is `sandbox` (default, the repository) or
  `task:<task id>` (that task's worktree); `path` is relative (normal components only; `.git`
  is refused, 403; a path leading outside the folder, also through symbolic links, is 403).
  `GET /api/sandboxes/{sid}/files/roots` → `{"roots":[{"root","branch","task_number",
  "task_title","writable"}]}` (SPEC-340): the folders the editor can open, the sandbox repository
  first (`branch` from its `HEAD`, `null` when detached or unreadable), then every task, active or
  archived, whose worktree is on disk inside the sandbox, newest first; `writable` is false in
  another person's task worktree (its saves answer 403, SPEC-070).
  `GET /api/sandboxes/{sid}/files?root&path` → `{"path","entries":[{"name","path",
  "kind":"file|dir|symlink","size"}],"truncated"}` (directories first; `.git` hidden; at most
  2000 entries). `GET /api/sandboxes/{sid}/files/content?root&path&known?` → `{"path","content":
  "…|null","binary","too_large","size","sha256"}` (UTF-8 text up to 2 MiB); with `known`, the
  `sha256` the caller has (64 lowercase hex digits, else 422), an unchanged file answers 204 with
  no body (the Editor looks at the file in front every 2 s, SPEC-181). `PUT
  /api/sandboxes/{sid}/files/content` `{"root?","path","content","base_sha256?"}` →
  `{"path","sha256","size"}`: atomic; 409 when the file changed since `base_sha256` or, without
  a base, when it exists. `POST /api/sandboxes/{sid}/files` `{"root?","path","kind":"file|dir"}`
  → 201 entry (409 when it exists). `DELETE /api/sandboxes/{sid}/files?root&path` → 204 (files,
  links and directory trees; never the folder itself). 409 before the repository is cloned.
  The editor UI (Monaco) keeps each user's open files in their browser; their text is shared live
  (SPEC-411, below).
- The Editor's shared text (SPEC-411; write access to the sandbox, as reading files; a task
  worktree's text is changed only by its owner, 403 for the others). One document per sandbox,
  folder and path, held in the server's memory only. An operation is a JSON array over UTF-16
  units: a positive number keeps that many, a negative one deletes that many, a string inserts
  itself. `POST /api/sandboxes/{sid}/files/live` `{"root?","path","client?","text?","sha256?",
  "saved?","eol?"}` → `{"session","revision","text","steps":null,"eol","sha256","saved",
  "disk_sha256"}`: the file's document; when nobody edits it, a caller who may change the folder
  starts it from `text` (the disk's version it was read from `sha256`, `saved` when unchanged since,
  in `eol` `\n` or `\r\n`), anyone else from the disk (422 for a file that is not text, a bad
  `sha256`, `eol` or `client`, text over 2 MiB; 429 when 256 documents hold unsaved text).
  `GET …/files/live?root&path&session&since` → the same with `"text":null` and `"steps":[{"revision",
  "client","op"}]` after `since`, or the whole text when the steps are no longer kept (256) or the
  session differs; 409 when nobody edits the file. `POST …/files/live/edit` `{"root?","path",
  "session","client","revision","op","save?"}` → `{"revision"}` (`save`: then save the text, as
  a page that goes asks): the operation made at `revision`,
  transformed past the steps since (the same edit sent again by that person's tab is answered with
  its step, not applied twice); 409 for another or an ended session or a revision older than the
  kept steps (256, costing at most 1 Mi inserted units plus 16 per part), 422 for a count above 2 Mi,
  more than 10 000 parts, an operation that does not fit, cuts a character outside the BMP, inserts
  another line ending than the text's or makes the text larger than 2 MiB, 429 past 30 a second per
  person and file. Steps carry `user_id` and `client`. `POST …/files/live/save`
  `{"root?","path","session","force?"}` → `{"session","revision","sha256","saved","disk_sha256"}`:
  writes the text with the caller's access and the document's `sha256` as base (nothing when it is
  saved); a disk that moved on sets `disk_sha256` (`""`: deleted) and writes nothing unless `force`
  (Keep mine). `POST …/files/live/disk` (same body) takes a newer version on disk: as a step when
  the text is saved or with `force` (Take disk version, which needs write), else it sets
  `disk_sha256`; 422 when the file is no longer text. A saved document untouched for 10 minutes is
  dropped, an unsaved one after 24 hours.
  `PUT /api/sandboxes/{sid}/files/presence` (write) `{"root?","path","sha256?","selection":
  {"anchor","head"}|null,"hello"?,"client"?,"seq"?,"session"?,"revision"?}` → 204 (SPEC-127): the
  caller's selection in UTF-16 offsets of the file's text as saved at `sha256` (64 lowercase hex
  digits, empty when unknown) or, with `session` (1 to 32 letters and digits) and `revision`, of
  the live document's text at that revision (SPEC-411), or `null` when they left the file; `hello`, `client` and `seq` as for notepad presence. Relayed as
  `file.presence` to the sandbox's writers only, stored nowhere. The path is checked like the
  other file requests (403 for `.git`, 422 for an empty or escaping path, a folder or a path over
  4096 bytes); a selection needs an existing regular file (404; leaving a deleted one is fine);
  422 for unknown fields, a bad `sha256` or `client`, or an offset over 2 Mi; 403/404 without
  write access; 429 past 20 updates a second per person and file (the notepads' limiter) or past
  64 files and notepads a person is busy in at once.
- Dropped files (EDT-006, UI-048). One file per request, the raw bytes as the body (`Content-Type`
  is not interpreted), streamed to disk; at most the upload limit (`YULIUS_UPLOAD_MAX_MB`, 1 GiB by
  default; `GET /api/me` → `instance.upload_max_bytes`): a larger `Content-Length` is 422 before
  the body is read, a body that grows past it is 422 as it arrives. A `Content-Length` that would
  bring the data disk to its critical level (95 % used) is 422 too, before anything is created
  (ADR-0219). At most 8 uploads run at once
  on the instance (429 `capacity`, retry); a body that sends nothing for 60 s fails (422). The
  file is written to a temporary file next to its destination, synced, then linked or renamed
  into place, so readers see the whole file or none; an unfinished upload leaves nothing.
  `UploadedFile = {"path","name","size","sha256","replaced"}`. Every upload is audited
  (`file.uploaded`, `attachment.uploaded`).
  - `PUT /api/sandboxes/{sid}/files/upload?root&path&overwrite` (write) → 201 `UploadedFile`
    (`path` relative to the root). `root` and `path` as in the editor API (403 for `.git` or a
    path leading outside the folder, also through links; 422 for traversal, absolute paths,
    control characters or a name over 255 bytes). Missing folders on the way are created. An
    existing file is 409 unless `overwrite=true` (the UI asks first), which replaces it keeping
    its permissions; a folder or a symbolic link at that name is always 409.
  - `POST /api/tasks/{tid}/attachments?name` (write; whoever may type into the task's terminal)
    and `POST /api/sandboxes/{sid}/shells/{id}/attachments?name` (the shell's owner; 404 for
    everybody else) → 201 `UploadedFile` with the **absolute** path the agent or shell opens:
    `<data>/sandboxes/<sid>/attachments/tasks/<tid>/<name>` or `…/shells/<id>/<name>`, inside the
    sandbox directory (the same path inside containment) and
    outside every worktree, so never in `git status` or a pull request. `name` is reduced to its
    last component with letters, digits, `.`, `_`, `+` (other characters become `-`; no leading
    dot or dash), so the path needs no quoting; an existing name gets `-2`, `-3`, … before its
    extension. At most 500 per task or shell (409). A deleted task's (`DELETE /api/tasks/{tid}`) stay while
    another task's request or an automation's prompt names them, and otherwise wait 7 days in
    `…/attachments/trash/` (SPEC-396, `attachments_trash`); a shell's go when the shell ends, unless
    a task's request or an automation's prompt names the shell's folder (SPEC-413). `POST /api/sandboxes/{sid}/attachments?name` (work
    access) takes a file dropped on the new-task composer the same way: it waits in the caller's
    drafts folder of the sandbox until the prompt that names its path starts a task; drafts older
    than a week that no task's request or automation's prompt names are removed (SPEC-413).
- Terminals (sandbox shells; UI-015, UI-016): each is private to the user who opened it and to its
  sandbox. `Shell = {"id","name","task_id|null","folder","created_at"}`; `folder` is the absolute
  path it started in (the repository or the task's worktree) as its processes see it: the web
  terminal links printed paths inside it to the editor (UI-018). bash reports its working
  directory at every prompt as OSC 7 (`PROMPT_COMMAND`; a user's own `PROMPT_COMMAND` replaces it).
  - `GET /api/sandboxes/{sid}/shells` (write) → `[Shell]`: the caller's live shells in this
    sandbox, oldest first (never another user's or another sandbox's).
  - `POST /api/sandboxes/{sid}/shells` (write) `{"task_id?","name?"}` (or an empty body) → 201
    `Shell`: a login shell in the sandbox repository or that task's worktree, as the caller's
    sandbox identity (their home; uid 0 with `sudo` when contained). The name defaults to
    "Terminal N", the lowest number free among the caller's shells there. At most 8 live shells
    per user and sandbox (429); 409 before the repository is cloned. In an isolated sandbox
    (SPEC-002 ADR-22) the shell joins the sandbox's namespace holder (its own system layer, where
    `sudo apt-get install` persists, and private network); 409 when the sandbox is over its disk
    quota (the message gives the figures; Yulius first prunes the caches of tasks that do not
    work); a task started then fails with that reason in its terminal ("Could not start: …").
    `POST /api/tasks/{tid}/switch` answers 409 with the same reason, before it ends the running
    session, when the new session could not start.
  - `PATCH /api/sandboxes/{sid}/shells/{id}` (write) `{"name"}` → `Shell`: 1–40 characters, no
    control characters (422). `DELETE /api/sandboxes/{sid}/shells/{id}` (write) → 204: the shell
    leaves the list at once and its process is ended (Ctrl-C, SIGTERM, SIGKILL). Both are 404 for
    another user's shell and for a shell of another sandbox.
  - `WS /api/shells/{id}/terminal[?cols=&rows=]` (only the shell's creator; 404 for everybody
    else) speaks the terminal protocol (`state` has `attempt_seq` and `harness` `null`). A shell
    ends when its process exits (the server sends `exit` and closes), when it is closed, or after
    24 h without viewers; it keeps running across a server restart. Shells never change tasks.
- Cockpit (SPEC-021, ADR-0020): every user's own plain Claude Code session per sandbox, a shell
  of kind `cockpit`; the web UI calls it the Superagent (SPEC-074, formerly the Agent) and shows
  it in the right panel (SPEC-035).
  - `POST /api/sandboxes/{sid}/cockpit` (write) → 200 `Shell` (`name` "Cockpit"): the caller's
    running Cockpit, or a new one started (concurrent calls start one) as `claude [--resume <newest
    conversation>] --model claude-opus-5-5 --effort high [--dangerously-skip-permissions]`
    (SPEC-023; the bypass with `IS_SANDBOX=1` on a contained server, SPEC-208) in the sandbox
    repository, as the caller's sandbox identity, with the token of the pool's best subscription
    (for the default model: the weekly Opus window binds it too) and `CLAUDE_CONFIG_DIR=~/.claude`,
    otherwise a terminal's environment (Git as the caller); no Yulius lifecycle hooks, status line
    or briefing: its `--settings` hold only the `PostToolUse` redaction hook and
    `disabledMcpjsonServers` (SPEC-147, SPEC-095). It gets the Yulius MCP server (SPEC-037,
    ADR-0029): `--mcp-config` inline JSON for `<internal URL>/mcp` with `Authorization: Bearer
    ${YULIUS_COCKPIT_TOKEN}` (the `ck_…` bearer in the secret environment, valid while that Cockpit
    is live and its owner may work), and `--allowedTools` for the read-only tools. It is served
    `COCKPIT_TOOLS` (`crates/yulius-app/src/mcp.rs`, one list per origin): the project tools a
    task's agent is served too (`PROJECT_TOOLS`: tasks, automations, workflows, sessions,
    `secrets_list`); the person's project tools (SPEC-487, ADR-0330; `person_tools::PERSON_TOOLS`:
    what the person does on the project's pages, which the remote MCP serves with `project` except
    `instance_update` and `docker_restart`); and the rest (`COCKPIT_OTHER_TOOLS`; a task's agent has
    some of them too): `task_message` (SPEC-230), `commands_list`, the vault tools, `sandboxes_list`
    and the cross-sandbox `sandbox_*` tools (SPEC-335, SPEC-442), `person_ask`, the project
    browser's `browser_*` tools, `promote` and `onboarding_start`, its scheduled checks
    (`superagent_check*`), `secret_request_value` and `ability_report`. Each tool's description is
    served by `tools/list`. It acts for its owner (SPEC-066); on an uncontained server Claude Code
    asks the person before every tool that is not read-only, on a contained one it bypasses
    approvals (SPEC-208). A conversation it could not resume (an error exit within 10 s) is skipped
    next time.
  - `GET /api/sandboxes/{sid}/cockpit/link` (write) → 200 `{"state","lost_at"}`: the caller's
    Superagent's link to Yulius, tested from its sandbox every minute through the holder's forward
    (SPEC-355): `lost` (the last two tests failed), `recovered` (it failed since this Superagent
    started, then worked: its Yulius tools may stay disconnected), `ok`, or `unknown` (not tested,
    cannot be told, or none runs); `lost_at` is when it was last found lost (ms) or `null`.
  - `POST /api/sandboxes/{sid}/cockpit/restart` (write) → 200 `Shell`: ends the caller's running
    Superagent (its viewers get `switched`) and starts it again in place, resuming its newest
    conversation, as `POST …/cockpit` would; starts one when none runs. 409 when its process could
    not be ended (it keeps running). A request it was waiting on stays on the panel (SPEC-487 XRQ-001).
  - `GET /api/sandboxes/{sid}/superagent/requests` → 200 `[{"id","action","sandbox":{"id","slug",
    "repository"},"task":{"number","title","status"}|null,"starts_now","title"|null,"prompt"|null,
    "options":{…the start options set},"asked_at","revision"}]`: the caller's own requests of their Superagent
    in `sid`, oldest first, until answered or withdrawn (SPEC-335, ADR-0227; SPEC-487, ADR-0333);
    another person's are never listed. `action` is `create`, `update`, `message` or `stop`
    (SPEC-442, ADR-0286), or `ask`: a decision the Superagent leaves to its person (`person_ask`),
    its question the `prompt` and its `sandbox` the Superagent's own; or `deploy`, `rollback`,
    `promote` or `onboard` (SPEC-487 REL-001, ADR-0334), on its own sandbox too, with the
    `environment`, `release` and `part` given in `options` and onboarding's hand-over as
    its `prompt`; all but a create name their `task`, as it is now; a message's text is its
    `prompt`, an update's start arguments its `options`, exactly as they will run, and `starts_now`
    says the update starts the task now (no start option, or `supertask`).
  - `POST /api/sandboxes/{sid}/superagent/requests/{id}` `{"approve": true|false, "revision"?, "confirm"?, "value"?}` → 200
    (409 when `revision`, 0 when left out, is not the request's: the Superagent amended it since
    the card was drawn, SPEC-487; 422 when approving a `deploy`, `rollback` or `promote` whose
    `confirm` is not the project's slug, trimmed, and the request keeps waiting, ADR-0334; 422
    when approving a `secret` without a `value` the vault would store, checked as the Secrets
    page checks a pasted value, and the request keeps waiting, ADR-0336): approved,
    `{"outcome":"approved","sandbox":<slug>,"task":{…},"note"}` (the task created, changed,
    messaged — with `delivered` — or stopped in the target as `task_create`, `task_update`,
    `task_message` or `task_stop` would, for the person); declined, `{"outcome":"declined","note"}`;
    an `ask` answers `{"outcome":"approved","answer":"yes"}` or `{"outcome":"declined","answer":"no"}`.
    A browser session only (403 for every API token); 404 for another person's request or one no
    longer waiting; on approval the refusals of that tool (write access rechecked). Audited
    `superagent.cross_task` in both sandboxes (on the target with `from_sandbox`, on the source
    with `to_sandbox`; `action`, the task's `number` and the outcome: `approved`, `failed`,
    `declined`; `withdrawn` by the Superagent, `cancelled` when its client sent
    `notifications/cancelled` for the call; never the prompt or message; SPEC-442, SPEC-487).
    A usage limit Claude Code records in its conversation after it started is recorded on its
    subscription, and the Cockpit starts again on one with capacity, resuming the conversation
    stepped back over the limit with `CLAUDE_CODE_RESUME_INTERRUPTED_TURN=1` (SPEC-074). The old
    one's viewers get `{"type":"exit","status":"switched"}`, and the next call returns the new
    one. Without capacity it stays, and its viewers get a `notice`.
    409 before the repository is cloned or without a Claude
    subscription, 429 while none has capacity. There is no delete: it is never in `GET …/shells`,
    `PATCH`/`DELETE …/shells/{id}` answer 404 for it, and it does not count against the 8
    terminals. Its terminal is `WS /api/shells/{id}/terminal`; files go to
    `POST …/shells/{id}/attachments`. It ends when Claude Code exits or after 24 h without
    viewers, keeps running across a restart, and the next call resumes its conversation.
  - `GET /api/superagent/chats[?archived=1]` (signed in) → 200 `[Chat]`: the caller's
    **Superagent chats** (SPEC-708, ADR-0490), those not archived (or only the archived ones),
    pinned first, then by last opened, newest first; at most 200 (a person has at most 200 not
    archived; archived chats past the 200 opened last are kept but not listed). A `Chat` is
    `{id, title, pinned, origin_sandbox, origin_access, created_at, opened_at, archived_at,
    running}`. The first call brings the Global Superagent's earlier conversation over as the
    chat "Global Superagent". Each call also brings over, once per sandbox, the newest
    conversation of the caller's Superagent in each live sandbox they can work in (a regular
    file of at most 16 MiB, copied) as the chat "<sandbox> Superagent" with that
    `origin_sandbox`; `origin_access` is false once the caller no longer sees that sandbox. 409
    for a caller who can work in no sandbox, as below.
  - `POST /api/superagent/chats {title?}` → 201 `Chat` ("New chat" without a title; 1 to 80
    characters, no control characters, else 422; 409 past 200 chats not archived).
    `PATCH /api/superagent/chats/{id} {title?, pinned?, archived?}` → 200 `Chat`: rename, pin or
    unpin, archive (its session ends and its bearer is refused) or restore (409 past 200); 404 for
    a chat that is not the caller's.
  - `POST /api/superagent/chats/{id}/open` → 200 `Shell`: the chat's running session, or a new
    one resuming the newest conversation of its own folder (`users/<id>/superagent/chats/<chat>`,
    the Global Superagent chat `…/work`), launched as the Global Superagent below; 409 for an
    archived chat ("Restore this chat first"), 403 for a chat brought over from a sandbox the
    caller no longer sees ("You no longer have access to the sandbox this conversation began
    in"). At most three chats of a person run: a fourth ends
    the one opened least recently that is not in a turn, and with all three in a turn it is 409
    ("Three chats are working: …").
  - `POST /api/superagent` (signed in) → 200 `Shell`: the caller's chat opened last, opened as
    above, a new "New chat" when they have none (SPEC-708 CHT-008). Each chat is a **Global
    Superagent** session (SPEC-427, ADR-0271), started when none runs or when its host sandbox is no longer one the
    caller can work in (concurrent calls start one), as `claude [--resume <newest conversation>]
    --settings '{"disableAllHooks":true,"outputStyle":"Concise"}' --setting-sources ""
    --strict-mcp-config --tools "" --model claude-opus-5-5 --effort high
    [--dangerously-skip-permissions]` in the chat's folder with
    `CLAUDE_CONFIG_DIR=users/<id>/superagent/.claude` and `CLAUDE_CODE_SHELL_PREFIX`/`SHELL` naming
    a script that refuses every command, contained in a bubblewrap root of that folder; its only MCP server is Yulius with a `gs_…` bearer, served the remote MCP's tools
    (with `project`) for the caller as an operate token (120 requests a minute), without `secret_update`,
    `secret_hosts_answer`, `secret_delete`, `variables_set`, `variable_delete`, `cd_deploy`, `cd_rollback`,
    `project_import`, `onboarding_start`, `onboarding_skip`, `change_merge` and `task_merge`; every one of its tools is
    pre-allowed, on an uncontained server too. It is hosted by the oldest live sandbox the caller can work in:
    409 when there is none (read-only access everywhere), else as `POST …/cockpit` (409 without a
    Claude subscription, 429 while none has capacity). Its terminal is
    `WS /api/shells/{id}/terminal`, written by the caller alone (SPEC-430); it is never in a
    sandbox's `GET …/shells`. `task_merge` is withheld by SPEC-487 MRG-005; `instance_update` and `docker_restart` (SPEC-494: restart the sandbox's Docker front and engine now; running containers stop, volumes stay; 409 with why on a server without sandbox Docker or without a running holder) are the sandbox Superagent's only (INS-004).
  - `POST /api/superagent/attachments?name` (signed in), raw body → 201 `UploadedFile`: an image
    pasted into (or dropped on) one of the caller's running chats (SPEC-433, ADR-0277), stored
    as other attachments (streamed, the upload limit, a free safe name) in its own folder,
    `users/<id>/superagent/attachments/`, whose absolute path is the same inside its root; 422 for
    a name that is not `.png`, `.jpg`, `.jpeg`, `.gif` or `.webp` (it has no file tools), before
    the body is read; 404 while none of the caller's chats runs (also while one moves
    to another host sandbox), while a running one takes images until it ends or moves, whatever
    its person's access meanwhile (they land in the person's own folder); at most 500 files,
    those older than a week removed at the next upload.
- Notes ([SPEC-041](../.ai/specs/SPEC-041-here-we-want-auto-saved-notes-sandbox-wi.md),
  [SPEC-103](../.ai/specs/SPEC-103-add-me-after-team-that-is-for-user-and-n.md)): one notepad per
  sandbox, one for the team and one per person, saved by the web UI as people type.
  - `GET /api/sandboxes/{sid}/notes` (read), `GET /api/notes` (anyone signed in) and
    `GET /api/me/notes` (the caller's own; no route reaches another person's) →
    `Note {"scope":"sandbox|team|me","body","revision","updated_at","updated_by"}`; a notepad never
    written is `{"body":"","revision":0,"updated_at":null,"updated_by":null}`.
  - `PUT /api/sandboxes/{sid}/notes` (write), `PUT /api/notes` (anyone signed in) and
    `PUT /api/me/notes` (the caller's own) `{"body","revision"}` → `Note`: `revision` is the
    revision the edit started from; the text is stored as revision + 1. 409 `conflict` (nothing
    stored) when the stored revision differs: someone saved meanwhile, so the client loads the
    note again. 422 over 256 KiB of UTF-8.
    Every stored edit publishes `note.updated`.
  - `PUT /api/notes/presence` (anyone signed in) and `PUT /api/sandboxes/{sid}/notes/presence`
    (read) `{"revision","selection":{"anchor","head"}|null,"hello"?,"client"?,"seq"?}` → 204
    (SPEC-112): the caller's selection in UTF-16 offsets of the text at `revision`, or `null` when
    they left; `hello` asks the others to answer with theirs; `client` names the browser tab (at
    most 32 letters and digits); `seq` (an unsigned integer, default 0) grows with each update the
    tab sends, so receivers drop one older than the newest they heard from that tab (0: not
    numbered; SPEC-170, ADR-0138). Relayed as `note.presence`, stored nowhere.
    422 for unknown fields, a negative `seq` or an offset over 1 Mi, 404 without read access, 429 past 20 updates a
    second per person and notepad. There is no presence for the personal notepad.
- Backlog ([SPEC-703](../.ai/specs/SPEC-703-a-simpler-workspace-hidden-sandbox-tabs-a-sandbox.md)):
  a sandbox's things to do, written down without starting a task.
  - A playground's guests reach these routes (the guest fence lists `backlog`).
  - `GET /api/sandboxes/{sid}/backlog` (read) → `[BacklogItem {"id","text","created_by","created_at"}]`,
    oldest first; `id` is `bl_` and 16 hex digits, `created_by` the GitHub login, else the
    display name.
  - `POST /api/sandboxes/{sid}/backlog` (write) `{"text"}` → 201 `BacklogItem`: the text trimmed;
    422 when it is empty, over 2,000 characters or the body has other fields; 409 `conflict` when
    the sandbox holds 200 items. Nothing starts.
  - `DELETE /api/sandboxes/{sid}/backlog/{id}` (write) → 204; 404 for an id this sandbox does not
    have. Each stored change publishes `backlog.changed`.

## Administration, analytics, status

| Method | Path | Who | Notes |
| --- | --- | --- | --- |
| GET | `/api/admin/users` | instance admin | → `[AdminUser]` = `{id, github_login, display_name, is_instance_admin, disabled, github_linked, two_factor}` (`two_factor`: `missing`, `pending` or `on`; the superadmin is not listed) |
| POST | `/api/admin/users` | superadmin | POST `{"github_login","display_name?","is_instance_admin?"}` → 201 `AdminUser` |
| PATCH | `/api/admin/users/{id}` | superadmin | `{"disabled?","is_instance_admin?"}` → `AdminUser`; disabling revokes the person's sessions, API tokens and cached access and stops every task they own that is not resting (live, queued, chained, prepared, parked, waiting for capacity), each audited `task.stopped` with the reason `owner disabled` (ADR-0481) |
| GET | `/api/admin/accounts` | instance admin | `[Account]` |
| POST | `/api/admin/accounts` | instance admin | `{"provider":"anthropic|openai|google","label","token?","api_key?","auth_json?"}` → 201 `{"account":Account,"login_id"}` (status `pending_login`) then use the login terminal (`claude setup-token`, `codex login --device-auth` for `openai`, whose `auth.json` is sealed, or the Antigravity CLI's own Google sign-in for `google`, in a temporary home with auto-update off, whose token file is sealed, SPEC-505 AGY-008); nothing is created when the login cannot start. With `"token"`, a token `claude setup-token` printed on any computer (SPEC-502): → 201 `{"account":Account}` with status `ok` and no `login_id`; no terminal or process starts. The token is trimmed and must be `sk-ant-oat01-` followed by 20 or more of `[A-Za-z0-9_-]`, at most 512 characters; Claude's profile is asked once with it, and its 401 refuses it (403, normal for a `setup-token`, and temporary failures accept it); either refusal is 422 `invalid` and creates nothing. It is sealed like a captured token and never echoed, logged or audited: the audit is `account.created` with detail `provider=anthropic label="<label>" via=token` (the label quoted). With `api_key` (an OpenAI key for `openai`, SPEC-503, or a Gemini API key for `google`, SPEC-505) the account is `ok` at once, `login_id` is absent and the key is never returned; a key for `anthropic`, an OpenAI key that is not `sk-…`, or a Gemini key that is not 16 to 256 printable ASCII characters is 422. With `auth_json` (the text of the `auth.json` a `codex login` wrote elsewhere, `openai` only, SPEC-503 IMP-001) the account is `ok` at once with that file sealed as its credential, as a device sign-in's is; it must be a ChatGPT sign-in (`auth_mode` `chatgpt`, non-empty `tokens.id_token`, `access_token`, `refresh_token`, `account_id`), else 422 with the reason, never quoting the file. A `token` is for `anthropic` only; more than one of `token`, `api_key` and `auth_json` is 422, and so is an `api_key` or `auth_json` given empty (never taken for a request without one, which would start a sign-in). The key and the file are never returned, logged or audited: the audit `account.created` says `provider=openai label="<label>" via=api_key` or `via=auth_json` (`provider=google … via=api_key` for a Gemini key) |
| PUT | `/api/admin/accounts/{id}/token` | instance admin | `{"token"}` → `Account` with status `ok`: signs the subscription in again with a pasted token (same checks and 422s as above; nothing changes on a refusal). An `openai` (Codex) subscription is refused at once, 422 `a pasted token is only for an anthropic (Claude) account`, and a sign-in running for it goes on (SPEC-503 CDX-015); every running login of it is cancelled and waited for (at most 15 s in all) first, and 409 when one has not ended by then or one started meanwhile (nothing changes); its last error and the email read from Claude are cleared and the email read again (an email an administrator typed stays, SPEC-463), and the model limits Claude reported to the previous sign-in are dropped (SPEC-464), as for a sign-in in the terminal. Audited `account.token_replaced` (no detail); 404 for an unknown subscription. On both routes a body of another shape, an unknown field included (a mistyped `token` would otherwise start a terminal sign-in), is 422 `invalid` with a fixed sentence that never quotes the body (SPEC-502) |
| PATCH | `/api/admin/accounts/{id}` | instance admin | `{"label"?, "email"?}` → `Account`, at least one of the two: `label` (trimmed, 1–80 printable chars) renames the subscription (SPEC-244); `email` (a string, trimmed: one `@` with text on both sides, no whitespace or control characters, at most 254 characters) is the email an administrator types for it, and `""` removes that email (SPEC-463, ADR-0300). Both are checked before either is written, and a request with neither (`null` counts as not given) is `invalid` (422). The Subscriptions page edits both in place. Audited `account.updated` with the new name and `email=set` or `email=removed`, never the address. The pool has no priority, order or on/off switch (F 2026-10-10): any other field is `invalid` (422) |
| PUT | `/api/admin/accounts/{id}/billing` | instance admin | `{"anchor": "YYYY-MM-DD", "period": "month"\|"year"}` → `Account`: when the subscription charges its card (SPEC-651, ADR-0478). `anchor` is the date of one charge, the last or the next (a real calendar date in exactly that form, years 2000–2100); the cycle runs both ways from it. Replaces a cycle already set. Any other shape, field or value is 422 `invalid`, nothing written. Audited `account.billing_set` with `anchor=… period=…`; 404 for an unknown subscription. Kept across sign-ins, token pastes, imports and renames; removed with the subscription |
| DELETE | `/api/admin/accounts/{id}/billing` | instance admin | → `Account` with `billing: null`, also when none was set; audited `account.billing_removed` with what was removed (`was anchor=… period=…` or `none was set`) |
| DELETE | `/api/admin/accounts/{id}` | instance admin | → 204, also while tasks use it (SPEC-447 MOV-003): it is deleted first, so nothing chooses it again; Done tasks' idle sessions on it are closed (`closed`, as archiving does, SPEC-057) and every other task with a run on it moves to another subscription in the same session or waits for one (its terminal says so; with nothing usable left it is under Needs you), so every run on it ends (a launch that chose it just before chooses again). It answers once the Done sessions are closed; the moves go on after the answer, each waiting for a start or switch under way. A task its person paused, or whose move is refused, is stopped instead, saying why. Cancels its running login |
| POST | `/api/admin/accounts/{id}/relogin` | instance admin | → `{"account":Account,"login_id"}`; replaces a running login of the account |
| POST | `/api/admin/accounts/{id}/import` | instance admin | `{"auth_json"}` → `{"account":Account}` (no `login_id`): an `openai` account signs in again from an imported `auth.json` (SPEC-503 IMP-001): its credential is replaced at once, the account is `ok`, every sign-in running for it is cancelled and none of them stores its file; audited `account.imported` without the content. 422 for a Claude account or a file that is not a ChatGPT sign-in (as above), 404 for an unknown account; a body of another shape, an unknown field included, is 422 `invalid` with a fixed sentence that never quotes the file |
| WS | `/api/admin/accounts/login/{login_id}/terminal` | instance admin | login terminal (below) |
| POST | `/api/admin/accounts/login/{login_id}/cancel` | instance admin | → `{"status":"cancelled|ok|error|running"}`: stops a running login and waits (at most 15 s) for its end. Its process is stopped and its temporary directory removed; the account keeps its state (`cancelled`), unless the output already held a complete token, which is sealed (`ok`). `running` when it had not ended within the wait. Audited `account.login_cancelled`. Once ended, nothing changes and the answer is how it ended; 404 for an unknown or expired login (SPEC-243) |
| POST | `/api/admin/accounts/{id}/usage` | instance admin | → `AccountView`: the Subscriptions page's Refresh (SPEC-473, ADR-0307). It asks Claude for the account's usage windows (`/api/oauth/usage`, else the rate-limit headers of a one-token request on the cheapest model) and stores them; at or above 98 % in a window its tasks move to the best other subscription at their next turn boundary (ADR-17). Then it asks Claude about each usage limit stored for the account and in effect, one request of one output token with the model that limit binds: a model of each family whose own weekly window is used up (`weekly_fable`, `weekly_opus`, `weekly_sonnet`), and the default model for a limit of the whole subscription (`limit_reached`). A model that runs ends its limit, and a task that waits for it goes on; a refusal that names a reset gives it to a limit stored without one; nothing is asked when no limit is stored. The usage endpoint needs the OAuth scope `user:profile`, which a `claude setup-token` sign-in does not have: a reading Claude does not share is not an error — the answer is the account with its windows as they were and `usage_read: false` (its usage comes from its running sessions, `StatusLine` below), an earlier `usage: …` note is cleared and the background round asks again a day later; the limits are asked about all the same. `usage_read` is only in this answer and says whether Claude gave a usage reading this time: by the reading itself, or with an answer about a limit that carried the 5-hour and the weekly window. A window the reading itself carried (`weekly_opus`, `weekly_sonnet` from the usage endpoint) is not asked about: the reading is Claude's word on it. A reading or an answer that comes back after the subscription was signed in again is not stored, nor is a note about it; the refresh then answers 502 "This subscription was signed in again while its usage was read; refresh it once more.". 502 with one plain sentence when Claude refuses the sign-in (401), a request fails for now, Claude throttles the reading (the limits are still asked about first), a question about a limit gets no answer ("Claude did not answer when asked whether the limit still holds; the limit stays as it was.") or the call passes its deadline of 25 s ("Claude took too long to answer; what it had answered by then is stored."); except for a throttle the sentence is also kept as `last_error`, prefixed `usage: `. What was stored about a limit stays in each of those cases. A Codex subscription (`openai`, SPEC-503) is read from `chatgpt.com/backend-api/wham/usage` (an API-key one has no windows: `usage_read: false`, no note) and nothing is asked about its limits: Codex reports none of one model, and its reading says whether the subscription's limit is reached. `AccountView` also carries `tokens_24h` / `tokens_7d` = `{"runs","tasks","input|null","output|null","cache_read|null","cache_write|null","cost_usd|null"}` observed by Yulius (ROT-009; runs started in the window; `cost_usd` is their estimate at standard Claude and GPT-6 API prices, SPEC-110 and SPEC-602) The server also reads every signed-in account in the background (a round every 2 min; a subscription whose usage was read in the last 90 s is skipped, and one the round read is asked again after 5 min; on HTTP 429 it waits for `Retry-After`, else 30 min) and keeps the last known windows on failure; the round asks about no limit (ADR-0307); a limit the CLI reports fills its window at 100 % until the reset (ROT-009). |
| GET | `/api/capacity` | signed in | → `CapacityView`: the subscription pool, burn rate, forecast and recommendation (ROT-013, formula in SPEC-002 ADR-17 §2.4). `available` counts the subscriptions a task of the default model can be placed on now, and each account's `available` says the same; `fallback_model` (`"claude-opus-5-5"` or `null`) is set while no subscription can run Fable 5.2 and one can run its fallback: a task set to a Fable model is then placed with the fallback (SPEC-482). The default model, Opus 5.5, has no fallback, so for a Claude subscription `available` is for it alone (ADR-0340). A Codex subscription (SPEC-503 CDX-014) counts in `available` when it can take a task by its own windows, and each account names its `provider`; with nothing available, `resumes_at` is the earlier of the first reset that frees a Claude subscription for the default model and the first that frees a Codex one. `sessions {working, limit, idle, parked, queued, park_after_ms}` (SPEC-512 PRK-008): live sessions the limit counts, the limit, live sessions of Done tasks it does not count, parked tasks (no process), queued tasks, and the grace period before an idle session parks (0: off) |
| POST | `/api/github/webhook` | GitHub App HMAC-SHA256 over raw body | A signed `pull_request.opened` for this installation triggers exact-head CI. 202 acknowledged, 204 ignored event, 401 invalid signature, 408 body-read timeout, 422 malformed PR event, 429 busy. Up to 16 deliveries can be in flight. The public body limit is 1 MiB and the body-read deadline is three seconds. |
| GET | `/api/admin/github` | superadmin | `{"configured","app_slug","owner_login","install_url|null","installed"}` |
| POST | `/api/admin/github/manifest` | superadmin | `{"owner_login","owner_kind":"org|user"}` → `{"post_url","manifest"}` (browser posts the manifest form to GitHub; `post_url` carries a one-time `state`, 30 min); 409 when an App is configured; 422 for a non-https public URL |
| GET | `/api/admin/github/manifest/callback?code&state` | superadmin | converts the code, stores the sealed App credentials and owner, 303 to the App's installation page; failures 303 to `/admin/github?error=…` |
| GET | `/api/admin/instance/address` | superadmin | → `InstanceAddress` `{"public_url", "github": GitHubCallback\|null, "moved": {"from\|null", "to\|null", "at", "queued", "left", "failed"}\|null}` (SPEC-466): `github` is whether GitHub accepts the instance's sign-in callback, `null` without a GitHub App: `{"state": "registered\|missing\|unknown", "reason\|null", "callback_url", "homepage_url", "settings_url", "checked_at\|null"}` (`reason`: why the answer is unknown; `settings_url`: the App's settings page, `https://github.com/organizations/<owner>/settings/apps/<slug>` or `https://github.com/settings/apps/<slug>`). `moved` is what the first start after `yulius instance migrate` recorded (`moved.json`): the old and new URL, when, and the tasks put back in the queue, left stopped and not queued. Reading an answer that is not "registered" and due makes the server ask GitHub again in the background: 30 s after the last answer, and once eleven answers in a row said the same twice as long with each further one, up to 4 minutes; a demand (`…/check`, `/internal/github-callback`) or a changed answer makes it 30 s again. A GitHub sign-in that completes makes the answer `registered` without a question: GitHub exchanged a code for the callback |
| POST | `/api/admin/instance/address/check` | superadmin | asks GitHub now → `InstanceAddress` |
| GET | `/api/admin/instance/migration` | superadmin | → `MigrationView` (SPEC-470): a move to another host asked from Settings → Instance, computed from the root move helper's files on every read and stored nowhere. `{"public_url", "helper_installed", "update_running", "request": {"id", "action", "state": "requested"\|"unanswered", "requested_at"}\|null, "run": MigrationRun\|null, "move": MigrationMove\|null, "arrived": {"id", "target", "from"\|null, "to"\|null, "finished_at", "lines"}\|null, "can": {"plan", "move", "abort"}}`. `helper_installed`: systemd says the helper's path unit waits (asked at most every 10 s). `request`: written and not taken by the helper yet (`unanswered` after 20 s; from 5 s on a read writes the same request again, because a change of the file that comes while the helper ends another run starts nothing; a request the helper took, or one older than 15 minutes, is removed; no copy of the data directory takes it along). `MigrationRun` = the helper's report: `{"id", "action": "plan"\|"move"\|"abort", "target"\|null, "ssh_port"\|null, "public_url"\|null, "data_disks", "max_downtime"|null, "state": "running"\|"ended"\|"refused"\|"lost", "exit_code"\|null, "error"\|null, "started_at", "updated_at", "ended_at"\|null}` (`running` also while the heartbeat is more than 60 s old and systemd says the helper's service still runs, or cannot say: a move is in flight and no update or restart starts; `lost`: running, its heartbeat more than 60 s old, and systemd says the helper's service ended (SPEC-483 MOV-001); `exit_code`: the command's, 0 nothing failed, 1 a step failed, 2 refused before anything changed, `null` when a signal ended it; `error`: why the helper refused, or the command's last words when it ended before its checklist). `MigrationMove` = the command's status: `{"id", "target", "phase": "Plan"\|"Prepare"\|"Copy"\|"Cutover"\|"Finish"\|"Abort"\|"done"\|"aborted", "lines": [{"name", "outcome": "ok"\|"changed"\|"manual"\|"failed", "detail"}], "public_key"\|null, "new_url"\|null, "updated_at", "by_command", "earlier"}` (`public_key`: the one-time key's public line while a person has to add it to root's `authorized_keys` on the new host; `by_command`: written after the helper's last run ended, that is by `yulius instance migrate` run on the host; `earlier`: neither the command line's nor the helper's last run's own. A run's own checklist is the one that names its request (the helper passes the request's id to the command, which writes it into its status); any other one that was not written after that run ended is `earlier`: the move that is recorded, or the last one when its phase is `done` or `aborted`, never what that run found. While a run has written no checklist of its own, an earlier one is not shown: `move` is `null`). `arrived`: the finished checklist of the move that brought the instance to this host. `can`: what a `POST` would accept now |
| POST | `/api/admin/instance/migration` | superadmin | `{"action": "plan"\|"move"\|"abort", "target", "ssh_port" (22), "public_url"\|null, "data_disks": […], "max_downtime"|null, "confirm"}` → 202 `MigrationView`: writes the request for the root helper (`<data>/migrate/request.json`), which runs `yulius instance migrate --no-sign-in`: its plan, the move (`--yes`) or `--abort`, reaching the new host with the move's one-time key alone, never as root signs in. 422 for a value outside the rules (`target` is `root@host` or `host` as ssh takes it, `ssh_port` 1–65535, `public_url` `https://host` with nothing after it, at most two different `data_disks` under `/dev/`, optional `max_downtime` in whole minutes of at least 1; an abort names none of them) and for a `move` whose `confirm` is not the target's host; 409 without the helper, while an update or restart runs, while a request waits or a run is in flight (an `abort` may arrive during a plan or a move: it stops it), for a `move` unless the helper's last run was a plan of the same values that ended without a failed line and without a key to add at most an hour ago (or a move of the same values that stopped: it is continued), and for an `abort` with nothing recorded. Audited `migration.planned`, `migration.started`, `migration.aborted` (the actor, the host, the request's id and values) before the request is written, and `migration.unwritten` when it then cannot be. Asks are taken one at a time. While a request waits or a run is in flight, `POST /api/admin/update` and `/api/admin/restart` answer 409 |
| GET | `/api/analytics/summary?sandbox&from&to` | read | → `AnalyticsSummary` |
| GET | `/api/analytics/reviews?sandbox&from&to` | read | → `{"range","pull_requests","first_rounds_requesting_changes","first_rounds_without_report","median_rounds":2.0\|null,"rounds_by_model":[{"model","rounds"}],"no_fable_rounds","re_reviews_after_changes","re_reviews_asking_again","rounds_after_approval","rounds_after_approval_asking"}`: the independent review of the pull requests of the visible sandboxes (or `sandbox`) merged in `[from, to]` (UTC days; SPEC-493 REV-006). A pull request's first round asked for changes when its (last) report said so; it had no report when every reviewer of it was cut off; the rounds of a pull request are its highest round number; a round's model is the one that answered, else the one asked for; a pull request is its merge (a playground's merges have no number). A round's verdict is the verdict of its report that ended last (none when that report has none, as for round 1); `re_reviews_after_changes` counts the rounds with a verdict whose previous round asked for changes (`re_reviews_asking_again` those that asked again), `rounds_after_approval` those whose previous round approved (`rounds_after_approval_asking` those that asked for changes; the rest re-approved an approved change; SPEC-506 FST-007). At most the 20,000 rounds of the newest merges are read. 422 for `from` after `to`, 404 for a sandbox the caller cannot see |
| GET | `/api/analytics/merge-queue?sandbox&from&to` | read | → `{"range","days":[{"day","formed","merged","dissolved":{"<why>":n}}],"formed","merged","dissolved","dissolved_by":{"member_left"\|"member_failed"\|"bisected"\|"base_moved"\|"errored"\|"too_long"\|"gate_red":n},"dissolved_recent":[{"at","sandbox","why","reason"}],"merges","median_arm_to_merge_minutes":31.5\|null,"ci_minutes":{"passed","failed","failed_outside","cancelled","rerun","outside_share"\|null},"ci_minutes_by_day":[{"day","minutes"}],"config_blocked_minutes"}`: the merge queue of the visible sandboxes (or `sandbox`) in `[from, to]` (UTC days; SPEC-493 MQC-005), read from the audit log (`delivery.train.formed`, `.merged`, `.dissolved` with its `(why: …)`; an older dissolve without one counts as `errored`); `dissolved_recent` lists the last ten dissolved in the range, newest first, with the reason as recorded (SPEC-497 MQW-004). The minutes run from a pull request's last armed merge to its merge. `ci_minutes` are the run minutes of the ended runs started in the range by how they ended (`failed_outside`: every failed or errored job failed only for the infrastructure; SPEC-497 OFC-003, ADR-0354), `rerun` the job minutes infrastructure failures threw away, and `outside_share` (failed outside + cancelled) / all. At most 20,000 entries a sandbox are read. 422 for `from` after `to`, 404 for a sandbox the caller cannot see. `config_blocked_minutes` are the minutes in the range in which a sandbox's CI ran nothing because of its configuration (an invalid `yulius.toml` with no valid one before it), from the audit's `ci.config_blocked` and `ci.config_unblocked` (SPEC-504 CFG-004) |
| GET | `/api/analytics/ci-load?from&to` | signed in | → `{"range","hours":[{"hour","minutes","wait_job_minutes","busy_percent"\|null,"held_cpus","measured_cpus"\|null}],"wait_job_minutes","peak_wait_job_minutes","busy_percent"\|null}`: the host's load from CI per UTC hour in `[from, to]` (SPEC-497, ADR-0354), from the reading kept once a minute for 30 days: job-minutes CI jobs waited to start, the host's CPUs busy, the CPUs running jobs reserved and measured. The instance's figures, no project's. 422 for `from` after `to` |
| GET | `/api/analytics/docker?sandbox&from&to` | read | → `{"range","weeks":[{"week","restarts","gave_way","needs_you","ci_containers","ci_networks","ci_swept"}],"restarts","gave_way","needs_you","ci_containers","ci_networks","ci_swept"}`: what the visible sandboxes' (or `sandbox`'s) Docker fronts needed in `[from, to]` (UTC days; SPEC-494 DFJ-013), and the containers and networks CI jobs left that Yulius removed, `ci_swept` of them found by the upkeep's sweep rather than at the job's end (SPEC-504 CLB-006), read from the audit log (`sandbox.docker.restarted`, `sandbox.docker.gave_way` with how many, `sandbox.docker.ci_leftovers` with `<containers> <networks> <job-end|sweep>`, `task.needs_you.docker`); a week is named by its Monday. At most 20,000 entries a sandbox are read. 422 for `from` after `to`, 404 for a sandbox the caller cannot see |
| GET | `/api/analytics/tasks?format=json|csv&sandbox&from&to` | read | → `[TaskRow]` or CSV |
| GET | `/api/status` | signed in | → `Status`, including `github_reset_at_ms` during a GitHub App rate limit |
| GET | `/api/status/github-reset` | signed in | Active GitHub App reset in Unix milliseconds or `null`. Task lists read this local observation. |
| GET | `/api/disk` | signed in | → `{"level":"ok|low|critical","used"|null,"total"|null}`: how full the server's data disk is (low from 85 %, critical from 95 %), for the warning every page shows (SPEC-276) |
| GET | `/api/connections` | signed in | → `{"troubles":[{"id","limit":"share|relay|proxy|docker","sandbox_id"|null,"sandbox_name"|null,"since_ms","held","max","refused","holders":[…]}]}`, oldest first: the open connection troubles of the sandboxes the person can view and of the egress proxy itself (SPEC-361, ADR-0246); `docker` is a sandbox's full or refusing Docker front, without holders (SPEC-494, ADR-0344) |
| GET | `/api/update` | signed in | → `UpdateView` (below): the build and a running update's `phase` for everyone; the offered update, the last check, whether the helper is installed and the current or last run for the superadmin (OPS-006..OPS-009, SPEC-002 ADR-18) |
| POST | `/api/admin/update/check` | superadmin | reads `main` now (a check younger than 30 s is reused, also one that ended while this one waited for it) → `UpdateView` |
| POST | `/api/admin/update` | superadmin | `{"commit","confirm":true}` → 202 `UpdateView`: installs exactly that commit, which must be the offered head of `main`; 422 without `confirm` or for a malformed commit, 409 without an installed helper, while an update runs, for any other commit, or where the server's unit would not start again while sessions run ("… would not start again: …; nothing was stopped", SPEC-458: nothing is built and no task pauses) |
| POST | `/api/admin/update/cancel` | superadmin | while building or pausing tasks: the build stops (ADR-0283), nothing is installed, paused tasks go on → `UpdateView`; 409 otherwise |
| POST | `/api/admin/update/proceed` | superadmin | while pausing tasks: proceed past the task and planned-install CI waits once running deploys finish → `UpdateView`; 409 otherwise |
| POST | `/api/admin/restart` | superadmin | `{"confirm":true}` → 202 `UpdateView`: restarts the server with the build it runs, as an update without building or installing: tasks pause (frozen), the helper's `restart` stops, starts and checks that build, tasks resume; its run has `"restart": true`; 422 without `confirm`, 409 without an installed helper or a known build, while a run is open (SPEC-432), or where the server's unit would not start again while sessions run (SPEC-458, as for an update) |
| GET | `/api/admin/limits` | superadmin | → `LimitsView` `{"host": {"cpus", "memory_bytes", "disk_bytes"}, "limits": [LimitView]}` (SPEC-459): the six resource limits (`max_sessions`, `ci_max_jobs`, `ci_lanes`, `sandbox_memory_gb`, `sandbox_disk_gb`, `cd_run_disk_gb`). `LimitView` = `{"key", "label", "env", "suffix": ""\|"GiB"\|"GB", "value", "source": "default"\|"unit"\|"settings", "host_sized", "formula", "unit_value"\|null, "setting": {"value"\|null, "set_by", "set_at"}\|null, "configured_on": host\|null, "stale", "min", "max", "live", "restart_needed"}`: `stale` = the pinned number in force was configured on a host of another size and is not what this one would get; `setting.value: null` = host-sized saved here, overruling the unit. 409 before the server loaded its limits |
| PUT | `/api/admin/limits/{key}` | superadmin | `{"value": n}` pins the limit (it wins over the unit's `YULIUS_*` variable); `{"value": null}` makes it host-sized whatever the unit says → `LimitsView`. In force at once (sessions: queued tasks start; CI jobs: running ones finish), the sandbox memory at the next restart (`restart_needed`). 422 outside `min`…`max` (the message names the range; sandbox memory at most the host's) and for a body without `value` or with anything but a whole number or `null`, 404 for an unknown key. Audited `limits.set`. Every change answers 409 when the saved limits could not be read at this start, or were no limits document (nothing is written over them; see operations.md, "Resource limits") |
| DELETE | `/api/admin/limits/{key}` | superadmin | forgets the setting: the unit's value is in force again, else the host-sized one → `LimitsView`. Audited `limits.removed` |
| POST | `/api/admin/limits/adapt` | superadmin | host-sized for every `stale` limit (as `PUT … {"value": null}` for each) → `LimitsView`. Audited `limits.adapted` |
| POST | `/api/admin/limits/keep` | superadmin | keeps every `stale` limit's number and records it for this host → `LimitsView`. Audited `limits.kept` |
| GET | `/api/admin/jev` | superadmin | → `JevKeyView` (never the key) |
| PUT | `/api/admin/jev` | superadmin | `{"key"}` (8–4096 printable characters, no spaces; 422 otherwise) → `JevKeyView`: sealed with the master key, used by task intake at once (ADM-002) |
| DELETE | `/api/admin/jev` | superadmin | removes the saved key (the `YULIUS_JEV_API_KEY_FILE` key is used again, if any) → `JevKeyView` |
| POST | `/api/admin/jev/adopt` | superadmin | saves the key of `YULIUS_JEV_API_KEY_FILE` in settings → `JevKeyView`; 409 without a usable file |
| POST | `/api/admin/jev/test` | superadmin | one small Jev request with the key in use → `{"ok","result":"ok|refused|unreachable|timeout|invalid|none","message","latency_ms|null"}` |
| GET | `/api/admin/vidoc` | superadmin | → `VidocKeyView` (never the key; SPEC-195 VDK-002) |
| PUT | `/api/admin/vidoc` | superadmin | `{"key"}` (8–4096 printable characters, no spaces; 422 otherwise) → `VidocKeyView`: sealed, audited `vidoc.key_set`, used at once as the virtual agent secret `VIDOC_API_KEY` toward `model.vidocsecurity.com` |
| DELETE | `/api/admin/vidoc` | superadmin | removes the saved key (the `YULIUS_VIDOC_API_KEY_FILE` key is used again, if any), audited `vidoc.key_removed` → `VidocKeyView` |
| PUT | `/api/admin/vidoc/enabled` | superadmin | `{"enabled": bool}` → `VidocKeyView` (`enabled`, `disabled_at`, `disabled_by`): `false` switches Vidoc off for every project of the instance, keeping the key (runs and CI jobs get `YULIUS_VIDOC=off`, no instance key, no built-in `security` job), `true` on again; at once, stored, audited `vidoc.disabled` / `vidoc.enabled` (SPEC-356) |
| POST | `/api/admin/vidoc/adopt` | superadmin | saves the key of `YULIUS_VIDOC_API_KEY_FILE` in settings → `VidocKeyView`; 409 without a usable file |
| POST | `/api/admin/vidoc/test` | superadmin | one `GET /v1/models` with the key in use → `{"ok","result":"ok|refused|unreachable|timeout|invalid|none","message","latency_ms|null"}` (`invalid`: no `vidoc-1` in the answer) |
| GET | `/api/admin/telegram` | instance admin | → `TelegramBotView` `{"configured","bot_username|null","set_at|null","set_by|null","state":"off|starting|polling|retrying","last_error":"refused|unreachable|conflict|invalid"|null,"linked"}`, never the token (SPEC-498 TGC-001) |
| PUT | `/api/admin/telegram` | instance admin | `{"token"}` → `TelegramBotView`: checked with Telegram's `getMe` (422 for a token that is not one or that Telegram refuses, 502 when Telegram cannot be reached; nothing saved then), sealed with the master key, polled at once, audited `telegram.bot_set` (`@bot (unlinked N)`); another bot's token unlinks every chat (TGC-002) |
| DELETE | `/api/admin/telegram` | instance admin | stops polling and sending at once and unlinks every chat → `TelegramBotView`; audited `telegram.bot_removed` |
| GET | `/api/admin/handoffs` | instance admin | → `{"mode":"off|ask|automatic","max_depth","per_day"}`, `{"mode":"off","max_depth":3,"per_day":20}` until set (SPEC-512 HOF-001) |
| PUT | `/api/admin/handoffs` | instance admin | the same body → the saved setting; 422 for another mode, a depth out of 1 to 5 or a daily bound out of 1 to 100; audited `instance.handoffs.set`. While not `off`, task agents are served `sandbox_handoff` `{sandbox, title, prompt, harness?, model?, effort?, mode?}` (HOF-003): refused, audited `task.handoff` `refused: …`, for a prompt over 64 KiB, invisible characters, an agent secret of the source sandbox (named; the stored refusal keeps the text redacted), a disabled owner, an automation's task, the task's own sandbox, a sandbox its owner cannot work in ("no sandbox X found"), one that opted out, a chain deeper than `max_depth`, a sandbox already in the chain, more than `per_day` of the owner's in 24 hours, or the tools' hourly bound; else `{"state":"requested","id"}` (ask) or `{"state":"created","task_number","link"}` (automatic, origin `handoff`). A created task's end (Done, ended or merged) is told to the source task by Yulius |
| GET | `/api/admin/digest` | instance admin | → `{"enabled","at":"HH:MM","park_idle_hours|null"}`, `{"enabled":false,"at":"18:00","park_idle_hours":null}` until set (SPEC-512 DIG-001) |
| PUT | `/api/admin/digest` | instance admin | the same body → the saved setting (`at` normalized to `HH:MM`); 422 for a time that is not `HH:MM` (UTC) or a threshold out of 1 to 720; audited `instance.digest.set`; the first digest is the next `at`, once a day after it, never twice (DIG-002); with a threshold the run first parks running tasks quiet that long whose agent waits for its turn and asks nobody (DIG-003) |
| GET | `/api/admin/leftovers` | superadmin | → `LeftoversView` `{"items":[{"id","kind","path","bytes|null","sandbox|null","task|null","reason","auto","deletable"}],"scanned_at|null","total_bytes","safe_bytes","disk_used|null","disk_total|null","data_dir","job|null","next_auto_at|null","last_auto|null","kept":[{"id","slug","removed_at|null","bytes|null","purge_requested"}]}` (`last_auto`: the last automatic round since the start; `kept`: removed sandboxes whose files stay, SPEC-276): what is kept and what can go (SPEC-215, [operations](operations.md#leftovers-what-is-kept-what-is-cleaned-and-when)) |
| POST | `/api/admin/leftovers/scan` | superadmin | rescans in the background → `LeftoversView`; 409 while a scan or deletion runs |
| POST | `/api/admin/leftovers/delete` | superadmin | `{"ids":[…]}` or `{"all_safe":true}` → `LeftoversView`, deleting in the background (`job`); 409 while a scan or deletion runs, 422 for unknown ids or nothing to delete |
| GET | `/api/admin/claude-code` | superadmin | → `ClaudeCodeView` `{"managed","unmanaged","channel","channel_source":"settings|config","config_channel","channel_set_by","channel_set_at","version","source":"yulius|host","host_version","latest","stable","checked_at","checking","result":"installed|up_to_date|refused|failed|null","result_text","default_model","models_read","models_unread","unknown_models":[…],"problem","fix","refused":[{"version","missing":[…]}],"behind":[{"sandbox","number","title","version"}],"moves_stopped"}`: the Claude Code isolated sandboxes run, npm's `latest` and `stable` at the last check and what it did, the offered models that version does not know (`problem` and `fix` while the default model is among them), the releases refused for it, and the running tasks still on an older version (SPEC-461); `moves_stopped` is the sentence why running tasks are no longer moved to that version (a session could not continue on it), else null (while it is set, a task of `behind` gets that version at its next start only); `models_unread` is the sentence the card shows when Yulius keeps Claude Code current and the binary in use could not be read for its models, else null (SPEC-468); `managed: false` with `unmanaged` saying why where Yulius keeps nothing current |
| POST | `/api/admin/claude-code/check` | superadmin | → 202 `ClaudeCodeView` with `checking: true`: starts a check of npm now (a check that runs is the check); 409 where sandboxes are not isolated |
| PUT | `/api/admin/claude-code/channel` | superadmin | `{"channel": "latest"\|"stable"\|"off"\|null}` → `ClaudeCodeView`: follows the channel from now on, stored (it wins over `YULIUS_CLAUDE_UPDATES`; `null` follows the server's configuration again; the field must be present), applied without a restart (the next run binds as it says, a check runs at once), audited `claude_code.channel`; 422 for another channel, 409 where sandboxes are not isolated |
| GET | `/api/admin/sandbox-docker` | superadmin | → `SandboxDockerView` `{"ok","detail","isolated","base","host_dockerd","rebuild","own_engines","own_engine_fix","host_check","smoke"}`: whether sandboxes get Docker (SPEC-203) |
| POST | `/api/admin/sandbox-docker/smoke` | superadmin | → 202 `SandboxDockerView`: starts the Docker smoke test; 409 while one runs or when sandboxes are not isolated |

```json
AdminUser = {"id","github_login","display_name","is_instance_admin","disabled",
             "github_linked"}
Account = {"id","provider","label",
  "status":"pending_login|ok|relogin|error|limited",
  "usage":{"primary":{"used_percent":42.0,"resets_at":"…","window_minutes":300}|null,
           "secondary":{…}|null,"weekly_opus":{…}|null,"weekly_sonnet":{…}|null,
           "weekly_fable":{…}|null,
           "limit_reached":false,"limit_resets_at":"…|null",
           "observed_at":"…|null"},
  "last_error":"…|null","in_use_by":0,
  "email":"…|null","email_typed":false,"plan":"Pro|Max 5x|Max 20x|…|null",
  "billing":{"anchor":"2026-11-24","period":"month|year","next_charge_on":"2026-12-24"}|null}
```

`billing` says when the subscription charges its card (SPEC-651, ADR-0478): the charge date an
administrator gave (`PUT …/billing` above), how often it repeats, and the first charge on or after
today (UTC): the anchor's day, or the month's last day in a month without it (a yearly 29 Feb
falls on 28 Feb in other years). `null` until one is given: no provider tells Yulius its billing
date. Every `Account` the server answers or publishes (`account.updated`) carries it.

`primary` is the 5-hour window, `secondary` the weekly one, `weekly_opus` / `weekly_sonnet` the
per-model weekly caps when the plan has them. `weekly_fable` is the weekly allowance of usage
credits the Fable models run on: no reading shows it, so it is `null` until Claude reports it used
up, then at 100 until its `resets_at` (SPEC-464). Its `resets_at` is `null` when Claude did not
say when it ends, or named a time further ahead than a window lasts: the background round's next
reading of the subscription ends it then, and a refresh (`POST …/usage`) asks Claude about it
instead. `status` is `limited` while the default model cannot run on the
subscription: a limit Claude reported is in effect, or a window that binds that model is at 100.
It is written when the usage is, and a window resets between two readings: a client that shows
the state works it out from the windows and their `resets_at` at that moment, as the web UI
does (`assets/usage.js`, SPEC-473). `observed_at` is when the 5-hour and weekly windows were
last read: by the provider, or by a session whose reading carried both. A limit Claude reports
and a session's reading of one window change the usage without moving it.
`limit_reached` is a limit Claude reported for the whole subscription, which binds every model
until `limit_resets_at` (`null` when Claude did not say when). A task of another model can still
be moved to a subscription that is `limited` only by the default model's own window
(`POST /api/tasks/{tid}/switch` goes by what binds the task's own model). Unknown usage is
`null`, never zero. Credentials are never returned. `email` is the email of the Claude account
behind the subscription (SPEC-244, ADR-0185). After a sign-in stores a credential, Yulius reads
it from Claude's profile
(`GET /api/oauth/profile`, `account.email`) with that credential. The background usage round
reads it once for subscriptions signed in before. It is `null` until Claude gives one: Claude may
refuse the profile to a `setup-token` sign-in, and the page then reads "email unknown" until the
next sign-in. A new sign-in drops the previous email. An administrator can type the email
instead (`PATCH` above; SPEC-463, ADR-0300): `email_typed` is then `true`, a new sign-in keeps
it and Claude's answer never replaces it. Removing it makes the background round ask Claude
again. A typed email is not verified, so nothing presents it as Claude's word: the toast after a
sign-in names only an email Claude gave. Emails are for administrators (UI-022).
`StatusAccount.email`, `CapacityAccount.email`, `TaskDetail.account_email`,
`attempts[].account_email` and `tokens_by_account[].account_email` are present only for an
instance administrator or the superadmin, and only when known. A task summary (lists, events)
never carries one. `plan` (the subscription tier) is planned for UI-022: the server does not
report it yet. A task's overview names each session's subscription by its label, with the email
for administrators (`TaskDetail.attempts[].account_label`, `account_email`).
`in_use_by` counts the live tasks on the subscription except Done ones by the session limit's
rule (SES-101: goal achieved, or plan complete with the change merged; SPEC-057): a Done task
keeps its idle session but no longer holds the subscription.

**Login terminal.** Each login runs Claude Code's own sign-in (`claude setup-token`), Codex's
(`codex login --device-auth`) or the Antigravity CLI's Google sign-in, with a temporary config
directory or home, in a server-owned PTY 1000 columns wide (the process host's limit) so
tokens and URLs never wrap (the Google sign-in link is 704 characters). It uses the terminal
protocol above: `resize` and `take_control` only re-send `state` (the size is fixed), `input`
is forwarded while the login runs. `state.status` is `running`, then `ok|error|cancelled`
(an Antigravity login says `signed_in` while it runs on after its token file, below); the
`exit` frame carries the same status, the CLI's exit code and, for `error`, why the sign-in failed (`cause`). Output is masked before it reaches any viewer (Claude tokens
become `sk-ant-oat01-[REDACTED]`). On exit the credential (the Claude token from the output) is sealed
into the account (`ok`, `account.updated`), and the temporary directory
is overwritten and removed. A first login that ends without a credential sets `error` with a
message; an account that still holds a working credential keeps its status and records
`re-login failed: …`; one that needs a new sign-in (`relogin`) stays so with the reason it had
(the failed login's own reason is in its `exit` frame). Bounds: one login per account, 8 at once (`capacity`), 16 viewers per
login, 15-minute timeout (the process is stopped), finished logins stay viewable for 10 minutes.
Once the output holds a complete token, the CLI gets 5 seconds to exit by itself
(`claude setup-token` does after 500 ms); one still running then is stopped and the token sealed,
so the login ends `ok` (SPEC-243). The Antigravity CLI's setup goes on after it wrote its token
file (its data-use choice and more), so that login is not stopped then: `state.status` becomes
`signed_in` (input still forwarded), and the token file is sealed when the login ends, by a cancel
(which then answers `ok`), the CLI's exit or the timeout (SPEC-515). The web UI closes the login
dialog on `ok`, offers Done on `signed_in` (a cancel), and cancels a login that is still running
when its dialog is closed. A terminal for an unknown or expired login
is refused in band: an `error` frame `not_found`, then close code 4003, which the browser does not
retry (non-administrators and other origins are still refused at the handshake). An open login
terminal is re-checked every `viewer_recheck_ms` (60 s) beside the stream: a signed-out, expired or
revoked session, a revoked API token, a disabled user or a person no longer an instance
administrator closes it with 4003 (SPEC-295, #759).

**Analytics.** `sandbox` is optional (default: every sandbox the caller can see; an invisible
one is `not_found`); `from`/`to` are inclusive UTC days `YYYY-MM-DD` that select tasks by
creation time; every figure describes that cohort (at most 50 000 newest tasks, `truncated`).
Token figures sum known values only and count runs without usage in `unknown_usage_runs`;
a figure no run reported is `null`. Wall time comes from attempts (sessions open, idle
included), active time from metrics (the agent working, SPEC-087). `median_active` and `p90_active`
are over tasks whose runs reported active time. `by_status` counts a running task whose goal is
achieved as `done`.

```json
AnalyticsSummary = {
  "range": {"sandbox": "…|null", "from": "2026-10-01|null", "to": "2026-10-07|null"},
  "tasks": {"total": 3, "closed": 1, "by_status": {"closed": 1}, "by_harness": {"claude": 2},
            "by_origin": {"ui": 3}},
  "tasks_per_day": [{"date": "2026-10-01", "count": 1, "active_ms": 600000|null,
                     "median_active_ms": 600000|null, "input": 100|null, "output": 50|null,
                     "switches": 0}],
  "duration_ms": {"median": 1800000, "p90": 2400000, "total_wall": 3600000,
                  "total_active": 600000, "median_active": 600000, "p90_active": 600000},
  "tokens": Tokens,
  "tokens_by_model": [{"model": "claude-opus|unknown", …Tokens}],
  "tokens_by_harness": [{"harness": "claude", "finished_runs": 2, "median_wall_ms": 900000|null,
                         "p90_wall_ms": 1200000|null, …Tokens}],
  "tokens_by_account": [{"account_id": "…|null", "account_label": "…|null", "account_email?": "…", …Tokens}],
  "switches": {"total": 2},
  "feedback": {"correct": 1, "incorrect": 1},
  "truncated": false
}
Tokens = {"runs": 3, "tasks": 2, "input": 100, "output": 50, "cache_read": 10,
          "cache_write": null, "unknown_usage_runs": 2}
TaskRow = {"task_id","sandbox","number","title","status","origin","harness","harness_choice":"random|chosen","harnesses",
  "models","accounts","created_at","closed_at|null (the close the task is in; null while not closed)","attempts","wall_ms","active_ms|null",
  "input_tokens|null","output_tokens|null","cache_read_tokens|null","cache_write_tokens|null",
  "unknown_usage_runs","switches","feedback":"correct|incorrect|null","feedback_correct",
  "feedback_incorrect"}
```

`tasks.by_harness` counts current task assignments. Each `tokens_by_harness` row counts attempts on
the executing harness. Its median and nearest-rank p90 measure elapsed wall milliseconds for its
`finished_runs` ended attempts, including idle time. Both are null when all its attempts are live.

`tasks_per_day` lists every day of a range up to 366 days (zero-task days included), otherwise only
days with tasks, runs or switches (never a day outside the range). A day's `active_ms`, `input` and `output` are of the cohort's runs
started that day, `switches` of its switches made that day, and `median_active_ms` the median agent
work of the tasks created that day (SPEC-110). `harnesses`, `models` and `accounts` are `;`-separated. `format=csv` returns
`text/csv` (attachment `yulius-tasks-<from>-<to>.csv`) with the `TaskRow` keys as the header,
CRLF line ends, RFC 4180 quoting, empty cells for unknown values, and a leading `'` on text
cells that start with `=`, `+`, `-`, `@`, tab or CR (spreadsheet formula injection).

```json
Status = {
  "vm": {"cpu_percent": 12.5, "cpu_count": 4, "memory_used_bytes": 1, "memory_total_bytes": 2,
         "disk_used_bytes": 1, "disk_total_bytes": 2, "load": [0.5, 0.3, 0.1], "load_1m": 0.5,
         "uptime_s": 60},
  "sessions": {"live": 2, "limit": 8, "queued": 1},
  "sandboxes": [{"id", "slug", "name", "live_sessions": 1}],
  "accounts": [{"label", "provider", "status", "usage",
                "id?", "email?", "last_error?", "in_use_by?"}],
  "contained": true
}
```

VM fields are `null` when unknown (CPU needs two readings). Disk figures describe the volume
holding the data directory. `sandboxes` lists only sandboxes the caller can see; `sessions` is
instance-wide. Account `email` (when known, SPEC-244), `last_error` and `in_use_by` are present
only for instance administrators; `id` is for everyone signed in, who names it to move a task to
it (SPEC-447 MOV-004).

```json
CapacityView = {
  "threshold": 98.0, "subscriptions": 3, "unknown_usage": 1, "available": 2,
  "weekly_left": 46.0, "five_hour_left": 166.0,
  "burn_24h": 2.0, "burn_7d": 1.6,
  "runs_out_at": "2026-10-11T02:00:00Z|null",
  "paused_hours_7d": 8.0, "active_hours_7d": 32.0,
  "needed": 4, "add": 1, "recommendation": "Add about 1 subscription to stop pausing",
  "paused_tasks": 0, "resumes_at": "…|null",
  "accounts": [{"label", "provider", "status", "usage", "available", "id?", "email?", "in_use_by?"}],
  "burn_per_day": [null, 1.2, …, 2.0], "paused_hours_per_day": [0.0, …, 8.0],
  "tokens": {"last_24h": Spend, "last_7d": Spend, "per_day": [Spend, …],
             "unknown_usage_runs": 0, "unpriced_runs": 0, "ultrafast_cost_usd?": 42.0}
}
Spend = {"input": 600000, "output": 600000, "cache_read": 6000000, "cache_write": 600000,
         "cost_usd": 18.6|null}
```

Points are percentage points of one subscription's weekly window: `weekly_left` / `five_hour_left`
sum the headroom below 98 % over subscriptions with known use (`null` when none is known);
`burn_*` is points per hour from the provider readings of the last 24 h / 7 days (`null` without an
hour of readings); `runs_out_at` is when the weekly headroom runs out at `burn_24h`, walking through
each subscription's weekly reset, if within 7 days; `paused_hours_7d` / `active_hours_7d` are
task-hours; `needed` = ⌈max(burn_24h × 168 ÷ 98, subscriptions × (active + paused) ÷ active)⌉ and
`add` = needed − subscriptions (SPEC-002 ADR-17 §2.4). `available` (the count and each account's)
is, for a Claude subscription, for a task of the default model: its own weekly window counts beside
the 5-hour and weekly ones (SPEC-464); a Codex subscription (`provider: "openai"`, SPEC-503) counts
by its 5-hour and weekly windows. `resumes_at` is set while no subscription is available: the
earliest known reset that makes one available, a Claude one for such a task or a Codex one. `id` and `in_use_by` are for instance administrators only.

The `*_per_day` lists and `tokens.per_day` are seven rolling 24-hour periods, oldest first, the last
ending now (SPEC-110). A run's tokens count in each period by the share of its lifetime (start to
end, or now) inside it; `last_24h` is the last period and `last_7d` their sum. `cost_usd` estimates
the standard API price of recorded Claude and GPT-6 tokens. Claude cache writes use the
5-minute rate. GPT-6 uses short-context rates and 30-minute cache writes. When eligible Codex
usage contributes, `tokens.ultrafast_cost_usd` gives the entire week's estimate repriced with
eligible models at today's Ultrafast rate. [Decision 0440](decisions/0440-estimate-codex-work-at-standard-and-ultrafast-api-prices.md)
A Codex run's tokens include its subagents', and the parts that another model answered are
priced at that model. [Decision 0455](decisions/0455-count-codex-subagents-under-their-sessions-run-by-model.md)

Runs of a model without a price add tokens but no cost
(`unpriced_runs`), and `cost_usd` is `null` when every run that spent tokens there lacks a price
(a period without runs costs `0`). Runs without usage are
counted in `unknown_usage_runs`, never as zero.

```json
UpdateView = {"current":{"commit":"<40 hex>|null","short":"…|null"},
  "phase":"building|pausing|restarting|resuming|null",
  // superadmin only (null for everyone else):
  "helper_installed":true,
  "available":{"commit","short","summary":"A · B · C and 4 more","count":7,
               "commits":[{"sha","short","title","author|null","date|null"}],
               "relation":"behind|diverged|unknown"}|null,
  "check":{"checked_at|null","error|null","via":"app|token|anonymous|null",
           "relation":"up_to_date|behind|ahead|diverged|unknown|null","head|null"},
  "run":{"id","target":{"commit","short"},"from":{"commit|null","short|null"},"summary",
         "state":"building|pausing|restarting|resuming|succeeded|failed|rolled_back|cancelled",
         "step":"fetching|verifying|compiling|built|pausing|stopping|backing_up|installing|starting|checking|rolling_back|resuming|…|null",
         "message|null","progress":{"done","total"}|null,
         "tasks":{"paused","total","waiting":[{"id","number","title","sandbox"}],"deadline|null"}|null,
         "deploys":[{"sandbox","environment","kind":"cd|environment","run"}],  // ≤ 20 deploys it waits for (SPEC-342)
         "error|null","log_tail":["…"],"docker":{"ok","lines":[…],"error|null","commit|null","checked_at"}|null,
         "signature":{"id","commit","state":"verified|unsigned|invalid|unchecked",
                      "ed25519":"valid|missing|invalid","ml_dsa_65":"valid|missing|invalid",
                      "key|null","reason","required","checked_at"}|null,  // SPEC-700: the helper's check of this run's build
         "requested_by","started_at","state_since","finished_at|null",
         "can_cancel","can_proceed"}|null}
JevKeyView = {"configured","source":"settings|config|null","set_at|null","set_by|null",
              "config_present","config_error|null"}
VidocKeyView = JevKeyView's fields, for the Vidoc key, and "enabled", "disabled_at|null",
               "disabled_by|null" (the instance switch, SPEC-356)
```

`available` lists the commits from the build to the head of `main` without merges and promotions,
titles without their conventional prefix and pull request number. `run.progress` counts compiled
crates while building and released tasks while resuming; `run.tasks` counts live tasks at a pause
point while pausing. `log_tail` is filled only for a failed or rolled-back run. `docker` is the
new version's re-check of the host for sandboxes' Docker after the install (SPEC-203); `ok: false`
is a regression, with its reasons. The internal
listener also serves `GET /internal/version` → `{"commit|null","version"}` for the update
helper's health check, `GET /internal/healthz` (and `GET /healthz` on the public one) → `ok`, and
`GET /internal/leftovers`, `POST /internal/leftovers/scan` and `…/delete` for `yulius leftovers`,
with `Authorization: Bearer <the key in <data>/leftovers-cli.key>` (401 otherwise). The same key
opens `GET /internal/github-callback[?public_url=https://host]` for `yulius instance migrate`
(SPEC-466): the server asks GitHub now whether it accepts the sign-in callback of that public URL
(its own without one, whose kept answer it replaces) → `{"github": GitHubCallback|null}` as in
`GET /api/admin/instance/address`; 422 for a `public_url` that is not `https://host`.

## Secrets vault

SPEC-001 VLT-001..009, SPEC-002 ADR-20. Values are never logged; responses that carry one have
`Cache-Control: no-store`.

**Team secrets** — every signed-in member. A team secret is a title, a value and notes (SPEC-040).

| Method | Path | Body → Response |
| --- | --- | --- |
| GET | `/api/team-secrets` | → `[TeamSecret]`: `{id, title, scope ("sandbox"\|"instance"), has_value, has_notes, created_by, updated_by, updated_at, value_updated_at, rotate_due}` (never a value or notes) — the team-wide ones only (SPEC-216) |
| POST | `/api/team-secrets` | `{scope?: "instance", title, value?, notes?}` → 201 a team-wide `TeamSecret` (any other field: 422) |
| GET | `/api/sandboxes/{sid}/team-secrets` | (read) → `[TeamSecret]`: the sandbox's and the team-wide ones (SPEC-216) |
| POST | `/api/sandboxes/{sid}/team-secrets` | `{scope?: "sandbox" (default)\|"instance", title, value?, notes?}` → 201 `TeamSecret`; a sandbox's needs write access (403 for readers, 404 without access) |
| PATCH | `/api/team-secrets/{id}` | the same fields, each optional: absent keeps, `""` clears → `TeamSecret`. A sandbox's: write access (403 for readers, 404 without access). 409 when someone saved it since this edit read it (reload) |
| DELETE | `/api/team-secrets/{id}` | → 204. A sandbox's: write access |
| POST | `/api/team-secrets/{id}/reveal` | `{purpose?: "show"\|"copy", fields?: ["value","notes"]}` → `{value, notes}` (only the asked, stored fields; a sandbox's: read access, 404 without). Audited (`vault.team.reveal` / `vault.team.copy`) |

**Two-factor** — the vault's lock (SPEC-040, ADR-0042), per person.

| Method | Path | Body → Response |
| --- | --- | --- |
| GET | `/api/auth/reauth` | → `{fresh, fresh_until, two_factor, identity_fresh, methods}`: `fresh` = unlocked (only with a confirmed seed); `two_factor` is `missing`, `pending`, `on` or `locked` (10 wrong codes in a row, until identity is confirmed again); `identity_fresh` = signed in or confirmed in the last 10 minutes; `methods` ⊆ `["password", "github"]` (identity confirmation) |
| POST | `/api/auth/reauth` | `{password}` (the superadmin) confirms identity → the status; 403 for a wrong password (audited; the session stays signed in) or an account without a password, 429 after 5 attempts a minute |
| POST | `/api/auth/two-factor` | → 201 `{secret, uri}`: a new base32 seed and its `otpauth://totp/…` link (replaces a pending one). Needs `identity_fresh` (else 403 `reauth_required`); 409 once confirmed; 429 after 5 a minute. Audited (`vault.2fa.setup`) |
| POST | `/api/auth/unlock` | `{code}` → the status: unlocks this browser session for 10 minutes; the first code confirms the setup (`vault.2fa.confirm`, later `vault.unlock`). 403 for a wrong or reused code (`vault.unlock.failed`; the 10th wrong code in a row locks codes, `vault.2fa.locked`, until `POST /api/auth/reauth` or a new GitHub sign-in) and while locked, 422 without two-factor, 429 after 5 attempts a minute. A code checked against a seed replaced meanwhile by a new setup is refused (403, not counted as wrong; SPEC-061) |
| DELETE | `/api/users/{id}/two-factor` | Instance administrators and the superadmin, for a lost authenticator (SPEC-061, ADR-0041) → 204: removes that person's seed and the unlocks of their browser sessions, audited `vault.2fa.reset` (detail: their login) when a seed was removed; 204 also when none was set up. Needs the caller's own unlock (else 403 `reauth_required`); 403 for members, bearer tokens and the caller's own id, 404 for an unknown user. The person sets two-factor up again on their next reveal. The user list does not include the superadmin, so their lost authenticator cannot be reset yet (ADR-0041) |
| GET | `/api/secrets/activity?limit=100` | → `[{at, actor, action, secret_id, detail}]`, newest first (≤ 500); a project secret's entries only for members who can view its project, a global secret's for every member (its switches on and off for administrators only), a personal secret's for its owner only |

A reveal needs the vault **unlocked** in this browser session. Otherwise it answers `403`
`{"error": {"code": "reauth_required", …}, "reauth": <status>}`; the client sets two-factor up
when `two_factor` is not `on` (confirming identity first with `POST /api/auth/reauth` or a new
GitHub sign-in, `/api/auth/github/start?next=<page>`, when `identity_fresh` is false), sends a
code to `POST /api/auth/unlock`, then retries. Bearer tokens never set up, unlock or reveal (403).

**Agent secrets** — agents use values without seeing them; the people who manage one read it
after an unlock.

| Method | Path | Body → Response |
| --- | --- | --- |
| GET | `/api/sandboxes/{sid}/agent-secrets` | (read) → `[AgentSecret]`: `{id, name, description, scope ("sandbox"\|"instance"\|"personal"), enabled, shadowed_by?, hosts, requested_hosts, rules: [{methods, path}], requested_by, env_files ("no"\|"asked"\|"allowed"), env_requested_by, cd_prod, auto_allow, injection, header_name, injection_text, placeholder, has_username, has_totp, created_by, updated_at, value_updated_at, last_used_at, rotate_due, flattened, can_manage}` — the project's secrets, every global one and the caller's own personal ones (`enabled`: it reaches this project's runs; `shadowed_by`: the scope whose secret of the same name wins, project > personal > global, [ADR-0186](decisions/0186-agent-secrets-are-project-global-or-personal.md); `has_totp`: only older secrets; `flattened`: a key whose line breaks were lost before SPEC-193, to be pasted again, told only to people who manage it). `interpreter_name` is true for managers of a secret with a grandfathered interpreter name. New assignments of those names return 422. [ADR-0408](decisions/0408-interpreter-settings-are-reserved-for-new-agent-secret-names.md) |
| POST | `/api/sandboxes/{sid}/agent-secrets` | `{scope?: "sandbox"\|"instance"\|"personal", name, description?, hosts?: [..], rules?: [{methods: [..], path}], injection?: "none" (default)\|"bearer"\|"basic"\|"header", header_name?, username?, value, auto_allow?: true (default)\|false, env_files?: bool}` → 201. `auto_allow` (SPEC-216): agents bind the hosts they ask for at once and production CD runs get the value. `env_files: true` (SPEC-256): it starts allowed into `.env` files (`secret_copy_to_env` asks no one), audited `vault.agent.env_allow` "at creation"; 422 for a personal secret or with `auto_allow: false`. Sandbox scope: write access; instance (global): instance administrators; personal: the caller's own, which needs work access. A global or personal secret starts switched on for `{sid}`. `name` is `[A-Z][A-Z0-9_]*` (not a reserved environment name; under the reserved `ANTHROPIC_` only `ANTHROPIC_API_KEY_<NAME>` and `ANTHROPIC_AUTH_TOKEN_<NAME>`, ADR-0292); `hosts` 0–16 of `api.example.com`, `*.example.com`, optionally `:port`; `rules` 0–32 (SPEC-627, ADR-0458): 1–16 HTTP methods (upper-cased) and a `path` starting with `/`, at most 512 printable ASCII bytes without spaces, `?`, `#`, `..`, `\` or encoded `.`, `\` or NUL, `*` matching any characters, `/` included (422 otherwise; `[]` or absent: any request); `value` ≥ 8 characters without line breaks (a multi-line key holds literal `\n`; a key flattened onto one line, `-----BEGIN X-----` … `-----END Y-----` (any labels) with no `\n`, is refused with 422, SPEC-193); `username` only for (and required by) `basic`. 409 when the name exists in its scope; 429 past 200 secrets reaching the project |
| PUT | `/api/sandboxes/{sid}/agent-secrets/{id}/enabled` | `{enabled: bool}` → `AgentSecret`: switches a global secret (instance administrators, 403 otherwise) or the caller's own personal one (needs work access on the project) on or off for the project; 422 for a project secret; 429 past 200 secrets reaching the project. Audited `vault.agent.enable` / `vault.agent.disable` |
| PATCH | `/api/agent-secrets/{id}` | any of `name, description, hosts, rules, injection, header_name, username, value, auto_allow` (`rules` replaces them, `[]` removes them, with the create rules; no two-factor unlock: rules send the value to no new server), and `expect_hosts` (the bound hosts the person saw: 409 unless they still are; required with `hosts` while `auto_allow` is on) → `AgentSecret` (`value` replaces it, with the create rules: 422 for a flattened key; `""` clears `username`). 409 when `auto_allow` is turned on for a production secret (`cd_prod`), and when its hosts, rules, `auto_allow` or value changed since it was read (reload). For a secret allowed use by use (`auto_allow` off) a host it is not bound to, or `auto_allow: true`, sends its value somewhere new, which reads it (ADR-0317): 403 `reauth_required` with the reauth status until the caller's two-factor code is fresh, as for a reveal, and 403 `forbidden` for an API token; nothing changes. Audited `vault.agent.update`, and `vault.agent.auto_allow_on` / `_off` |
| DELETE | `/api/agent-secrets/{id}` | → 204 |
| POST | `/api/sandboxes/{sid}/agent-secrets/{id}/copy` | `{allow: bool, name, hosts: [..]}` → `AgentSecret` (the production secret, as the project's list shows it): answers the copy an agent of the project asked for with `secret_request_copy` (SPEC-440). `name` and `hosts` are what the person saw (409 unless they are what waits; 409 when nothing waits). Needs manage rights on the secret and write access to the project (403/404); allowing also needs the secret still to be a production secret (409) and a fresh two-factor unlock (403 `reauth_required` with `reauth`, as a reveal; API tokens 403). Allowing adds the project secret `name` with the production secret's value, injection, user name and two-factor seed, bound to `hosts`, `auto_allow` off and no `.env` allowance, in the transaction that removes the request (409 for a name taken meanwhile, the request stays); dismissing removes it. Audited (`vault.agent.copy_allow` with `vault.agent.create`, `vault.agent.copy_dismiss`). A project's list (`GET /api/sandboxes/{sid}/agent-secrets`) shows a waiting copy as the secret's `copy_request: {name, hosts, requested_by, reason, can_answer}` |
| POST | `/api/agent-secrets/{id}/request` | `{allow: bool, hosts: [..]}` → `AgentSecret`: answers the hosts an agent asked for with `secret_request_hosts` (SPEC-121): `true` binds them, `false` dismisses them; the request is cleared either way, in one step with the bindings. `hosts` are the requested hosts the person saw, in any order: 409 unless they are exactly what waits (a host asked for meanwhile is never allowed unseen), and 409 when nothing waits or the bindings changed meanwhile; 422 when allowing would bind more than 16 hosts (the request stays). For a secret allowed use by use (`auto_allow` off) `allow: true` needs the caller's fresh two-factor code (403 `reauth_required`; 403 `forbidden` for an API token; the request stays, ADR-0317). People who manage it (403 for readers, 404 without access). Audited (`vault.agent.allow` / `vault.agent.dismiss`) |
| POST | `/api/agent-secrets/{id}/env` | `{allow: bool, env_files, env_requested_by?}` → `AgentSecret`: whether agents (every task of each project it reaches: its own, or those a global secret is switched on for) may copy the value into git-ignored `.env` files with `secret_copy_to_env` (SPEC-129). `true` answers an agent's request (`env_files` `asked` → `allowed`); `false` dismisses it or revokes an allowance (→ `no`; copies already written stay). `env_files` and `env_requested_by` are what the person saw: 409 unless they still hold, and when there is nothing to answer; 422 for an unknown `env_files`; 409 when allowing a personal or a production secret. For a secret allowed use by use (`auto_allow` off) `allow: true` needs the caller's fresh two-factor code (403 `reauth_required`; 403 `forbidden` for an API token; ADR-0317). People who manage it (403 for readers, 404 without access). Audited (`vault.agent.env_allow` / `vault.agent.env_dismiss` / `vault.agent.env_revoke`) |
| POST | `/api/agent-secrets/{id}/reveal` | `{purpose?, fields?: ["value","notes"]}` → `{value, notes}` (`value` as stored, but a key block stored with literal `\n` as its key file with real line breaks, ADR-0275; `notes` = the description, led by a stored user name and, for older secrets, `Two-factor seed: …`) for people who manage it, after an unlock (403 `reauth_required` otherwise; 403 for readers, 404 without access). Audited (`vault.agent.reveal` / `vault.agent.copy`) |
| GET | `/api/sandboxes/{sid}/agent-states` | (read) → `[AgentState]`: `{name, description, version, bytes, files, updated_by, updated_at, restored_path?, restored_version?, restored_at?}`, never content (SPEC-271): the project's folders of operator state; `restored_path` (`~/…` of the sandbox home) is the copy written to, stale while `restored_version` < `version` |
| PUT | `/api/sandboxes/{sid}/agent-states/{name}?description&replace` | raw `application/gzip` tar body, ≤ 64 MiB (larger `Content-Length` refused before reading) → `AgentState`: stores a packed folder as the agent state `name` (an agent secret name), sealed per version. Only files and folders with relative paths, ≤ 20 000 entries and 512 MiB unpacked (422 otherwise). Write access; the slot and the access are checked before the body is read, 429 while two states are moving. A state never restored is replaced (version + 1); once restored, 409 naming the sandbox's copy unless `replace=true`; 409 while a CD run holds it (whatever `replace` says), and once a CD run saved it last, 409 unless `replace=true` ([ADR-0207](decisions/0207-cd-runs-restore-and-save-agent-states-under-one-hold.md)). Audited `vault.state.import` / `vault.state.replace` with name, files and bytes ([ADR-0200](decisions/0200-operator-state-is-a-sealed-agent-state-with-one-writer.md)) |
| GET | `/api/sandboxes/{sid}/agent-states/{name}/archive` | → the newest packed state (`application/gzip`, `Cache-Control: no-store`), for people with write access, never through a read-only token (403 for both; 429 while two states are moving). Audited `vault.state.export` |

**Project variables** — a project's non-secret values (regions, environment names, ids, base URLs,
contact addresses), in plain; every task run of the project gets them in its environment, and so
do its CD runs (dev: all; production: those its `[cd.<name>]` `variables` names; ADR-0207)
([ADR-0203](decisions/0203-project-variables-are-plain-per-project-values-in-task-runs.md)).

| Method | Path | Body → Response |
| --- | --- | --- |
| GET | `/api/sandboxes/{sid}/variables` | (read) → `{variables: [{name, value, description, updated_by, updated_at}], can_manage}` by name |
| PUT | `/api/sandboxes/{sid}/variables` | `{variables: [{name, value, description?}], only_new?: bool}` → `{created, changed, unchanged, existing}` (names): creates or changes each, all checked before any is written and each outcome decided in one transaction; `only_new` (the secrets import) leaves an existing one as it is (`existing`). Write access. `name` follows agent secret names; `value` one line, ≤ 4096 bytes, may be empty; `description` ≤ 1000 characters, absent keeps the stored one. 422 for a bad entry, a name given twice, more than 200 in the body or in the project; 409 when a name is an agent secret of the project (its own, or a global one switched on for it). Audited `variable.create` / `variable.update` (name and changed fields, never the value) |
| DELETE | `/api/sandboxes/{sid}/variables/{name}` | → 204 (404 when there is none). Write access. Audited `variable.delete` |

**Script watches** — a project's bash scripts on a schedule, run by Yulius in the sandbox without
an agent, whose output becomes a notice keyed `watch:<name>` for the watch's owner
([SPEC-630](../.ai/specs/SPEC-630-script-watches-scheduled-scripts-that-no.md),
[ADR-0465](decisions/0465-script-watches-run-in-the-sandbox-without-an-agent-and-post-keyed-notices.md)).
`Watch` is `{id, sandbox_id, name, script, every?, cron?, utc_offset_minutes, expiry?,
timeout_seconds, secrets, owner_id, owner, created_via, created_at, state: "active"|"running"|"paused"|"ended",
ended_reason?, next_run_at?, last_started_at?, last_ended_at?, last_exit?, last_failure?,
last_output?, last_errors?, failures, runs, posts, pending_posts, can_edit, can_remove}`; the last
output and error tail are redacted of the project's agent secrets.

| Method | Path | Body → Response |
| --- | --- | --- |
| GET | `/api/sandboxes/{sid}/watches` | (read) → `[Watch]` by name |
| POST | `/api/sandboxes/{sid}/watches` | (write) `{name, script, every?: "15m"\|"2h"\|"1d" (1 minute to 7 days), cron?, utc_offset_minutes?, expiry?: "never"\|"2h"\|"3d", timeout_seconds?: 1-3600 (300), secrets?: [NAME]}` → 201 `Watch`, owned by the caller. Exactly one of `every` and `cron`. 422 for a name outside 1-40 of `a-z0-9-` (starting with a letter or digit), an empty script or one over 16 KiB, a bad schedule, an expiry that is a time, more than 20 secret names, an unknown field; 409 for a name taken or a project with 20 watches. Audited `watch.create` |
| GET | `/api/watches/{id}` | (read) → `Watch` |
| PUT | `/api/watches/{id}` | (its owner) the same body without a new `name` (a name never changes: it keys the watch's notices; 422 for another) → `Watch`; 409 when it changed meanwhile. A new schedule counts from now. Audited `watch.update` |
| POST | `/api/watches/{id}/run` | (its owner) → 202 `Watch`: it runs once at once, also when paused or ended, and posts as usual; 409 while a run of it goes, or while the instance runs as many watches as it may at once (never queued). Audited `watch.run` |
| POST | `/api/watches/{id}/pause` | (its owner or a project administrator) → `Watch`. Audited `watch.pause` |
| POST | `/api/watches/{id}/resume` | (its owner) → `Watch`; a paused or ended watch starts again, its schedule counted from now, audited `watch.resume`; an active watch is left as it is |
| DELETE | `/api/watches/{id}` | (its owner or a project administrator) → 204: its going run is cancelled, its notices and its state files removed. Audited `watch.remove` |

Each change, and each run's start and end, publishes `watches.updated` `{"sandbox_id"}`. A
run's output posts the notice `watch:<name>` (category `done`), the third failure in a row the
notice `watch:<name>:failing` (category `failed`), both for the owner only
(`GET /api/me/notices`). The Superagent and a person's own agent manage watches with the person
tools `watches_list`, `watch_create`, `watch_update`, `watch_run`, `watch_pause` (with
`paused: false` to resume) and `watch_remove`, taking the same fields as the bodies above;
`watch_update` keeps every field it is not given.

**Brokered commands** — a project's CLIs that need an agent secret as a file, run by agents
outside their sandbox ([SPEC-626](../.ai/specs/SPEC-626-brokered-commands-a-cli-that-needs-a-key.md),
[ADR-0459](decisions/0459-brokered-commands-run-in-the-production-holder-with-a-temporary-key-file.md)).

| Method | Path | Body → Response |
| --- | --- | --- |
| GET | `/api/sandboxes/{sid}/commands` | (read) → `{items: [Command], can_edit}`; `Command` is the definition plus `{id, secret_ready, version, created_by, created_at, updated_by, updated_at, can_edit}` (`secret_ready`: its runs get the secret it was saved with: that NAME still resolves to it there and it is no production secret). Env values are not secret and are shown |
| POST | `/api/sandboxes/{sid}/commands` | (administer) `{name, description?, binary, secret, tasks?: [n], approve?: "always" (default)\|"send"\|"never", send_flags?, approval_minutes?: 1-60 (10), timeout_seconds?: 1-1800 (600), fixed?, subcommands?, refuse?, slashes?, env?: {NAME: value}}` → 201 `Command`. 422 for a name outside 1-40 of `a-z0-9-`, a binary that is no absolute normalised path, a placeholder other than `{keyfile}`, `{home}` and (in `env` only) `{secret}`, an env name Yulius sets (`PATH`, `HOME`, `TMPDIR`, `LD_*`, `YULIUS_*`), `send` without `send_flags`, a binary under `/proc`, `/sys`, `/dev`, `/run`, `/tmp`, `/var/tmp`, `/home`, `/root` or the data directory or with spaces or non-ASCII, flags or subcommands outside letters, digits, `_`, `.`, `:` and `-`, an invisible character, a `fixed` entry or env value that is empty, padded or holds a line break or tab, a definition over 16 KiB, a secret that is missing, personal or a production one, an unknown field; 403 unless the caller manages the secret (a global one: instance administrators); for a secret with `auto_allow` off 403 for an API token and `403 reauth_required` without a fresh two-factor unlock (ADR-0317); 409 for a name taken; audited `command.define` (the definition, redacted, no value). The command keeps the secret's id: another secret of that NAME later reaches none of its runs until it is saved again |
| PUT | `/api/sandboxes/{sid}/commands/{id}?version=N` | (administer) the same body and checks → `Command`; 409 when it changed since `version` (the `version` the editor read) or meanwhile, or for a name taken; 404 for another project's id; audited `command.update`. Without `version` the last writer wins |
| DELETE | `/api/sandboxes/{sid}/commands/{id}` | (administer) → 204; audited `command.remove` |

Each change publishes `commands.updated` `{"sandbox_id"}`. Task agents and the Superagent list
them with the MCP tool `commands_list` (pre-allowed for the Superagent): name, description,
binary, `fixed`, `subcommands`, `refuse`, `slashes`, env names (never values), `approve`,
`send_flags`, `approval_minutes`, `timeout_seconds`, `secret`, `secret_ready`, `tasks` and, for a
task's agent, `you_may_run`.

Task agents run one with `command_run {name, args?: [string], changes?: bool}` and follow it with
`command_result {id}` (a run another task started: not found). Each call waits up to 240 s for
the run's end and answers `{id, command, line, asked_at, state, reason?, approval_until?,
exit_code?, stdout?, stderr?}` (`line`: the redacted command line); `state` is `waiting` while a
person decides (until `approval_until`), `running` until it ends `done` (with its exit code),
`timed_out`, `output_limit`, `failed` or `lost`, or `rejected` or `expired` without running. stdout and stderr come back redacted of every agent secret of the project and cut to
96 KiB each (`[… N bytes more]`). A refusal is a tool error `command refused: <reason>`, audited
`command.refused` (task, command, redacted arguments, reason naming an argument by its place,
never its value); every run is audited `command.run`. At most 4 runs of a project's commands
run at once (a fifth is refused). `command_result {}` without an id reads the task's newest run. In a task's shell, `yulius run NAME [ARGS…]` does the same and exits with the
command's code (125 when it was refused or ended without one, 2 for a usage or token error, 3 when
Yulius could not be reached).

A run that needs approval (`always`; `send` with `changes: true` or one of `send_flags`) waits:
the task gets a Needs you request asked at the run's time (decide: "Approve or reject task #N's
run of the command …", the full command line, the minutes it waits, a link to the Secrets page),
which replaces one its agent had open; one run of a task waits at a time.

| Method | Path | Body → Response |
| --- | --- | --- |
| GET | `/api/sandboxes/{sid}/command-runs` | (read) → `{items: [{id, command, task_number, line, changes, state, reason, deadline, answered_by, exit_code, created_at, ended_at, can_answer}]}`: the runs that wait or run, then the 50 newest others (no output) |
| POST | `/api/sandboxes/{sid}/command-runs/{id}` | `{approve}` → the run: a person with write access (who manages the project's secrets) in a browser session (403 for an API token); approved, it runs at once; 409 when it no longer waits, its time ran out (it ends `expired`) or 4 runs of the project run now; audited `command.approve` / `command.reject` |

A reply `approve` or `reject` to the run's Telegram notice answers that run (the notice keeps its
id) as the person who replied, under the same rules; audited with `"via": "telegram"`. Any other
reply to it answers nothing and reaches no task; a person without write access is told so; a run
whose command line the notice cut (over 380 characters) is approved on the Secrets page only. No answer by the deadline is a no: the run ends `expired` (audited
`command.expired`), at its deadline or, after a restart, within a minute. Each change publishes
`commands.updated`.

## UI event stream

`WS /api/events` → JSON: `{"type":"task.updated","task":TaskSummary}`, `{"type":"task.control_taken_back","task_id","sandbox_id","number","title","by"}` (only to the person a task was taken back from, SPEC-490 OWN-010), `{"type":"task.control_taken", same fields}` (only to the person a task was taken from without asking, SPEC-510 TKC-002), `{"type":"task.removed",
"task_id"}`, `{"type":"steps.updated","task_id"}`,
`{"type":"browser.action_requested","sandbox_id",
"tab_id","reason","task_id"}`, `{"type":"automation.run","automation_id","state","task_id"}`,
`{"type":"account.updated","account":Account}` (instance administrators only),
`{"type":"update.updated","phase":"building|pausing|restarting|resuming|null"}` (an update was
found or moved; clients refetch `GET /api/update`),
`{"type":"backlog.changed","sandbox_id"}` (a sandbox's Backlog changed, to its viewers; SPEC-703),
`{"type":"note.updated","scope":"team|sandbox|me","sandbox_id","revision","updated_by"}` (a
notepad was saved; a sandbox note's event reaches only that sandbox's viewers, a personal note's
only its owner), `{"type":"note.presence","scope":"team|sandbox","sandbox_id","user_id","client","name",
"revision","selection":{"anchor","head"}|null,"hello","seq"}` (someone's selection in a shared notepad, to
the people who may read it; SPEC-112), `{"type":"file.presence","sandbox_id","root","path","user_id",
"client","name","sha256","selection":{"anchor","head"}|null,"hello","seq","session"?,"revision"?}` (someone's
selection in a file open in the editor, only to people with write access to that sandbox; SPEC-127),
`{"type":"file.live","sandbox_id","root","path","session","revision","user_id","client","op":[…]|null,
"sha256","saved","disk_sha256","eol"}` (a step of a file's shared text, or its saved state, only to
people with write access to that sandbox; a step inserting more than 64 KiB comes with `op: null` and
its new `revision`, to be caught up; SPEC-411),
`{"type":"pulls.updated","sandbox_id"}` (the sandbox's pull requests may have
changed: a delivery stage moved or a Yulius CI run was queued, started or ended; clients watching
it read `GET /api/sandboxes/{sid}/git` again; SPEC-108), `{"type":"secrets.updated","sandbox_id"|null}`
(an agent asked for an agent secret's hosts or a `.env` copy or created one, a person created,
changed or deleted one, or a global or personal secret was switched on or off for a project; to a
project secret's viewers, or everyone, `null`, for a global or personal one; open Secrets pages
read `GET /api/sandboxes/{sid}/agent-secrets` again, and the web UI `GET /api/sandboxes` for the
`asari` flag; SPEC-209, SPEC-704), `{"type":"superagent.requests","sandbox_id"}`
(the requests the person's Superagent in that sandbox waits on them to answer changed; to that
person only; its panel reads `GET /api/sandboxes/{sid}/superagent/requests` again; SPEC-335),
`{"type":"superagent.link","sandbox_id"}` (the person's Superagent in that sandbox lost its link
to Yulius or got it back; to that person only; `GET /api/sandboxes/{sid}/cockpit/link` says how;
SPEC-355; no web client reads it since its panel tab went, SPEC-708),
`{"type":"disk.updated","level","used","total"}` (the data disk changed level; SPEC-276),
`{"type":"connections.updated","sandbox_id"|null}` (a connection trouble began or ended; to the
sandbox's viewers, or everyone for the proxy's own; pages read `GET /api/connections` again;
SPEC-361),
`{"type":"resync"}`,
`{"type":"heartbeat"}` (every 20 s, `events_heartbeat_ms`: a page that hears nothing for 50 s, or
for 1.5 beats when it is shown again or back online, takes the connection for dead and reconnects,
which resyncs; SPEC-191).

An open stream is re-checked every `viewer_recheck_ms` (60 s): a signed-out, disabled or revoked
sign-in closes it with 4003; otherwise the person is read again, so sandbox visibility (#66) and
instance administration decide the next events from their current permissions and roles. Losing
instance administration stops `account.updated` (and any other administrators-only event) after the
next re-check, gaining it starts them, without a reconnect (SPEC-286, #722).

`TaskSummary.pause` is null or `{"by":"update|person","user":{"login"}|null,"since"|null,"pending"}`
while a live run is paused (SPEC-191, ADR-0154): an update holds it, or a person paused it;
`pending` while the pause has not taken hold yet. A capacity pause is `status: waiting_capacity`.

Sandbox views depend on the viewer's access level, so after a sandbox change (import, create,
onboarding transitions, removal) the server publishes `resync` to that sandbox's viewers (or
everyone) instead of `sandbox.updated`; clients refetch `/api/sandboxes`. Sandbox `counts` are
not pushed: clients refetch them (the web UI does so once after a burst of `task.updated`).

## Agent hooks (internal listener)

`POST /hooks/{harness}/{event}` (`claude`, `codex` or `antigravity`; another name is 404) on the
loopback listener (`YULIUS_URL`), called by `yulius hook` with the run's task token (SPEC-002 §7.5).
`200` carries the hook output (an empty body is no decision). A Claude Code `Stop` of a goal task
that waits for its CI run, armed merge or staging request answers `{"continue": false,
"stopReason": "Waiting for …"}`, which ends the turn whatever its goal judge says (ADR-0492); Codex
and Antigravity get an empty body there. `Stop` and `UserPromptSubmit` may
answer **`202 Accepted` with `Retry-After: 10`** and no body while no Claude subscription has
capacity (ROT-010, SPEC-002 ADR-17): the agent waits at that boundary and the client sends the same
request again after `Retry-After` seconds (1–60), until a `200`, a 4xx (it fails open) or 8 days.
While held it retries a refused connection or a 5xx every 2 s, so a server restart does not release
the agent; a hold nobody asks about for 45 s was given up by the CLI (an interrupt, its own hook
timeout) and ends: the task runs again. `401` means the run is unknown or finished, or runs another
harness.

`POST /internal/agent/wait` (the run's task token), what `yulius wait` blocks on (SPEC-011):
body `{"head": "<sha>"|null, "since": WaitState|null, "timeout_secs": n|null}`; answers a
`WaitState` (`{"head", "checks": "none|queued|running|passed|failed|error|cancelled",
"checks_detail", "stage", "merge_armed", "merge_outcome", "merge_outcome_head",
"push_problem", "staging_request", "staging_state", "staging_outcome", "staging_cd_run", …}`) once it differs from
`since`, or when the timeout (default 50 s, at most 55 s) passed. The `staging_*` fields are the
task's latest staging request for its current merged revision: while it is pending the wait has
no time limit and ends with its outcome, which replaces the merge's old checks and notice.
`since` is compared only on the fields it carries, so a client older than a field is not answered
at once for a change it cannot see.

`POST /internal/git-credential` (the run's task token; the Git credential helper and `yulius
gh-token`): `{"protocol", "host", "path?"}` → `{"token"}`, the App's agent token for the project's
repository (ADR-0114), only while the task's owner is enabled and may work in the project, as for a
person's own git (ADR-0481): `401` for a disabled owner or one whose access cannot be settled now
(an expired GitHub sign-in past the access cache's staleness bound), `404` or `403` for an owner
without write access, `403` for another host or repository. The task's terminal says why its
agent gets no credential once per refusal episode, which a credential issued again or a hand-over
ends.

Every route of the loopback listener that the agents' own clients call (hooks, `yulius wait`'s
`/internal/agent/wait`, the Git credential helper, the scrub fingerprints) answers an application
error with the status the public API gives that kind of error, and no body: a failure inside
Yulius is `500` (and logged), never `502`, which `yulius wait` reads as something that cannot be
reached and waits out.

`PreToolUse` reaches the listener only for `Edit`, `MultiEdit`, `Write` and `NotebookEdit` (Bash
is checked in the sandbox). The client sends a trimmed body, `{"hook_event_name", "tool_name",
"cwd", "tool_input": {"file_path"|"notebook_path"}}` (never the file's content), and the answer is
never held: `200` with `{"hookSpecificOutput": {"hookEventName": "PreToolUse",
"permissionDecision": "deny", "permissionDecisionReason": "…"}}` while the task needs a spec and
its spec has no Plan item and the file is code in its worktree, else no output (SPEC-426).

`SessionEnd` (body `{"reason": "prompt_input_exit|clear|logout|resume|other", …}`) answers `200`
with no output; it tells Yulius why the session ends before the process exits (above).

`POST /hooks/claude/StatusLine` is Claude Code's `statusLine` command (`yulius hook claude
StatusLine`, configured in every run's settings): the body is Claude Code's status line input, of
which Yulius reads `session_id` and `rate_limits` (`{"five_hour"|"seven_day": {"used_percentage":
0–100, "resets_at": <Unix seconds>}}`, present once a response of the session reported them);
`200` is `text/plain`: the line, "→ <repository> git:(<branch>)" in 256 colours (HRN-005). The
rate limits become the run's subscription's 5-hour and weekly windows (SPEC-002 ADR-17): stored
when they change (at once for a move of a point or more, a reset or crossing 98 %, otherwise at
most every 15 s) and sampled for the burn rate at most every 5 minutes (`usage_samples.source`
`session`). Claude Code sends a window only while the API reports it and its reset has not
passed; a reading with one window is stored without moving `usage.observed_at`, so the
background round asks Claude for the other (SPEC-473).

While an instance update pauses the tasks (SPEC-002 ADR-18) every `Stop` and `UserPromptSubmit`
answers `202` with `Retry-After: 3` until the server that runs after the update releases the
task; so does a run a person paused that could not be frozen, until it is resumed (SPEC-191
PER-001). Other hooks answer as usual.

`PostToolUse` is not forwarded: the hook client redacts the tool result inside the sandbox
(below).

### Agent secrets on the internal listener (SPEC-002 ADR-20)

- **Egress proxy**: a `CONNECT host:port` or an absolute-form `http://` request to the internal
  listener is a proxy request, authenticated with `Proxy-Authorization: Basic
  base64("yulius:" + task token)` (407 otherwise). Hosts bound to an agent secret of the run's
  sandbox are intercepted (credential added, placeholders `yulius-secret-NAME` replaced,
  `X-Yulius-Secret: NAME` chooses between secrets adding the same header, 409 when ambiguous;
  the response redacted); other hosts are tunneled. Local destinations answer 403. Once the run
  ended (its attempt over, a CI job's credential closed, a Superagent's shell gone), its token is
  refused (407) and a request on a connection it already holds answers 403 with nothing sent
  (503 when its state cannot be read; ADR-0252).
- `POST /internal/scrub/fingerprints` (task token) `{version?}` → `{version, salt, names,
  needles: [{secret, len, tag, digest}]}`: the run's redaction fingerprints (no values;
  `version` 2). The answer is the same on every request until a secret changes; `tag` is 3 to 16
  bits of a hash of the needle's first 8 bytes and `digest` is `SHA-256(salt || needle)`
  (ADR-0313). A playground a guest joined gets only its MCP servers' own values. A request that
  does not name version 2 comes from the wrapper of a session an older Yulius launched: its
  fingerprint file is rewritten as version 2 before the answer, which that wrapper cannot read,
  so the session runs nothing until it is continued (ADR-0313, #1239).
- `POST /internal/scrub/report` (task token) `{channel: "bash"|"tool", names}` → 204; audited
  once per run, secret and channel (`vault.agent.redacted`).
- Egress proxy (SPEC-627): a request that would use a secret with `rules` (its placeholder, its
  name in `X-Yulius-Secret`, or its injected header) outside them is answered `403` with
  `text/plain` "Yulius: METHOD /path to HOST is outside the rules of agent secret NAME (rules),
  so nothing was sent. …"; so is one whose path (as sent, or with another secret's value replaced
  in) holds a `.` or `..` segment, `\`, `;`, `#` or encoded `.`, `\`, NUL or `%`, that carries
  `X-HTTP-Method-Override`, `X-HTTP-Method`, `X-Method-Override`, `X-Original-URL` or
  `X-Rewrite-URL`, or whose query sets `_method`. Audited `vault.agent.refused`
  (`NAME → METHOD /path on HOST (outside its rules)`, no query, no value) once per run, secret,
  method and path, at most 20 different ones per run and secret, then one entry saying further
  ones are not listed. `secret_request_hosts` for a secret with rules waits for a person even
  with `auto_allow`.
- MCP: `secrets_list` (each secret's `rules: [{methods, path}]`), `browser_fill_secret {tab_id, secret, field?: value|password|username|totp,
  selector?}` (typed as real key presses, so terminals take it; a text with a tab or another
  control character is refused, SPEC-648) and `secret_request_hosts {secret, hosts, reason?}` (stores a request a person
  allows, audited `vault.agent.request`, flags the task as needing a person; binds nothing,
  unless the secret has `auto_allow`: then the hosts are bound at once, answered as `bound`,
  audited `vault.agent.auto_allow`, SPEC-216),
  `secret_request_copy {secret, name, hosts, reason?}` (SPEC-440: asks for a new project secret
  `name` of a production secret's value, bound to `hosts`; stores a request a person allows, one
  per secret and project, audited `vault.agent.copy_request`, flags the task as needing a person;
  refused for a secret that is not a production secret, a name that applies already and
  `VIDOC_API_KEY`; revoking the production allowance removes the secret's requests; `secrets_list` says `production: true` of production secrets),
  and `secret_copy_to_env {secrets, path?: ".env", reason?}` (SPEC-129: writes the values of
  secrets a person allowed into an ignored, untracked dotenv file of the task's worktree and
  their names into `.env.example`, audited `vault.agent.env`; a secret not yet allowed is asked
  for instead, audited `vault.agent.env_request`, and nothing is written; a key block stored with
  literal `\n` is written as its file in single quotes, SPEC-186); every MCP result is
  redacted. The Superagent (`ck_` token, SPEC-186) is served `secrets_list`,
  `secret_request_hosts` and `secret_copy_to_env` too (its copies go to the sandbox repository,
  its asks read `<login>'s Superagent`, its actor is `cockpit:<login>`), and `browser_fill_secret`,
  as is the Global Superagent with `project` (actor `superagent:<login>`, SPEC-437);
  the egress proxy accepts its bearer as `yulius:ck_…`. A personal secret is sent only by the
  egress proxy: `browser_fill_secret` and `secret_copy_to_env` refuse it (403) and a
  `${secret:NAME}` reference never resolves to it
  ([ADR-0186](decisions/0186-agent-secrets-are-project-global-or-personal.md)). A production
  secret (`cd_prod`) is never typed either: `browser_fill_secret` refuses it (403), and the
  egress proxy sends it for no one; it has no hosts
  ([ADR-0324](decisions/0324-a-production-secret-reaches-no-run-and-has-no-hosts.md)). The page is the one the browser shows when the typing begins, not the one Yulius
  last listed for the tab: a tab that went elsewhere meanwhile gets nothing typed ("nothing was
  typed: this tab shows … now"), and a page that moves on by itself while it is typed to a
  site the secret is not for answers with where it went instead of `filled` (ADR-0319). The
  keys go to the element with the focus: unless that is a text field of the page itself, a
  page that holds a frame of a site the secret is not for gets nothing typed ("the focus is
  not in a field of this page itself, and the page holds a frame of …"; name a field of the
  page with `selector`, or ask for that host), and so does a tab on its way to such a site
  after a click ("this tab is on its way to …"), both 403; a frame that took the focus while
  it was typed is reported like a page that moved on. The secret's user name and one-time
  code (`field`) are typed under the same rules (ADR-0320). Pixels
  are not redacted, so `browser_screenshot` is a tool error pointing to
  `browser_snapshot` while the page shows an agent secret, cannot be read or frames a site a value
  was filled into, and, after a fill of a value (not a user name or TOTP code) outside a password
  field or edited in place, on every page of that host until Yulius restarts (SPEC-450).
- MCP `secret_create_from_file {name, file, description?, delete_file?}` (SPEC-211, tasks and the
  Superagent, not run without asking where approvals apply) → `{created, file, deleted, hosts: [], link, next, warning?}`:
  Yulius reads `file` (relative to the folder the caller works in, or `~/…` in its home), anchored
  on the sandbox folder (the Superagent's home: its person's folder) and opened one folder at a
  time without links, a regular UTF-8 file of at most 16 KiB, and stores it as an agent secret of
  the sandbox (a key block with literal `\n`) with no hosts, no `.env` allowance, not for
  production. It needs the person's write access, never replaces a name, refuses
  `VIDOC_API_KEY`, is audited `vault.agent.create` with the agent as actor, publishes
  `secrets.updated` for the sandbox (SPEC-209), deletes the file only
  with `delete_file`, and never returns the value.
- MCP `secret_state_restore {name, path}` (SPEC-271, tasks only) → `{restored, path, version, files,
  bytes, next}`: writes the agent state into `path`, a `~/…` folder of the sandbox home (missing
  or empty; reached from the canonical sandbox folder one folder at a time without links, created
  when missing), unpacked into a fresh sibling folder renamed into place, with each file's
  permission bits (setuid, setgid, sticky dropped). Refused (409) while the recorded copy exists
  and is current, or for another path; a newer version (a replace from the laptop) replaces the
  recorded folder; a recorded copy that is gone is restored again. Audited `vault.state.restore`
  as the task. Never returns content.
- MCP `secret_state_save {name}` (SPEC-271, tasks only) → `{saved, version, files, bytes,
  skipped?, note?}`: packs the restored folder (links and special files left out and named) as the
  next version, compare-and-set on the version (409 when the person replaced it and it was not
  restored since, or another save won). Audited `vault.state.save`.
- MCP `secret_verify {secret, sha256}` (SPEC-178, the Superagent only; `sha256` may be
  `sha256sum`'s line) →
  `{secret, match: exact|trailing_newline|escaped_newlines|different, lines?, meaning}` (`lines`
  on a match only): whether the
  candidate whose SHA-256 is given is the secret's value, without a final line break, or with its
  line breaks as the literal `\n` the vault holds; never the value or a hash Yulius computed from
  it. Production secrets are refused; audited once per vault generation, sandbox, caller, secret
  and candidate (`vault.agent.verify`). Task agents are not served `secret_verify`.
