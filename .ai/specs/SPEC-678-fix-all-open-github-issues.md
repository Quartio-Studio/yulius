---
yulius-task: 29139e35-6467-465f-b585-6f80a004286b
status: done
---

# SPEC-678: Fix all open GitHub issues

## Goal

The repository owner asked, on 2026-11-27, for every GitHub issue open that day (41) to be closed:
by a merged pull request that fixes it, or by a comment that says why it is already fixed or
cannot be fixed from this repository. Issues go in priority order (high, medium, low), one pull
request per issue or per small group of closely related issues, each test-first, independently
reviewed and merged into `dev` by `delivery_merge`.

## Context

- The 41 issues were read in full on 2026-11-27 (`gh issue list --state open --limit 1000`).
- Out of this repository's reach, by the owner's request: #1385 (quartio-v2's part of SPEC-497)
  is left as it is; #321 needs a measurement on the production VM's host, which a sandbox cannot
  reach (no `/sys/fs/cgroup`), so it gets a comment with what remains.
- Owner's decisions, asked with `needs_you` and answered on 2026-11-27: #638 keeps
  `GH_TOKEN`/`GITHUB_TOKEN` allowed (SPEC-004 GH-003 stays), so it was closed with that
  decision; #1239 removes the old fingerprint format now (the two weeks after 2026-11-13 have
  passed, and a session from before it would only stop running commands until continued).
- #1647's code fix merged in #1657; what remains is switching the App's webhook on, a person's
  action on the instance.
- Each slice below cites its issue; its own requirements and evidence are added to this spec in
  the pull request that delivers it. Non-goals: no new issues are opened (things noticed go into
  the final report), nothing is promoted to `main`.

## Requirements

- **FIX-001** Each issue's acceptance criteria are met by the slice that names it, or the issue
  is closed with a comment that names the fixing commit, or the reason it is not done.
- **FIX-002** A flaky test is fixed at its cause, shown by a probe at the racing step that fails
  before the fix; no retries, sleeps, longer timeouts or weaker assertions as the fix. A
  quarantined test leaves quarantine only once fixed (closing its issue ends the quarantine).
- **FIX-003** No slice widens a security boundary beyond what its issue asks.
- **FIX-1547** `task_message::a_flag_of_a_held_message_does_not_stop_the_pull_request_watch`
  passes when the news's submit hook reaches Yulius after its turn's Stop (the race behind its
  "timed out waiting for the turn's end" failures).
