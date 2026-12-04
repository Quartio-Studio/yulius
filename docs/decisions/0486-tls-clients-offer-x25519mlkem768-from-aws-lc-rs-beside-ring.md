# 0486. TLS clients offer X25519MLKEM768 from aws-lc-rs beside ring

## Status

Accepted for [SPEC-691](../../.ai/specs/SPEC-691-hybrid-post-quantum-key-exchange-in-every-outbound.md)
(task #675, part 2 of the post-quantum migration of 2026-12-04), under
[ADR-0485](0485-post-quantum-migration-is-hybrid-first-and-additive.md) (hybrid first, additive).
It keeps the rustls/ring choice of the HTTPS clients and adds one key exchange group in front of
the others; it closes gap 5 of the [cryptography inventory](../cryptography.md#gaps).

## Context

The owner asked on 2026-12-04 for a hybrid post-quantum migration that removes nothing: every peer
that knows only classical cryptography must still connect. Every TLS connection Yulius makes
itself is a `reqwest` client on rustls 0.23, and reqwest takes rustls's process-default crypto
provider. That provider was ring's, installed by seventeen calls (eight in product code, nine in
tests). Ring's provider has three key
exchange groups (X25519, secp256r1, secp384r1) and no ML-KEM. Among rustls's providers, only
aws-lc-rs has X25519MLKEM768 (IANA 0x11EC).

## Decision

`yulius-tls`, a leaf crate in a new `platform` layer, is the one place that chooses the client
cryptography. `client_crypto_provider()` is ring's provider (cipher suites, certificate signature
checks, randomness) with these key exchange groups, in this order:

1. X25519MLKEM768, from rustls's aws-lc-rs provider (feature `aws_lc_rs`);
2. X25519, P-384, P-256, ring's (P-384 now before P-256, as ADR-0485 asks for curves).

`install_client_provider()` installs it as the process default, and every former install calls
it. rustls sends the X25519 half of the hybrid share as a second key share, so a server with only
X25519 answers without a retry; that exchange is then completed by the hybrid's own X25519 half,
which is aws-lc's, not ring's. ring's X25519 runs only after a HelloRetryRequest that names X25519,
and under TLS 1.2. A server with only P-384 or P-256 asks for its share in a HelloRetryRequest, as
before. A client never requires ML-KEM.

`YULIUS_TLS_HYBRID=off` in the environment leaves the hybrid group out, read when the provider is
installed: an operator's way back without a rebuild should a network drop the larger first message
(about 1.5 KB, measured 1467 bytes).

Servers keep their behaviour. The egress proxy's interception takes `server_crypto_provider()`,
ring's provider unchanged, from the same crate (its keys are task #677's); the instance's HTTPS
ends at the host's reverse proxy (task #676). A repository check refuses any other
`install_default()` and any provider choice in product sources outside `yulius-tls`.

Cost, measured on the cold Ubuntu 24.04 release build of `deploy/build` (same machine, empty
caches): see the SPEC-691 Evidence. The gate's macOS check compiles aws-lc's C and assembly for
`aarch64-apple-darwin` with the pinned zig. Licences: aws-lc-rs is ISC AND (Apache-2.0 OR ISC),
aws-lc-sys adds Apache-2.0, MIT and BSD-3-Clause; `cargo deny` passes without a new licence.

## Alternatives

- **The whole aws-lc-rs provider.** Same build cost, as it builds the same aws-lc. Rejected:
  it swaps every primitive at once (ciphers, certificate signature checks, randomness), more than a
  key exchange migration needs. The key exchange itself already runs on aws-lc for every hybrid
  and every first-message X25519 exchange, so the difference is the rest. A later switch is a
  one-line change in `yulius-tls`.
- **A hybrid group of our own from ring's X25519 and the pure-Rust `ml-kem` crate.** No C build.
  Rejected: we would own the key-exchange glue (the order of shares and secrets, the checks of the
  encapsulation key) around an implementation with no audit. aws-lc's ML-KEM is the one AWS ships
  in its FIPS-validated module, with formally verified parts (mlkem-native).
- **Wait for ring.** Rejected: ring 0.17 has no ML-KEM, and the owner asked for the migration now.

## Consequences

- Each instance's update helper builds aws-lc (C, with the host's compiler, as for ring). The build
  takes longer and the binary is larger (Evidence of SPEC-691). No new host package is needed on
  Ubuntu 24.04 or 26.04: aws-lc-sys has prebuilt bindings and needs no CMake, Go or NASM there.
- Connections to servers with X25519MLKEM768 (Cloudflare, Google, recent OpenSSL 3.5 servers)
  negotiate it. Servers with X25519 negotiate it as before; a server without X25519 that follows
  the client's order now gets P-384 rather than P-256 (intended).
- Not covered: the system `git` (libcurl) of Git over HTTPS, and cargo's and rustup's downloads in
  the update helper. They use the host's TLS libraries, not Yulius's.
- To reverse at run time: `YULIUS_TLS_HYBRID=off`. In the code: drop the hybrid group from
  `CLIENT_KX_GROUPS` and the `aws_lc_rs` feature.
