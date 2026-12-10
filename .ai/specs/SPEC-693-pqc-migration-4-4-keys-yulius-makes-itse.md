---
yulius-task: 83fc247a-a616-44cf-8ec0-97c161b7e897
status: in-progress
---

# SPEC-693 PQC migration 4/4: keys Yulius makes itself leave P-256, with overlapping rotation

## Goal

Part 4 of 4 of the post-quantum migration the repository owner asked for on 2026-12-04 (task
#677; the brief's continuity rules apply: nobody loses access to any instance). The keys and
certificates Yulius generates itself move off the curves the NSA advisory PP-26-4956 is read as
distrusting, wherever every consumer accepts the new ones. No consumer stops working during the
change: not a run started before the update, not a task running across it, not an instance
rolled back to the release before.

## Context

Facts, read from the code on 2026-12-04:

- **Egress CA** (`crates/yulius-egress/src/ca.rs`, SPEC-002 ADR-20). One ECDSA P-256 CA per
  instance (`KeyPair::generate()`, rcgen's default), sealed in the vault as `vault_meta`
  `egress-ca` (`App::egress_ca_material`). Leaves: P-256 keys signed with ECDSA-SHA256, valid 9
  days, reused 5 days per host. The proxy (`EgressProxy`) holds one CA and intercepts only hosts
  bound to an agent secret.
- **Who trusts it.** Only the run's bundle file `<run>/egress-ca.pem` (the host's roots plus the
  CA), written once at launch by `App::egress_env` and named by `SSL_CERT_FILE`,
  `REQUESTS_CA_BUNDLE`, `CURL_CA_BUNDLE`, `GIT_SSL_CAINFO` and `NODE_EXTRA_CA_CERTS` for agent
  runs, Superagent shells, granted CI jobs and watches. No system trust store of a sandbox holds
  it. A process reads the file at its start (Node only then), so a running session keeps the CAs
  its bundle had at launch, also across a Yulius restart or update (sessions outlive the server).
- **What the proxy knows of a client.** `Proxy-Authorization: Basic user:token`; the user part
  (`yulius`, `yulius-ci`, `yulius-watch`) is ignored today (`proxy_token`).
- **One-time SSH key** of an instance move (`instance/migrate/remote.rs`, `Ssh::key`):
  `ssh-keygen -t ed25519`, made on the old host, installed on the new host's root for the move
  and removed after it (`forget`).
- **Other keys, certificates and signatures Yulius makes or verifies itself** (searched for
  rcgen, ring signatures, ssh-keygen, JWT, update verification): the GitHub App JWT (RS256,
  `yulius-github/src/jwt.rs`); the update path (`update_helper.rs`: Git over HTTPS from the one
  repository, the commit must be on `main` and not older than the last install; no signature);
  HMAC webhooks, TOTP, the vault's XChaCha20-Poly1305 and Argon2id (symmetric, out of scope by
  the brief); CD's pinned SSH host key of the staging VM (the VM's key: inbound sibling #676);
  Docker's apt signing key (Docker's).

### Which sandbox clients accept an ML-DSA certificate (probe, 2026-12-04)

A CA and a `localhost` leaf of each kind (OpenSSL 3.5.5 `genpkey`), served by `openssl
s_server`, each client trusting only that CA (`target/pqc-probe/`, scripts kept with the task):