- **WAIT-001** (#1727, #1831) `WaitState` carries the task's latest staging request for its
  current merged revision (`staging_request`, `staging_state`, `staging_outcome`); a request of
  an older revision, or a task whose next pull request is open, has none. Owner: the server's
  `agent_wait_state`, read on every long poll.
- **WAIT-002** While that request is pending (testing, inherited, ready, deploying) the merged
  head's ended checks, its replayed merge notice and its staging deploy's CD run
  (`staging_cd_run`: the request's `cd_run_id`, or during a retry the task's latest run whose note
  names the request) do not end the wait; any other CD run of the task (another environment, a
  rollback) is reported when it ends, as before. `limit_line` treats the pending request as
  under way (no time limit; the next span still bounds an outage of Yulius). The wait ends when the request leaves pending, with `staging_outcome_text`
  (id, revision, state, runs, next step).
- **WAIT-003** A wait that starts at the merged head (its replayed merge notice, its ended checks
  or its staging deploy's unreported end) when the request already has its outcome ends with that
  outcome instead of the merge notice that said there was no request; with no request the merge
  notice and its hint stay as they are. The outcome is redacted for the sandbox, as its typed
  notice is.
- **WAIT-005** The server compares `since` only on the fields the client sent, so a `yulius wait`
  older than the staging fields (one that survives an update) is not answered at once in a loop.
- **WAIT-004** The `cd_deploy` receipt of a pending request says that `yulius wait` with
  `run_in_background` ends with the outcome.
- **AUT-1824** A scheduled run, the start's catch-up run, a manual run or a run a crash left
  `scheduled` (resolved at the next start) of an automation whose creator is disabled (or no
  longer a user) creates no task; the run is recorded as
  `skipped_disabled` with the reason "its creator, <login>, is disabled" (the automation's page
  shows a run's reason). The check reads the creator at each slot, so enabling the person again
  lets the automation run at its next time; nothing about the automation itself changes.
- **PROC-1795** A watch run's write past its file bound fails with EFBIG ("File too large") on
  every host: the wrapper ignores SIGXFSZ for the run's processes, so the disposition the server
  inherited (Python ignores it; a plain shell does not) no longer decides how the bound shows.
  On a production host, where the server starts sandbox shells with SIGXFSZ at its default, this
  changes what a watch script meets: a write past the bound is refused instead of killing the
  writer (exit 1, not 153), a shell loop writing to a full file now runs to its CPU bound, and a
  script's own `trap … XFSZ` has no effect. A run that exits or is killed at the bound still
  ends on its output bound and says so; one that keeps looping ends at its CPU bound or timeout
  with that reason.
- **PROC-1775** The MCP probe test counts a zombie grandchild as gone (`/proc/<pid>/stat` state
  `Z` on Linux), so it passes whichever process reaps it, and still fails for one still running.
- **PROC-1826** The sweep releases Cargo's locks with `LOCK_UN` before closing them (`Lease`),
  also when it is refused part way: `flock` belongs to the open file, and a process forked
  meanwhile keeps a duplicate until it execs, so a plain close left the lock held and the next
  sweep (or Cargo) read busy. Tests release their own locks the same way, and the compile
  cache's prune releases its lease the same way (`disk.rs`, the same cause).
- **PROC-1760** The identity tests write every executable they run (`write_exe`) from a child
  process, so no descriptor of the test process can be inherited by a child another thread
  forks, which made running the script fail with ETXTBSY ("Text file busy").
- **WAIT-1807** The compile-cache shell tests' wait for the shell's reports
  (`wait_for_report`) spends its 5 s only while nothing of the shell's session is runnable (R or
  D): a host that has not scheduled the shell or its job yet spends none of it, while a stopped,
  dead or sleeping shell does, so a shell that really fails to report still fails within the
  budget. A wall-clock ceiling of 60 s ends the wait whatever runs (a spinning shell or job).
- **WAIT-1820** The Telegram reply test waits for the second run's own notice before it
  records the message count, so the next message after its reply can only be the answer.
- **DOC-1769** AGENTS.md, `docs/engineering/specifications.md`, the bundled
  `delivery-pipeline` skill and the scaffolded AGENTS.md say what `spec_required` does: the
  workflow's `spec:` gate decides (Feature, Fix and Infra bootstrap require a spec; Chore, Docs
  and Research / Question do not), and a task without a workflow needs one once its branch
  changes more than documentation; a chore that changes code runs as the Chore workflow. The mechanism is unchanged (a documentation fix: the
  owner's cleanup charter's chores start with the Chore workflow, or write a short spec).
- **DOC-1761** The infra-bootstrap skill says production-stage `[cd.*]` secrets run outside
  agents' reach and dev-stage ones need the allowance that lets any task copy them (ADR-0105).
- **BRF-1800** The briefing's mandatory parts fit `DEFAULT_BUDGET_BYTES` whole in every changes
  layout (log newest first, log newest last, a folder of notes), for every spec policy and
  harness, with the security scan's section: the scan section, the folder's change-note rule, the
  "Read before you build" changes line and two sentences are shorter, and an instruction file's
  path is cut at 60 bytes (was 120); no rule is dropped ("rerun it" for the scan's exit 3 goes:
  the scanner says "run it again" itself). Out of scope, a defect for the final report (this task
  opens no issue): mandatory parts can still pass the budget, measured by the review of #1838 at
  dev ea5942f8f + this change. With workflow instructions taking part of the budget: Research /
  Question 8,251 bytes against 8,115, Infra bootstrap 8,147 against 8,095, Feature with
  merge-first 8,367 against 8,361, Fix with merge-first 8,363 against 8,326. At the full budget
  the folder, Codex, `ByChange` worst case reaches 9,505 with merge-first, 9,554 with
  `[local]`, 10,107 with one foundations gap and 9,965 with a 200-byte branch and spec path.
- **ISO-1693** No `yulius-harness` test sends a request to a port it freed: a port freed could be
  given meanwhile to a test in another process, whose server then took the request. A server
  nobody answers is `127.0.0.1:1` (`refused_url()` in `hook_client`, `nobody()` in
  `scrub_client`), which `bind(0)` never gives and every system refuses; the restart test holds
  its port with a bound, non-listening socket while its server is down.
- **ISO-1544** The egress proxy tests capture log lines through one global subscriber that
  writes each line into the capture of the thread that logged it, instead of a subscriber per
  test (`set_default`), with which another test's start or end in the same process could leave
  a warning unseen.
- **CI-1532** A run that skipped a job by its `paths` or as an `after_merge` job (`partial`, read
  from its jobs by `ci_partial_runs`) is no verdict for a branch target at its commit: a branch
  moved straight to such a pull request head gets a run of its own, which runs every job. A
  run that ran every job still stands for any reference at its commit (no extra run), and pull
  request targets keep reusing a partial verdict.
- **VID-1811** The Security scan card reads every `.config/vidoc.toml` the scanner refuses as
  unreadable and every one it accepts as on or off: a byte-order mark and the TOML 1.1 escapes
  `\e` and `\xHH` in a basic string are refused (TOML 1.0, as `tomllib` up to Python 3.14),
  with the one or two quotes a multi-line string may hold before its closing delimiter; blank
  is Python's (`str.strip` also drops U+001C to U+001F); a `line` from 1 is accepted however
  large, up to Python's limit of 4,300 decimal digits, and never an empty `0x`, `0o` or `0b`.
  The scanner reads a number past that limit as "cannot be read" (it raised `ValueError`).
  Named exceptions: from Python 3.15 `tomllib` reads TOML 1.1, which the card still refuses;
  an inline table holding a multi-line string reads unreadable (the safer side).
- **MEM-1767** The host check's memory stopgap walk counts every entry it reads from a listing
  (owners, project keys without `memory`, and links, FIFOs and other skipped names in memory
  folders) toward `STOPGAP_MAX_PATHS`, and stops reading a listing once the bound is reached,
  so a folder of a million links is not read in full. It lists each folder from its own
  descriptor (`rustix::fs::Dir::read_from`, no `/proc`). A name that is not UTF-8, a listing that
  fails, or an open that fails other than for a missing name, a file or a link (out of
  descriptors, say) is counted as unread and the first is named in the line. A walk that was cut
  or left an entry unread never reads "ok": a dry run says "would clear …; the walk stopped
  after …" or "…; 1 entry could not be read, first …", and a cut without a failed clear says the
  walk stopped, not "0 of N could not be cleared".
- **DLG-1758** A dialog gives the keyboard back, on close, to the control that had it when it
  opened; when the page drew that control again while the dialog was open, to the control with
  the same `data-focus-key` outside any dialog (SPEC-463); else, or when that control cannot
  take the keyboard (disabled), to the main heading. The Subscriptions page's "Paste a new
  token" and "Import auth.json" buttons carry a focus key.
- **DLG-1714** After a dialog's action fails (the dialog stays open with its error), a keyboard
  the disabled button lost (now on the page body or outside the dialog) comes back to the
  action's button; a keyboard still in the dialog (Enter in a field, a click into one while the
  action ran) stays where it is. No dialog marks a field invalid and then throws (each returns
  `false` after `invalid()`, which focuses the field), so no field is chosen here.
