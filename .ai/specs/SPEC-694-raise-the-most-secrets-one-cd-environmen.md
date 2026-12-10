---
yulius-task: eac12c69-fc27-4794-8795-2b69a6f191af
status: done
---

# SPEC-694 Raise the most secrets one CD environment may name from 16 to 64

## Goal

A `[cd.<name>]` table of `yulius.toml` may name up to 64 agent secrets, for every project, and a
deploy of such a table runs with all of them. quartio-v2's post-quantum migration (its tasks #491
and #492) adds ML-DSA and hybrid ML-KEM keys, so its `[cd.dev]` names 18 secrets and Yulius CI
refuses its `yulius.toml` today. A table with more than 64 is refused with one plain sentence that
names the table, the count and the limit.

## Context

Read from the code on 2026-12-04 (dev at 625179d79):

- The limit is `MAX_CD_SECRETS = 16` in `crates/yulius-domain/src/cd.rs`, read only by
  `cd_target` in `crates/yulius-domain/src/spec_format/config.rs`. Over it, the parser returns
  `InvalidValue` with the allowed text `CD_SECRETS` ("at most 16 space-separated agent-secret
  names like DEV_SSH_KEY"), shown as "'secrets' is '<the names, clipped>'; expected one of: …":
  it neither names the table nor the count. The same text is the refusal of a malformed name.
- A deploy or rollback gets the values from `cd_secret_values` (`yulius-app/src/vault/env_files.rs`),
  which has no bound of its own, and hands them as `LaunchPlan::secret_env` to `cd_process`
  (`yulius-app/src/ci/cd.rs`), which adds nothing to them. `ci_watch` spawns the run through the
  session host, whose `LaunchSpec` (`yulius-contracts/src/ptyhost.rs`) takes at most
  `MAX_SECRET_NAMES = 64` secret names: exactly the new limit, so the two must stay tied. The
  values travel as the child's environment (no fixed buffer; `MAX_ENV_BYTES` counts only the
  non-secret environment), so the kernel's exec limit applies: an agent-secret value is at most
  16 KiB, and 64 of them (about 1 MiB) fit the 2 MiB a default 8 MiB stack allows (the review's
  probe failed with E2BIG only at 64 x 16 KiB plus 900 KiB more). A whole `yulius.toml` is at most 64 KiB, and 64 names of at most 64
  bytes fit in it.
- Other places that print or hold the names have no count bound: the CD page (`pages/cd.js`)
  lists every secret with its state and shows no count; the audit line and `cd_status` join them;
  the briefing does not list them.
- Bounds near this one that are not the CD table's and stay: `secret_copy_to_env` copies at most
  16 secrets into `.env` per call (an agent tool, called again for more), a CI job names at most 8
  (`MAX_JOB_SECRETS`), a watch 20, an agent-secret binding 16 hosts.
