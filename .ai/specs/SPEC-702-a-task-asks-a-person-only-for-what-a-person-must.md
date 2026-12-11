---
yulius-task: a79474c6-c72f-4bb8-86bd-872bc1485b4d
status: done
---

# SPEC-702 A task asks a person only for what a person must do, once, and briefs its child tasks short

## Goal

Yulius delivers what its owner intended, judged by a test of acceptance. The owner's request of
2026-12-10 (task #688, in Polish):

> Yulius dowozi według intencji właściciela i testu akceptacji. Agent sam rozstrzyga odwracalne
> wybory, wznawia pracę i zleca krótkie zadania podające wynik i kryterium odbioru. Pokaż „Needs
> you" raz, tylko dla niezbędnej czynności człowieka. Sprawdź regresje na syntetycznych
> przykładach zadań i superagenta, zachowując istniejące granice uprawnień.

Later the same day, through their own agent, the owner sharpened it: "SPEC-702 still allows the
first unnecessary card and long briefs. Extend acceptance to task and Superagent: a reversible
architecture or test-file choice proceeds with zero cards, a provider outage waits without
asking, and an owner-only access change produces one shared request. A child brief states the
outcome and test in a few English sentences, with details linked instead of copied. Our 30+30
baseline was 1907 vs 84 characters. Use synthetic cases only. #690 owns wakeups and #693 owns the
language rule."

So, for a task's agent and a Superagent alike: a person sees a card only for an action a person
must take, once, and an access change only the owner can make is one request however many tasks
need it; a task an agent creates is briefed in a few sentences with its acceptance test.
Delivered in two pull requests (Plan); every case is checked on synthetic tasks and a synthetic
Superagent, within the existing permission boundaries.

## Context

Each part, checked against the code on `dev` at `cbd38e0c7`:

- **Reversible choices.** The briefing tells every task to decide and carry on, and `needs_you`'s
  description says "Not for questions you can decide yourself", but nothing stops the call: an
  agent that asks "parser in crate A or B?" with `needs_you {decision: true}` raises a card and
  notifies its person. The Superagent's `person_ask` ("a decision only the person makes",
  `cross_sandbox.rs`) takes any question as well.
- **"Needs you" once.** A defect. `tool_needs_you` (`crates/yulius-app/src/needs_you.rs`) builds
  a new record with `at = now` on every call. When the agent asks the same thing again (often
  after a restart or a resumed turn) the row changes only in `at`, the chat notifier keys a task's
  Needs you episode by that `at` (`notify.rs` `task_reading`, `task_signature`), so the person is
  notified again, and a second `task.needs_you` audit entry is written.