- **GH-1753** In an instance whose GitHub owner is a personal account, creating a project is
  refused with 403 for anyone but that account's own person (or the superadmin) before anything
  is created: "Only {owner} can create projects in their personal GitHub account…". GitHub
  would create the repository under the owner's token, where the creator could not see it.
- **GH-1751** A created repository the App's installation cannot reach says who must act: an
  owner of {owner} adds it to the installation, then someone with admin or maintain on it
  imports it (an owner of {owner} can, or can give the creator that role).
  In a personal account (whose owner alone creates there, #1753) it says the owner adds it and
  imports it, with no role to give. The personal-account refusal comes before anything is asked
  of GitHub and names the owner or the superadmin as who can create.
- **FP-1239** The old (version 1) fingerprint writer is gone (`LegacyFingerprintSet`,
  `LegacyFingerprint`, `LEGACY_FINGERPRINT_VERSION`, `legacy_fingerprints_for` and the test
  wrapper `old_wrapper_redacts`). Every fingerprint file is written as version 2; a version 1
  file met at a server start or by a request is rewritten as version 2, and when the set cannot
  be made it is emptied to `{}` (no wrapper redacts or runs with it). ADR-0313's "later release"
  consequence and the upgrade note in `docs/operations.md` state the owner's rule: two weeks
  after 2026-11-13, a session still running from before then only stops running commands until
  it is continued.
- **RUN-1692** A run's reader that reattaches to its host after losing the connection takes the
  task's writer back only while that run is still the task's: the live attempt, and the run the
  writer belongs to (or none, while it was let go). A replaced run whose host still answers
  takes nothing: input stays the replacement's, and the old reader ends.
- **BRW-1604** When the secret's field cannot be found after the page rule allowed the tab's
  page, and the tab's document changed meanwhile (a navigation committed), typing a secret says
  so as the page it went to: refused (`SecretPageRefused`) when the secret may not go there,
  "the tab's page changed while its field was looked for…" within its sites. A field missing
  from a page that stayed is still `ElementNotFound`. Nothing is typed either way, so the
  opt-in real-Chrome test accepts only the leaving or refused results.
- **BRW-1741** The opt-in live-display functional test waits for the page to take input
  (`focus_page`: clicks and Shift until a capture-phase keydown counts one) before its first
  click assertion, and forgets the events that recorded.
- **CD-1817** Tests hold prove-on-dev's refusal when the dev deploy that would prove
  production's rollback cannot start: the answer is 409 naming production's refusal and "dev
  could not be deployed to prove it: …", production's rollback waits for nothing, and no CD run
  is added. Two causes are held: a merge-first `[cd.dev]` (dev's head a new commit with the
  staged revision's tree, so the proof is offered but the plain dev deploy is the staging
  target's to make), and dev moving between the proof and its deploy (a race point,
  `ProofRegistered`, keyed by the sandbox).
- **CDX-1702** Yulius's own paste or Enter that goes straight to the session
  (`send_session_input`) repaints a Codex screen it cannot read (unrendered after a reattach)
  with the bounded `repaint_codex_input` first, as typed messages do; the screen guard then
  decides, and nothing is typed while the rate-limit picker is open. On a Codex run only the
  intake's "send anyway" (Enter alone) takes this path: the goal typist and the context-full
  compaction run for Claude Code only, and typed messages use their own path. Where the Enter
  still cannot be sent, the intake answers its person at once ("press Enter in the terminal"),
  so no Needs you is owed.
- **ARM-1691** The ordinary merge queue records a decided armed merge's verdict span before it
  clears the saved arm (`finish_armed`, used by the queue pass too), and a merge made at once
  (`settle_armed` without a landing) records one before its clear unless the latest merge wait
  is a singleton decision still to be retired (its retirement and the restore read it; a
  retired one is history). A refused clear or a crash between the two writes then leaves a
  verdict the next start consumes the arm by; ADR-0452 names what still leaves the arm to be
  decided again (a span that cannot be written either, or a merge at once while a singleton
  decision waits for its retirement).
- **DSP-1688** A display's X server is owned from its spawn on by its start: when the start's
  future is dropped (its request cancelled) during readiness or during a failed start's stop,
  the server, its cookie and runtime directory go to the sandbox's slot instead of being killed
  and forgotten. The slot stops it, as a stranded server (SPEC-616), before anything else starts
  for the sandbox; while that stop fails no second X server starts, and the cookie is removed
  only once the server is reaped.

## Plan

- [x] #1547: the held-message test's cause shown fixed on dev by #1732; its quarantine ended
- [x] #1831 #1727: yulius wait follows the task's staging request
- [x] #1824: a disabled person's automations create no task
- [x] #1808: the stall flake probed and stress-tested (not reproduced), findings on the issue; left open
- [x] #1809: the Opus-note flake probed and stress-tested (not reproduced), findings on the issue; left open
- [x] #1807: the compile-cache Ctrl+Z test waits on the stopped job
- [x] #1769 #1761: chore tasks and the documents agree on specs; skill wording on dev-stage secrets
- [x] #1765: privileged containers on Ubuntu 26.04 left open (needs a 26.04 host with Docker)
- [x] #1133 #321 #1647: remaining queue analysis and host-only checks recorded on their issues
- [x] #1826 #1760: sweep and identity shim lib tests are deterministic
- [x] #1820: the Telegram reply test waits for the second run's notice
- [x] #1817: a test holds prove-on-dev's refusal when dev cannot be deployed
- [x] #1811: the security scan card reads vidoc.toml as the scanner does
- [x] #1800: the briefing's mandatory parts fit the budget in every docs layout
- [x] #1795: a watch's write past its file bound is refused (EFBIG) on every host
- [x] #1775: the MCP probe test counts a zombie grandchild as gone
- [x] #1767: the memory stopgap walk counts every entry and reads folders by descriptor
- [x] #1758 #1714: dialogs give the keyboard back to the redrawn opener or the failed action
- [x] #1753 #1751: non-owner creators in a personal account or a narrowed App are told who acts
- [x] #1741 #1604: opt-in real-Chrome tests wait for input and accept the decided results
- [x] #1702: Codex goal, intake and context-full input repaint an unreadable screen
- [x] #1693: the Antigravity error-turn hook test is deterministic
- [x] #1692: a replaced run's reattach leaves the task's writer alone
- [x] #1691: a decided armed merge is consumed across a restart
- [x] #1688: a cancelled display start keeps its Xvfb in the slot
- [x] #1595: the shared temporary root measured (904 of 2,851 tests assume /tmp); left open
- [x] #1591: shared-CPU fixtures analysed (the list's wall-clock budget); left open
- [x] #1544: egress warning-capture tests observe their own warning
- [x] #1532: a branch fast-forwarded to a head with skipped jobs gets its own run
- [x] #1520: the deep-link panel flake probed (root cause not found), findings on the issue; left open
- [x] #1239: the old fingerprint format is removed and a version 1 file is rewritten as version 2
- [x] Final report of every issue's outcome given

## Acceptance criteria

- **AC-1** (FIX-001) Every issue open on 2026-11-27 is closed by a merged pull request or a
  justified comment, or is named in the final report under "Not done" with its reason.
- **AC-2** (FIX-002) Each flaky-test slice records the probe that reproduced the failure and the
  same probe passing after the fix.
- **AC-3** (FIX-1547) With a probe at the racing step the test fails without the fix and passes
  with it, and its other assertions are unchanged.

- **AC-4** (WAIT-001..003) A merged task with a real staging request in `testing`: the wait
  state names it, `settled` returns nothing over the head's passed checks and `limit_line` none;
  after the queue verifies it, `settled` returns the request's verified outcome (with CI and CD
  run ids) and a wait started afterwards gets the same line; a later landing has no request.
