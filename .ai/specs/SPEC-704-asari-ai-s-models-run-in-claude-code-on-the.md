---
yulius-task: 43eee2ef-8d94-4f1e-a19e-0c8e462c893e
status: done
---

# SPEC-704: Asari AI's models run in Claude Code on the project's ASARI_API_KEY

ADR: [0489](../../docs/decisions/0489-asari-ai-models-run-in-claude-code-on-the-projects-vault-key.md)

## Goal

A person can start a task on an Asari AI model from the composer of a sandbox whose project holds
the agent secret `ASARI_API_KEY` bound to Asari's API host. The task runs Claude Code against
Asari's Anthropic-compatible route, authenticated by that secret through Yulius's egress proxy,
without a Claude subscription and without the key's value ever reaching code, logs, the task's
text or the agent. The request of task #687 (MrFishPL, 2026-12-09): "Dodaj Asari AI do modeli w
Yuliusie", with DeepSeek Fast as the model to try first.

## Context

Source observations (2026-12-10):

- Asari AI's official documentation (`https://docs.asari.ai/llms.txt`, pages `models`,
  `api-reference/introduction`, `integrations/claude-code`, `inference/fast-mode`) lists exactly
  one model: **DeepSeek V4.1 Flash**, id `deepseek-v4.1-flash-1017`, context 1,048,576 tokens,
  max output 393,216. The serving base URL is `https://api.asari.ai/api/v1/serving`; the
  Anthropic Messages route is `/anthropic/v1/messages`. The Claude Code integration sets
  `ANTHROPIC_BASE_URL=https://api.asari.ai/api/v1/serving/anthropic`, `ANTHROPIC_API_KEY`, and
  `ANTHROPIC_MODEL` plus `ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU}_MODEL` to the model id, because
  "any request that still names a Claude model fails".
- "Fast mode" is a request option (`service_tier: "priority"`, twice the price), not a model; the
  models page says it "isn't offered on this model yet".
- `GET https://api.asari.ai/api/v1/serving/models` with the project's key (host `api.asari.ai`
  bound by a person on 2026-12-10) answered 200 in 0.64 s with one model:
  `deepseek-v4.1-flash-1017`, `root: deepseek-ai/DeepSeek-V4.1-Flash-1017`. **No DeepSeek Fast
  variant exists in the docs or the key's catalog**, so, as the requester asked, no variant is
  guessed or substituted and the live end-to-end prompt was not run (Decisions).
- Yulius today: a task runs one of three harnesses (`Harness`, `crates/yulius-domain/src/harness.rs`),
  each bound one-to-one to a subscription provider (`Provider`). Every Claude Code launch needs a
  Claude account: `plan_claude` takes only `Credential::ClaudeOauthToken` and sets
  `CLAUDE_CODE_OAUTH_TOKEN` (`crates/yulius-harness/src/launch.rs`); task creation refuses without
  one (`ensure_agent_account`, `account_gate.rs`); `launch_attempt` places the run on an account
  (`supervisor/launch.rs`, `placement.rs`).
- Agent secrets reach a run as placeholders `NAME=yulius-secret-NAME` (`vault_run_setup`); the
  egress proxy replaces a placeholder in any request header, path or query only for the hosts a
  person bound to that secret (`vault/runtime.rs` `decide`). `api.asari.ai` is not in the proxy's
  bypass list, so Claude Code's requests to it are intercepted.
- Claude Code 2.1.337 asks once whether to use an `ANTHROPIC_API_KEY` it finds and remembers the
  answer in its config as `customApiKeyResponses.approved`, keyed by the key's last 20
  characters (`yEe(e){return e.trim().slice(-20)}` in its binary).
- The composer's models are a static list grouped by provider (`web/assets/models.js`), and the
  server accepts any well-formed model id; `Harness::implied_by` already gives Claude Code to an
  id without a known prefix.

