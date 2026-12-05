---
yulius-task: 362b9a5e-ab82-4f02-81b8-75d81b9a8b84
status: done
---

# SPEC-691 Hybrid post-quantum key exchange in every outbound TLS client

## Goal

Every TLS connection Yulius itself makes offers the hybrid post-quantum key exchange
X25519MLKEM768 (IANA 0x11EC) first and still falls back to the classical groups X25519, P-384 and
P-256 for peers without it. Part 2 of 4 of the post-quantum migration the repository owner asked
for on 2026-12-04 (brief: hybrid, not replacement; additive only; nobody loses access to any
instance). Inbound TLS, SSH and the keys Yulius makes are sibling tasks (#676, #677); the
inventory is #674.

## Context

Facts, read from the code on dev at 01c6dbec9:

- The workspace builds rustls 0.23.46 with only the `ring` feature. Its ring provider has exactly
  three key exchange groups, X25519, secp256r1 and secp384r1 (`rustls/src/crypto/ring/kx.rs`,
  `ALL_KX_GROUPS`): no ML-KEM group exists in it. Only rustls's `aws_lc_rs` provider has
  `X25519MLKEM768`, `SECP256R1MLKEM768` and `MLKEM768`.
- Every outbound HTTPS client is a `reqwest` 0.13 client built with `rustls-no-provider`: reqwest
  takes the **process-default** rustls `CryptoProvider` (`CryptoProvider::get_default()`, else it
  panics). No code builds a rustls `ClientConfig` or a `tokio_rustls::TlsConnector` itself.
- The process default is installed, as ring, by seventeen calls: eight in product code (`serve`,
  the CLI (`cli.rs`), `leftovers_cli.rs`, `wiring/http.rs` (the adapter's builder: release checks,
  GitHub API of updates, model and subscription APIs, Telegram, webhooks), `instance/migrate.rs`
  (a move's health check), `yulius-github` (GitHub API), `yulius-import` (import, login, remote),
  `yulius-app`'s MCP probe) and nine in tests (`wiring/tunnel_handoff.rs`'s is in its `mod
  tests`). The egress proxy's upstream client (`yulius-egress/src/proxy.rs`) relies on the
  server's.
- The only server-side rustls configurations are the egress proxy's interception
  (`yulius-egress/src/ca.rs`, explicit ring provider; #677's area) and test servers. The instance's
  own HTTPS ends at the host's reverse proxy (#676's area).
- CDP is a plain WebSocket to a local browser (`tokio-tungstenite` without TLS features): no TLS.
  Git over HTTPS and the update helper's `git fetch` and `cargo build` use the system's `git`
  (libcurl) and cargo's own TLS: not Yulius's rustls.
- Shipped builds: the release binary in Ubuntu 24.04 (`deploy/build/Dockerfile`, CD and staging),
  the update helper's `cargo build --release --locked -p yulius` on each instance's host
  (Ubuntu 24.04/26.04 or Debian, root's rustup and the host's C compiler), and the gate's macOS
  compile check (`scripts/dev macos`, C compiled by zig through `scripts/zig_macos.py`).

## Requirements

- R1 One function returns the client crypto provider and one installs it as the process default;
  every place that installed ring as the default uses it. Group order: X25519MLKEM768, X25519,
  secp384r1, secp256r1 (P-384 before P-256 per the brief). Nothing classical is removed.
- R2 A client never requires post-quantum key exchange: a server with only classical groups
  (X25519, P-256 alone, P-384 alone) still completes the handshake.
- R3 A server that supports X25519MLKEM768 negotiates it with a Yulius client, asserted on the
  negotiated group.
- R4 Server-side behaviour is unchanged: the egress proxy's interception keeps its explicit ring
  provider (classical); the change says so.
- R5 Every shipped target still builds: the Ubuntu 24.04 release build, an update helper's host
  build (24.04 and 26.04), the macOS compile check; build time and binary size measured; licences
  pass `cargo deny`.
- R6 The update path holds: staging installs a dev revision with this change and its rollback
  drill restores the release before.
- R7 An operator can leave the hybrid group out without a rebuild (`YULIUS_TLS_HYBRID=off`), and
  the egress interception server takes its (unchanged) provider from the same crate (gap 5 of
  `docs/cryptography.md`).

## Plan

- [x] Measure the shipped builds before and after the provider change
- [x] One client provider in a platform crate, X25519MLKEM768 first
- [x] Every outbound client installs the one provider
- [x] Handshake tests: classical-only servers connect, a PQ server negotiates X25519MLKEM768
- [x] Provider decision recorded (ADR, architecture, changes)
- [x] Manual check against public PQ endpoints recorded
- [x] Independent review round 1 run on the first head
- [x] Handshake kind asserted: no retry for X25519 and PQ, a retry for P-256 and P-384
- [x] An operator switch turns the hybrid group off without a rebuild
- [x] The interception server takes its provider from yulius-tls, unchanged
- [x] Cryptography inventory and docs match the hybrid client provider
- [x] Review round 1 findings answered for the delta review

## Acceptance criteria

- `yulius_tls::client_crypto_provider().kx_groups` names X25519MLKEM768, X25519, secp384r1,
  secp256r1 in that order; its cipher suites and signature algorithms are ring's, unchanged.
- No source outside `yulius-tls` installs a crypto provider as the process default, and no
  product source chooses one (repository check).
- A handshake with an X25519-only or post-quantum server takes one round (no HelloRetryRequest);
  P-256-only and P-384-only servers take a HelloRetryRequest, as before (asserted).
- A reqwest client built the production way connects to a local server offering only X25519,
  only P-256 or only P-384 (each asserted on the server's negotiated group), and to a server
  offering X25519MLKEM768 with that group negotiated.
- The Ubuntu 24.04 release build, an Ubuntu 26.04 host build and `scripts/dev macos` pass; times
  and sizes before and after are in the Evidence and the PR.
- `cargo deny check licenses` passes.
- `YULIUS_TLS_HYBRID=off` in a fresh process makes the installed default classical: a
  post-quantum server then negotiates X25519 in one round (child-process test).
- Staging verified on a revision with this change, and its rollback drill passes.

## Test plan

- Unit: the provider's group order and that ring's suites and signature algorithms are kept.
- Integration (`yulius-tls` tests): a tokio-rustls test server with a chosen provider and
  groups, a reqwest client after `install_client_provider()`, the server's
  `negotiated_key_exchange_group()` asserted for X25519-only, P-256-only, P-384-only (continuity,
  HelloRetryRequest path) and aws-lc-rs's default groups (X25519MLKEM768).
- Repository check: no `install_default()` of a crypto provider outside `crates/yulius-tls`.
- Existing suites that install the provider (egress proxy, cd, secrets, connection health, browser
  network, opaque restart) run in full against the new provider.
- Manual: a release binary's client against pq.cloudflareresearch.com and api.github.com, the
  group read from the server's answer or a capture.

## Decisions

- **ring for ciphers and signatures, aws-lc-rs's X25519MLKEM768 added in front** (ADR): the
  smallest additive change; cipher suites and certificate signature verification stay exactly
  ring's. Rejected: the whole aws-lc-rs provider (same build cost, but changes every primitive at
  once, more than this migration asks); a pure-Rust ML-KEM (`ml-kem`) hybrid written here
  (our own key-exchange glue around an unaudited implementation); waiting for ring (no ML-KEM
  planned).
- **A `platform` layer for the crate**: `yulius-app`'s MCP probe makes HTTPS calls, and the
  application layer may not depend on adapters, so the one place is a leaf crate every
  non-domain layer may use. Domain stays free of it.
- **The process default, not a per-client config**: reqwest reads the process default, so
  installing the one provider covers every client, including `reqwest::Client::new()`, without
  touching each builder.

## Evidence

All on 2026-12-04, this sandbox (128 CPUs), dev at 01c6dbec9 as the baseline.

**ring has no ML-KEM.** rustls 0.23.46 `src/crypto/ring/kx.rs` defines X25519, SECP256R1 and
SECP384R1 only; `X25519MLKEM768` exists only under `src/crypto/aws_lc_rs` (`pq` module).

**Tests (test-first).** With `CLIENT_KX_GROUPS` set to the classical list, `scripts/cargo nextest
run -p yulius-tls` failed `a_post_quantum_server_negotiates_x25519mlkem768` (left `Some(X25519)`,
right `Some(X25519MLKEM768)`) and the two group-order unit tests, while every continuity test
passed. With the hybrid group: 9/9 passed. The repository-check tests
(`python3 -m unittest test_check_repository`) failed on the missing `tls_provider_errors` first,
then 53/53 passed. Whole suite `scripts/dev test` at 36354b3: 6636 passed, 28 skipped, 0 failed;
`scripts/dev lint`, `deps`, `docs`, `macos` and `quick` passed.

**Builds** (cold, empty caches; `cargo build --release --locked -p yulius`):

| Build | Before (01c6dbec9) | After | Change |
| --- | --- | --- | --- |
| `deploy/build` Ubuntu 24.04, cargo step, all CPUs | 196.7 s | 205.0 s | +8 s (+4 %) |
| Ubuntu 24.04, 4 CPUs (`taskset -c`, `-j 4`; an update helper on a small host) | 242 s | 282 s | +40 s (+16 %) |
| Release binary size | 94,066,312 B | 96,768,808 B | +2.7 MB (+2.9 %) |
| Ubuntu 26.04 host build (`build-essential`, rustup) | | passes, binary runs there | |
| Debian 13 host build | | passes, binary runs there | |
| `scripts/dev macos` (aarch64-apple-darwin, zig 0.17.0) | passes | passes; aws-lc-sys compiled 363 aarch64 objects (with the ML-KEM assembly) | |

The release binary still needs GLIBC 2.39 at most and links the same four libraries
(`libgcc_s`, `libm`, `libc`, `ld-linux`). No CMake, Go or NASM was installed in any image.
`cargo deny check licenses`: ok (aws-lc-rs 1.18.1 ISC AND (Apache-2.0 OR ISC); aws-lc-sys 0.45.0
adds Apache-2.0, MIT, BSD-3-Clause, (Apache-2.0 OR ISC OR MIT-0)). `cargo deny check bans`: the
same 21 duplicate-version warnings as dev, none new.

**Wire, with the release binaries** (`yulius remote login https://localhost:<port>` against
`openssl s_server -trace` 3.5.5, a CA-signed P-256 certificate; group from the ServerHello):

| Server offers | Old release (01c6dbec9) | New release |
| --- | --- | --- |
| X25519MLKEM768, X25519 | X25519, 1 ClientHello | **X25519MLKEM768**, 1 ClientHello |
| X25519 only | X25519, 1 ClientHello | X25519, 1 ClientHello |
| P-256 only | secp256r1, HelloRetryRequest | secp256r1, HelloRetryRequest |
| P-384 only | secp384r1, HelloRetryRequest | secp384r1, HelloRetryRequest |

Every handshake finished (`1 server accepts that finished`). The new ClientHello's key shares are
X25519MLKEM768 (4588) and x25519 (29); supported groups X25519MLKEM768, x25519, secp384r1,
secp256r1. (s_server's `-www` then refuses the CLI's POST with a decode_error alert, the same for
both releases, after the handshake.)

**Public endpoints** (`client_crypto_provider()` in a rustls client, direct TCP to port 443):

| Endpoint | Negotiated group |
| --- | --- |
| pq.cloudflareresearch.com | X25519MLKEM768 |
| api.anthropic.com | X25519MLKEM768 |
| api.openai.com | X25519MLKEM768 |
| api.telegram.org | X25519MLKEM768 |
| www.google.com | X25519MLKEM768 |
| static.rust-lang.org | X25519MLKEM768 |
| api.github.com | X25519 (GitHub offers no ML-KEM yet: the classical fallback) |
| github.com | X25519 |

**Not covered here.** Git over HTTPS and the update helper's `git fetch` use the host's `git`
(libcurl), and its `cargo build` and rustup use their own TLS: not Yulius's rustls. The egress
proxy's interception, a server side, keeps ring's classical groups (task #677's area, ADR-0486).
The macOS check compiles but does not link (ADR-0169); linking on a Mac stays the release's manual
step.

**Review round 1** (Fable 5.2 on 00333ddc4: request changes; no code defect). Answered after
merging dev at 1d8eb8c76, which brought the cryptography inventory (ADR-0485):

- Inventory (`docs/cryptography.md`): the summary row, the TLS clients section (now "TLS clients
  (rustls, `yulius-tls`)", both links to it renamed), the provider count, the replacement bullet,
  the interception row, the upstream-leg sentence, the update rows and gap 5 (done) match ADR-0486.
- Gap 5's interception server: `ca.rs` takes `yulius_tls::server_crypto_provider()`, ring's
  provider unchanged (test `the_interception_server_keeps_rings_provider`); the repository check
  now also refuses `ring::`/`aws_lc_rs::default_provider()` in product sources outside
  `yulius-tls` (test `test_product_sources_take_providers_from_yulius_tls`, red before the change).
- Handshake kind asserted (`Seen::kind`): `Full` for X25519-only, ring-default and PQ servers,
  `FullWithHelloRetryRequest` for P-256-only and P-384-only. Red check: with
  `SECP256R1MLKEM768` in place of `X25519MLKEM768` the group assertions of the X25519 cases still
  passed and the kind assertions failed (`left: Some(FullWithHelloRetryRequest), right:
  Some(Full)`).
- Switch: `YULIUS_TLS_HYBRID=off` (tests `the_switch_turns_the_hybrid_group_off_only_when_it_says_off`,
  `without_the_hybrid_group_the_classical_groups_stay_in_order`, red until written). A debug
  `yulius remote login` against `openssl s_server -groups X25519MLKEM768:X25519`: default
  X25519MLKEM768 (ClientHello 1467 bytes); with the switch X25519, supported groups x25519,
  secp384r1, secp256r1, ClientHello 245 bytes, handshake finished.
- Wording: the ADR and module doc say the first-message X25519 is aws-lc's (the hybrid's half);
  counts are seventeen calls (8 product, 9 test); `docs/changes.md` names the GitHub API and
  hosts bound to agent secrets; stale "ring only" comments updated (`Cargo.toml`,
  `yulius-github`, `yulius-import`, `zig_macos.py`, `development.md`).
- `scripts/cargo nextest run -p yulius-tls -p yulius-egress`: 65 passed; `python3 -m unittest
  test_check_repository`: 54 passed.

**Review round 2** (Fable 5.2 on d3fa0add5: approve; every round-1 finding answered). Then dev
f097f86ff (#1880, the P-384 egress CA) was merged: `ca.rs` keeps `server_crypto_provider()` beside
#1880's `leaf`, `tests/rotation.rs` installs with `yulius_tls::install_client_provider()` (the
check refused its ring install), and the inventory's merged rows keep the new anchor. Round 2's
minors, answered after the approval:

- The switch reaches the installed default: `yulius_tls_hybrid_off_reaches_the_installed_default`
  runs its own binary again with `YULIUS_TLS_HYBRID=off` and asserts X25519 in one round from a
  post-quantum server. Red check: with the install ignoring the variable it failed; restored,
  13/13 passed.
- `serve` logs a warning at start when the hybrid group is off (`hybrid_offered_by_default`).
- `docs/operations.md` names the move helper's unit and `sudo` for the switch; stale line
  references in the inventory, crate and layer descriptions, and the R6 wording fixed.
- `scripts/cargo nextest run -p yulius-tls -p yulius-egress`: 72 passed, 1 skipped; clippy and
  `scripts/dev quick` clean.

**Not verifiable before the merge: R6, the update path on staging.** `[cd.dev]` is merge-first:
staging deploys only a merged dev revision whose full suite passed. Passing means a `cd_deploy` of
the merged revision whose deploy (the new release installed over the store an older release
left), verify and rollback drill (the release before put back) all succeed. The result goes in
the task's closing report and on PR #1881. The same install path was exercised here by the Ubuntu
24.04, 26.04 and Debian 13 builds (the build step only) and the old and new binaries' wire matrix
above; install and rollback themselves are staging's.