- **AC-5** (WAIT-002, WAIT-003) Without a staging request the merge notice still ends the wait;
  another CD run of a task with a current request (decided or pending) is reported when it ends.
- **AC-6** (WAIT-004, WAIT-005) The pending receipt names `yulius wait`; a `since` without the
  staging fields does not differ from the state on them.

- **AC-7** (AUT-1824) A creator disabled through `PATCH /api/admin/users/{id}`: the next
  scheduled slot, a run left `scheduled` and the start's catch-up create no task, and each run
  says why; enabled again, nothing missed is replayed and the next day's slot creates one;
  Run now with the creator's context from before the disable is skipped the same way.

## Test plan

Each slice adds or changes the test its issue names, run in full with its test binary; flaky
fixes are reproduced with probe delays at the await point (not by load) and stressed with
`nextest --stress-count` beside busy loops. Yulius CI runs the whole gate on each head.

## Decisions

- One spec for the whole task, one pull request per issue or group, delivered in turn from this
  branch: the task has one branch, and `delivery_merge` delivers the finished part of the plan
  (ADR-0325). Each slice's details are added in its own pull request.
- Issues needing a person's action or decision are asked with `needs_you` and the work goes on
  with the others, as the owner's request says.
- #1824: a disabled creator's runs are skipped (`skipped_disabled` with the reason), rather than
  disabling the automation when the person is disabled. Skipping needs no state to restore when
  the person is enabled again and cannot lose an automation someone else disabled on purpose; a
  new run state would change the wire contract and the pages for the same information the
  reason already carries (migration 0072 records a paused schedule the same way).

## Evidence

### #1547 (closed, fixed on dev by #1732)

