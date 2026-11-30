---
yulius-task: db8f3530-e1bf-43ca-9389-33f33f8d2496
status: in-progress
---

# SPEC-686: The Superagent's ci_run reads one job and puts failures first

## Goal

A Superagent (and the person's own agent through the remote MCP) reads why one job of a CI run
failed, whatever the size of the run's other jobs' output: `ci_run` puts each job's state and exit
code first, then the failing jobs' failing tests and the end of their output, leaves passed jobs'
output out, and with `job` (a name or id) shows that one job. With it the Superagent tells a code
failure from an infrastructure failure and chooses between `ci_rerun` and telling the task.
Issue #1857.

## Context

SPEC-487's ability table grants "CI: read runs and logs, run again" to the Superagent (slice 2).
The person tool `ci_run` (`person_tools::descriptors`) takes only `run_id`; its handler returns
`App::ci_run_detail`, the web page's record, where each job carries up to 512 KiB of output
(`ci::OUTPUT_BYTES`) serialized before its failing tests (`CiJob`). `mcp_text::render` had no
`ci_run` case, so the record was printed as an outline in job order and the MCP result was cut at
`mcp::MAX_RESULT_BYTES` (256 KiB). A run whose first job kept a web server's access log lost the
failing second job entirely; the structured record (remote `_meta`) was withheld above the same
bound.

The task tool `ci_status` with `run_id` already does what is asked (SPEC-145, SPEC-162): its
handler cuts each job's output to its last 16 KiB (`ci::tools::tail`, `TOOL_OUTPUT_BYTES`), and its
renderer (`mcp_text::ci_run`) lists every job's state, shows the failed, errored or skipped jobs'
command, failing tests (32 KiB across the run; all of a named job's) and output end, and with
`job` (name, `name [matrix]` or id) only that job. Failing tests per job are bounded at 32 KiB
when they are kept (`yulius_domain::ci::failures::MAX_JOB_BYTES`).

All three callers of the person tools (the Superagent's MCP in the sandbox, the remote MCP with
`project`, the Global Superagent) render through `mcp_text::render` with the tool's name.

## Requirements

- **CRJ-001 Bounded output.** The person tool `ci_run` returns each job's output cut to its last
  16 KiB, as `ci_status` does, through the same code; its failing tests are kept whole (already
  bounded). The structured record is cut the same.
- **CRJ-002 Failures first.** `ci_run`'s text is `ci_status`'s run text: the run's head line, each
  job's state, exit code and time, and for each failed, errored or skipped job its command, its
  failing tests and the end of its output; passed and cancelled jobs' output is left out.
- **CRJ-003 One job.** `ci_run` takes an optional `job`: a job's name, `name [matrix]` or id. Its
  text shows that job's command, all its kept failing tests and its output end, whatever its
  state; an unknown job lists the run's jobs.
- **CRJ-004 Hints name the tool called.** The text's hints for what it left out ("Another job's
  output", a stopped sibling's partial failures, failing tests over the run's budget) name `ci_run`
  when `ci_run` was called and `ci_status` when `ci_status` was.
- **CRJ-005 Descriptions.** `ci_run`'s description says what the text holds and how to read one
  job; every MCP description stays within 4096 characters.

## Plan

- [x] Read the product context and related work, then write and validate the spec
- [ ] ci_run cuts each job's output to its last 16 KiB and takes job (CRJ-001, CRJ-003, CRJ-005)
- [ ] ci_run's text puts failed jobs first, through ci_status's renderer, with hints naming ci_run (CRJ-002, CRJ-004)
- [ ] The remote MCP and the Cockpit read one job of a run with a large first job (integration tests), docs and changes
- [ ] Independent review in a fresh session approves the change

## Acceptance criteria

- A run whose passed first job kept 300 KB of output and whose second job failed: `ci_run` from the
  Superagent's MCP and from the remote MCP shows the second job's failing tests and output end,
  none of the first job's output, in a text far under 256 KiB.
- `ci_run` with `job` set to the first job's name or id shows the end (at most 16 KiB) of its
  output; with an unknown name it lists the jobs.
- `ci_status`'s text is unchanged.

## Test plan

- `mcp_text::tests`: `a_run_shows_the_output_of_the_jobs_that_failed` also renders `ci_run` (same
  failure-first text, hints naming `ci_run`, a job by name and by id, an unknown job), and the
  hints of `ci_status` still name `ci_status`.
- `cockpit::the_superagent_does_what_its_person_may_do_with_tasks_ci_and_cd`: a seeded failed run
  with a 300 KB passed first job and a failed second job; the text, the structured record's output
  bound and `job` by name and by id.
- `remote_mcp::tasks_ci_and_cd_are_driven_remotely` (or the remote test that already reads
  `ci_run`): `job` through the remote MCP.
- `mcp::tests` description bound test (existing) covers CRJ-005.

## Decisions

- **Reuse `ci_status`'s handler cut and renderer, not a new view.** The issue's verification asks
  for it, and one renderer keeps the two tools' text the same. Rejected: a separate person-tool
  renderer (a second version of the same text); filtering the record to the named job in the
  handler (the renderer already selects by name, matrix or id, and the full job list tells the
  caller what else failed).
- **A fixed 16 KiB tail, no caller-set limit.** The failing tests are kept from the whole output,
  so the tail is context, not the evidence; a limit argument would be a second knob next to
  `ci_status`'s. The whole output stays on the run's page. Rejected: a `bytes`/`lines` argument
  (more surface, and a caller asking for 512 KiB meets the result bound again); keeping the full
  output only for a named job (a 512 KiB job alone passes the 256 KiB result bound).
