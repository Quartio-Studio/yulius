---
yulius-task: 362b9a5e-ab82-4f02-81b8-75d81b9a8b84
status: in-progress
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
- The process default is installed, as ring, in eleven places (non-test): `serve`, the CLI
  (`cli.rs`), `leftovers_cli.rs`, `wiring/http.rs` (the adapter's builder: release checks,
  GitHub API of updates, model and subscription APIs, Telegram, webhooks), `wiring/tunnel_handoff.rs`,
  `instance/migrate.rs` (a move's health check), `yulius-github` (GitHub API),
  `yulius-import` (import, login, remote), `yulius-app`'s MCP probe; the egress proxy's upstream
  client (`yulius-egress/src/proxy.rs`) relies on the server's. Tests install ring in eight more.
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

## Plan

- [ ] Measure the shipped builds before and after the provider change
- [ ] One client provider in a platform crate, X25519MLKEM768 first
- [ ] Every outbound client installs the one provider
- [ ] Handshake tests: classical-only servers connect, a PQ server negotiates X25519MLKEM768
- [ ] Provider decision recorded (ADR, architecture, changes)
- [ ] Manual check against public PQ endpoints recorded
- [ ] Independent review of the exact head approved

## Acceptance criteria

- `yulius_tls::client_crypto_provider().kx_groups` names X25519MLKEM768, X25519, secp384r1,
  secp256r1 in that order; its cipher suites and signature algorithms are ring's, unchanged.
- No source outside `yulius-tls` installs a crypto provider as the process default (repository
  check).
- A reqwest client built the production way connects to a local server offering only X25519,
  only P-256 or only P-384 (each asserted on the server's negotiated group), and to a server
  offering X25519MLKEM768 with that group negotiated.
- The Ubuntu 24.04 release build, an Ubuntu 26.04 host build and `scripts/dev macos` pass; times
  and sizes before and after are in the Evidence and the PR.
- `cargo deny check licenses` passes.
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