- All three failures (PR #1536, #1543 on 2026-11-20; task #596 on 2026-11-22) were `Error:
  "timed out waiting for the turn's end"`. #1732 (16556d990, 2026-11-23) changed `hook_event` to
  read a hook's send time on Yulius's clock (`Clock::of_wall`).
- Probe at `race::Point::HookArrived` (`<session>/UserPromptSubmit`), holding the news's submit
  until the news turn's Stop is answered: on dev d6e17997d the hold fired and the test passed
  (6.5 s). With `hooks.rs:251` reverted to `wall.0.min(now)` it failed as in CI,
  `activity=Some(Working)`, "timed out waiting for the turn's end" (36.5 s).
- Unchanged test, 140 busy loops, `nextest --stress-count 40 --test-threads 40`: 40/40 passed.
- Closed on GitHub with that evidence; the quarantine ends with the issue.

### #1831, #1727 (yulius wait and the staging request)

- New: `wait_cli::tests::a_pending_staging_request_keeps_the_wait_until_its_outcome`,
  `a_staging_deploy_ends_the_wait_with_the_requests_verdict`,
  `another_cd_run_of_a_staging_task_is_still_reported`,
  `each_path_to_a_staging_outcome_ends_the_wait`,
  `without_a_staging_request_the_merge_notice_stays`,
  `agent_wait::tests::a_client_is_compared_only_on_the_fields_it_sent`, and the integration test
  `staging::yulius_wait_follows_a_merged_tasks_staging_request` (real Git, queue, deploy and
  verify scripts; receipt sentence, CI and CD run ids, open next pull request, later landing).
- Mutation: without `!staging_pending` on the checks-ended line, both pending tests fail.
- `staging::a_staging_deploy_is_the_requesting_tasks_cd_run` (SPEC-631 SWK-004) still sees the
  staging deploy as the task's CD run in the wait state.
- Review round 1 (Fable 5.2, request changes at 7ce41f021): F1 major (another CD run swallowed or
  misreported) fixed with `staging_cd_run`; F2 (older client answered at once) fixed with
  `differs_from`; F3 to F6 and the nits (tests per branch, receipt and CD id assertions,
  ADR-0466 refined, WAIT-003 scoped to the merged head, redaction) answered.
- Review round 2 approved 6cb380e57. Its minor (a retry clears the request's run before the next
  is recorded, so the earlier attempt's end could end a wait started then) is fixed test-first:
  `staging_cd_run` falls back to the task's latest run whose note names the request
  (`ci::staging::deploys_request`); the integration test's retry step failed before the change.

### #1824 (a disabled person's automations)

- `automations::a_disabled_creators_automation_creates_no_task` failed before the change (a task
  was created at the first slot) and passes after it; its crash-left `scheduled` step failed
  until `resolve_pending` checked the creator too; `automation` tests: 26 passed.
- Review (Fable 5.2, after a first reviewer was cut off by a usage limit) approved ef893618c.
  Its minors answered: `resolve_pending` is the single check (the `process_slot` branch was
  redundant: every path ends there, mutation M1 survived), and
  `automations::a_disabled_creator_gets_no_task_by_run_now` covers Run now with a stale context.
  Not covered by a test: the "no longer a user" arm (no production path deletes a user).

### #1795, #1775, #1826, #1760 (inherited process state in tests)

- #1795: run directly from a shell (SIGXFSZ at its default; `scripts/cargo` is Python, which
  ignores it), `watches::run_bounds_are_enforced` failed; with the wrapper's `trap '' XFSZ` it
  passes. Unit test `ci::watch_run::tests::a_write_past_the_file_bound_fails_with_efbig_whatever_the_disposition`
  (python3 starts the wrapper with SIGXFSZ default) failed with `head exited 153`, "File size
  limit exceeded", before the change.
- #1775: under a Python subreaper that never reaps orphans (`PR_SET_CHILD_SUBREAPER`, as the
  scratch-target wrapper), `silent_stdio_server_times_out_and_is_reaped` failed "grandchild …
  survived"; with the zombie check it passes there and normally.
- #1826: `sweep::tests::a_duplicate_of_a_sweeps_lock_does_not_outlive_the_sweep` (a `try_clone`
  stands for a forked child's duplicate) failed "the sweep's lock outlived it in a duplicate"
  before `HeldLocks` unlocked on drop.
- #1760: holding a write descriptor of the fake executable made the shim test fail with
  `exec: …: Text file busy` (126); the test executables are now written by a child process. The
  issue's 50 runs under load: the deterministic probes above stand for them; the review of
  #1836 ran the whole `yulius-app` lib binary 300 times (200 unpinned, 100 on 4 CPUs with 64
  threads) with no failure in the sweep, identity, probe or watch tests.
- Review round 1 of #1836 (Fable 5.2, request changes at 638a97f): the macOS dead-code blocker
  was fixed at 0755a5d; its major (locks taken before a refusal were only closed) is fixed with
  `Lease` and `lock_profiles_into`, tested by
  `sweep::tests::a_sweep_refused_part_way_releases_the_locks_it_took` (it and the duplicate test
  fail when `Lease` does not unlock); the wrapper test runs with `LC_ALL=C`; the other identity
  test executables go through `write_exe`; `disk.rs`'s lease uses `Lease` too.

### #1807, #1820 (tests wait on the condition)

- #1807: probe that leaves the shell runnable but unscheduled for 8 s right after Ctrl+Z
  (`SCHED_IDLE`, pinned to CPU 0 beside 80 busy loops, as on a loaded host): dev 4be78a780 fails
  `shell did not report b'Stopped': b'^Z'` as in CI; the fix passes (8.17 s). New test
  `test_a_shell_that_cannot_report_fails_the_wait_within_its_budget`: a stopped shell fails the
  wait within its budget. `python3 -m unittest discover -s scripts -p test_compile_cache.py`: 50
  OK.
- Review round 1 of #1837 (Fable 5.2, request changes at a0d6759): its major (the budget never
  accrued for a stopped, dead or spinning shell, so the wait could hang) is fixed by counting only
  runnable states, reading the whole session, and the 60 s ceiling; `/proc` is read as bytes;
  the clock mark moves after each read; the Telegram wait reads the count before its look.
- Review round 2 (request changes at 3bf1ad6): the regression test raced the fork and asserted
  wall-clock time; now the child says it is ready, the test waits until it is stopped (`T`), and
  asserts the wait ended on its idle budget (`wait_for_report` returns which bound ended it).
  With a stopped shell counted as runnable it fails (`'ceiling' != 'idle'`). The ceiling is
  checked on every pass, output or not.
- #1820: probe delaying the Needs-you notice 300 ms and the reply's answer 1 s reproduced the
  CI failure exactly (`left: "Needs your decision · app …"`, line 3000); with the test waiting for
  the second run's notice first it passes with the same probe.

### #1769, #1761, #1800 (what agents are told)

- #1769: checked against the code: `SpecPolicy::from_workflow` maps the Chore, Docs and Research
  workflows' `spec: optional` to not required, Feature and Fix to required, no workflow to
  `ByChange`; the documents now say so. `scripts/check_repository.py` passes.
- #1761: the skill's sentence matches `allowed_for` (`vault/env_files.rs`): dev stage needs
  `EnvFiles::Allowed`, production stage `cd_prod` or `auto_allow`.
- #1800: new `briefing::tests::the_worst_case_with_the_scan_keeps_every_mandatory_part_whole`
  failed on dev ("the scan section was cut"; mandatory 9,530 bytes, 9,723 in the folder layout,
  against 9,500). After the rewording the test covered Required/Claude Code only; review round 1
  (request changes at e3398c3) showed Codex and `ByChange` still cut the scan section. The test
  now runs 27 cases (3 layouts × 3 policies × 3 harnesses); with the old 120-byte cap on
  instruction-file paths it fails ("log, newest first, Required, Codex: the scan section was
  cut"); with 60 it passes.

### #1693, #1544 (tests that share a host or a process)

- #1693: not reproduced by load (300 stressed runs passed). Cause found in the code: tests that
  free a port and then connect to it, and a parallel test process given that port for its own
  `serve_once`, whose server takes the stray request. Review round 1 of #1839 reproduced it with
  an `LD_PRELOAD` shim narrowing `bind(0)` to 8 ports: the named test failed 39 of 400 with
  `left: "POST /internal/scrub/fingerprints …"` (from `scrub_client`'s `nobody()`), and 52 of
  30,000 from `ipv6_only_listener`, which freed its 127.0.0.1 port. Now port 1 for every refused
  URL, a held port in the restart test's gap and in `ipv6_only_listener` (on Linux; a
  non-listening socket refuses there); an strace audit of every test of the crate's socket
  binaries found none left connecting to a port it freed; `a_refused_url_refuses_at_once` asserts `ConnectionRefused` within 2 s (a bound,
  non-listening socket was the first fix, but macOS drops a SYN to it instead of refusing).
  `yulius-harness`: 275 passed.
- #1544: the six `a_full_` tests in one process with two test threads: dev failed 16 of 600 runs
  (a warning not captured); with the global capture 0 of 600, and the whole `proxy` binary in
  one process 0 of 50 with 16 threads.
- With them, two nits of #1837's last review in `scripts/test_compile_cache.py`: a just-forked
  shell counts as its session before its `setsid`, and a wait keeps only the last 64 KiB of
  output.

### #1532 (a branch fast-forwarded to a partial head)

- `ci::tests::a_partial_verdict_is_no_verdict_for_a_branch` (domain: branch queued over a
  partial run, active or finished; not over a whole one; a pull request still reuses it).
- `a_run_with_a_paths_or_after_merge_skip_is_partial` (store: `paths` and `after_merge` skips
  count, a job's own exit-78 skip and a whole run do not).
- `local_ci::a_branch_fast_forwarded_to_a_partial_head_gets_its_own_run` (`paths`: the branch
  run runs `web`, later rounds add no run; fails with `partial` forced to false),
  `a_branch_fast_forwarded_past_an_after_merge_skip_runs_the_full_suite` (merge-first, the full
  suite runs) and `a_branch_fast_forwarded_to_a_whole_verdict_reuses_it` (no extra run), from
  the probes of #1840's review round 1; the domain test also holds that a branch's own partial
  run never requeues it.

### #1811 (the card and the scanner agree)

- `ci::vidoc::tests::the_card_and_the_scanner_agree_on_the_corner_cases` runs each case through
  the scanner's own `parse_config` (python3, `-I`) and the card: it failed on dev at the
  byte-order mark (`left: true, right: false`) and passes with the change, for the mark, `\e`,
  `\xHH`, an escaped backslash before `e`, a literal string, separators only, a separator and a
  letter, a `line` past `u64::MAX`, 0 and 7. `ci::vidoc` tests: 10 passed.
- Review round 1 of #1841 (request changes at 4a907cc; ~5.6 million fuzzed files against
  `parse_config`): a quote run before a closing `"""`/`'''` desynced the scan, `line = 0x`
  read on, and Python 3.15 reads TOML 1.1. Fixed and added to the test: the quote runs, `#` and
  escaped quotes inside strings, a line-ending backslash, a quoted key, `line` forms (`0x`,
  `0o`, `0b`, `0x10`, `+1`, `-0`, `1_0`, 2^128, 4,301 digits); the test follows the
  interpreter's version. Without the quote-run rule it fails.

### #1767 (the memory stopgap walk's bound and wording)

- `host_setup::system` tests: `every_examined_entry_counts_and_an_unreadable_name_is_reported`
  walks a real memory folder of 50 links with a bound of 20 (cut, 20 entries read, only the
  folder itself visited), 50 project keys without `memory` (cut; not cut on d227e85c8, where
  keys did not count) and a non-UTF-8 name (counted unread and named);
  `the_real_scan_reports_an_unreadable_name` carries it through `RealHost::memory_stopgap`; the
  real-filesystem test gained `projects/-k/session.jsonl` beside `memory`, never visited.
  `host_setup::tests::the_stopgaps_immutable_memory_folders_are_cleared` covers the cut and the
  unread wording in a check, a dry run and an apply whose flags all cleared.
  `scripts/cargo nextest run -p yulius --lib -E 'test(/host_setup/)'`: 104 passed.
- Review round 1 of #1842 (request changes at d227e85c8): the listing was read whole before the
  bound was checked (1,000,000 links read for a bound of 20), owners and keys did not count, and
  the unread wording had no test. Fixed as above; a failed open of a subfolder (out of
  descriptors) is now noted instead of passed over (pre-existing, found by the same review).
- Review round 2 (approve at 4402a69d5), the walk copied into a probe under `strace -c`:
  1,000,000 links with a bound of 20 cut after 6 `getdents64` calls (1,151 before), peak RSS
  9 MB at the real bound (72 MB before); 200,000 keys without `memory` cut after 11 `openat`
  (400,012 and not cut before); 3,000 subfolders under `RLIMIT_NOFILE` 1024 report 1,984 unread
  entries, the first "Too many open files" (0 and "ok" before). The open-failure branches have
  no unit test: their only trigger as root is a process-wide limit.

### #1758, #1714 (dialogs give the keyboard back)

- e2e `subscriptions.e2e.ts` "a dialog whose opener was drawn again gives the keyboard back to
  the same control (#1758)" (a redraw by `connectCodex()` while "Paste a new token" is open) and
  the focus and axe checks added to `fork.e2e.ts` "a refused fork says why in the dialog…"
  (`refuseFork`): both fail without the `dom.js`/`admin.js` change (`expect.poll(...).toBe(...)
  timed out after 5000 ms`) and pass with it; the two files: 58 passed. Whole suite with the
  change: 1,386 passed.
- Review round 1 of #1843 (request changes at dea684ad4): focus moved to the button after every
  failure, also from a field where Enter ran the action (typing went to the button), and the
  `aria-invalid` branch could pick a hidden field. Fixed as above; e2e "a failed action leaves
  the keyboard where the person has it in the dialog (#1714)" (Add subscription refused by
  `failpost`, Enter in Name, then " 2" typed) fails on dea684ad4 (`expect.toBeFocused failed`)
  and passes now; the two files: 59 passed.

### #1753, #1751 (who may create, and who acts on an unreachable repository)

- `projects::create_in_a_user_account_uses_the_owner_token` (rewritten: the owner creates, a
  non-owner gets 403 before any GitHub call) and
  `projects::a_created_repository_out_of_the_installations_reach_is_explained` (moved to an
  organization owner, asserting the new advice) fail without the change (2 of 38 `projects::`
  tests) and pass with it: 38 passed.
- Follow-up after the approving review of #1844 (its minors):
  `projects::a_personal_accounts_unreachable_repository_is_the_owners_to_add` (the owner
  creates in a personal account whose installation covers selected repositories) fails on
  3f0f4c5b1 (the organization's "An owner of … admin or maintain" wording) and passes now; the
  unit test covers both wordings; `projects::` and `creation_refusals`: 42 passed.

### #1239 (version 1 fingerprints removed)

- `secrets_scopes::a_starting_server_rewrites_the_fingerprint_files_of_live_runs`,
  `secrets_scopes::a_version_1_file_is_emptied_by_a_failed_rewrite_and_rewritten_as_version_2`
  and `cockpit::a_superagents_version_1_file_is_rewritten_as_version_2` fail on the old writer
  (3 of 96 `secrets_scopes::`/`cockpit::` tests) and pass with the change: 96 passed; with the
  `yulius-contracts` and `yulius-app` vault tests, 204 passed.

### #1692 (a replaced run's reattach)

- `parking::replaced_output::a_replaced_runs_reattach_leaves_the_tasks_writer_alone` (real
  ptyhost and fake agent): the first run's reader is held and released as a lost connection
  after that run parked and a replacement attached; the holding host answers its reattach with
  a host that records input. Without the guard the first version of the test failed with `input
  went to the replaced run's host: "…Text after the old reader came back…"`, and the final one
  fails with "the replaced run's reader did not let its host go"; with the change the old
  reader lets the host go without reading it, the replacement answers and the old host got
  nothing. `task_message::a_reconnecting_host_restores_the_width_of_an_interrupted_codex_repaint`
  covers the live run's own reattach (it fails with the comparison inverted).
- By reading the code (no store double fails reads): a store that cannot say which attempt is
  live makes the reattach try again (logged), so the bounded retry and
  `resolve_lost_connection` still decide the run's end. Review of #1847: approve at 8fddfea38
  with minors (the writer-owner half of the first predicate was unreachable and dropped; the
  test now tells "ended" from "kept reading"), approve at ebb550c1f.

### #1604, #1741 (opt-in real-Chrome tests)

- `instance::a_field_taken_away_by_a_navigation_is_said_as_the_page_it_went_to` (fake CDP: the
  page moves to another site during the focus call) fails without the change
  (`ElementNotFound`) and passes with it; `yulius-browser` with `fake`: 163 passed.
- Real Chrome 158.0.8127.36 (`--no-sandbox` wrapper, as root):
  `a_secret_is_not_typed_into_a_tab_that_is_leaving_in_a_real_chromium` passed 10 runs of 10.
  It also passed 10 of 10 without the change here, and a 2.5 s probe delay before the focus did
  not bring the race back (this Chrome answers the look at the tab only after the navigation),
  so the fake-CDP test is the deterministic proof. The review of #1848 forced the race on
  Chrome 158 in a probe copy (the link navigating 300 ms after the click, a sleep between the
  first look and the focus): without the change `ElementNotFound`, the #1604 symptom; with it
  `SecretPageRefused("localhost")`, both with the commit before the focus and with the focus
  asked while the navigation was pending.
- `live_display::the_real_chrome_streams_takes_real_input_and_stays_out_of_containment` with
  Chrome 158 on Xvfb and the host policy: the functional part (clicks, typing, popup, wheel)
  passed 3 runs of 3 with the change (and 3 of 3 before it: the cold-window loss did not
  happen here); its containment part cannot run in this sandbox (`bwrap: Creating new
  namespace failed: Operation not permitted`).

### #1817 (prove-on-dev's refusal when dev cannot be deployed)

- `staging::a_merge_first_dev_that_cannot_prove_production_names_both_refusals`: staging
  verified r1, dev's last drill ran at another tree, dev's head is an empty commit on r1; the
  answer is 409 starting with production's refusal and naming "[cd.dev] is the merge-first
  staging target", `waiting` null, run count unchanged. Found by the review of #1849 (round 1
  had said a merge-first dev refuses earlier, which holds only while staging verified nothing).
- `cd_rollback::a_proving_dev_deploy_that_cannot_start_names_both_refusals`: the race point's
  hook pushes a commit to dev after the proof is registered; same assertions, with dev "moved
  since you looked". With the branch at `prove.rs` returning the dev error alone, or
  production's refusal alone, or keeping the wait, it fails (review mutations).

### #1702 (Codex input repaint on the direct path)

- `task_message::reattached_idle_codex_repaints_before_yuliuss_own_input` (real ptyhost and
  fake Codex: a restarted server reattaches an idle Codex run whose snapshot has no redraw
  provenance, then types an automated line through `send_session_input`) fails without the
  change (`Conflict("Codex's terminal could not confirm a safe input screen")`) and passes with
  it, the hub's and the child's size restored.
- `task_message::reattached_idle_codex_repaints_before_a_lone_enter`: the intake's lone Enter
  after the same reattach repaints and sends the composer's text. With the repaint limited to a
  paste it fails (review of #1850, round 1: the Submit arm had been unproven).
- `task_message::yuliuss_own_input_types_nothing_on_the_picker_or_an_unreadable_screen`: the
  picker refuses and records no repaint size; a screen that stays unreadable refuses after a
  repaint with the size restored; in both, a marker line typed afterwards is echoed while the
  refused text never is (the PTY keeps order). From the round 2 review of #1850, whose
  mutants (bytes written under the picker; a repaint under the picker) the first version let
  pass.

### #1691 (an ordinary verdict before the arm's clear)

- `delivery::a_merge_at_once_consumes_its_saved_arm_when_the_clear_failed` (the arm file's
  temporary path blocked by a folder, `delivery_merge` merges at once, a fresh server
  restores): fails without the change (`the merged arm was armed again`) and passes with it.
- `delivery::a_decided_arm_is_consumed_by_its_verdict_before_the_clear`: the queue pass is held
  at a race point (`ArmedVerdictRecorded`) between the verdict and the refused clear, and a
  fresh server restores meanwhile: not armed. With the old order (clear, then verdict) it
  fails (`its verdict came after the clear`).
- `merge_train::a_merged_retry_with_a_refused_clear_is_not_armed_again`: a train of one dropped
  the arm, the re-arm retired that decision, the PR merged and `delivery_merge` answered
  merged with the clear refused; after a restart it is not armed. With the guard skipping
  retired decisions too (round 1 of #1851) it fails. The merge-train test that read the
  decision as the latest merge wait now finds it by its key.
- `delivery::`, `merge_train::`, `agent_wait::`, `restart::`, `pr_watch::` and the `yulius-app` agent_wait tests: 252 passed.

### #1688 (a cancelled display start)

- `manager::tests::a_cancelled_display_start_keeps_its_xvfb_in_the_slot` drops `ensure` while
  its display waits for a server that never answers, and while a failed start stops a server
  that ignores SIGTERM; the server keeps running with its cookie, `ensure` with the stop held by
  `display::stop_faults` refuses (`DisplayNotStopped`) and starts nothing, and once released the
  kept server is stopped before the next. With the guard's hand-off removed it fails
  (`no second X server started`: a second server started); `yulius-browser` with `fake`: 164
  passed.
- Review of #1852 (approve at cfbf60126 with minors): the slot's stop now has one path (a kept
  server becomes the slot's `Stranded` state before it is stopped, so a stop cancelled
  meanwhile leaves it there); the test sees the server handed to the slot, checks it still
  runs through the slot's own handle (`wait_exit` of 200 ms: a server killed at the hand-off
  fails it, 3 of 3), ends each case when the next server starts instead of on a 20 s timeout,
  and asserts that
  `shutdown` stops everything and the cookie and folder are gone after the reap. The stubborn
  case still relies on the stand-in reaching `trap '' TERM` within the 300 ms startup bound
  (passed 16/16 and 8/8 under CPU load in the review).

### Outcome of the 41 issues open on 2026-11-27

- Fixed and merged into dev on green Yulius CI: #1831 #1727, #1824, #1795 #1775 #1826
  #1760, #1807 #1820, #1769 #1761 #1800, #1693 #1544, #1532 (#1840), #1811 (#1841), #1767
  (#1842), #1758 #1714 (#1843), #1753 #1751 (#1844, #1845), #1239 (#1846), #1692 (#1847),
  #1604 #1741 (#1848), #1817 (#1849), #1702 (#1850), #1691 (#1851), #1688 (#1852).
- Closed as already fixed: #1547 (by #1732). Closed by the owner's decision: #638.
- Not done, with findings on the issue or here: #1808 and #1809 (not reproduced by probes and
  pinned stress runs), #1520 (probed, root cause not found), #1591 (needs the parked list's
  wall-clock budget made test-controllable), #1595 (904 of 2,851 tests assume /tmp: a
  harness-wide change), #1765 (needs an Ubuntu 26.04 host with Docker; no user namespaces
  here), #1385 (quartio-v2's part of SPEC-497), #1647 (code fixed in #1657, webhook setup left
  to the owner), #321 (needs a production VM measurement; commented), #1133 (needs quartio-v2's
  data and a product decision; commented).
