# Drive Yulius from your laptop

You can run a Yulius instance from your own computer, without opening its web UI: ask your local
Claude Code (or any agent) "import my repo", "make a task", "restart #12", or script it with the
`yulius` CLI. Both use the instance's remote MCP with a personal API token
([SPEC-247](../.ai/specs/SPEC-247-drive-yulius-fully-from-a-local-agent-cl.md),
[ADR-0188](decisions/0188-remote-control-uses-scoped-personal-api-tokens.md)).

You need the instance's URL (here `https://yulius.example.com`) and one visit to its web UI to
make the token. Everything after that happens on your laptop.

## 1. Make a token

Open **Settings → Connect your local agent** in the web UI. Name the token after where it will
live ("laptop Claude Code") and pick a scope:

- **Operate**: everything you may do yourself: import and onboard repositories, tasks, CI, file
  changes, automations, secret bindings.
- **Read only**: lists, tasks, transcripts, CI and files. It changes nothing, not even through
  the REST API.

The token is shown once, with the two commands that use it. Yulius stores only its fingerprint.
The list shows when each token was last used; **Revoke** ends a token at once. A token never
gives more than your own access: on each project, your GitHub permission decides what you may do,
as it does in the web UI.

## 2. Connect your agent

Claude Code:

```sh
claude mcp add --transport http yulius https://yulius.example.com/mcp \
  --header "Authorization: Bearer yul_…"
```

Any agent that speaks MCP over streamable HTTP can use the same URL and header. Then ask in plain
words. The server tells the agent how its tools fit together.

The CLI, for shells, scripts and agents without MCP:

```sh
yulius remote login https://yulius.example.com   # paste the token when it asks
yulius remote status                             # who the token acts for, and its scope
```

`--token-stdin` reads the token from stdin instead of asking; `yulius remote logout` forgets it
(revoke it on Settings). `yulius project list` lists the projects the token can see.

`yulius remote login` checks the token before it stores it, in
`~/.config/yulius/remote-credentials.json` (readable only by you). This file is separate from
the token of `yulius login`; `yulius onboard` and `yulius secrets import` use that one when you
have it, else this one. Inside a GitHub checkout,
`--project` defaults to its `origin`. Pass `--project owner/name` (or set `YULIUS_PROJECT`)
anywhere else; `--server` (`YULIUS_SERVER`) picks the instance when several are stored.

**When the instance moves to another URL** the CLI follows by itself (SPEC-466): the old URL
answers with a redirect that says it is a move (`X-Yulius-Moved-To`), and `yulius remote` and its
shortcuts (`yulius project`, `task`, `ci`, `vars`, `secrets list` and `delete`) then keep your
sign-in under the new URL, print `yulius: <old URL> moved to <new URL>; the saved sign-in follows
it.` once and repeat the call there. The token stays the same, and a command that still names the
old URL (`--server`, `YULIUS_SERVER`) reaches the new one. Only that redirect is followed: the
header must name an `https` address alone (plain `http` only between two servers on your own
computer) and lead to the same path there; your token is never sent anywhere else a response
points, and a move onto a URL where you saved another sign-in is not followed. Once the old host
is gone nothing redirects any more: run `yulius remote login <new URL>` on a computer that had
not followed yet. If the CLI cannot connect to a URL it followed, the error names the URL the
sign-in came from. If the target answers with an HTTP error, the CLI reports that error alone.
After an undone move, sign in at the old address with `yulius remote login <old URL>`. It asks
for the token because the old name may now belong to someone else. With the same token, the CLI
confirms that the sign-in is back and the new URL leads to it. With a newly issued token, the
sign-in that followed the move stays at the new URL. `yulius remote logout --server <new URL>`
forgets that sign-in and every alias leading to it. Claude Code's own
connection does not follow a move: `claude mcp remove yulius`, then add it again with the new
URL as above. `yulius login`, `yulius onboard` and `yulius secrets import` take the new URL with
`--server`.

## 3. Onboard this folder: one request, nothing else from you

