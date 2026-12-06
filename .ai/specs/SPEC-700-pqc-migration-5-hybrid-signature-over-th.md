---
yulius-task: 9462c4fd-79cd-4d3f-a2bd-463d291925a9
status: done
---

# SPEC-700 PQC migration 5: hybrid signature over the commits an update installs

## Goal

Follow-up task 5 of the post-quantum migration the repository owner asked for on 2026-12-04 (task
#685; the brief's continuity rules apply: nobody loses access to any instance). It closes
[gap 1](../../docs/cryptography.md#gaps) of the inventory: an update is authenticated only by
classical TLS to GitHub, so a forged commit on `main` or a broken TLS connection would install an
attacker's code on every instance.

After this change each `main` commit an instance may install carries a hybrid signature (Ed25519
and ML-DSA-65, FIPS 204), made by production CD right after the promotion, and the update helper
checks it with public keys pinned in the binary it runs. The check is additive: an unsigned or
badly signed commit is still installed, with a warning in the update view and in `yulius doctor`.
A switch that refuses it is built and left off; turning it on is the owner's later decision.

## Context

Facts, read from the code on 2026-12-05 (`dev` d3a254fd8):

- **The update path** (SPEC-002 ADR-18, ADR-0013). The server writes `<data>/update/request.json`
  (build, install or restart one commit); the root-owned unit `yulius-update.service` runs
  `/usr/local/bin/yulius update-helper` (`crates/yulius/src/update_helper.rs`). A build fetches
  `refs/heads/main` of the fixed repository over HTTPS with a short-lived read token, checks that
  the commit is on `main` and not older than the last install, checks it out, `cargo build
  --release --locked -p yulius`, and stages the binary. An install stops the service, backs up
  the binary and database, installs, starts and waits for `/internal/version` to report the
  commit, else restores both. Every step is in `<state>/status.json` (`HelperStatus`, no
  `deny_unknown_fields`: an older reader ignores new fields). The request (`HelperRequest`) has
  `deny_unknown_fields`, so it must not change.
- **Whose keys check what.** The helper that builds release N+1 is release N's binary: a check
  added now runs from the release after it. The release that brings it is installed by a helper
  that knows nothing of signatures.
- **The release** is a promotion of `dev` to `main` by a person's production deploy (`[cd.prod]
  promote = true`, ADR-0110). Production CD (`crates/yulius-app/src/ci/cd.rs`) checks the
  secrets its table names **before** it promotes ("a refusal never comes after a promotion"),
  promotes, then runs the table's `deploy` and `verify` in the production holder with
  `YULIUS_CD_SHA` = the new head of `main`. A run has no GitHub token, only the secrets its table
  names that a person allowed for production (`allowed_for`: `cd_prod` or `auto_allow`; a secret
  an agent creates has neither, ADR-0171). It reaches every Internet host, port 22 included.
- **GitHub** (2026-12-05): rulesets `yulius-dev` and `yulius-main` on branches; no tag ruleset;
  no tags exist.
- **Crypto library.** `yulius-tls` (task #675, ADR-0486) builds rustls with `aws-lc-rs` 1.18.1
  (Cargo.lock). aws-lc-rs 1.18.1 has ML-DSA-44/65/87 in its stable `signature` module
  (`ML_DSA_65`, `ML_DSA_65_SIGNING`, `PqdsaKeyPair::from_seed`) and Ed25519
  (`Ed25519KeyPair::from_seed_unchecked`). `ring` has no ML-DSA.
- **The tree** at `dev`: 2 911 files, 69 MB; hashing every blob takes well under a second.
- **Neighbours.** Task #682 owns `crates/yulius/tests/**`; tasks #680 and #683 refactor nearby
  crates (supervision, harness seam); task #686 edits `scripts/cd/lib.sh` (staging SSH); task #681
  edits the web UI's `mock.js`. This task adds its own files and touches none of theirs.

## Requirements

- **SIG-001 One place for release signatures.** A platform crate `yulius-signing` holds the
  hybrid scheme (Ed25519 and ML-DSA-65 from aws-lc-rs, the version `yulius-tls` locks), the key
  formats, the signed manifest, the content digest and the pinned public keys. Nothing else signs
  or verifies a release.
- **SIG-002 What is signed.** A manifest naming the repository, the commit, its tree and a SHA-256
  digest of the tree's content read from Git objects (so the binding does not rest on SHA-1
  alone), and the key id. Both halves sign the same bytes, which start with a domain-separation
  line. A signature is valid only when **both** halves verify under one pinned key.
- **SIG-003 How it travels.** An annotated tag `yulius-signature/<commit>` pointing at the commit,
  whose message is the manifest and the two signatures. The helper lists that one tag with its
  peeled id (`git ls-remote`) and fetches it alone, only when it is an annotated tag of the commit
  (review round 1: a wildcard fetch let anyone who may push tags fill the root checkout); a
  failure there is the verdict `unchecked`, never a failed build.
- **SIG-004 The check.** Before compiling, the helper checks the commit's signature with the keys
  pinned in its own binary and records a verdict: `verified`, `unsigned` (no tag, or one half
  missing), `invalid` (a half does not verify, the manifest names another commit, tree or
  content, an unknown key, or the tag is of something else) or `unchecked` (the tag could not be
  listed, fetched or read), with each half's state (`valid`, `missing`, `invalid`). The verdict is
  kept in files of its own (Decisions): the last build's (`<state>/signature.json`), with the
  staged build, and as the installed release's record (`<state>/installed-signature.json`),
  readable by the service.
- **SIG-005 Additive.** With the switch off (the default) every verdict lets the build go on; the
  build's status says what was found.
- **SIG-006 The switch.** `YULIUS_UPDATE_REQUIRE_SIGNATURE=1` in the root-owned unit (or the
  binary's default, a constant set to off) makes any verdict but `verified` refuse the build
  before compiling, with the reason; nothing is staged. A build staged without a verified verdict
  (before the switch was turned on) is not installed while it is on. Neither the service user nor
  a request can change it.
- **SIG-007 Seen by people.** The update view shows the verdict of a run's build (verified, or a
  warning that says what is missing or wrong and that it is installed anyway or was refused).
  `yulius doctor` reports the installed release's verdict: `ok` when verified, `warn` otherwise
  (never `FAIL`), and whether the switch was on at that release's build (the doctor cannot read
  the root unit's environment).
- **SIG-008 The signer.** A small tool `yulius-release-signature` (a binary of `yulius-signing`)
  makes a key pair (`keygen`: the private half into a 0600 file, never printed), signs a commit of
  a Git repository with the key from `RELEASE_SIGNING_KEY` (`sign`), and verifies a commit's
  tag with the pinned keys (`verify`).
- **SIG-009 Production signs each release, best effort.** `[cd.prod]`'s `verify` (no `deploy`
  and no `rollback`: Yulius's own production rolls back through its update, ADR-0264) builds the
  signer from the promoted files, fetches `YULIUS_CD_SHA` over SSH (GitHub's host keys pinned)
  with a deploy key, signs it, checks the tag with the pinned keys, pushes it only over the tag it
  listed, then fetches the tag back and verifies it. A later production run of the same head signs
  a commit that has no valid signature yet and leaves a valid one alone.
- **SIG-012 Signing never stops a release** (the owner's coordinator, 2026-12-05). Missing or
  not-allowed secrets, a failing signer, a refused push, a tag that does not verify or a step past
  its bound leave the release unsigned: the run prints a warning naming the reason and passes, as
  instances warn. Only a successful signature is pushed and verified. A CD table names the
  signing secrets only where a secret that is not allowed is left out instead of refusing the run
  (`[cd_optional_secrets]`, PR 3); older servers ignore that table.
- **SIG-010 Keys.** The production key pair is generated in the sandbox without printing it: the
  private half goes to the vault (`secret_create_from_file`), the public half is pinned in
  `crates/yulius-signing/release-keys/`. Several pinned keys may be trusted at once (rotations
  overlap, ADR-0485). No production secret is used by this task.
- **SIG-011 Continuity.** Tests prove: an instance on the current release installs a release with
  this change; it rolls back to the release before (a failed install restores it; the revert that
  re-releases it installs); an instance that skipped releases still updates; a forged or missing
  ML-DSA half is reported, and refused once the switch is on. The release builds for every target
  the repository ships (Linux release in CD's Docker, `scripts/dev macos`).

## Plan

- [x] `yulius-signing`: hybrid Ed25519 + ML-DSA-65 keys, manifest, content digest, sign and verify, with tests
- [x] `yulius-release-signature` tool: keygen, sign and verify a commit of a Git repository
- [x] Production release key generated in the sandbox, private half in the vault, public half pinned
- [x] Update helper fetches and checks the signature tag before compiling; verdict in the build, install and installed records
- [x] Switch `YULIUS_UPDATE_REQUIRE_SIGNATURE`, off: any verdict but verified refuses the build when on
- [x] Update view and `yulius doctor` show the verdict; unsigned warns
- [x] Continuity tests: install from the current release, rollback, skipped releases, forged or missing ML-DSA half
- [x] Cross-version proof with real binaries and the release builds (CD Docker, macOS)
- [x] ADR-0488, cryptography inventory, operations, architecture and changes for the check
- [x] Review of the check (PR 1) approved
- [x] Production CD signs the promoted commit: signer build, deploy key, pinned GitHub host keys, tag pushed and verified
- [x] `[cd.prod]` verify signs, best effort (never fails a run), with the script's tests and docs
- [x] PR 2 review findings fixed: verify-only `[cd.prod]`, bounded connections, read-back and guard tests
- [x] Review of the signing (PR 2) approved
- [x] CD tables name optional secrets (`[cd_optional_secrets]`): given when allowed, left out with a line otherwise; `prod` names the two signing secrets
- [x] Review of the optional secrets (PR 3) approved

## Acceptance criteria

- AC-1 (SIG-002, SIG-004): a commit whose tag carries both valid halves under a pinned key is
  `verified`; the same tag with the ML-DSA line removed is `unsigned` with `ml_dsa_65: missing`;
  with one byte of the ML-DSA signature changed it is `invalid` with `ml_dsa_65: invalid`; a tag
  signed by an unpinned key, or whose manifest names another commit, tree or content digest, is
  `invalid`.
- AC-2 (SIG-005): with the switch off, each of those builds is staged and installed; the status
  carries the verdict.
- AC-3 (SIG-006): with the switch on, an `unsigned` or `invalid` commit is refused before cargo
  runs (cargo's log stays empty, nothing staged) and the status says why; a `verified` one builds.
- AC-4 (SIG-011): the current release's helper (no signature code) builds and installs a release
  with this change, and the new server reads that helper's status; a failed install of the new
  release restores the release before; the new helper installs an unsigned revert of the change;
  a helper three releases behind installs the newest signed head.
- AC-5 (SIG-007): the update view's run carries `signature`; the instance page shows a warning
  for an unsigned or invalid build; `yulius doctor` prints `ok` for a verified installed release,
  `warn` for an unsigned one or no record, never `FAIL`.
- AC-6 (SIG-009): the signing script, against a local origin over a fake `ssh`, signs the head,
  pushes `yulius-signature/<head>`, verifies it back; leaves a valid tag alone; replaces an
  invalid, lightweight or other-commit one, never one that changed after its listing; every
  failure (no secrets, failing signer or build, refused push, wrong key, a hang, a stalled step)
  warns and exits 0 with no process, agent or work directory left; the secrets reach only the
  signer and `ssh-add`.
- AC-7 (SIG-010): no private key is in the repository, in a log or in the transcript; the
  pinned public key's id matches the vault secret's (the tool prints only ids).
- AC-8 (SIG-012): with `[cd_optional_secrets] prod` naming a secret nobody allowed for production
  and one that does not exist, a production deploy promotes and verifies, its output names both as
  left out, and the verify sees neither; once a person allows the first, the next deploy's verify
  gets it (value redacted). The same secret in `[cd.prod] secrets` still refuses the run before it
  promotes. Each stage keeps its own allowance (dev never gets one allowed for production deploys
  only, production never one agents use); the audit entry marks each optional secret given or
  "(left out)"; drills and rollbacks get them as deploys do. Yulius's own `yulius.toml` names the
  two signing secrets there and no other.

## Test plan

- `yulius-signing` unit tests: sign and verify round trip; each half missing, changed, from
  another key; manifest fields changed; parse errors bounded; key id stable; the content digest
  of a known tree (a fixed vector) and its change with one byte, a mode or a path.
- Helper unit tests (`crates/yulius/src/update_helper/tests/signature.rs`, real Git repositories,
  fake cargo and systemctl as the existing ones): AC-1 to AC-4 except the real-binary part.
- Protocol compatibility: a status written by the new helper parses as the old `HelperStatus`
  (a copy of its shape at `dev` d3a254fd8), and a request the new server writes parses under the
  old strict schema.
- Real binaries, once (Evidence): the helper built from `dev` before the change builds and
  installs a commit with it (real `cargo build --release --locked -p yulius`), and the new helper
  then checks a signed and an unsigned next commit.
- Builds: `scripts/dev macos`; the CD Docker build of `yulius` and of the signer.
- `scripts/test_release_signature.py` for the CD script (local origin, fake `ssh` and `docker`).
- `[cd_optional_secrets]`: domain parse tests (unknown environment, a name also required, the
  combined bound) and `crates/yulius/tests/cd_optional_secrets.rs` end to end with the CD fixture
  (production in Yulius's own shape, promote and verify only; a required secret; dev).
- `yulius doctor` unit tests for the line; the instance page's e2e spec for the warning.

## Decisions

- **Where it is signed: production CD after the promotion** (ADR-0488). The promotion is the
  release, a person starts it, and only production runs hold production-only secrets; agents can
  reach dev runs and staging. Signing in the Yulius server's promotion code would put the key in
  the process agents' requests reach and change every project's promotion.
- **How it travels: one annotated tag per commit** (ADR-0488), not Git notes (one shared ref to
  merge and push, no ruleset can protect it) nor release assets (a write token for the API, and
  HTTP besides Git in the helper). A tag ruleset can later restrict `yulius-signature/*` to the
  deploy key.
- **Both halves from aws-lc-rs 1.18.1** (ADR-0488): the version `yulius-tls` already locks, so no
  new C library or build step; ML-DSA in its stable API; FIPS 204 ML-DSA-65 (NIST level 3, the
  brief's "highest level each place supports" weighed against a 3.3 KB signature; ML-DSA-87 is
  one constant away). `ring` has no ML-DSA; RustCrypto's `ml-dsa` is pre-1.0 and unaudited.
- **Keys as seeds.** The private key is one line (`yulius-release-signing-key-v1:<ed25519
  seed>:<ml-dsa-65 seed>`, base64), so the vault stores it as a one-line value and a CD run gets
  it in an environment variable.
- **A content digest over Git objects**, not only the commit id: the commit id is SHA-1. The
  digest covers each entry's mode, path and the SHA-256 of its content, in `git ls-tree -r`
  order; the helper computes it from the objects it checks out.
- **The switch is the root unit's** (`YULIUS_UPDATE_REQUIRE_SIGNATURE`) with a compiled-in
  default of off: an instance can opt in early; a later pull request can turn the default on for
  every instance. When it may be turned on: ADR-0488 and [operations](../../docs/operations.md).
- **Before the build, not before the offer.** The server does not check signatures when it offers
  an update: the content digest needs the fetched tree, which only the helper has. The update
  view shows the verdict from the build on.
- **Tests that the helper trusts other keys** set them through a field the command line cannot
  reach (`#[arg(skip)]`); a release binary trusts only the pinned keys.
- **Three pull requests.** PR 1 (the check, the tool, the pinned key) changes nothing for
  production CD. PR 2 (`[cd.prod]` signs, best effort) names no secret: Yulius refuses a whole run
  whose table names a secret that is not allowed, and that would hold every release until the
  owner acts (the coordinator's correction, SIG-012). PR 3 adds optional CD secrets in a new
  top-level table, `[cd_optional_secrets]`, rather than a key of `[cd.prod]`: `[cd.*]` keys are
  strict, so a new key would make the running instance (an older release) refuse the whole
  `yulius.toml` of `dev`, CI included, until it updates; unknown top-level tables are ignored by
  design. The owner's one request (allow the two secrets, add the deploy key) is raised once PR 3
  merges; nothing waits on it.
- **Signing is `[cd.prod]`'s `verify`, not a `deploy`** (review round 1 of PR 2). A `deploy`
  would need a `rollback` and a passed staging drill (`production_gate`), against ADR-0264
  (Yulius's own production rolls back through its update, not a CD command) and adding a
  condition to every release. A verify-only promoting table keeps "promoting is the release" and
  "rollback: not needed". Recorded in ADR-0488.
- **The verdict lives in files of its own**, not in `HelperStatus` or `HelperRequest`:
  `signature.json` (last build, for the update view, matched by request id and commit),
  `staged/signature.json` (beside the staged binary) and `installed-signature.json` (after a
  healthy install, for `yulius doctor`). The release before parses requests strictly and reads
  the status into its own struct, and `crates/yulius/tests/support/updates.rs` (task #682's)
  builds `HelperStatus` literals, so neither type changes.
- **The doctor names whose verdict it read.** A verdict of another commit than the running
  binary's (installed by CD or by hand, or rolled back by a release without the check) warns as
  such instead of being shown as this release's; no helper state directory, no line.

## Evidence

PR 1 (the check), head after merging `origin/dev` at 5dfe2d666:

- `scripts/cargo nextest run -p yulius-signing -p yulius-contracts -p yulius-app -p yulius
  --no-fail-fast`: 4561 tests run, 4561 passed (before the last dev merge); after it, the update,
  helper, doctor and update-file tests again: 83 + 91 passed.
- `scripts/cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all --check`,
  `python3 scripts/check_repository.py`: clean.
- e2e `npx e2e run update.e2e.ts`: 26 passed, among them "an unsigned release warns while it
  installs, and a verified one says so quietly".
- Mutants (`cargo mutants`, `TMPDIR` in `target/`): `yulius-signing` 197 mutants, the 36 missed in
  the first run answered with tests; the helper's `signature.rs`, `doctor/release_signature.rs` and
  `FileUpdateHelper::signature`: all caught after two added tests (misses left only in
  pre-existing `read_bounded`, `host_check`, `restart_blocker`).
- **Cross-version proof with real binaries** (`target/sigproof/run.py`, log `target/sigproof/log.txt`):
  real git, real `cargo build --release --locked`, fake systemctl, health and host check.
  1. The release before (origin/main's tree, built in 243 s) built this change (234 s) and
     installed it: `done / succeeded`; it wrote no verdict files.
  2. This change's helper (the binary the old helper built) checked the next commit X, signed with
     a key it does not pin: with `YULIUS_UPDATE_REQUIRE_SIGNATURE=1` "Refused: Signed with key
     f8bd53ca9308fc46, which this release does not trust. … nothing was built." in 1 s; with the
     switch off, built (133 s) with the verdict `invalid` kept in `signature.json` and
     `staged/signature.json`.
  3. A broken install of X (health 500) rolled back to this change: `rolled_back`, no installed
     verdict (this change was installed by a helper without the check).
  4. X installed healthy; `installed-signature.json` names X; `yulius doctor` printed
     `warn  release signature  Signed with key f8bd53ca9308fc46, which this release does not
     trust. …`.
- Release builds: `scripts/dev macos` exit 0 (aarch64-apple-darwin, Clippy); `scripts/cd/build.sh
  <head>` exit 0 (Ubuntu 24.04 image, `yulius version` names the commit). A first `build.sh` run
  from this worktree failed with unresolved imports in `yulius-contracts`: the shared Docker cache
  `yulius-cd-target` held artifacts of another tree newer than this worktree's file mtimes, so
  cargo reused them; from a `git archive | tar -m` copy it builds. CD's own runs were not shown to
  be affected.
- After review round 1 (exact tag fetch, install guard), the cross-version proof ran again at
  c96d38fa3: all four parts pass the same way (release before built in 245 s, built this change
  in 236 s and installed it; refused with the switch on; `invalid` built; rolled back; installed;
  doctor `warn`, "Installed anyway: YULIUS_UPDATE_REQUIRE_SIGNATURE was off."). Round 1's own
  tests: a junk blob under `yulius-signature/junk-1` never reaches the checkout; a tag named for
  the commit but of another is `invalid` unfetched; a tag deleted since the last build reads
  `unsigned`; a failed `ls-remote` is `unchecked` with git's control characters removed; with the
  switch on, a build staged unverified is not installed.
- After review round 2 (the tag fetched by the listed object id; the listing read as bounded
  bytes in its own process group; looked up after the on-main checks), the proof ran a third time
  at 4ccf96a13 and passed the same way (release before 241 s, this change built in 229 s and
  installed; refused with the switch on; built `invalid`; rolled back; installed; doctor `warn`).
  New tests: a tag swapped on the remote between listing and fetch never reaches the checkout
  (the swap asserted); a lightweight tag named for the commit is `invalid` unfetched; a listing
  over 64 KiB or malformed is an error (`unchecked`), another ref's non-UTF-8 name does not hide
  the tag; only this request's verdict is staged.
- Not proven with real binaries: a `verified` verdict (it needs the production key, which this
  task never uses); the unit tests prove it with a test key trusted through the test-only field.

### PR 2: production CD signs (best effort)

- `python3 scripts/test_release_signature.py`: 26 tests OK (about 16 s) with the fake signer, and
  26 OK with the real tool (`YULIUS_RELEASE_SIGNATURE_BIN=target/debug/yulius-release-signature`,
  verify trusting a test key through `--public-key`). They cover: sign, keep a valid tag, re-sign
  a dropped one, replace an invalid, lightweight or other-commit tag, never one swapped after the
  listing (lease); a tag GitHub swaps or drops right after the push is reported, not called
  signed; the secrets missing, a failing signer, a signer that does not build, a wrong key, a
  refused push, a commit GitHub lacks: each warns `has no confirmed signature` and exits 0; the
  secrets reach only the signer and `ssh-add`; the whole bound (3 s, a GitHub that never
  answers), a connection's bound (2 s, an ssh that ends neither on EOF nor with git) and a signer
  that ignores TERM: each leaves no process, agent, socket directory or work directory.
- Mutation check on the script (`target/relsig-evidence/mutate2.py`, ignored): 9 of 9 caught,
  namely lease to force, secrets not unset, no cleanup trap, no signal trap, no connection bound,
  the connection bound not in the foreground, no kill-after on the whole bound, the agent
  daemonized, no read-back after the push.
- `the_repositorys_own_cd_is_defined` (yulius-domain, 681 tests) and
  `yuliuss_own_config_promotes_only_what_staging_verified` with `staging::` (99 tests) pass: a
  verify-only `[cd.prod]` is `Ready`, has no drill gate and keeps "rollback: not needed".
- Real Docker builds at 3117d5b5e through `deploy/build/Dockerfile`: the signer
  (`YULIUS_PACKAGE=yulius-signing`) and the server through `scripts/cd/build.sh` (defaults), both
  exit 0.
- Real github.com:22 (2026-12-05) with the script's options: the pinned host keys match,
  `mlkem768x25519-sha256` is negotiated, and the bounded command shape (`timeout --foreground …
  ssh`, `GIT_SSH_VARIANT=ssh`) reaches authentication ("Permission denied (publickey)" without a
  key); `ls-remote` with `^{}` and a depth-1 fetch by id work there (reviewer, round 1).
- Not proven: a tag push to the real GitHub with the deploy key (it needs write access the owner
  grants) and a run in the production holder (its Docker engine, egress to port 22, a cold signer
  build within 20 minutes); production runs get the secrets only after PR 3 and the owner's
  request.

### PR 3: optional CD secrets

- `crates/yulius/tests/cd_optional_secrets.rs` (3 tests, CD fixture with a real repository,
  ptyhost and vault): production in Yulius's own shape (`promote = true`, verify only) promotes and
  passes with `DEV_TOKEN` (not allowed for production) and `NOT_A_SECRET` (absent) left out and
  named; after a person allows `DEV_TOKEN` for production, the next promotion's verify gets it
  (redacted in the output); `secrets = "DEV_TOKEN"` in `[cd.prod]` still refuses with 409 and
  nothing promoted; dev gets an optional secret once allowed outside the proxy.
- `the_repositorys_own_cd_is_defined` failed first (`optional_secrets` empty), then passes with
  `[cd_optional_secrets] prod = "RELEASE_SIGNING_KEY RELEASE_TAG_DEPLOY_KEY"`; yulius-domain 682
  tests, yulius-app 783, the CD, rollback, optional-secret and staging integration tests 148, all
  pass; `cargo fmt --all --check` and clippy (`-D warnings`, domain, app, yulius, all targets)
  clean.
- After review round 1 of PR 3: two more tests in `cd_optional_secrets.rs` (each stage's own
  allowance; a drill and a rollback with the secret) and audit assertions in the first, 5 tests
  in all. The reviewer's three one-line changes (the stage check widened to either allowance, the
  audit mark inverted, rollback and drill passing no optional names) each fail them now
  (`target/relsig-evidence/pr3-mut/mutate.log`); before, all 64 CD tests passed under each. A
  combined bound over 64 now says "[cd.dev] and [cd_optional_secrets] name 65 secrets for dev
  together"; the left-out line says "production deploys". yulius-domain 682, yulius-app 783, CD,
  rollback, optional-secret and staging integration tests 150, fmt and clippy pass.
- Review round 2's nit: `RELEASE_SIGNATURE_STEP_TIMEOUT` that is not digits warns and connects
  nowhere (test fails with the check removed); the script tests pass 26 of 26 with the fake and
  the real signer.
- After the merge (not part of this file's review): staging deploys the merged revision with its
  deploy and rollback drill (`cd_deploy` dev), and the owner gets one request: allow
  `RELEASE_SIGNING_KEY` and `RELEASE_TAG_DEPLOY_KEY` for production deploys and add the deploy
  key on GitHub with write access. Nothing waits on that request.
