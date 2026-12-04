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
  started before the release with this change; ADR-0487 says how to tell.
- **PQK-006 The one-time SSH key stays Ed25519**, with the reason written where it is made and in
  ADR-0487.
- **PQK-007 Every other key, certificate or signature is accounted for** in ADR-0487: what it
  is, its algorithm, and why it changes or stays.
- **PQK-008 One place per scheme.** The CA's and the leaves' algorithms are named once in
  `ca.rs`, so a later move (to ML-DSA once every consumer accepts it) changes one constant and
  adds one rotation like this one.

## Plan

- [x] Probe which sandbox clients accept ML-DSA, hybrid and P-384 certificates
- [ ] A P-384 egress CA sealed beside the P-256 one, leaves of each CA's own algorithm
- [ ] Run bundles carry both CAs and the run's proxy user names the P-384 CA
- [ ] The proxy serves each run leaves of the CA its bundle names
- [ ] Continuity tests: a run from before the update, a rollback, a task across an update
- [ ] One-time SSH key documented as Ed25519 and other keys inventoried in ADR-0487
- [ ] Operations, architecture and changes documents updated
- [ ] Independent review of the exact head approved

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
  SHA-384; material of the P-256 kind still loads and still issues P-256 leaves; the id is stable
  across reloads and differs between CAs; the proxy user's CA id parses only in its own form.
- `yulius-egress` integration tests (`tests/proxy.rs`), through a real proxy and a rustls client
  with only a run's bundle as its roots: the old run (P-256 bundle, old user) and the new run (both
  CAs, new user) each reach a bound host and see the secret injected; the new run's chain is
  P-384; the new run against a proxy holding only the P-256 CA (a rollback) still works; a run with
  only the P-256 bundle but the new user is not given a P-384 leaf it cannot verify (an unknown id
  falls back).
- `yulius-app` tests: `egress_ca_material` keeps the stored P-256 CA and adds the P-384 one;
  `egress_env` writes the bundle and the proxy user with the id together, and no id without a
  bundle.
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
- **The one-time SSH key stays Ed25519**: OpenSSH has no post-quantum signature, the key lives
  for one move (minutes) and is removed after it, and its signature only authenticates the move's
  own session, whose key exchange is the inbound sibling's (#676). Switching to P-384 would gain
  little and touch the move, which the brief protects.
- **The leaves' TLS provider stays ring**; the key exchange follows task #675's provider choice.