- The wording quoted in the request ("[cd.dev] names 18 secrets, Yulius takes at most 16 per
  table") is not Yulius's today; this change makes the count refusal read that way.

## Requirements

- **CDS-001** `MAX_CD_SECRETS` is 64. A `[cd.<name>]` table (any stage) of 64 distinct valid
  secret names parses, and its target holds all 64 in order.
- **CDS-002** A table naming more than 64 secrets is refused with
  `[cd.<name>] names <n> secrets, Yulius takes at most 64 per table`, on the `secrets` line. The
  count is of the names as written (a repeated name counts, as before). A malformed name keeps its
  own refusal, whose allowed text says "at most 64".
- **CDS-003** The session host's bound on secret names is at least `MAX_CD_SECRETS`, checked at
  compile time, so a table the parser takes always starts: a launch with 64 secret names validates.
- **CDS-004** The API reference and the changes log say 64.

## Plan

- [x] Spec, plan and the places that read the limit
- [x] The parser takes 64 secrets and refuses 65 in one plain sentence
- [x] A deploy's launch takes as many secrets as a table may name
- [x] API reference and changes log say 64
- [x] Independent review approves the change

## Acceptance criteria

- `cd_secrets_take_64_and_refuse_65` (yulius-domain config tests): 64 accepted for `[cd.dev]` and
  for a prod-stage table; 65 refused with exactly
  `[cd.dev] names 65 secrets, Yulius takes at most 64 per table` at the `secrets` line.
- `a_launch_takes_as_many_secret_names_as_a_cd_table` (yulius-contracts): a `LaunchSpec` with
  `MAX_SECRET_NAMES` secret names validates and one more is refused; the compile-time assertion
  in `yulius-app/src/ci/cd.rs` holds.
- `cd::a_dev_deploy_gets_all_64_secrets_its_table_names` (yulius integration): a `[cd.dev]`
  naming 64 allowed secrets lists all 64 as ready and deploys through the real ptyhost, whose
  script sees every one (values redacted in the stored output).
- Once dev is promoted and the instance updated, quartio-v2's CI on #491's `yulius.toml` passes
  (confirmed by the quartio-v2 Superagent).

## Test plan

Unit tests above, test first (the 64 test fails on 16, the message test fails on the old text).
The whole `yulius-domain` and `yulius-contracts` test binaries; `scripts/dev quick`; Yulius CI's
full gate on the pull request and on the merged revision; the staging deploy that `[cd.dev]`
runs after the merge.

## Decisions

- **64, as asked, not unbounded**: a bound keeps the table, the audit line and the spawn record
  small; 64 is the session host's existing bound on secret names, so no wire contract changes.
  Rejected: raising the host's bound too (no table needs it; it would widen a contract every
  harness launch shares), and no limit (an unbounded list in a trust-boundary record).
- **A plain sentence of its own for too many**: the old refusal printed the clipped list of names
  as "expected one of", which hid the count. A new `ConfigProblem::TooManyCdSecrets` names the
  table, the count and the limit; malformed names keep `InvalidValue`.
- **`secret_copy_to_env` stays at 16 per call**: it copies into `.env` files, a different action;
  more names take a second call.
- **The CD page stays a full list**: it shows each secret's state and the link to fix it, which a
  count or a cut list would hide; 64 short rows are acceptable.
- No ADR: a size bound raised on request, reversible by one constant.

## Evidence

- Test first: `cd_secrets_take_64_and_refuse_65` failed on the old limit (`InvalidValue … at most
  16 …` for 64 names), passes after the change.
- Mutation: `MAX_CD_SECRETS = 65` stops `yulius-app` compiling ("a [cd.*] table may name more
  secrets than a run can take"); restored.
- `scripts/cargo nextest run -p yulius-contracts -p yulius-domain -p yulius-app`: 1523 passed
  (at fd53dcff0); after the review's delta, `-p yulius-contracts` 63 passed and the `cd::` file of
  the integration binary 32 passed, the new 64-secret deploy included.
- `scripts/dev quick` exit 0; `cargo clippy -p yulius-domain -p yulius-contracts -p yulius-app
  --all-targets -D warnings` and `cargo doc` of the two changed library crates clean.
- Yulius CI run `be497604` at 4ac178c59: quality, lint, macos, deps, docs, file-contracts passed;
  `test` and `e2e` run on the merged revision (merge-first); `security` skipped: Vidoc is turned
  off for this project (not a pass).
- Independent review (yulius-reviewer, Fable 5.2) approved 4ac178c59 with no blocker. Answered:
  the minor gap (no deploy with many secrets) by the 64-secret integration test; the nit on literal
  64s by using `MAX_SECRET_NAMES` in the contracts test; the exec-limit note in Context.
- Not tested here: yulius.quartio.ai runs `main`; it accepts 64 only once dev is promoted and the
  instance updated (a person's), then quartio-v2's CI on #491's `yulius.toml` confirms.