In scope: the Asari provider and its one documented model in the domain, the Claude Code launch,
task creation and start, the selector, tests and documents. Non-goals: Asari through Codex (its
Responses route is stateless and forbids Codex's web search), Asari's fast mode (not offered on
the model), Asari usage or cost readings, a per-person Asari key, other OpenAI-compatible
providers.

## Requirements

- **ASR-001** The domain knows Asari AI: its display name, its Anthropic base URL,
  the secret name `ASARI_API_KEY`, the host `api.asari.ai`, and its models as the docs list them
  (now only `deepseek-v4.1-flash-1017`, "DeepSeek V4.1 Flash"). A model of Asari implies Claude
  Code and runs on Asari; any other model keeps today's harness and provider.
- **ASR-002** A Claude Code launch of an Asari model sets `ANTHROPIC_BASE_URL` to Asari's
  Anthropic route, `ANTHROPIC_API_KEY` to the placeholder `yulius-secret-ASARI_API_KEY`, and
  `ANTHROPIC_MODEL`, the four `ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU,FABLE}_MODEL` aliases and,
  forced (`CLAUDE_CODE_SUBAGENT_MODEL_FORCE=1`), `CLAUDE_CODE_SUBAGENT_MODEL` to the model, so no
  subagent names a Claude id; it sends no
  `--effort`, carries no `CLAUDE_CODE_OAUTH_TOKEN` and no other secret environment, and its
  reviewer agents run on the same Asari model (a Claude id would fail on Asari). The key's value
  never enters the launch plan.
- **ASR-003** The agent's Claude config approves the placeholder key (its last 20 characters in
  `customApiKeyResponses.approved`) before an Asari launch, so the session never stops at Claude
  Code's "use this API key?" question; an existing approved or rejected list is otherwise kept.
- **ASR-004** Creating or starting a task on an Asari model needs no Claude subscription. It needs
  the agent secret `ASARI_API_KEY` applying to the task's runs and bound to `api.asari.ai`;
  without it a person's creation or start is refused (409 `asari_key_required`) with a sentence
  naming the secret, the host and the Secrets page, and a start nobody is asked about (an
  automation's, a chain's) fails as a precondition at its launch, before anything is placed or
  spawned. The run records no account, so no subscription's capacity, rotation, limit or
  sign-in state is read or changed by it.