Your project works from your laptop: a GitHub checkout, its deploy scripts, its GitHub Actions,
keys in `.env` files and under `~/.ssh`. Sign the CLI in once with the operate token
(`yulius remote login <url>`), then say to your Claude Code, in that folder:

> Onboard this into Yulius.

The server's instructions tell your agent what to do ([SPEC-256](../.ai/specs/SPEC-256-user-should-be-able-to-smoothly-onboard.md),
[ADR-0194](decisions/0194-an-operate-token-confirms-for-its-person-s-laptop-onboarding.md)):

1. **Send the folder.** `yulius onboard . --yes --sessions all` adds the project and uploads its
   unpublished branches, uncommitted work and your Claude Code sessions of it (secrets are
   redacted on your laptop first). The onboarding task reverse-engineers the docs from the code,
   its history and these sessions.
2. **Move the keys.** Your agent finds what the project builds, tests and deploys with:
   `secrets.*` in `.github/workflows`, deploy scripts and their docs, `.env*` files, the hosts and
   keys in `~/.ssh/config` its deploys use, cloud CLI credentials. It never reads a value into the
   conversation: it passes files to the CLI, which shows names only.

   ```sh
   yulius secrets import --to agent --sandbox acme/shop --yes --env-files \
     .env --from-file DEPLOY_SSH_KEY=~/.ssh/deploy_ed25519
   ```

   `--yes` sends without the typed `yes`, and only with the operate token made for your agent
   (a `yulius login` token or a read token is refused). `--from-file NAME=PATH` takes a whole
   file (a PEM or OpenSSH key keeps its lines; other values must be one line, so a JSON key is
   compacted first, `jq -c . key.json > one-line.json`). `--env-files` lets the project's agents
   copy them into git-ignored `.env` files with `secret_copy_to_env` from the start, as ssh and
   deploy scripts need; agents already bind the hosts they need themselves. A secret that exists
   is skipped, never overwritten. Your agent then describes each one (`secret_update`).
   A value that is ordinary text (a configuration word such as `production`, a host name, an
   e-mail address, a URL without credentials) is skipped and named, and so is, with `--yes`, a
   value that a tracked file of the project's checkout holds (run it there; at the terminal you
   are asked): a secret's value is masked as `[secret:NAME]` wherever it appears, so such values
   belong in configuration or the hand-over
   ([SPEC-274](../.ai/specs/SPEC-274-agent-secrets-refuse-plain-words-that-ma.md),
   [ADR-0204](decisions/0204-secrets-import-refuses-ordinary-text-and-an-operate-token-deletes.md)).
   A secret imported by mistake is deleted with `yulius secrets delete NAME` (`secret_delete`).

   A `.env` also holds values that are not secrets: a region (`OVH_ENDPOINT=ovh-ca`), an
   environment name (`production`), account and project ids, base URLs, a contact address. They
   go to the project's **variables** instead, which every task of the project has in its
   environment, in plain, as do its CD runs (production: those its `[cd.<name>]` names) ([SPEC-275](../.ai/specs/SPEC-275-project-variables-non-secret-values-regi.md),
   [ADR-0203](decisions/0203-project-variables-are-plain-per-project-values-in-task-runs.md)).
   The import moves some of them itself: instead of skipping ordinary text, it sends a plain entry
   shorter than 8 characters or ordinary text (SPEC-274's rule) as a variable with the secrets,
   shown as `~ NAME  not a secret (a configuration word): a project variable` (`--no-vars` skips
   them as before). A name that says it is a credential (`…_KEY`, `…_TOKEN`, `…_PASSWORD`, …)
   never becomes a variable: its value is imported as a secret, or skipped when it is ordinary
   text. Values the rule cannot tell from a secret, such as account and project ids, stay with
   the secrets; your agent sets those, and any other, directly:

   ```sh
   yulius vars set OVH_ENDPOINT=ovh-ca --description "OVH region"
   yulius vars import config.env      # NAME=value lines; a comment above one is its description
   yulius vars list                   # NAME=value, in plain
   yulius vars delete OLD_FLAG
   ```

   (`variables_set`, `variables_list`, `variable_delete`.) A variable never takes the name of an
   agent secret of the project, and `set`/`import` refuse a credential's name before sending.
3. **Move the operator state.** A deploy tool that keeps live state on your laptop (a folder with
   an inventory database, pinned host keys, rollout folders and receipts, configs) sends each such
   folder as an *agent state* of the project, without reading it
   ([SPEC-271](../.ai/specs/SPEC-271-laptop-onboarding-move-a-project-s-opera.md),
   [ADR-0200](decisions/0200-operator-state-is-a-sealed-agent-state-with-one-writer.md)):

   ```sh
   yulius secrets import --to agent --sandbox acme/shop --yes \
     --state SHOP_OPERATOR=~/.shop-operator --state SHOP_TOOLS=~/.local/share/shop/tools
   ```

   The CLI packs each folder (or sends a `.tar.gz` of one) with its files' modes, up to 64 MiB
   packed and 512 MiB unpacked, and shows names, file counts and sizes only; a link or special
   file in the folder refuses it. Yulius keeps it encrypted in the vault, as agent secrets are, and
   audits each send and download as you, each restore and save as the task. The onboarding task restores it where the project's tools expect it,
   in the sandbox home (`secret_state_restore`, for example `~/.shop-operator`), which later tasks
   keep, and saves it back after each rollout (`secret_state_save`). From the restore on, the
   sandbox's copy is the one written to: your laptop is no longer the writer, so stop running
   rollouts from that folder. A second send of the same state is refused once it is restored, so
   the two copies never fork; `--replace-state` overwrites the sandbox's copy on purpose.
   `yulius secrets state-get SHOP_OPERATOR --out shop-operator.tar.gz` downloads the newest saved
   copy. When the project deploys from Yulius CD, its `[cd.<name>]` names the state
   (`states = ["SHOP_OPERATOR"]`): each deploy restores the vault's newest version into its own
   run (`$YULIUS_STATE_SHOP_OPERATOR`, production included, never a task's copy) and saves a new
   version after it, failed deploys too, audited as `cd:<environment>`
   ([ADR-0207](decisions/0207-cd-runs-restore-and-save-agent-states-under-one-hold.md)). From the
   first such save the vault's copy is the one written to, so a send without `--replace-state` is
   refused even before any task restored it, and a send while a deploy holds the state is refused
   whatever you pass. Deploys that build and ship images (`docker buildx`, `docker load`, then
   SSH to the machines) run as they did on your laptop: dev deploys use the sandbox's Docker,
   production deploys an engine of their own that no agent reaches
   ([ADR-0208](decisions/0208-production-cd-runs-use-a-production-holder-with-its-own-docker-engine.md)).
4. **Hand over and start.** Your agent writes what it learned, without values: which secret is
   which, which state goes where in the sandbox home, the hosts and commands deploys use, what
   only ran on your laptop, what it could not find. `yulius project onboard --notes handover.md` (`onboarding_start` with `notes`) adds it to
   the onboarding task's request and starts it.

The onboarding task then adapts the format, writes the docs, moves CI into Yulius CI and CD into
`[cd.dev]`/`[cd.prod]` (and a `[cd.<name>]` with its `stage` per further target) with the
imported keys, and merges its pull request on green. It asks you
(`needs_you`) only for what neither the keys nor the hand-over hold. Production deploys stay
yours. Follow it with "how is the onboarding doing?" (`tasks_list`, `task_get`).

## 4. Onboard a GitHub repository without a checkout

What to ask your agent, with the tool it calls and the CLI command that does the same:

| Step | Ask your agent | Tool | CLI |
| --- | --- | --- | --- |
| See what you can add | "Which repositories can I add to Yulius?" | `repositories_list` | `yulius project repositories` |
| Import it | "Import acme/shop" | `project_import` | `yulius project import acme/shop` |
| See what onboarding does | "What will onboarding do?" | `project_get` | `yulius project get` |
| Start onboarding | "Start its onboarding" | `onboarding_start` | `yulius project onboard` |
| Follow it | "How is the onboarding task doing?" | `tasks_list`, `task_get`, `session_read` | `yulius task list`, `yulius task get 1`, `yulius task transcript 1` |

The onboarding task adapts the repository to Yulius: docs, gates and Yulius CI, in its own pull
request, which it delivers on green. New tasks wait until it is done. An admin of the project can
skip it with `onboarding_skip`.

### Set up or change CI yourself

Yulius CI is configured by `[[ci.jobs]]` in the repository's `yulius.toml`. To change it, or any
other file, without a task:

1. Read the file: "show me yulius.toml" (`project_files`, `project_file_read`; `yulius project files`,
   `yulius project cat yulius.toml`).
   What it reads has the project's agent secrets masked as `[secret:NAME]`, as every tool
   result does; do not write such a masked copy back.
2. Change it: "add a job that runs `cargo test`" (`project_change`). Yulius commits your whole
   new file as you, on a new branch `yulius/change-…`, and opens a pull request into the
   integration branch. From a checkout's root, `yulius project change -m "ci: run cargo test"
   yulius.toml` sends your local copy.
3. Follow the CI on it: "how is CI on that pull request?" (`ci_runs`, `ci_run`; `yulius ci runs`,
   `yulius ci run <id>`).
4. Merge it once it passed: "merge it" (`change_merge`; `yulius project merge <number>`). A run
   that is pending or failed is refused, with its state.

Changes never touch a running task's files or the sandbox's checkout
([ADR-0189](decisions/0189-remote-file-changes-are-commits-on-a-change-branch-with-a-pull-request.md)).
For anything that needs judgment ("make the tests pass on macOS"), create a task instead.

### Secrets

Values never pass through an agent. Add them on the Secrets page, or from a dotenv file or key
files with `yulius secrets import --to agent --sandbox acme/shop .env` (section 3 for an agent doing
it unattended). Your agent manages names and
bindings: `secrets_list` (`yulius secrets list`), `secret_update` (bound hosts, description)
and `secret_hosts_answer` (allow or dismiss the hosts a task asked for), each acting on the
secret of that name `secrets_list` shows (the project's, else your personal one, else a global one,
each switched on for the project; not the instance's Vidoc key; SPEC-287), and deletes one of the
project's own secrets by name: `secret_delete` (`yulius secrets delete NAME`), audited with the
token, never showing the value (SPEC-274). A secret you allow use by use ("Let agents set it up"
off) is the exception: sending it to a new host reads it, so your agent can describe it and
dismiss a request, and you allow a host, `.env` copies or production deploys on the Secrets
page, after your
two-factor code (ADR-0317). Non-secret values are project variables (section 3):
the Secrets page's Variables tab, or `yulius vars`.

## 5. Day-to-day

`yulius task create` defaults to Claude Code with Opus 5.5 at High effort. To select another
provider or request a random draw, use `yulius remote call task_create` with a model or harness.

| Ask your agent | Tool | CLI |
| --- | --- | --- |
| "Make a task: add a /health endpoint" | `task_create` | `yulius task create "Add a /health endpoint"` |
| "What are my tasks doing?" | `tasks_list` | `yulius task list --scope active` |
| "Tell #12 it may use the staging database" | `task_message` | `yulius task message 12 "…"` |
| "Restart #12" | `task_restart` (Continue; stop it first if it runs) | `yulius task restart 12` |
| "Stop #12" / "archive it" / "delete it" | `task_stop`, `task_archive`, `task_delete` | `yulius task stop 12`, `archive`, `delete` |
| "Run #13 after #12" | `task_update` (a task that has not started) | `yulius remote call task_update '{"number": 13, "after_task": 12}'` |
| "Get back #13's deleted screenshots" | `attachments_trash` (`restore`, `into`) | `yulius remote call attachments_trash '{"restore": 13, "into": 14}'` |
| "Pause #12" / "resume it" / "start #13 now" | `task_pause`, `task_unpause`, `task_start_now` | `yulius remote call task_pause '{"number": 12}'` |
| "Rename #12" / "change what #13 will do" (not started) | `task_edit` | `yulius remote call task_edit '{"number": 13, "prompt": "…"}'` |
| "Run #14 before #12" (both queued) | `tasks_reorder` | `yulius remote call tasks_reorder '{"numbers": [14, 12]}'` |
| "Pause all my tasks" / "stop everything" / "tell all tasks …" | `tasks_bulk` | `yulius remote call tasks_bulk '{"do": "pause", "all": true}'` |
| "What is waiting for me, and why?" | `tasks_list` with `scope: needs_you` | `yulius remote call tasks_list '{"scope": "needs_you"}'` |
| "What is #12 doing right now?" | `session_read` with `tail: true` | `yulius remote call session_read '{"task_number": 12, "tail": true}'` |
| "Tell #12 the answer is yes" / "that request is settled" / "send the held prompt of #12" | `task_message`, `task_question_dismiss`, `task_held_prompt` | `yulius remote call task_question_dismiss '{"number": 12}'` |
| "Merge #12" / "why isn't #12 merging?" / "what's in the merge queue?" | `task_merge`, `task_delivery` (`merge`), `merge_queue` | `yulius remote call task_merge '{"number": 12}'` |
| "Which subscription is #12 on?" / "move it to Team Max" / "use Sonnet for #12" | `task_get`, `subscriptions`, `task_switch`, `task_model` | `yulius remote call task_switch '{"number": 12, "subscription": "Team Max"}'` |
| "Is Yulius up to date?" / "is the server loaded?" | `instance` (updating and restarting are the Superagent's, for a superadmin) | `yulius remote call instance '{}'` |
| "Run #12's checks first" | `ci_prioritize` | `yulius remote call ci_prioritize '{"run_id": "…"}'` |
| "Close out #12, it is merged" | `task_close` | `yulius remote call task_close '{"number": 12}'` |
| "What's #12's pull request and checks?" | `task_delivery` | `yulius task delivery 12` |
| "Why did CI fail?" | `ci_runs`, `ci_run` (failed jobs first; `job` for one job's output), `ci_rerun` | `yulius ci runs`, `yulius ci run <id> [--job <name>]`, `yulius ci rerun <id>` |
| "Every night, update the docs" | `automation_create`, `automations_list`, … | `yulius remote call automation_create '{…}'` |
| "Deploy dev" | `cd_status`, `cd_deploy` (dev-stage environments only) | `yulius remote call cd_deploy '{"environment": "dev"}'` |
| "Set the region to ovh-ca" | `variables_list`, `variables_set`, `variable_delete` | `yulius vars list`, `yulius vars set OVH_ENDPOINT=ovh-ca` |

`yulius remote tools` lists every tool your token may call. `yulius remote call <tool> '<JSON>'`
calls any of them. `--json` prints a tool's record instead of its text. The CLI exits 0 when the
tool did its work, 1 when the tool refused (its message says why), and 2 when the request reached
no tool (no token, a revoked token, the network).

## Limits and safety

- 120 requests a minute per token; tools create at most 20 tasks an hour per project.
- Production deploys are a person's action on the project's CD page
  ([ADR-0110](decisions/0110-only-a-person-deploys-production.md)).
- Every change made through a token is in the audit log as `remote:<your login>`, with the tool
  and the token, without its arguments.
- An operate token can add agent secrets that the project's agents may copy into `.env` files
  (`yulius secrets import --yes --env-files`); each create and allowance is audited as you.
- An operate token can set and delete project variables; each create, change and delete is
  audited as you (`variable.*`, with the name, never the value).
- An operate token can send agent states (`--state`) and download them (`state-get`); each send,
  replace and download is audited as you, each restore and save as the task, and a CD run's as
  `cd:<environment>` (`vault.state.restore`, `vault.state.save`, with the run).
- A lost laptop: revoke its token on Settings. Disabling a person refuses all their tokens.