| Client (sandbox / image) | ML-DSA-65 | ECDSA P-384 (SHA-384) | ECDSA P-256 |
| --- | --- | --- | --- |
| curl 8.18 (OpenSSL 3.5.5) | ok | ok | ok |
| git 2.53 (Ubuntu: libcurl-gnutls) | **refused**: "GnuTLS, handshake failed: Public key signature verification has failed" | ok | ok |
| Python 3 `ssl` (OpenSSL 3.5.5) | ok | ok | ok |
| Node 24.21 | ok | ok | ok |
| Go 1.25 (`golang:1.25`) | **refused**: "tls: handshake failure" | ok | ok |
| Java 25 (`eclipse-temurin:25-jdk`, JKS trust store) | **refused**: `SSLHandshakeException` | ok | ok |
| Bun 1 (`oven/bun:1`; Claude Code's native binary is a Bun build with BoringSSL) | **refused**: `EPROTO` | ok | ok |
| Codex 0.160 (rustls 0.23.45, webpki 0.103.15) | not determined (no request left the CLI in the probe) | rustls verifies P-384 with SHA-384 with every provider | ok |

No client accepts a hybrid (composite ML-DSA + ECDSA) certificate: none implements the IETF draft.
So ML-DSA or hybrid certificates would break git, Go, Java and Claude Code: ECDSA P-384 is the
strongest scheme all of them accept.

## Requirements

- **PQK-001 A P-384 egress CA beside the P-256 one.** On start, the server loads or creates an
  ECDSA P-384 CA (SHA-384 signatures) sealed in the vault under its own `vault_meta` name
  (`egress-ca-p384`). The P-256 CA (`egress-ca`) is never changed or removed, and is still created
  when missing, so that a release without this change finds it after a rollback.
- **PQK-002 New runs trust both and name the new one.** A bundle written from this release on
  carries the host's roots, the P-384 CA and the P-256 CA, and its run's proxy user names the
  P-384 CA (`<user>.ca-<id>`, the id from the CA's key identifier). A run without a bundle names
  no CA.
- **PQK-003 The proxy serves the CA each run trusts.** A client whose proxy user names a CA the
  proxy holds gets leaves of that CA: P-384 keys signed with ECDSA-SHA384. Any other client (a run
  started before the update, a user without a known id) gets P-256 leaves of the P-256 CA, as
  before. Leaves are cached per CA and host.
- **PQK-004 Continuity across an update and a rollback.** A run started before the update keeps
  its egress after it (PQK-003). A run started after it keeps its egress after a rollback to a
  release that ignores the proxy user and holds only the P-256 CA, because its bundle trusts that
  CA too. A task running across an update keeps the bundle and proxy user of its run.
- **PQK-005 Retirement waits.** The P-256 CA stays in new bundles and in the proxy. Retiring it
  is a later decision of the owner (the brief's rule 1), safe once no live run, shell or CI job
  started before the release with this change; ADR-0487 states that condition (no check of it is
  built here).
- **PQK-006 The one-time SSH key stays Ed25519**, with the reason written where it is made and in
  ADR-0487.
- **PQK-007 Every other key, certificate or signature is accounted for** in ADR-0487: what it
  is, its algorithm, and why it changes or stays.
- **PQK-008 One place per scheme.** The CA's and the leaves' algorithms are named once in
  `ca.rs` (`CaAlgorithm`; a leaf takes its CA's scheme). A later move (to ML-DSA once every
  consumer accepts it) is one more rotation like this one, in three places: the scheme, the new
  CA's sealed name, and the wiring that loads the CAs (`wiring/egress.rs`).

## Plan

- [x] Probe which sandbox clients accept ML-DSA, hybrid and P-384 certificates
- [x] A P-384 egress CA sealed beside the P-256 one, leaves of each CA's own algorithm
- [x] Run bundles carry both CAs and the run's proxy user names the P-384 CA
- [x] The proxy serves each run leaves of the CA its bundle names
- [x] Continuity tests: a run from before the update, a rollback, a task across an update
- [x] One-time SSH key documented as Ed25519 and other keys inventoried in ADR-0487
- [x] Operations, architecture and changes documents updated
- [x] Independent review in a fresh session, findings answered
- [x] Follow-up: the server's hand-over of the named CA tested, inventory line references and ADR places fixed
- [x] Follow-up reviewed in a fresh session
- [x] Spanning fixture: sandboxes launched with what 1d8eb8c's and 625179d's egress code wrote keep their egress across the update, a rollback and a new update
- [ ] Staging: a sandbox session started before the update keeps its egress through it (needs staging's own GitHub App)

## Acceptance criteria

- A fresh instance and an existing one both end with two sealed CAs; the existing P-256 one is
  byte for byte unchanged.
- A client trusting only the old bundle (P-256 CA) and sending the old proxy user completes a
  request through the new proxy, and is served a P-256 leaf.
- A client with the new bundle and proxy user completes a request through the new proxy over a
  P-384 chain, and through a proxy of the old kind (P-256 CA only, user ignored).
- `ssh-keygen -t ed25519` is unchanged and its reason is in the code and in ADR-0487.
- ADR-0487 lists each key with its old and new algorithm.

## Test plan

- `yulius-egress` unit tests (`ca.rs`): a P-384 CA's certificate and its leaves are P-384 with
  SHA-384; material of the P-256 kind, also as a release before SPEC-693 sealed it, still loads
  and still issues P-256 leaves; the id is stable across reloads and differs between CAs; a set
  serves the named CA, else the oldest (no id, an unknown or empty one); a bundle holds the roots
  and both CAs. `yulius-app` (`ports::egress`): the proxy user's CA id parses only in its own form.
- `yulius-egress` integration tests (`tests/rotation.rs`), through a real proxy, the runs' clients
  trusting only their bundle (reqwest for the request, a rustls handshake for the leaf): the old
  run (P-256 bundle, old user) through the proxies before and after the update; the new run (both
  CAs, the P-384 one named) gets a P-384 leaf signed with ECDSA-SHA384; the new run through a
  proxy holding only the P-256 CA (a rollback) and then through the new one again. Every request
  gets its secret injected and redacted back. The whole `proxy.rs` suite runs on the P-384 CA
  (`generate_ca_material` makes the current kind).
- `yulius` integration tests: `secrets::the_current_egress_ca_is_sealed_beside_the_first` (both CAs
  sealed once, neither remade by a later start, the first kept when the second is added);
  through the server's wiring (review round 1), `secrets::the_wiring_keeps_the_first_ca_for_unnamed_runs_and_names_the_p384_one`
  (an instance a release before SPEC-693 set up keeps its sealed P-256 CA for unnamed runs, the
  current CA is P-384 and is the one runs name, the bundle holds both),
  `secrets::a_fresh_instance_makes_a_p256_first_ca_and_a_p384_current_one` and
  `secrets::an_unreadable_current_ca_leaves_the_first_serving_everyone`; three mutations of the
  wiring (CAs swapped, the first made P-384, runs naming the first) each fail them;
  `cockpit::a_run_names_the_egress_ca_its_bundle_trusts_newest` (a run's proxy user names the CA
  with its bundle); the existing tests with `enable_egress` keep a user that names none.
- Real clients (manual, `rotation::serve_for_real_clients`, ignored by the gate): curl, git,
  Python and Node in this sandbox, Go 1.25, Java 25 and Bun 1 in containers, each through a proxy
  of a release before SPEC-693 and one of this release, as an old and a new run.
- Run every touched test binary in full; the whole gate is Yulius CI's.
- After the merge: staging deploy of `dev`, with a sandbox session started before the deploy whose
  curl and git through the proxy keep working after it, and a session started after it served a
  P-384 chain.

## Decisions

- **P-384, not ML-DSA or hybrid**, because git (GnuTLS), Go, Java and Bun refuse ML-DSA today
  (probe above). ADR-0487.
- **The run names its CA in the proxy user**, because the proxy must not serve a run a CA its
  bundle lacks, and the bundle is fixed at the run's launch. Alternatives rejected in ADR-0487:
  cross-signing the new CA by the old one (the old CA's `pathlen:0` makes OpenSSL and Go refuse the
  chain), and rewriting the bundle of running sessions (a running Node process never rereads it).
- **New bundles keep the P-256 CA** so that a rollback keeps every run working and no classical
  CA is removed in this migration (brief, rule 1).
- **Legacy leaves stay P-256 keys**: a run from before the update sees exactly what it saw.
- **A P-384 CA that cannot be made or loaded leaves the P-256 one serving everyone** (an error is
  logged) instead of stopping the server: every run trusts the P-256 CA, so egress goes on.
- **The one-time SSH key stays Ed25519**: OpenSSH has no post-quantum signature, the key lives
  for one move (minutes) and is removed after it, and its signature only authenticates the move's
  own session, whose key exchange is the inbound sibling's (#676). Switching to P-384 would gain
  little and touch the move, which the brief protects.
- **The leaves' TLS provider stays ring**; the key exchange follows task #675's provider choice.

## Evidence

**Which clients accept which certificate** (2026-12-04, `openssl s_server` with an OpenSSL-made
chain per scheme, each client trusting only that CA): see the table in Context. Errors of the
refusing clients, verbatim: git "GnuTLS, handshake failed: Public key signature verification has
failed"; Go "remote error: tls: handshake failure"; Java "javax.net.ssl.SSLHandshakeException:
(handshake_failure) Received fatal alert: handshake_failure"; Bun "EPROTO".

**Real clients through Yulius's own proxy and chains** (`rotation::serve_for_real_clients`: a
proxy of this branch holding only the P-256 CA, which ignores the user as a release before
SPEC-693 does, stands for "before"; the earlier binary itself is the staging drill's; and the
proxy of this release; bound host `api.rotation.example`; the client script is
`.ai/specs/evidence/SPEC-693/live-clients.sh`, the chains of the first table
`.ai/specs/evidence/SPEC-693/make-chains.sh`). Every cell answered `auth=Bearer [secret:API_KEY]` (secret
injected upstream, redacted back), git `ls-remote` ended 0 after `HTTP/1.1 200` inside the tunnel:

| Proxy, run | curl | git | Python | Node | Go 1.25 | Java 25 | Bun 1 | leaf (`openssl s_client`) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| before, old run | ok | ok | ok | ok | ok | ok | ok | ecdsa_secp256r1_sha256, 256 bit, verify 0 |
| before, new run (rollback) | ok | ok | ok | ok | ok | ok | ok | ecdsa_secp256r1_sha256, 256 bit, verify 0 |
| after, old run (across the update) | ok | ok | ok | ok | ok | ok | ok | ecdsa_secp256r1_sha256, 256 bit, verify 0 |
| after, new run | ok | ok | ok | ok | ok | ok | ok | **ecdsa_secp384r1_sha384, 384 bit**, verify 0 |

The new run's proxy user was `yulius.ca-0acd21e1b00aa82f`.

**Not done here, and why:**

- Retiring the P-256 CA: the owner's later decision (brief, rule 1); ADR-0487 says when it is safe.
- ML-DSA or hybrid certificates: refused by git, Go, Java and Bun today (above).
- Codex's acceptance of ML-DSA: not determined (no request left the CLI in the probe); it does not
  change the decision.
- Release signing: Yulius signs no release; a signature scheme would be a new feature (ADR-0487).
- A staging session that spans the update (Plan, last item, open): staging has no users,
  sandboxes or runs, and a sandbox is a GitHub repository, which staging cannot reach without a
  GitHub App of its own (its setup token stays unused, docs/operations.md). No external App is
  registered and no production credential reused for it. What is shown instead is the spanning
  fixture below, against a controlled endpoint; what it leaves unverified on staging is listed
  there.

**Review round 1** (fresh session, head `c03660c31`): request changes, no defect in the shipped
code. Answered: the server's CA composition is now tested through its wiring
(`egress_authorities`, `run_trust`; three mutations caught); a P-384 CA that cannot be loaded
leaves the P-256 one serving; PQK-008 names the three places a rotation touches; the probe waits
on Ctrl-C and its client script is kept in `.ai/specs/evidence/SPEC-693/`; operations and changes
say how to rebuild a copied trust store; the proxy test asserts the user's CA id; wording of
PQK-005, the Evidence and the operations backup paragraph.

**Tests at the answered head:** `yulius-egress` 59 passed (1 ignored probe); before round 1,
`yulius-egress` + `yulius-app` 841 passed and the whole `yulius` binary 2926 passed.

**Review round 2** (head `81ea3c223`): approve; merged into `dev` as PR #1880 (`f097f86ff`).
Its two minors and two nits, answered in a follow-up (PR #1882, approved at `423262e10`): `cockpit::the_wired_proxy_has_runs_name_the_sealed_current_ca`
wires through `egress_proxy` and asserts a run's proxy user names the sealed P-384 CA and its bundle
trusts it (a hand-over of `None` fails it); the wiring test says when its bundle half is skipped
(no host CA roots); ADR-0487 lists the three places a
rotation touches. The inventory's line references were not changed here: its migration rows
came from task #676's PR #1879, its TLS client and interception rows are task #675's. The whole
`yulius` binary: 2930 passed.

**Staging** (`[cd.dev]`, read on the VM over SSH with a read-only SQLite connection; sealed
bytes compared by a SHA-256 prefix, never shown). Before: release `1d8eb8c` (without this change),
one row `egress-ca` (`1697d6249a6e8169`). Staging then deployed `16fe034`, which contains
`f097f86ff` (CD run `1c84fb2b`, passed 20:19:59Z), and the drill rolled back to `1d8eb8c` and
forward again (run `ece3f72c`, passed 20:24:43Z). After: `egress-ca` unchanged (same creation
time, `1697d6249a6e8169`) and `egress-ca-p384` sealed beside it (created 20:24:17Z, during the
drill's forward step; `94813f5a6b2b9ff5`). The server's log shows no egress CA error.

**Spanning fixture** (2026-12-10, scripts in `.ai/specs/evidence/SPEC-693/`: `span-build.sh`,
`span_proxy.rs`, `span.sh`, `span-sandbox.sh`, `span-node.mjs`, `span-upstream.py`,
`span-summary.py`). Each release's own egress proxy, built from its own tree and `Cargo.lock`:
`1d8eb8c` (before the change: one CA, `run_ca_bundle(&str)`, user `yulius`) and `625179d` (with
it: the CAs as `egress_authorities` composes them, `run_ca_bundle(&Authorities)`, `proxy_user`).
Both load the instance's CAs from one state directory (the sealed rows' stand-in) and make a
missing one as their wiring does, and serve on one fixed address that runs keep across restarts.
A controlled endpoint (`api.span.example`, its own CA in the proxy's upstream roots) answers with
the authorization the proxy injected and as an empty Git repository. A sandbox is a
`node:24-bookworm` container (curl 7.88/OpenSSL 3.0, git 2.39/GnuTLS, Python 3.11, Node 24.24)
started once with the environment its launch gave it (`egress_env`: proxy variables, the
launch's bundle copied into its run directory, the five CA variables) and never restarted. In it,
one Node process for its whole life (it never rereads its CA file) and, each second, curl,
Python, `git ls-remote` and `openssl s_client` through the proxy with the bundle only.

Phases of 60 s (run `target/span/run3`, after review round 1's fixes): 1 the old release
(sandbox A launched with what it wrote: 122 certificates in its bundle, user `yulius`); 2 update
to the new release (sandbox B: 123 certificates, user `yulius.ca-e7807abcb97cd6ee`); 3 rollback to
the old release; 4 update again. The first CA's file kept one hash in all four phases
(`39d412fe0034d550`); the P-384 CA was made once, at the update, and the rollback and the new
update left it as it was (`9174dafa3f810d6c`). A client round is labelled by the time it began.

| Sandbox | Phase | curl, Python, git | Leaf served (each verified against the sandbox's own bundle) | Node (one process) |
| --- | --- | --- | --- | --- |
| A (old launch) | 1 old | 47 / 47 / 47 ok | 47 P-256, `ecdsa-with-SHA256`, first CA | 59 ok |
| A | 2 new | 46 / 46 / 46 ok | 46 P-256, first CA (it names none) | 61 ok |
| A | 3 old | 46 / 46 / 46 ok | 46 P-256, first CA | 60 ok |
| A | 4 new | 46 / 46 / 46 ok | 46 P-256, first CA | 60 ok |
| B (new launch) | 2 new | 46 / 46 / 46 ok | 46 P-384, `ecdsa-with-SHA384`, P-384 CA | 59 ok |
| B | 3 old | 46 / 46 / 46 ok | 46 P-256, first CA (the old release ignores the user) | 61 ok |
| B | 4 new | 46 / 46 / 46 ok | 46 P-384, P-384 CA again | 60 ok |

Every request the endpoint answered carried the injected secret; no request failed (each switch
took about 110 ms between the old proxy's stop and the new one serving), and `span-summary.py`,
which excuses only a connection refused or cut in flight inside a switch and never a certificate
error, counts 0 failures not excused. Review round 2 (approved `52c03244a`) found a short-phase
rerun where a stop cut four requests in flight (Python `EOF occurred`, git `GnuTLS recv error
(-110)`), which the first narrowing counted; they are now excused as cut, and a certificate
error inside a window still counts (synthetic check). The first run
(`run2`, before the fixes) gave the same leaves; its only failure was one Python request refused
in a switch, and one round that straddled the rollback's end got its leaf from the next proxy.
Review round 1 (fresh session, approved `18edae343`) added two negative controls: a sandbox
whose bundle lacks the CA it names failed in every client (Python `CERTIFICATE_VERIFY_FAILED`,
git `server certificate verification failed`, Node `SELF_SIGNED_CERT_IN_CHAIN`, `openssl` code 19),
and a run naming an unknown CA was served the first CA and kept its egress.

What this leaves unverified on staging: a sandbox of the real server (its launch through
`vault_run_setup`/`vault_superagent_setup`, and CI-job and watch launches, `yulius-ci` and
`yulius-watch`), an agent CLI's own client, the containment's network, the real server's proxy
on its internal listener (`wiring::egress::dispatch`) resolving a run through
`App::egress_client` (a live attempt in the store, a Superagent's shell, CI credentials held in
memory) where the fixture's policy accepts one constant token, the real update path
(`deploy.sh`'s stop, store copy and start; the drill) with a session running across it, a
rollback across a schema change (it restores the older release's own store; the fixture keeps
one state directory), the fallback to the first CA alone when the P-384 one fails, and the
staging VM's own sandbox images. The sealed rows across the real update and drill are shown on
staging above; the launch's environment and the server's composition of the CAs by the cockpit
and secrets tests.
