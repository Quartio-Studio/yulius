# 0487. The egress CA moves to P-384, each run naming the CA it trusts

## Status

Accepted for [SPEC-693](../../.ai/specs/SPEC-693-pqc-migration-4-4-keys-yulius-makes-itse.md)
(task #677, part 4 of 4 of the post-quantum migration the owner asked for on 2026-12-04). Amends
SPEC-002 ADR-20: an instance holds two egress CAs instead of one. Follows
[0485](0485-post-quantum-migration-is-hybrid-first-and-additive.md) (hybrid first, additive) and the
inventory [cryptography.md](../cryptography.md).

## Context

The NSA advisory PP-26-4956 (2026-12-02) is read as distrusting P-256, X25519 and Ed25519. The
migration's rules: add post-quantum or stronger schemes beside the classical ones, never remove a
classical key or certificate, overlap every rotation, and never cut an instance's update,
rollback, move or agents' egress.

The egress CA (`crates/yulius-egress/src/ca.rs`) was ECDSA P-256, one per instance. Agent runs,
Superagent shells, granted CI jobs and watches trust it only through their bundle file
`<run>/egress-ca.pem`, written once at launch. Sessions outlive a server restart or update, and a
running Node process never rereads its CA file, so a running session keeps the CAs of its launch.

Which clients of a sandbox accept which certificate (probe of 2026-12-04, SPEC-693 Context):

| Client | ML-DSA-65 | ECDSA P-384 |
| --- | --- | --- |
| curl 8.18, Python 3, Node 24.21 (OpenSSL 3.5) | yes | yes |
| git 2.53 on Ubuntu (GnuTLS) | no | yes |
| Go 1.25 | no | yes |
| Java 25 | no | yes |
| Bun 1 (Claude Code's runtime, BoringSSL) | no | yes |
| Codex 0.160 (rustls) | not determined | yes |

No client implements composite (hybrid ML-DSA + ECDSA) certificates.

## Decision

1. **New egress CAs and their leaves are ECDSA P-384 with SHA-384** (`CaAlgorithm::CURRENT`), the
   strongest scheme every client accepts. The scheme is named once, in `CaAlgorithm`; a CA's
   leaves take its key's scheme.
2. **The P-384 CA is sealed beside the P-256 one**, as `vault_meta` `egress-ca-p384`. The first CA
   (`egress-ca`) is never changed or removed, and is still made when missing.
3. **A run's bundle trusts both CAs, and its proxy user names the P-384 one**:
   `yulius.ca-<id>` (16 hex digits of the CA's key identifier). The bundle and the user are
   written together at launch.
4. **The proxy serves each client leaves of the CA its user names.** A client that names none, or
   a CA the proxy does not hold, is served by the first CA, which every bundle ever written trusts.
   Its leaves stay P-256, as before.

What this keeps working:

- A run started before the update names no CA: it is served by the P-256 CA, the only one in its
  bundle.
- A run started after the update, if the instance rolls back: the older release reads only the
  token, holds only the P-256 CA, and the run's bundle trusts that CA too. When the instance
  updates again, the run is served by the P-384 CA again.
- A task running across an update keeps its run's bundle and proxy user; its next run gets the
  new ones.
- An instance move carries both sealed CAs with the database.

**Retiring the P-256 CA** is not done here. Removal is the owner's decision (migration rule 1). It
is safe once no live agent run, Superagent shell, CI job or watch started under a release without
this change, and no rollback to such a release is wanted. Then new bundles can leave the P-256 CA
out, and the proxy's fallback can become the P-384 CA. **Moving to ML-DSA** later is the same
rotation once git, Go, Java and Bun accept ML-DSA: a third CA, named by new runs, in three places:
the scheme (`CaAlgorithm` in `ca.rs`), the new CA's sealed name in the vault (beside
`egress_current_ca_material`), and the wiring that loads the CAs (`egress_authorities`).

### Other keys, certificates and signatures Yulius makes or verifies itself

| Key or signature | Where | Algorithm before → after | Why |
| --- | --- | --- | --- |
| Egress CA | `yulius-egress/src/ca.rs` | ECDSA P-256 → P-384 (the P-256 CA kept, overlapping) | above |
| Egress leaf certificates | `ca.rs` | P-256 with ECDSA-SHA256 → P-384 with ECDSA-SHA384 for runs that name the P-384 CA; P-256 for the others | above |
| One-time SSH key of an instance move | `instance/migrate/remote.rs` | Ed25519 → Ed25519 (unchanged) | OpenSSH has no post-quantum signature. The key is made for one move, installed on the new host's root only for it and removed after it (`forget`), so it lives minutes. It only authenticates the move's own session, whose key exchange is the inbound task's (#676, `mlkem768x25519-sha256`); a recorded signature cannot be replayed later. ECDSA P-384 would gain little against an attacker who must break it within the move, and would change the move, which the migration protects. |
| GitHub App JWT | `yulius-github/src/jwt.rs` | RS256 → RS256 (unchanged) | GitHub accepts only RS256 and issues the App's key; not Yulius's choice. |
| Update integrity | `update_helper.rs` | no signature → none (unchanged) | The helper builds a commit of `main` from the one repository over TLS (the outbound task's hybrid key exchange), checks that it is on `main` and not older than the last install, and builds it with `--locked`. Yulius signs no release, so there is nothing to rotate; signing releases (with ML-DSA beside a classical signature, accepted for one release before it is required) would be a new feature: gap 1 of [cryptography.md](../cryptography.md#gaps). |
| Staging VM SSH host key (CD) | `scripts/cd/lib.sh` | the VM's Ed25519 host key, pinned → unchanged | The host's key, not one Yulius makes: inbound task #676. |
| Webhook HMAC, TOTP, vault envelopes (XChaCha20-Poly1305), Argon2id, task and MCP tokens | various | unchanged | Symmetric or random bearer secrets: out of scope by the migration brief. |
| Docker's apt signing key | `host_setup.rs` | unchanged | Docker's key. |

## Alternatives

- **ML-DSA or hybrid certificates now.** Rejected: git (GnuTLS), Go, Java and Bun refuse ML-DSA,
  and no client implements composite certificates. Agents would lose their egress.
- **Cross-sign the new CA with the old one** (one chain for both kinds of run). Rejected: the old
  CA has `pathlen:0`, so OpenSSL and Go refuse a chain with an intermediate under it. Old runs
  would lose their egress.
- **Replace the CA in place, or rewrite running sessions' bundle files.** Rejected: a running Node
  process never rereads its CA file, and a rollback would leave new runs without a CA they trust.
- **Choose the CA by when the client's credential was issued.** Rejected: CI credentials live only
  in memory, and a rollback and a new update would mix them up. The proxy user is written with the
  bundle, so the two always match.

## Consequences

- If the P-384 CA cannot be made or loaded, the server logs an error and serves every run from the
  P-256 CA, which every run trusts, instead of not starting.
- Every new run trusts two Yulius CAs. Both are trusted only by agent runs, as before.
- A proxy user now carries `.ca-<id>`. Clients send it as written, because it uses only unreserved
  URL characters. Releases before this one ignore it.
- `rotation.rs` (`yulius-egress`) holds the continuity tests through a real proxy: a run from
  before the update, a run from after it, a rollback and a new update.