- **Owner-only access changes.** Each task that needs the same access change (allow a secret
  for a host, a GitHub permission) asks with its own card and notification. Yulius already shares
  one card among a sandbox's tasks for a sandbox-level cause (`cause: docker`, SPEC-494 DFJ-011:
  one card in the sidebar, one notification per episode, a person's answer to one answers all);
  the cause is a free string internally (a brokered run's is `command-run:<id>`, SPEC-626).
- **Provider outage.** When Claude Code gives up retrying a goal after API errors, Yulius opens a
  "send the task a message" card (`goal_retry.rs` `goal_retries_spent`, ADR-0225, ADR-0304).
  Waiting for the provider and resuming once is a wake-up, which task #690 owns, and #690 claims
  `goal_retry.rs`; it is handed off as task #694, chained after #690 (D6).
- **Child briefs.** `task_create` (`manage.rs` `tool_task_create`) takes a free `prompt`; its
  description asked for "what, why, where, done when", nothing checked it. Briefs agents wrote
  here run to thousands of characters of copied context (#690's was about 3,000), and nothing
  states how the result is accepted. The language of briefs is task #693's (SPEC-709).
- **Callers and boundaries.** `ProjectCaller` (`coordination.rs`) names the channel: `Task` (a
  task's agent, also an automation's task), `Superagent` (a person's Cockpit, also the global
  one, and `sandbox_task_create` after the person approves), `Remote` (a person's own agent with an
  operate token) and `Telegram` (a person's chat). Remote and Telegram carry a person's own words.
  `needs_you` is a task-agent tool only; `person_ask` a Superagent's. Nothing here may let a
  caller do what it could not do before.
- **Session wake-ups** (the owner's earlier message the same day) are task #690's; see D5.

## Requirements

Pull request 1, briefs and once:

- **ONC-001** A `needs_you` call whose request equals the task's open request (same action,
  happened, problem, decision, link, cause and named people, after the usual cleaning) changes
  nothing: the stored request keeps its time and its withdrawn names, no notification or audit
  entry is made, and the answer says `already_open: true`, with the same `print`.
- **ONC-002** A request that differs in any of those fields, a request after the open one ended,
  and a first request behave as before.
- **DEL-001** A `task_create` from a task's agent or a Superagent (`sandbox_task_create`
  included) needs `done_when`: one line, at most 200 characters, cleaned as `needs_you`'s lines,
  saying how the result is accepted. Without it the call is refused, nothing is created, no
  hourly slot is used, and a Superagent's cross-sandbox request is refused before the person is
  asked.
- **DEL-002** The created task's request is the prompt followed by a blank line and
  `Done when: <done_when>`.
- **DEL-003** The remote MCP and Telegram (a person's own words) may give `done_when`, added the
  same way, and need neither it nor the bound; their calls behave as before. Every other
  argument, check and refusal of `task_create`, and who may call it, are unchanged.
- **DEL-004** From a task's agent or a Superagent the prompt is at most 400 characters: the
  outcome in a few sentences, details linked (a repository path, a spec, an issue, a task to read
  with `session_read`); a longer one is refused with that guidance and creates nothing.

Pull request 2, zero unnecessary cards:

- **ZC-001** `needs_you` (a new request) names the human-only action it needs in `kind`:
  `credential` (add, allow or renew a secret or a sign-in), `access` (an access or permission
  change only a person can make), `payment` (a paid plan or spend), `production` (a production
  deploy, promotion or secret) or `external` (an action outside Yulius and the repository a person
  must do: a vendor console, DNS, a captcha). A request without one of them is refused: no card,
  no notification, no audit entry; the answer says to decide the reversible choice and record why.
  A request with a sandbox-level `cause` and `resolved: true` keep their contract.
- **ZC-002** The Superagent's `person_ask` takes the same `kind`, with the same refusal.
- **ZC-003** Requests with `kind: access`, the same action (case and spacing aside) and the same
  named people, from tasks of one owner, are one shared request: one card listing the tasks, one
  notification per episode, and a person's answer to one answers all, as a sandbox-level cause
  does; the others hear it (a parked one is resumed with it).
- **ZC-004** A research task unsure whether a fix is wanted answers and starts a Fix task for
  the defect instead of asking (refines SPEC-517's rule and ADR-0371).
- **REG-001** Synthetic cases, 30 for tasks and 30 for the Superagent per pull request, show the
  rules and the unchanged boundaries: write access is still needed, a remote MCP caller keeps its
  contract, Yulius's own requests (a usage limit, a goal pause, Docker) are unchanged.

Pull request 3, Yulius's own fallback cards (the owner's report of 2026-12-10: two real cards
with `needs_you` null, task #677's and task #696's):

- **FB-001** A blocked step whose note records a person's decision to leave it undone
  (`step_update {status: "blocked", note, decided: true}`) is no work left for a person: the
  task raises no Needs you for it, also when it is parked. It stays visible: the plan still counts
  it open (`steps.decided` in the summary, "1 left by a decision" on the page), and `task_get`
  shows the step and its note.
- **FB-002** A task whose result reached the integration branch through another pull request
  says so (`delivery_merge {delivered_by: N}`); Yulius checks that N is merged into the
  integration branch and records it. Its unmet goal then raises no Needs you, and
  `delivery_status` names N. A pull request that is not merged there is refused.
- **FB-003** Synthetic regression cases of both shapes; a blocked step without `decided`, and an
  unmet goal without a verified delivery, still raise their card.

## Plan

- [x] Read the product context and related work, then write and validate the spec
- [x] A repeated identical needs_you request keeps the open one and notifies nobody again
- [x] A child task of a task or Superagent is briefed short with its acceptance criterion
- [x] Thirty task and thirty Superagent synthetic brief cases keep the boundaries
- [x] Docs, tool descriptions and the changes log describe the brief rules
- [x] Independent review of the brief rules, findings fixed test-first
- [x] needs_you and person_ask name the human-only action, so a reversible choice raises no card
- [x] The same owner-only access change from several tasks is one shared request
- [x] The web UI shows the shared access request as one card
- [x] Thirty task and thirty Superagent synthetic card cases keep the boundaries
- [x] Docs, tool descriptions and the changes log describe the card rules
- [x] Independent review of the card rules, rounds 1-2 findings fixed test-first
- [x] Review round 3 of the card rules, its findings fixed test-first
- [x] A blocked step left undone by a person's decision stays visible and raises no card
- [x] A task delivered through another merged pull request raises no card for its goal
- [x] Docs, tool descriptions and the changes log describe the fallback rules
- [x] Independent review of the fallback rules, findings fixed test-first
- [x] Every gate green, docs and the changes log updated

## Acceptance criteria

- AC-1 Calling `needs_you` twice with the same arguments, the clock moved between the calls,
  leaves the request's `at` at the first call's time, writes one `task.needs_you` audit entry,
  and the second answer says `already_open: true`; another action replaces it with a new time;
  after `resolved: true` the same request is new again.
- AC-2 A task's agent's or a Superagent's `task_create` without `done_when`, or with a prompt over
  400 characters, is refused, creates no task and uses no hourly slot (21 refusals in a row, then
  a valid call, succeeds); with both right the new task's prompt ends with
  `\n\nDone when: <criterion>`. A remote MCP call without `done_when`, however long, is stored as
  given. A Superagent's `sandbox_task_create` without `done_when` is refused before any card.
- AC-3 A task agent whose owner lost write access is still refused by `task_create` with a valid
  brief.
- AC-4 Synthetic: 30 task and 30 Superagent short briefs (outcome, link, test) are created; the
  same cases with their details copied in (the long form) are refused, and the Evidence reports
  both forms' mean length.
- AC-5 Synthetic: a task's `needs_you` and a Superagent's `person_ask` about a reversible
  architecture or test-file choice raise zero cards and zero notifications; the same calls with a
  human-only `kind` raise one.
- AC-6 Synthetic: three tasks asking the same owner-only access change show one card and send one
  notification; the owner's answer to one ends all three.
- AC-9 The Research workflow, the delivery-pipeline skill and `issue_create` tell an agent to
  answer and start a Fix task when a fix is beyond the request, and none tells it to ask the
  person (ZC-004).

- AC-7 Synthetic (#677's shape): a running idle task and a parked one whose only open step is
  blocked with `decided: true` are not in Needs you and their summary counts the step as
  decided; the same step blocked without `decided` keeps "Resolve the recorded dependency".
- AC-8 Synthetic (#696's shape): an idle task with an unmet goal and no pull request of its own
  that reports `delivered_by` a pull request merged into the integration branch is not in Needs
  you; `delivered_by` an open or unknown pull request is refused and the card stays.

## Test plan

Integration tests in the `yulius` test binary, on synthetic tasks and Superagent callers (the
`agent_hooks.rs`, `manage_tools.rs`, `cockpit.rs` and `docker_trouble_notices.rs` fixtures),
written first and seen failing; an e2e spec for the shared access card against the mock. Every
touched test file runs in full; `scripts/dev quick`, clippy on the touched crates.

## Decisions

- **D1 Same request = same cleaned fields, compared in the app.** Rejected: comparing in SQL
  without `at` (the stored JSON holds `at`, and withdrawn names must survive), and a time window,
  which still repeats a request nobody answered and hides a genuinely new one.
- **D2 `done_when` is a separate argument, required from agents.** A field is checked
  mechanically; reading "done when" out of a free prompt is guesswork. Required where an agent
  writes the brief (a task's agent, a Superagent); a person's own words (remote MCP, Telegram)
  keep the current contract. Rejected: required from every caller (breaks scripts that pass a
  person's text), and a soft nudge in the answer (the task would already have started).
- **D3 The bound is on characters, 400 for the prompt and 200 for `done_when`.** A few sentences
  fit; copied logs and transcripts do not, and the refusal says where to link instead. Rejected:
  counting sentences (punctuation varies by language, which is #693's), and a summary by a model
  (costs a model call per task and can drop the request's point). The numbers are constants,
  easy to change.
- **D4 `sandbox_handoff` is unchanged.** It has its own approval path and its own outcome report
  to the handing task; a separate contract change.
- **D5 Waking a waiting session is task #690's.** The owner added on 2026-12-10: "Uwzględnij
  budzenie sesji. Zmierz powtarzalne pingi w transkryptach. Agent ma czekać na konkretną zmianę i
  wznowić się raz po zdarzeniu, także po restarcie, niezależnie od harnessu. Bez wiadomości ani
  tur modelu, gdy stan się nie zmienił." Measured here on the sandbox's Claude Code transcripts
  (14 days, 30 task sessions; scripts kept in `$HOME/.cache/yulius-task-688/pings`): 162 Stop
  blocks from Claude Code's `/goal` judge in streaks of 9 to 28, 131 of them answered by a model
  turn that called no tool, 69 while a background `yulius wait` already ran; 27 "Goal check-in"
  wake-ups of Claude Code's own; Yulius's pull request notices repeat for an unchanged state only
  4 times in 107. Handed off as task #690 with its result and acceptance criterion. Rejected:
  doing it here (another concern across three harnesses), and only filing an issue.
- **D6 The provider outage is task #694's, after #690.** Not asking during an outage means
  waiting for the provider and resuming once it answers: a wake-up, #690's, in `goal_retry.rs`,
  which #690 claims. Rejected: dropping the card here without a resume (the task would wait
  forever), and building a second resume path beside #690's.
- **D7 `kind` is a closed list of human-only actions.** A tool cannot judge whether a choice is
  reversible, but it can require the agent to name the action only a person can take, and the
  list has no entry for an engineering choice. Rejected: keyword rules over the text (brittle,
  language-dependent), and refusing every `decision: true` (paid plans and production are a
  person's decisions).
- **D8 An access request is shared by its owner, action and named people.** Its cause is stored
  as `access:` and a digest of the task's owner, the sorted named people and the cleaned action,
  so the shared-card machinery of SPEC-494 applies unchanged and the same people may answer
  each request it joins (review round 2 of pull request 2). Rejected: one card for every access
  request of a sandbox (different grants would answer each other, another owner's tasks too),
  and a new table of shared requests (a second version of what exists).

- **D9 Automations already enabled keep their text.** An enabled catalog automation is a copy
  of its template's prompt with no link back, so the open-issues automation's new step 6 (a
  short brief with `done_when`, outsiders' comments still untrusted) reaches new copies only.
  An older copy's first `task_create` is refused with what to give, and its agent writes the
  short brief. Rejected: rewriting stored automation prompts in a migration (a person may have
  edited theirs), and exempting automations' tasks from the rule (the long briefs it asked for
  are the ones the owner measured).

- **D10 Answer or fix is the agent's choice.** Whether a defect met while answering a question
  is fixed is reversible: the research task answers and starts a short Fix task (`task_create`
  with `done_when`), which the person may stop. ADR-0371 is refined in place, and the Research
  workflow, the delivery-pipeline skill and `issue_create` say the same. Rejected: keeping the
  question as `needs_you` (the card ZC-001 forbids, and the tool now refuses it), and fixing it
  in the research task always (a large fix would widen a question).

- **D11 A person's decision marks the blocked step, not a new status.** `decided` is a flag on
  a blocked step (migration 0100, `steps.decided`), set only with its note and ended by any later
  update; the plan counts the step open, so progress never reads as all done. Rejected: marking
  it `skipped` (it would read as finished and hide unverified work, which the owner asked to keep
  visible), and a new step status (every reader of statuses, the web and the spec sync would
  change for one case). A task whose spec keeps the step's Plan box unticked still reads as an
  unfinished spec; the spec's own status is the agent's to settle, as before.
- **D12 Another pull request's delivery is verified, not inferred.** `delivery_merge
  {delivered_by: N}` asks GitHub whether N is merged into the integration branch and records it
  in `task_delivered_by`; only then does the unmet goal stop asking, and only while the task has
  no open pull request of its own (its own new work is not that delivery: the goal asks again,
  and the record is kept for when that pull request ends). The task's own pull request is
  refused: it delivers with `reviewed_head`. Rejected: inferring it from
  an issue a merged pull request closed (not every task has an issue, and the link proves
  nothing about this task's goal), and letting the agent mark its goal met (unverifiable, and the
  goal judge is Claude Code's).

## Evidence

Pull request 1 (#1943), briefs and once:

- `agent_hooks::needs_you_asked_again_unchanged_keeps_the_open_request` failed before the fix
  (the second call was recorded again) and passes after it; all 41 tests matching `needs_you` in
  the `yulius` binary pass, and `needs_you::tests::the_same_people_in_any_order_are_the_same`.
- `manage_tools`: `an_agents_task_states_when_it_is_done`, `an_agents_brief_is_a_few_sentences`
  and `a_superagent_briefs_and_a_persons_own_agent_need_not` fail when the rule is switched off
  (mutation `briefs_a_child` → false) and pass with it; the bounds are tested at 200/201 and
  400/401 characters.
- `cross_sandbox::what_cannot_be_asked_is_refused_without_asking` fails without the request-time
  check, and `cross_sandbox::a_request_saved_before_the_brief_rules_is_created_on_approval` fails
  when an approval re-applies the rule (both mutations run after review round 1).
- Synthetic cases (`owner_intent.rs`, `--no-capture`): "SPEC-702 briefs: 60 cases, mean copied
  brief 1944 characters, mean short brief and test 86 characters" (the owner's own baseline was
  1907 and 84); every copied brief and every brief without its test is refused with its own
  reason and creates nothing; `a_valid_brief_still_needs_write_access` passes.
- Every touched test file run in full after the `origin/dev` merge: `manage_tools`,
  `cross_sandbox`, `cockpit`, `global_superagent`, `remote_mcp`, `harness_draw`, `agent_hooks`,
  `delivery`, `prepared`, `supertask`, `claude_gate`, `secrets_scopes`, `scope_overlaps`,
  `peer_status`, `parking` (753 tests) and the `yulius-app` unit tests (783) pass;
  `scripts/dev quick` and `cargo clippy -p yulius-app -p yulius --all-targets -D warnings` pass.
- Review round 1 (Fable 5.2) requested changes: three majors (no test of the request-time check,
  a saved request refused after approval, the open-issues automation asking for briefs the rule
  refuses) and four minors, each fixed above in 2003d7fba. Round 2 approved 1b3ed2964; its one nit
  (the cycled refusals in `manage_tools` accept either reason) is left: `cross_sandbox` pins each.
- Measurements for task #690: D5.
- Vidoc: turned off for this project; not run, not passed.

Pull request 2, zero unnecessary cards:

- `agent_hooks::needs_you_for_a_reversible_choice_raises_no_card` and
  `cross_sandbox::a_reversible_question_is_refused_without_asking` fail when either `human_kind`
  check (needs_you, person_ask, person_ask's amend) is removed (three mutations, each caught).
- `owner_intent::thirty_task_and_thirty_superagent_card_cases`: 60 reversible choices (30 by a
  task's agent, 30 by a Superagent) are refused with zero cards, zero waiting requests and zero
  `task.needs_you` audit entries; the 60 human-only actions with their kind raise one each; a
  card sending the owner to a disabled Deploy button is still refused (SPEC-650), and
  `cause: docker` keeps its contract.
- `telegram::three_tasks_asking_one_access_change_send_one_message`: three tasks asking one
  access change (case and spacing aside) store one key holding no words, send one message and
  show one episode; another change is its own message; a refused request sends nothing. It
  fails without the derived cause.
- `shared_access::a_persons_answer_to_one_access_request_answers_all` (live, fake agent): the
  owner's answer to one ends the others' requests, audited with the key only; the running
  ones hear it once, the parked one is resumed; another change stays open. It fails when the
  others are not told.
- e2e `shared-needs-you.e2e.ts`: the access card names the change and both tasks, one entry
  per change, the answered one's entry expires a day later while the other keeps waiting; the
  test fails against the web code before this change.
- Review round 1 requested changes: an ADR contradicted (ADR-0344, refined in place; the key
  is now scoped to the task's owner), the others not told (fixed above), and the research
  workflow and `issue_create` telling agents to ask about a reversible choice (they now start
  a Fix task); its minors and nits are fixed.
- Review round 2 requested changes: ADR-0371 and the delivery-pipeline skill still said to ask
  (refined in place; ZC-004, D10), the end of a Docker trouble dropped a pending access answer
  (`docker_trouble_notices::a_sandboxs_tasks_hear_of_its_docker_trouble_once_and_of_its_end`
  now expects Docker's notice, then the access one, and fails with the old arm: "no notice was
  typed"), and requests naming different people were joined (the key now holds the named
  people; `shared_access` asserts it). Round 3 approved aa46c3cde; its two nits (this Evidence,
  AC-9 pinned by `skills::tests::answer_or_fix_is_decided_not_asked`,
  `mcp::tests::issue_create_is_only_for_what_lies_outside_the_change` and the catalog test,
  each failing on the old texts) are answered after it, in tests and this spec only.

Pull request 3, the owner's two fallback cards (#677, #696):

- `agent_hooks::a_step_left_undone_by_a_persons_decision_raises_no_card` (AC-7, #677's shape):
  running idle and parked, a blocked step with `decided: true` raises no card, counts as
  `steps.decided` and shows its note; without `decided` the card "Resolve the recorded
  dependency…" stays. It fails with the old `plan_open`.
- `agent_hooks::a_task_delivered_by_another_merged_pull_request_raises_no_goal_card` (AC-8,
  #696's shape): open, unknown, unmerged and elsewhere-merged pull requests are refused and the
  card stays; a merged one into `dev` ends it and `delivery_status` names it. It fails without
  the recorded delivery in `goal_unfinished_of`.
- Review round 1 of pull request 3 requested changes; each finding has a test that fails on the
  reviewed head: `the_spec_plan_sync_keeps_a_persons_decision` (the spec sync dropped the
  decision), `parking::a_task_delivered_by_another_pull_request_parks` (the park's last check
  refused it: `parks=[0,0,0]`), `a_delivery_by_another_pull_request_is_read_and_ends_with_an_own_one`
  (the text, the task's own pull request refused, the goal asks again once its own pull request
  opens; disabling the open-pull-request guard fails it), and
  `a_decided_step_leaves_the_card_to_the_other_open_steps` (a non-boolean `decided`, the
  answer's wording, a pending or undecided blocked step still asking; dropping the notice's
  `decided` filter fails it). Round 2 approved 6ffc149db; its minors are answered after it in
  tests and documents only: `delivery::open_pr_ci_repair_preserves_safeguards_and_surfaces_actionable_failures`
  now publishes the repair beside a decided blocked step, and the AC-8 test refuses a disabled
  owner's `delivered_by` (`Forbidden`, nothing recorded). The briefing's step list still shows a decided step as
  `[blocked]` without its note: the briefing has no bytes to spare, and `steps_get` and
  `task_get` say it.
- Web: `e2e/unit/task-done.test.ts` "a step left undone by a decision raises no card and stays
  counted" fails with the old `planOpen`; 95 web unit tests and the `task-done` and `attention`
  browser specs (37) pass.
- Whole workspace: `scripts/cargo nextest run --workspace` 6842 passed; clippy `-D warnings`
  clean; `scripts/dev quick` passed.
- Not tested: a real #677 or #696 task (synthetic shapes only, as the owner asked); a task with
  a spec whose Plan box for the decided step stays unticked still shows its spec as unfinished
  (D11). `dev`'s after-merge `quality` failed once at abcfb1ac2 in
  `test_compile_cache.test_ctrl_z_stops_a_running_background_build_brought_forward`, a terminal
  timing test this change does not touch; a person was asked to rerun it.
- Vidoc: turned off for this project; not run, not passed.
