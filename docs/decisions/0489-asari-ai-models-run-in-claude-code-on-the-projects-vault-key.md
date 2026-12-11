# 0489. Asari AI models run in Claude Code on the project's vault key

## Status

Accepted. Specified in [SPEC-704](../../.ai/specs/SPEC-704-asari-ai-s-models-run-in-claude-code-on-the.md)
(task #687). Adds a third-party model provider beside the subscription providers of
[ADR-0005](0005-claude-only-accounts.md), [ADR-0355](0355-codex-returns-as-a-second-harness-with-a-pinned-cli.md)
and [ADR-0361](0361-antigravity-is-a-third-harness-picked-at-random-by-default.md).

## Context

A person asked for Asari AI's models in Yulius, authenticated by the project's agent secret
`ASARI_API_KEY`. Asari serves open-weight models (on 2026-12-10 one: DeepSeek V4.1 Flash,
`deepseek-v4.1-flash-1017`) through OpenAI-compatible routes and an Anthropic Messages route, and
documents both Claude Code and Codex as clients. Every Yulius harness so far runs on a
subscription account of its own provider; the account holds the credential and the pool places,
rotates and limits runs by account. Agent secrets reach a run only as placeholders, which the
egress proxy replaces in requests to the hosts a person bound the secret to.

## Decision

- An Asari model runs in **Claude Code**, pointed at Asari's Anthropic route by the environment
  Asari's Claude Code integration documents: `ANTHROPIC_BASE_URL`, `ANTHROPIC_API_KEY` and the
  model for `ANTHROPIC_MODEL` and every `ANTHROPIC_DEFAULT_*_MODEL` alias Claude Code knows (opus,
  sonnet, haiku and fable on 2.1.337), plus `CLAUDE_CODE_SUBAGENT_MODEL` forced, so a subagent
  whose definition names a Claude id runs it too. The run's reviewer agents run on the same model. Yulius passes no `--effort`, so a task's effort does not apply;
  Claude Code 2.1.337 still sends its default (`output_config.effort: "high"`, adaptive thinking),
  whose acceptance by Asari is unverified without a live call.
- `ANTHROPIC_API_KEY` is the placeholder `yulius-secret-ASARI_API_KEY`, never the value: the egress
  proxy replaces it in requests to `api.asari.ai` only, the host a person binds to the secret. The
  run carries no subscription token, and a launch refuses an account's credential on an Asari model
  and Asari's key on any other model.
- The placeholder is approved in the agent's Claude config (`customApiKeyResponses`, by its last 20
  characters), because Claude Code asks once whether to use an `ANTHROPIC_API_KEY` and defaults to
  No.
- An Asari run has no account: the vault secret, not the subscription pool, authenticates it.

## Alternatives

- **Asari as a subscription account of a new provider.** Fits the pool's model, but an account is
  instance-wide and holds its own copy of the credential, while the request names the project's
  vault secret; the key would leave the vault and reach every project.
- **Codex on Asari's Responses route.** Documented by Asari, but the route is stateless (no
  `previous_response_id`), refuses Codex's web search, and Codex lacks Claude Code's goal mode and
  Yulius's reviewer agents.
- **The real key in the run's secret environment.** Simpler, but the agent would hold the value and
  could send it anywhere; the proxy's placeholder keeps it to Asari's host.

## Consequences

- An Asari task needs the agent secret `ASARI_API_KEY` bound to `api.asari.ai`, not a Claude
  subscription; without it, it cannot authenticate.
- Asari usage is not read, priced or limited by Yulius; Asari's own refusals reach the task. The
  pool never places, holds or moves an Asari run: Asari's 429, 402, 401 or 403 (Claude Code
  records them without Claude's limit structure, in the session's or a subagent's transcript)
  keep the session and ask a person in Asari's words, and no subscription is marked.
- The composer offers Asari's models only in a sandbox whose project key is bound (the sandbox's
  `asari` flag); a person's own key is not read there, so every member sees the same list.
- A Claude Code release that changes how it approves an API key, or Asari moving its Anthropic
  route, needs this launch revisited; a new Asari model is one catalog entry in
  `yulius_domain::asari::MODELS` and its twin in the web UI's `models.js` (a contract test holds
  the two equal).