- **ASR-005** An Asari run that Asari refuses (401/403) or limits (429, 402), its own or a
  subagent's, ends its turn; its session stays and the task asks a person (Needs you) in a
  sentence naming Asari and the reason, which ends once the agent works again. No Claude account
  is marked signed-out or limited, and the task is not moved to a subscription: the pool neither
  holds an Asari prompt nor moves the run at a turn's end, and a person's move, "Continue on" a
  subscription or a fork onto one is refused (409). A fork runs the model it is given, so a fork
  without one needs a Claude subscription. Claude Code records Asari's 429 and 402 without
  Claude's limit structure, in the session's transcript or a subagent's: a run on Asari reads
  them as its limit (a subagent's as its cut-off), a run on a subscription ignores them as
  before, and the request quotes Asari's words. A workflow agent's such record is not read; the
  session's own next request meets the same refusal. A task its person sets to an Asari model
  (which needs ASR-004's key) leaves the pool: a Switch with no subscription named restarts its
  run on Asari (Task details names Asari AI), and a task waiting for Claude capacity with no run
  starts there at once; one held with a live run waits as the pool decides until that Switch or
  until the pool moves it (another subscription has room again), which then goes onto Asari,
  so a prompt in Claude Code's queue is never lost; the session and Task details name Asari AI.
  The pool's idle move of such a run lands on Asari too and counts as a move, not as a failed
  move to the subscription it aimed at. A review round on Asari names and records the Asari
  model its reviewer runs on.
- **ASR-006** A sandbox's view says `asari: true` when the project's own ASR-004 secret, or a
  global one switched on for it, is configured (a person's own key is not read, so every member
  sees the same list); a person's create, change or delete of an agent secret is announced
  (`secrets.updated`, as an agent's request is), and every open page reads it again. The composer
  lists an "Asari AI" group with DeepSeek V4.1 Flash (no effort levels) only in such a sandbox,
  and Settings when one of the person's sandboxes is one; choosing it sends
  `model: deepseek-v4.1-flash-1017` and no harness, and the page asks for no subscription. A
  saved Asari choice in a sandbox without the key starts on the default model and stays saved.
- **ASR-007** The product, architecture and API documents, the changes log and ADR-0489 describe
  the provider; no key value is written anywhere in the repository, tests use placeholders only.

## Plan

- [x] Read the product context and related work, then write and validate the spec
- [x] The domain knows Asari AI and its DeepSeek V4.1 Flash, which implies Claude Code
- [x] A Claude Code launch on Asari: base URL, key placeholder, model aliases, no subscription token
- [x] The agent's Claude config approves Asari's key placeholder, checked on the real Claude Code
- [x] Slice 1 reviewed, findings fixed test-first, and merged
- [x] An Asari task is created and started without a Claude subscription when ASARI_API_KEY is bound
- [x] An Asari run's refusals and limits stay off the Claude pool
- [x] A fake-agent integration test runs an Asari task end to end and reads its answer
- [x] Slice 2 reviewed, findings fixed test-first, and merged
- [x] The composer and Settings offer DeepSeek V4.1 Flash where the sandbox's Asari key is configured
- [x] Product, architecture, API documents, ADR-0489 and the changes log describe Asari AI
- [x] Independent review in a fresh session, findings fixed test-first
- [x] Every gate green, docs and the changes log updated

## Acceptance criteria

- **AC-1** (ASR-001) `deepseek-v4.1-flash-1017` resolves to Asari and Claude Code; `claude-opus-5-5`,
  `gpt-6.2-astra`, `gemini-4-neon` and an unknown id resolve as before.
- **AC-2** (ASR-002) The launch plan of an Asari task has the seven `ANTHROPIC_*` variables with the
  placeholder and the two forced subagent-model variables, `--model deepseek-v4.1-flash-1017`, no `--effort`, empty secret environment, and
  reviewer agents on the Asari model; a Claude task's plan is unchanged. A launch request that
  pairs an Asari model with a subscription credential, or a Claude model with Asari, is refused.
- **AC-3** (ASR-003) After the config step the config holds the placeholder's last 20 characters
  in `approved`, once, beside earlier entries; a real Claude Code 2.1.337 started with that config
  against a local stub of the Anthropic route sends its first request with
  `x-api-key: yulius-secret-ASARI_API_KEY` and shows no key question.
- **AC-4** (ASR-004) With the secret bound, an Asari task starts on an instance without any Claude
  account, its attempt has no account, and its run environment holds the placeholder. Without the
  secret, or with the secret but not bound to `api.asari.ai`, creation answers 409
  `asari_key_required` naming `ASARI_API_KEY` and `api.asari.ai`, and an automation's start fails
  as a precondition with no run.
- **AC-5** (ASR-005) A transcript with Asari's 401, 402 or 429 (the records Claude Code 2.1.337
  writes for Asari's route), or a reviewer cut off, leaves every account's state unchanged, keeps
  the one run, and asks a person naming Asari in Asari's words; turns end without a move beside a
  healthy Claude subscription and run without one; a move, Continue on or fork onto a
  subscription answers 409. A Claude task set to the Asari model is switched onto Asari, one
  waiting for capacity with no run starts there, and one held with a live run stays held until
  its person's Switch or the pool's own move, each onto Asari and named so; the model change
  without the key answers 409 `asari_key_required`.
  Continue and a typed wake of a parked Asari task, and Start now of a chained or prepared one,
  run on Asari on an instance with no Claude subscription.
- **AC-6** (ASR-006) The sandbox list and view say `asari` only once `ASARI_API_KEY` is bound to
  `api.asari.ai`. In the browser mock, a sandbox without the key shows no Asari group; with it
  the group shows DeepSeek V4.1 Flash with no effort choice and no Connect Claude, and a started
  task submits the model and no harness or effort; a saved choice shows Opus 5.5 where the key
  is missing; deleting the key in Secrets, or its announced removal elsewhere, takes the group
  away without a reload; Settings shows none when no sandbox has the key; a start after the key
  went away says to add it. A person's create, change and delete of an agent secret each
  publish one `secrets.updated`. A person's
  own `ASARI_API_KEY` leaves `asari` false. `models.js` lists exactly the server's
  `asari::MODELS`.
- **AC-7** (ASR-007) The repository's secret scan and `git grep` find no key value; docs updated.

## Test plan

- Unit: `yulius-domain` (catalog, implication), `yulius-harness/tests/launch.rs` (Asari plan,
  mismatches), `claude_config` (approval merge).
- Integration (`crates/yulius/tests`, fake agent): creation refused without the secret, an Asari
  task starting without a Claude account with the placeholder in its environment, the fake
  agent's answer read back as the task's reply, refusals and limits kept off accounts.
- Real CLI: Claude Code 2.1.337 in a PTY against a local stub of `/v1/messages`, recording the
  request headers (no real key, no Asari call).
- e2e: `model-choices.e2e.ts` cases for the Asari group shown and hidden.
- Live: one neutral prompt on Asari only if a DeepSeek Fast id is confirmed (it was not).

## Decisions

- **DeepSeek Fast is not added.** Neither the docs nor `GET /models` name a Fast variant, and fast
  mode is not offered on the one model. The requester asked to report this rather than
  substitute; the person who bound the host repeated it ("only if the id or docs unambiguously
  confirm DeepSeek Fast"). The documented model, DeepSeek V4.1 Flash, is added as itself, never
  labelled Fast, as the request's first part asks for Asari's supported models. When Asari lists a
  Fast variant, adding it is one catalog entry.
- **Claude Code, not Codex, runs Asari models.** Both are documented by Asari. Claude Code is
  Yulius's default harness with goal mode, hooks and reviewers; Asari's Responses route is
  stateless (no `previous_response_id`) and refuses Codex's web search. A Codex path can follow.
- **The project's vault secret, not a subscription account, authenticates.** The request names the
  vault's `ASARI_API_KEY`; accounts are instance-wide and hold their credential, which would copy
  the key out of the vault. The proxy already substitutes placeholders for bound hosts only, so
  the agent never holds the value. Recorded in ADR-0489 with the rejected alternatives.
- **`ANTHROPIC_API_KEY` as documented, pre-approved, rather than `ANTHROPIC_AUTH_TOKEN`.** The
  docs configure `ANTHROPIC_API_KEY` (`x-api-key`); a Bearer token on the Anthropic route is
  undocumented and could not be tried without a live call.
- **No effort levels.** Claude Code's `--effort` maps to Claude reasoning settings that Asari does
  not document for this model, so Yulius passes none and a task's effort does not apply. Claude
  Code 2.1.337 still sends its own default (`output_config: {"effort": "high"}`, `thinking:
  {"type": "adaptive"}`, the effort beta; review round 1, measured against the stub), and a
  reviewer agent's `effort` is sent as given. Whether Asari's Anthropic route accepts those
  fields is unverified: no live model call was made (Context).
- **Asari's stop asks a person; the session stays.** A limit or refusal of a subscription moves
  the task or pauses it until the pool can place it; an Asari run has nowhere to move, and a
  pause would wait for a subscription that never comes. Failing the task would lose the session.
  Claude Code stays at its prompt after the API error, so the task keeps its run and asks a
  person (the request Yulius already opens for a limit nothing says the end of), naming Asari
  and, for a refusal, the secret to check; the agent's next work ends it.

## Evidence

- 2026-12-10 `curl -H "Authorization: Bearer yulius-secret-ASARI_API_KEY"
  https://api.asari.ai/api/v1/serving/models` (placeholder substituted by the egress proxy):
  HTTP 200 in 0.64 s, one model `deepseek-v4.1-flash-1017`.
- 2026-12-10 real Claude Code 2.1.337 in a PTY (probe kept in `target/spec-704/probe/drive.py`),
  configured as an Asari run (`ANTHROPIC_BASE_URL=http://127.0.0.1:<stub>/api/v1/serving/anthropic`,
  `ANTHROPIC_API_KEY=yulius-secret-ASARI_API_KEY`, the model for all four model variables) against a
  local stub of the Messages API, no Asari call:
  - without an approval the session opens on "Detected a custom API key in your environment …
    Do you want to use this API key? Yes / ❯ No (recommended)"; typing a prompt answers No, the key
    lands in `rejected` and no request is sent;
  - with `customApiKeyResponses.approved = ["secret-ASARI_API_KEY"]` no question shows; the first
    request is `POST /api/v1/serving/anthropic/v1/messages model=deepseek-v4.1-flash-1017
    stream=True tools=13 x-api-key='yulius-secret-ASARI_API_KEY' authorization=None`, and the
    stub's streamed answer shows in the session.
- `scripts/cargo nextest run -p yulius-domain -p yulius-harness -p yulius-app -p yulius --lib`:
  2393 passed on `a0cc6a156`. `yulius-harness` tests: 282 passed. Mutation by hand: the wiring's
  approval disabled fails `an_asari_run_is_planned_without_an_account_and_its_key_is_approved`.
- Review round 1 (request changes) answered in `addfc3ffe`: `-p yulius-domain -p yulius-harness
  -p yulius-app` 1750 passed, `-p yulius --lib` 770 passed. Hand mutations: the approval bypass
  removed from `claude_model_args` fails 4 launch tests, the Asari effort filter removed fails
  `an_asari_launch_points_claude_code_at_asari_with_the_key_placeholder`.
- Review round 2 (request changes: no Fable alias). Real Claude Code 2.1.337 `-p` against a stub
  that answers with an Agent tool call (`target/spec-704/probe/sub_run.sh`): the Agent tool's
  `model` enum is `[sonnet, opus, haiku, fable]`; with `ANTHROPIC_DEFAULT_FABLE_MODEL` set, a
  `fable` subagent's request names `deepseek-v4.1-flash-1017` (the reviewer saw
  `claude-fable-5-2` without it); a subagent whose definition pins `claude-opus-5-5` still sends
  `claude-opus-5-5` with `CLAUDE_CODE_SUBAGENT_MODEL` alone, and `deepseek-v4.1-flash-1017` once
  `CLAUDE_CODE_SUBAGENT_MODEL_FORCE=1` is added. The launch test lists all nine variables and
  failed before `asari_env` set the three new ones.
- Slice 2 (`373cf6b90`, `e3df74241`), test-first: `crates/yulius/tests/asari.rs` (fake agent, real
  processes) failed before each change: the creation refusal (`AccountRequired` instead of
  `asari_key_required`), the start without a subscription (refused), the limit and refusal tests
  (no request), the fork without a model (accepted), the turn's-end test with real hooks (the
  first Stop switched the run: `exit_reason: "switched"`), the cut-off reviewer (no request).
  `scripts/cargo nextest run -p yulius-app -p yulius-server -p yulius`: 4532 passed. Hand
  mutations, each failing its test (logs `target/spec-704/mutate2.log`, `mutate7.log`): the host
  check, the launch's key check, skipping placement, the creation gate, the prompt hook's and the
  Stop hook's guards, the limit, refusal and subagent paths, the stalled-request actions, the
  move, Continue-on and fork refusals, and the fork's model.
- Slice 2 review round 1 (request changes) answered test-first in `32b8e8700..fba933773`:
  - real Claude Code 2.1.337 against a stub answering 429, 402, 401 and 403 on Asari's route
    (`target/spec-704/probe-err/*.jsonl`): 429 is `error: "rate_limit"`, 402 `error: "unknown"`,
    both with `apiErrorStatus` and no `apiError`; 401/403 are `authentication_failed`. The
    harness test `a_third_party_429_or_402_is_an_api_refusal` holds these shapes; the fake agent's
    `--api-error-status` writes them, and the 429, 402 and 401 cases of `asari.rs` failed before
    the reader reported them (no request);
  - `a_claude_task_set_to_asari_is_switched_onto_it` (the key check of the model change, the
    Switch refused) and `a_task_waiting_for_capacity_set_to_asari_starts_on_it` failed first;
    hand mutation of `paused_decision`'s Asari branch fails the latter;
  - `an_asari_task_starts_now_and_continues_with_no_claude_subscription` passes on the slice's
    code; the start-now key check removed fails it;
  - `a_round_on_asari_moves_nothing` failed on the round's model (`claude-fable-5-2`).
  `scripts/cargo nextest run -p yulius-domain -p yulius-harness -p yulius-app -p yulius-server
  -p fake-agent -p yulius`: 5577 passed. Clippy clean.
- Slice 2 review round 2 (request changes) answered test-first after `2e49900ad`:
  - a reviewer of an Asari session answering on Asari's model and refused with Asari's 429 in
    its own transcript (fake agent `/reviewer-limit` with `--api-error-status`):
    `a_cut_off_reviewer_on_asari_moves_nothing` failed (no request) before
    `Observation::SubagentApiRefused`;
  - `a_held_run_set_to_asari_moves_at_its_persons_switch` failed (the capacity loop moved the
    held run) before `paused_decision` kept a held run to the pool's decision;
  - the model change's wake of the capacity loop: removing `capacity_changed()` fails
    `a_task_waiting_for_capacity_set_to_asari_starts_on_it` (test-support wake counter);
  - `a_parked_asari_task_resumes_with_no_claude_subscription` and
    `a_chained_asari_task_starts_now_with_no_claude_subscription` pass on the slice's code; each
    of the three gates put back to the Claude-only check fails one of them
    (`target/spec-704/mutate-gates.sh`);
  - the switch record's `to_desc` (`Claude Code` before) and the balance wording failed first.
  `scripts/cargo nextest run -p yulius-domain -p yulius-harness -p yulius-app -p yulius-server
  -p fake-agent -p yulius`: 5608 passed; clippy `-D warnings` and `cargo fmt --check` clean.
- Slice 3 (after slice 2 merged as `bd442aed1`), test-first:
  - `a_sandbox_says_when_asari_models_can_run_there` failed (`asari` false) before the sandbox
    list and view read the project's key;
  - `e2e/tests/model-choices.e2e.ts`: "DeepSeek V4.1 Flash is offered only where the Asari key is
    configured, and starts with no subscription" and "a saved DeepSeek V4.1 Flash starts on Opus
    5.5 where the Asari key is not configured" failed before `models.js`, the composer, Settings
    and the mock; then 11 of 11, and `codex`, `intake`, `drafts`, `antigravity` specs: 82 of 82;
    `npm run unit` passed;
  - `ui_contract::the_composer_offers_asaris_models_as_the_server_knows_them`: a changed Asari id in
    `models.js` fails it;
  - slice 2 review round 3's minor finding: `a_pool_move_of_a_held_run_set_to_asari_says_asari`
    failed ("on another Claude subscription", inputs naming `a-two`) before `switch_from` dropped
    the pool's account for a task set to Asari; restoring the account fails it again.
  `scripts/cargo nextest run -p yulius-domain -p yulius-harness -p yulius-app -p yulius-server
  -p yulius-contracts -p fake-agent -p yulius`: 5697 passed. `scripts/dev docs`, `scripts/dev
  lint`, `scripts/dev quality` (325 passed) and `python3 scripts/repository_tests.py` (38 passed)
  exit 0. The security scan is disabled for this project (Vidoc off), not passed. The key's value
  was never read in this task: the repository holds only its name and the placeholder
  `yulius-secret-ASARI_API_KEY`, and tests use a made-up value.
- Slice 3 review round 1 (request changes: one major, three minors, one finding marked
  pre-existing, four nits), each answered test-first:
  - major, the new e2e test left the Model menu open across the page change (one Escape clears
    the filter only) and failed when the random quote moved the next button under it (the
    reviewer: 6 of 29 runs): the test closes the menu and checks it is gone; then 20 of 20 runs
    of that test alone;
  - the `asari` flag after a key change: "deleting the Asari key takes DeepSeek V4.1 Flash out of
    the composer without a reload" failed (the group stayed) before the Secrets page and the
    `secrets.updated` event read the sandboxes again; the mock now derives `asari` from its vault;
  - a person's own key: `a_sandbox_says_when_asari_models_can_run_there` adds a personal
    `ASARI_API_KEY`; reading the caller's key in `asari_offered` fails it;
  - Settings with no keyed sandbox (`asari=0`) and the mock's `asari_key_required` toast: two new
    e2e tests;
  - the idle move booked as a failed move (marked pre-existing, but slice 2 of this task caused
    it, so fixed here): `an_idle_move_of_a_task_set_to_asari_lands_on_asari` failed
    (`kept: 1, moved: 0`) before the pass counted a landing on Asari as a move;
  - nits: the docs and the contract say a global key switched on for the sandbox counts, the
    proxy puts the key in for its bound hosts, ADR-0489 names `models.js`'s twin entry, the mock's
    409 wording matches the server's.
  Touched binaries: 5703 passed; e2e `secrets`, `model-choices` (14), `model-fallback`, `codex`,
  `intake`, `drafts`, `antigravity`: 121 passed; `npm run unit` passed.
- Slice 3 review round 2 (request changes: three majors, two minors, three nits), answered:
  - the Secrets page's own sandboxes read made its quiet live read loud (a failed read replaced
    the list): that read is gone; "a live secrets read that fails keeps the agent secrets shown"
    (`secrets.e2e.ts`) fails with the loud wrapper put back;
  - a person's create, change and delete announced nothing:
    `asari::a_persons_change_of_an_agent_secret_is_announced` failed (no event) before
    `create_agent_secret`, `update_agent_secret` and `delete_agent_secret` called
    `announce_request`; the mock announces the same, and the store's one debounced refresh is the
    only sandboxes read (also answers the duplicate, unserialised read);
  - the store's `secrets.updated` refresh had no test: "a key removed elsewhere takes DeepSeek V4.1
    Flash out of Settings once announced" fails with it removed (Settings reads nothing else; the
    composer's Git read refreshes the sandboxes by itself);
  - the delete-key test's flake (the menu opened before the sandboxes answered): it waits for a
    sandboxes read asked after the deletion to be answered; the six Asari tests with
    `--repeat-each 30`: 180 of 180;
  - nits: the contract test's comment and constants, the e2e README row. Not changed: a landing on
    Asari that is not running is a failed move, so the pass keeps skipping that subscription, at
    most one pass (`rebalance.rs`).
- Slice 3 review round 3 approved `2e7151c67` (one minor, one nit). The minor, the delete-key
  test's baseline read after the deletion's refresh could already be asked: the page now notes
  the count the moment the mock's vault loses the key (test only); 40 of 40 with
  `--repeat-each 40`, `model-choices.e2e.ts` 15 of 15. The nit (a failed quiet read after a
  person's own change keeps the previous list until the next event) needs no change.
