# Cryptography inventory

Every use of public-key cryptography by Yulius and by what it runs or depends on, with who controls
it, whether a quantum computer threatens it, and its post-quantum (PQC) or hybrid replacement. The
direction and the rules of the migration are
[ADR-0485](decisions/0485-post-quantum-migration-is-hybrid-first-and-additive.md). Keep this
document current: a change that adds, removes or replaces a key, a certificate, a TLS or SSH
configuration or a crypto dependency updates its row in the same pull request.

Last full survey: 2026-12-04 (task #674), from `cargo tree`, the source at `dev` 01c6dbec9 and
handshakes probed in a Yulius sandbox on Ubuntu 26.04.1 (see [Re-checking](#re-checking)).

## Terms

- **Quantum-vulnerable**: broken by Shor's algorithm on a large enough quantum computer: RSA,
  finite-field Diffie-Hellman and every elliptic-curve scheme (ECDH, ECDSA, X25519, Ed25519). All of
  them are on the NSA's replacement list (CNSA 2.0: RSA, DH and ECC of any size or curve are to be
  replaced by ML-KEM-1024 and ML-DSA-87; X25519 and Ed25519 were never in CNSA). The NSA advisory
  PP-26-4956 of 2026-12-02 asks to move toward PQC at once.
- **HNDL** (harvest now, decrypt later): traffic recorded today can be decrypted once such a
  computer exists. It matters for **key exchange** (confidentiality) when the data must stay
  secret for years. **Signatures** (authentication) are not exposed to HNDL: forging one needs the
  quantum computer at the time of the attack.
- **Hybrid**: a classical scheme combined with a NIST PQC scheme, secure while either holds: TLS
  `X25519MLKEM768` (IANA 0x11EC), SSH `mlkem768x25519-sha256` (and the older
  `sntrup761x25519-sha512@openssh.com`), signatures classical plus ML-DSA.
- **Symmetric cryptography** with 256-bit keys or hashes (XChaCha20-Poly1305, AES-256, SHA-256,
  HMAC, HKDF, Argon2id) is out of scope ([below](#symmetric-out-of-scope)).

## Summary

| Area | Today | Hybrid now? | HNDL exposure | Who changes it |
| --- | --- | --- | --- | --- |
| Yulius's own TLS clients (rustls) | `yulius-tls`: X25519MLKEM768 first, then X25519, P-384, P-256 | **Yes**, where the server accepts it (GitHub does not yet) | **High**: agent secrets, tokens, subscription credentials | Yulius (`yulius-tls`, ADR-0486) |
| Inbound TLS (Caddy or nginx in front) | the proxy's TLS stack | Caddy ≥ 2.10 and nginx on OpenSSL ≥ 3.5: yes, by default | High: sessions, terminals, secret reveals | host operator; guidance is ours (inbound TLS task) |
| SSH: instance migration and copy, staging CD | host OpenSSH; one-time Ed25519 key | Yes when the connecting client runs OpenSSH ≥ 9.0 (its first choice decides); a move from 8.5–8.9 too, as Yulius puts the hybrid first ([SPEC-692](../.ai/specs/SPEC-692-post-quantum-key-exchange-into-an-instance-and-to.md)); the staging CD names it first as well (SPEC-701) | **Very high**: the migration carries `master.key` | Yulius (inbound TLS and SSH task); host's OpenSSH |
| Egress CA and its leaves | ECDSA P-384 beside the kept P-256 (ADR-0487); ring's server config | No (local hop only) | Low (traffic stays on the host) | Yulius (keys task) |
| GitHub App JWT | RS256 (RSA-2048 key GitHub makes) | Not possible: GitHub dictates | None (signature) | GitHub |
| GitHub HTTPS (API, Git, OAuth) | GitHub's servers | **No**: GitHub's HTTPS offers no hybrid group | High: source code, tokens | GitHub |
| GitHub over SSH | GitHub's servers | Yes: `mlkem768x25519-sha256` negotiated | — | not used by Yulius today |
| Host Git (libcurl-GnuTLS) | GnuTLS 3.8.12 | **No**: offers no hybrid group (key shares P-256 and X25519) | as GitHub HTTPS | distribution |
| Updates and installs | TLS plus SHA-256/SHA-512 pins; each release's hybrid signature tag checked by the update helper (ADR-0488) | **Yes** for the release signature (Ed25519 + ML-DSA-65); TLS to GitHub classical | None (public data) | Yulius (`yulius-signing`, ADR-0488); signing waits for the owner |
| Harness CLIs (Claude Code, Codex, Antigravity) | their own TLS | **Yes** (probed) | — | Anthropic, OpenAI, Google |
| Sandbox browser (Chrome) | BoringSSL; CDP over a pipe | **Yes** (probed) | — | Google |
| Docker engine (registry pulls) | Go `crypto/tls` | **Yes** (probed) | None (public images) | Docker |

## Yulius's own code

### TLS clients (rustls, `yulius-tls`)

Every outbound HTTPS connection of the `yulius` binary uses `reqwest` 0.13.5 over rustls 0.23.46
(`rustls-no-provider`, `tls12`), with the process-default provider that `yulius-tls` installs
([ADR-0486](decisions/0486-tls-clients-offer-x25519mlkem768-from-aws-lc-rs-beside-ring.md),
since 2026-12-04): ring 0.17.14's provider (cipher suites, signature checks, randomness) with the
key exchange groups X25519MLKEM768 (from rustls's `aws-lc-rs` provider, aws-lc-rs 1.18.1), X25519,
secp384r1 and secp256r1, in that order. ring alone has no ML-KEM group (rustls
`src/crypto/ring/mod.rs:180`). A classical server that picks X25519 from the first message completes
it with the hybrid's X25519 half (aws-lc's); a server with only P-384 or P-256 asks for its share
in a HelloRetryRequest. `YULIUS_TLS_HYBRID=off` leaves the hybrid group out
([operations](operations.md#outbound-tls-post-quantum-key-exchange)). Certificates are verified with
`rustls-platform-verifier` 0.7.1 (the system's roots). Signature verification accepts ECDSA
P-256/P-384, Ed25519, RSA-PSS and RSA PKCS#1 (2048–8192 bits).

One place chooses the provider: `crates/yulius-tls` (`client_crypto_provider`,
`install_client_provider`, and `server_crypto_provider` for the egress interception server,
[below](#keys-and-signatures-yulius-makes)); a repository check refuses any other install or
provider choice in product code. Every client below installs it before it builds. The clients:

| Where | Connects to | Protects (HNDL) |
| --- | --- | --- |
| `crates/yulius/src/wiring/http.rs:6` (`client_builder`) | Telegram, Jev, Vidoc, npm registry, Google storage, usage APIs, releases | bot token, API keys, subscription OAuth tokens (`wiring/usage.rs:41-42`: api.anthropic.com, chatgpt.com) |
| `crates/yulius-github/src/http.rs:103` | api.github.com, github.com | App JWT, installation and user tokens, repository content |
| `crates/yulius/src/serve.rs:666`, `crates/yulius/src/cli.rs:18` | process-wide default | whatever the process sends |
| `crates/yulius-egress/src/proxy.rs:648` (upstream client) | hosts bound to agent secrets | **agent secrets** (long-lived API keys) and the requests that carry them |
| `crates/yulius-app/src/mcp_config/probe.rs:322` | remote MCP servers people configure | their bearer tokens |
| `crates/yulius-import/src/http.rs:177`, `remote.rs:122` | a person's laptop to their instance (`yulius onboard`, `import`, `login`) | operate tokens, imported secrets, session archives |
| `crates/yulius/src/leftovers_cli.rs:220` | the server's loopback listener | local only |
| `crates/yulius/src/instance/migrate.rs:3042` (`healthz`) | the new host's public URL during a move | a health answer |

- **Quantum-vulnerable**: only where the server has no hybrid group (X25519, P-384, P-256 then),
  and everywhere while `YULIUS_TLS_HYBRID=off`.
- **Done** (task #675, ADR-0486): X25519MLKEM768 offered first, the classical groups kept, so
  classical-only servers still connect (rustls negotiates per server). Negotiated on 2026-12-04:
  X25519MLKEM768 with api.anthropic.com, api.openai.com, api.telegram.org, www.google.com,
  static.rust-lang.org and pq.cloudflareresearch.com; X25519 with api.github.com and github.com
  (GitHub offers no hybrid group yet). `aws-lc-sys` compiles C in every build, the macOS check
  (`scripts/zig_macos.py`) and each instance's update build included (SPEC-691 Evidence).

### Inbound TLS (the server) and the reverse proxy guidance

The server speaks plain HTTP on loopback (`YULIUS_BIND`, internal listener `YULIUS_INTERNAL_BIND`);
TLS ends in the reverse proxy the operator installs
([operations §4](operations.md#4-reverse-proxy-tls-websockets)).
Yulius neither installs nor configures the proxy's TLS; `yulius instance migrate` carries the
Caddyfile ([ADR-0431](decisions/0431-the-move-restarts-caddy-and-asks-its-own-port-443.md)), and
live previews use Caddy's on-demand TLS with Yulius's `ask` endpoint
(`crates/yulius-server/src/routes/previews.rs:78`).

- **Key exchange**: Caddy 2.10 and later (built with Go ≥ 1.24) offer X25519MLKEM768 by default;
  the host probed runs Caddy v2.11.9. nginx gets it from OpenSSL ≥ 3.5 (Ubuntu 26.04 has 3.5.5)
  by default, without `ssl_ecdh_curve`; an explicit list puts `X25519MLKEM768` in front of the
  classical groups it had ([operations](operations.md#post-quantum-tls-and-ssh)).
  `yulius doctor --public-url` reports whether the proxy takes X25519MLKEM768 and still X25519. Ubuntu 24.04's own `caddy`
  and `nginx` packages (OpenSSL 3.0) are classical only. Browsers (Chrome, Edge, Firefox, Safari
  26) offer the hybrid group.
- **Certificates**: the ACME certificate (Caddy's default key is ECDSA P-256; issuer chains are
  ECDSA or RSA). Quantum-vulnerable, but authentication only. **Not possible yet** to replace:
  no public CA issues ML-DSA certificates and browsers trust none.
- **HNDL**: high. Sign-in, terminals, file contents, secret reveals and operate tokens cross it.
- **Owner**: the host's proxy (operator); the guidance and the migration's carried config are
  ours (inbound TLS and SSH task). The ACME client's own TLS to Let's Encrypt is classical:
  `acme-v02.api.letsencrypt.org` refused a hybrid-only handshake on 2026-12-04.

### SSH

| Use | Where | Algorithms | Controlled by |
| --- | --- | --- | --- |
| Instance migration (`yulius instance migrate`, the move helper); the old host's `ssh` connects | `crates/yulius/src/instance/migrate/remote.rs`: `Ssh::args` and `Ssh::kex` (options), `Ssh::key` (key) | one-time **Ed25519** client key (`ssh-keygen -t ed25519`); host key trusted on first use (`StrictHostKeyChecking=accept-new`); key exchange: the hybrids the old host's `ssh -Q kex` knows first, then everything its `ssh` offers anyway; a `KexAlgorithms` root's or the system's ssh configuration sets for the host is kept as it is (SPEC-692) | Yulius (key, options); host OpenSSH (kex) |
| Staging CD (`scripts/cd`) | `scripts/cd/lib.sh` (`kex_list`, `ssh_vm`), `scripts/cd/known_hosts` | pinned **Ed25519** host key; client key `STAGING_VM_SSH_KEY`: **Ed25519** (an agent secret, `SHA256:rTV57147ZCrszF9UXKCRUxO5yX+5P+4ilBFpsE6w9FI`, read on 2026-12-05; each run logs its type); kex: `KexAlgorithms` names the hybrids the local `ssh -Q kex` knows first (`mlkem768x25519-sha256`, `sntrup761x25519-sha512`, `sntrup761x25519-sha512@openssh.com`), then every default of the local `ssh`, none removed (SPEC-701) | Yulius; host OpenSSH |
| Production CD's release signature tag (`[cd.prod]` verify, SPEC-700) | `scripts/cd/release_signature.sh`, `scripts/cd/github_known_hosts` | `git@github.com`: GitHub's **Ed25519, ECDSA P-256 and RSA** host keys pinned (`StrictHostKeyChecking=yes`, no other known-hosts file); client key `RELEASE_TAG_DEPLOY_KEY`: **Ed25519** deploy key with write access (a production secret, `SHA256:JtaOotKNt0bX5P9ueXGx0OnCkR1FarNKkFLhEjmZaKc`), held by an ssh-agent of the run's own; kex: `kex_list`, hybrids first (`mlkem768x25519-sha256` negotiated with github.com on 2026-12-05) | Yulius (keys, options); GitHub (host keys, kex) |
| Instance copy (`yulius instance export --move \| ssh root@new-vm yulius instance import`) | [operations, Copy or move the whole instance](operations.md#copy-or-move-the-whole-instance) | the operator's `ssh` and the new host's `sshd`; carries `master.key` | host operator; the guidance is ours |
| Host setup and operators' own SSH to a host | outside Yulius (`yulius host setup` runs on the host itself) | the host's `sshd` | host operator |
| Agents' SSH (CD runs, sandboxes) | a run's own `ssh` | the sandbox's OpenSSH (from the host's `/usr`) | project, host |

- **Key exchange**: OpenSSH 8.5 to 8.8 know `sntrup761x25519-sha512@openssh.com` without offering it
  by default; 8.9 offers it after `curve25519-sha256`; 9.0 to 9.8 prefer the sntrup hybrid (only
  under its `@openssh.com` name); 9.9 adds the unsuffixed `sntrup761x25519-sha512` and
  `mlkem768x25519-sha256`; 10.0 prefers ML-KEM. Ubuntu 22.04 ships 8.9, Debian 12 ships 9.2, Ubuntu
  24.04 ships 9.6, Ubuntu 26.04 ships 10.2 (probed). SSH takes the **client's** first algorithm that
  the server also has. A migration from a 24.04 or 26.04 host to a 22.04 host is hybrid (sntrup)
  today. Only a client on 22.04 negotiates the classical `curve25519-sha256`, and a client-side pin
  fixes that without a host upgrade.
- **HNDL**: very high for the migration: the copy carries the whole data directory, `master.key`
  included, which opens the vault forever. Low for the staging CD (a build of public code and the
  staging store) and for production CD's signature tag (public code and a public tag).
- **Signatures** (host keys, client keys): Ed25519, quantum-vulnerable, authentication only.
  **Not possible yet** to replace: OpenSSH has no post-quantum signature algorithm.
- **Replacement**: put the hybrid algorithms first on the client, with the classical ones kept
  after them. A move does so since SPEC-692, the staging CD since SPEC-701; `yulius doctor` says
  whether the host's sshd offers a hybrid (SPEC-701); reporting when a move negotiates a classical
  one is still open ([gap 7](#gaps)). The
  list must be built from `ssh -Q kex` of the local binary: an unknown name is fatal (`Bad SSH2
  KexAlgorithms`, exit 255, with the `^` prefix too, and `sshd -t` fails alike). So a fixed
  `mlkem768x25519-sha256,…` list stops `ssh` and `sshd` on OpenSSH below 9.9 (Ubuntu 24.04,
  Debian 12). Include `sntrup761x25519-sha512@openssh.com`, the only hybrid name OpenSSH 8.5 to 9.8
  know.

### Keys and signatures Yulius makes

| Key | Where | Algorithm | Lifetime | Notes |
| --- | --- | --- | --- | --- |
| Egress CAs | `crates/yulius-egress/src/ca.rs` (`CaAlgorithm`, `generate_ca_material_of`) | **ECDSA P-384** with SHA-384 (current, `egress-ca-p384`) beside the first, **ECDSA P-256** with SHA-256 (`egress-ca`, kept), self-signed (SPEC-693, ADR-0487) | 10 years | sealed in the vault; trusted only by agent runs, whose bundle holds both; a run's proxy user names the P-384 one |
| Egress leaves | `ca.rs` (`CertificateAuthority::leaf`) | the scheme of the CA that signs them: P-384 for runs that name the P-384 CA, P-256 for the others (runs started before SPEC-693) | 8 days, reused 5 | one per CA and bound host |
| Egress interception TLS server | `ca.rs` (`CertificateAuthority::server_config`: ring's provider from `yulius_tls::server_crypto_provider`, TLS 1.2 and 1.3) | X25519, P-256, P-384 | — | the agent-to-proxy hop never leaves the host |
| Migration client key | `migrate/remote.rs` (`Ssh::key`) | Ed25519 | one move | removed from `authorized_keys` after the move; authentication only, so it stays Ed25519 (no PQC SSH signature exists; ADR-0485 item 12) |

- The egress CA authenticates only; a quantum attacker would also need a position on the host's
  loopback path between an agent and the proxy. **HNDL**: low (local hop). The upstream side is the
  [TLS client](#tls-clients-rustls-yulius-tls) row above (hybrid first).
- **Replacement** (done, SPEC-693, ADR-0487): a P-384 CA beside the P-256 one, both in the runs'
  CA bundle while agents move (rotations overlap, ADR-0485); retiring the P-256 CA is the owner's
  later decision. An ML-DSA or hybrid CA is **not possible yet** for agents: one
  CA must be accepted by every TLS stack agents run (OpenSSL, BoringSSL, Go, Node, rustls). Only
  some verify ML-DSA chains today: rustls verifies them with its `aws-lc-rs` provider
  (rustls-webpki 0.103.16 `src/lib.rs:209-214`), but not with `ring`, which Yulius and many Rust
  tools use. Tested on 2026-12-04 (SPEC-693): git (GnuTLS), Go 1.25, Java 25 and Bun 1 (Claude
  Code's runtime) refuse an ML-DSA-65 chain; curl, Python and Node 24 (OpenSSL 3.5) accept it. rcgen 0.14.10 can sign ML-DSA-44/65/87 (with `aws-lc-rs`), so the CA code is ready
  when clients are. Owner: keys task.

### GitHub App JWT

`crates/yulius-github/src/jwt.rs:11,97`: RS256 (RSASSA-PKCS1-v1_5 with SHA-256) with the App's
private key, which GitHub generates (RSA-2048) and the superadmin pastes into Yulius. GitHub accepts
only RS256 for App JWTs.

- Quantum-vulnerable: yes (RSA). HNDL: none (a 10-minute signature). Not possible to replace:
  GitHub dictates the algorithm. Stays classical until GitHub offers another.

### Signed shared secrets and tokens (symmetric, no change)

Listed so nobody looks for public-key cryptography in them:

- GitHub webhook signature: HMAC-SHA256 (`crates/yulius-server/src/routes/github_webhook.rs:89`).
- Sessions, CSRF, OAuth state, device codes, API and operate tokens: 16 or 32 random bytes, stored
  as SHA-256 (`crates/yulius-app/src/auth.rs:242-909`).
- Superadmin password: Argon2id (`crates/yulius-store/src/crypto.rs:209`); recovery code and TOTP:
  HMAC-SHA1/256/512 per RFC 6238 (`crypto.rs:267-277`; SHA-1 is the authenticator apps' default
  and is safe in HMAC).
- Vault: XChaCha20-Poly1305 with `master.key`, envelope keys derived by HKDF-SHA256
  (`crypto.rs:82-96`).
- Proxy shared secret (`YULIUS_PROXY_SECRET_FILE`), `leftovers-cli.key`: bearer secrets on loopback.

## What Yulius runs or depends on

### Updates and releases

There are no release artifacts: a push to `main` is the release, and every instance builds it
from source ([operations §8](operations.md#8-upgrades),
[ADR-0013](decisions/0013-updates-from-main.md)). Each promoted commit carries a hybrid
signature tag that the update helper checks before compiling
([ADR-0488](decisions/0488-releases-carry-a-hybrid-signature-tag-checked-by-the-update-helper.md)).

| Step | How it is checked | Public-key cryptography |
| --- | --- | --- |
| "Update available" (`crates/yulius/src/wiring/release.rs:20`) | GitHub REST API | TLS to api.github.com: Yulius offers X25519MLKEM768 first, GitHub answers X25519 |
| Release signature (`crates/yulius-signing`, `crates/yulius/src/update_helper/signature.rs`) | tag `yulius-signature/<commit>`: a manifest (repository, commit, tree, SHA-256 digest of the tree's content, key id) signed with **Ed25519 and ML-DSA-65**, both required, keys pinned in the binary (`release-keys/009674df0f8bdbe5.pub`); aws-lc-rs 1.18.1 | **hybrid**; switch `YULIUS_UPDATE_REQUIRE_SIGNATURE` off: unsigned warns ([operations](operations.md#release-signatures)) |
| Fetch `main` (`crates/yulius/src/update_helper.rs:44,690`) | `git fetch` over HTTPS with an installation token; the commit must be on `main` and not older | host Git: libcurl-GnuTLS, **classical only** (probed); GitHub offers no hybrid group anyway |
| Build: crates | `cargo build --locked`: `Cargo.lock` SHA-256 checksums | TLS to index.crates.io and static.crates.io: cargo offers X25519MLKEM768 (probed) |
| Build: toolchain | rustup checks SHA-256 hashes from the channel manifest | rustup 1.29.3 offers X25519MLKEM768 **last**, with a key share for X25519 only (probed), so static.rust-lang.org negotiates X25519; the manifest's own signature is not checked |
| Bootstrap (`scripts/bootstrap.py`, `scripts/rustup_install.py`) | `rustup-init` 1.29.3 from static.rust-lang.org/rustup/archive, its SHA-256 per target pinned in `.config/tools.toml` `[rustup]` and checked before it runs (SPEC-701); sh.rustup.rs is no longer used here | the pin; Python's TLS is hybrid with OpenSSL 3.5+ (probed: Python 3.14, OpenSSL 3.5.5 sends X25519MLKEM768 and X25519 key shares), classical on older OpenSSL such as Ubuntu 24.04's |
| Instance install ([README](../README.md), step 2a) | none: `curl https://sh.rustup.rs \| sh` runs the latest installer unpinned; that rustup later builds updates | TLS only |
| Compile cache (`scripts/compile_cache.py:213`) | SHA-256 pinned in the repository | TLS to GitHub releases (classical, GitHub's) |
| Claude Code (`crates/yulius/src/wiring/claude_cli.rs:43,457`) | SHA-512 against the npm registry's `integrity` | TLS to registry.npmjs.org: **classical** (the registry refused a hybrid-only handshake); npm's ECDSA registry signatures and provenance are not checked |
| Codex, Antigravity (`crates/yulius/src/wiring/pinned_cli.rs:135,375`) | SHA-512 pinned in the source | Yulius's TLS (hybrid first) to npm or storage.googleapis.com (Google accepts the hybrid group) |
| Build image, zig (`deploy/build/Dockerfile:9,21`, `scripts/zig_install.py:38`) | SHA-256 digests pinned in the repository | TLS only |
| Sandbox and host packages (apt) | OpenPGP signatures of the distribution (Ubuntu archive keys: RSA-4096) | dictated by Ubuntu or Debian; **not possible yet** |
| Docker's apt repository (`crates/yulius/src/host_setup.rs:233,953`) | OpenPGP, Docker's key, fetched by `yulius host setup` over TLS with curl | Docker's key; **not possible yet** |
| Third-party apt sources a move carries (`crates/yulius/src/instance/migrate/profile.rs:164-168`, `migrate.rs:1413`) | OpenPGP, their vendors' key files, copied as they are | the vendors' keys |

- TLS to GitHub is classical, and its WebPKI certificate is ECDSA P-256: a quantum attacker who
  can forge it live and sit on the path could serve a different `main`. The release signature
  (Ed25519 and ML-DSA-65 over the commit and a SHA-256 digest of its content, so not over SHA-1
  alone) detects that from the release after the one that brings the check. While the switch is
  off the attacker can drop the tag and the instance only warns; what is left is in
  [gap 1](#gaps).
- The signing key is Yulius's own: the production secret `RELEASE_SIGNING_KEY`, read only by
  production CD after a promotion. Its public half is pinned in every release; rotation adds a key
  beside the old one (ADR-0485 item 5).
- HNDL: none. The code is public.

### Git and GitHub

- **Yulius's Git and agents' Git** use HTTPS with installation tokens through the `yulius
  git-credential` helper (`crates/yulius-git/src/credential.rs`). The TLS is the host's Git:
  `git-remote-https` links libcurl-GnuTLS (GnuTLS 3.8.12 on Ubuntu 26.04, built without a hybrid
  group). It offered no hybrid group in the probe (key shares P-256 and X25519). GitHub's
  `github.com`, `api.github.com` and `codeload.github.com` refused a hybrid-only handshake
  (2026-12-04); `objects.githubusercontent.com` accepted it.
- **GitHub's SSH** (`git@github.com`) negotiated `mlkem768x25519-sha256` with an Ed25519 host key.
  Installation tokens do not work over SSH, so Yulius cannot use it for App-authorized Git. Only
  production CD uses it, with a deploy key, to push release signature tags (SSH table above).
- **GitHub OAuth sign-in** runs in the person's browser against github.com (classical, GitHub's).
- **Webhooks** reach the instance through its proxy; GitHub's client stack is GitHub's.
- HNDL: high (private source code, tokens of limited life). **Not possible yet**: GitHub's HTTPS
  endpoints offer no hybrid group.

### Sandbox browser and CDP

Chrome speaks DevTools over `--remote-debugging-pipe` (`crates/yulius-browser/src/cdp.rs:236`):
no network, no TLS. `tokio-tungstenite` 0.30 is built without TLS (`Cargo.toml:99`) and serves the
test fake on loopback (`ws://`). Chrome's own browsing goes through its per-browser proxy
([ADR-0321](decisions/0321-a-sandboxes-browser-goes-out-through-a-proxy-of-its-own.md)) as
opaque tunnels, so Chrome's TLS is end to end: Chrome 158 offered and negotiated X25519MLKEM768 in
the probe. Yulius sets no policy that disables it.

### Docker and the sandbox

- The sandbox's Docker engine (dockerd 29.10, Go 1.27) offered and negotiated X25519MLKEM768 to a
  registry in the probe. `registry-1.docker.io` and `auth.docker.io` accepted the hybrid group;
  the layer CDN `production.cloudflare.docker.com` refused it. Images are pinned by SHA-256 digest
  where Yulius builds (`deploy/build/Dockerfile:9`); no image signatures (Notary, cosign) are
  checked. HNDL: none (public images).
- The Docker CLI talks to the engine over a Unix socket. Its own TLS (remote `tcp://` engines,
  unused by Yulius) offered classical groups only.
- Containment (namespaces, Landlock, seccomp, bubblewrap) uses no cryptography.

### Harness CLIs and agent traffic

| CLI | Version probed | Groups offered | Notes |
| --- | --- | --- | --- |
| Claude Code | 2.1.336 | X25519MLKEM768, X25519 | api.anthropic.com, claude.ai and console.anthropic.com accept the hybrid group; anthropic.com and claude.ai bypass the egress proxy (`NO_PROXY`, `crates/yulius-app/src/vault/runtime.rs:47`) |
| Codex | 0.160.1 (the host's; Yulius pins 0.170.0) | X25519MLKEM768, X25519 | api.openai.com and chatgpt.com accept it |
| GitHub CLI (`gh`, in every sandbox) | 2.105.0 | X25519MLKEM768, X25519 | GitHub's HTTPS answers classically |
| Antigravity | 1.5.12 (the pinned release; Go `crypto/tls`, built with go1.28-20261102-RC01) | X25519MLKEM768, SecP256r1MLKEM768, SecP384r1MLKEM1024, X25519, P-256, P-384, P-521; key shares X25519MLKEM768 and X25519 | negotiated X25519MLKEM768 with a hybrid server, also for a model request (generativelanguage.googleapis.com, Yulius's API-key settings), and X25519 with a classical-only one; the Google sign-in path was not observed from the CLI; play.googleapis.com, generativelanguage.googleapis.com and cloudcode-pa.googleapis.com complete a hybrid-only handshake (probed 2026-12-05, SPEC-701) |
| Node.js / npm (agents' tools) | 24.21.0 | X25519MLKEM768, X25519 | OpenSSL 3.5 |
| curl, OpenSSL tools | 8.18.0 / 3.5.5 | X25519MLKEM768, X25519 | |
| cargo | 1.100.0 (and the pinned 1.99.0) | X25519MLKEM768, X25519 | |
| rustup | 1.29.3 | X25519, P-256, P-384, X25519MLKEM768 (last) | negotiates X25519 where the server prefers the client's order |
| git over HTTPS | 2.53.0 (GnuTLS 3.8.12) | classical only (key shares P-256, X25519) | classical |

Agent runs reach every host except their bound ones through opaque tunnels, so these rows are the
agents' real key exchange. Sandboxes run the host's `/usr`: the probe ran on Ubuntu 26.04
(OpenSSL 3.5.5). On an Ubuntu 24.04 host (OpenSSL 3.0) agents' curl, Python and other
OpenSSL-linked tools offer classical groups only; Claude Code, Codex and an official Node.js build
bring their own TLS. For a host bound to an agent secret, TLS ends at the egress proxy, and
the upstream leg uses Yulius's own rustls client (hybrid first, [above](#tls-clients-rustls-yulius-tls)).

## Gaps

Changes still needed that the first four tasks of the migration (this inventory, outbound TLS,
inbound TLS and SSH, keys Yulius makes) do not cover. Keep this list current as tasks take them.

1. ~~**Update authenticity.**~~ The check is done by task #685 (SPEC-700, ADR-0488): the update
   helper checks each commit's hybrid signature tag (Ed25519 and ML-DSA-65) with keys pinned in
   the running binary, and reports the verdict in the update view and `yulius doctor`. Left:
   - **Signing.** Production CD's `verify` signs each promoted commit and pushes the tag over SSH
     to GitHub's pinned host keys (`scripts/cd/release_signature.sh`), best effort: it never
     stops a release, and an unsigned one only warns. Its secrets `RELEASE_SIGNING_KEY` and
     `RELEASE_TAG_DEPLOY_KEY` are optional for production runs (`[cd_optional_secrets]`). Left: the
     owner allows both for production deploys and adds the deploy key on GitHub with write access;
     until then every instance warns "unsigned".
   - **The switch** `YULIUS_UPDATE_REQUIRE_SIGNATURE` is off: an unsigned or badly signed commit is
     installed with a warning. Turn it on per instance when
     [operations](operations.md#release-signatures) says so; making it the default is the owner's
     decision.
   - **Tag protection.** Anyone with push access can delete or replace a signature tag (it then
     reads "unsigned" or "invalid"). A GitHub tag ruleset that lets only the signing deploy key
     write `yulius-signature/*` is the owner's, and a condition for turning the switch on
     ([operations](operations.md#release-signatures)).
   Risk to access: none while the switch is off.
2. **rustup's TLS** in the update build lists X25519MLKEM768 last and sends no key share for it,
   so toolchain downloads negotiate X25519. The data is public; only integrity is at stake.
   - ~~The rustup installer that `scripts/bootstrap.py` runs~~: pinned by task #686 (SPEC-701),
     `rustup-init` 1.29.3 with its SHA-256 per target in `.config/tools.toml` `[rustup]`, the same
     x86_64 pin as `deploy/build/Dockerfile`.
   - Still open: the README's instance install runs `sh.rustup.rs` unpinned (a person's command,
     once per host); it could name the pinned installer as bootstrap does.
   - **Not done: the update build's toolchain archives.** rustup already checks each archive
     against the SHA-256 in the channel manifest; only the manifest rests on classical TLS. A pin
     of the manifest would have to live in the update helper (its `cargo` is rustup's proxy, which
     installs the toolchain on first use): rustup has no option to pin a manifest's digest, so the
     helper would need its own download, check and local mirror (`RUSTUP_DIST_SERVER`). That
     changes the update path the migration protects most, in files task #685 holds for the
     update signature, and a wrong or stale pin would stop every later update until a release
     fixes it. Bootstrap's own `rustup toolchain install` rests on the same manifest over TLS.
     Revisit with #685's signed update manifest (it could carry the toolchain
     manifest's digest) or when rustup verifies manifest signatures. Risk: medium (update path).
3. **Host Git over HTTPS** (libcurl-GnuTLS) offers no hybrid group, and GitHub's HTTPS accepts
   none. Nothing to gain until GitHub moves; then a Git built on OpenSSL ≥ 3.5 or a GnuTLS with a
   hybrid group. Risk: high (Git access) for any change.
4. **GitHub** (HTTPS endpoints, App JWT RS256, OAuth) and **registry.npmjs.org**, the Docker layer
   CDN and Let's Encrypt's ACME endpoint are classical. Re-probe them each quarter with
   [Re-checking](#re-checking) and update this document. Risk: none.
5. ~~**One place for the TLS provider.**~~ Done by task #675: `yulius-tls` chooses the provider of
   every client and of the egress interception server, and a repository check keeps it so
   ([TLS clients](#tls-clients-rustls-yulius-tls)). The interception server stays classical (a
   hybrid group there is a separate, low-value decision: the hop is local).
6. **Hosts on Ubuntu 22.04 or 24.04 or Debian 12.** Their OpenSSL 3.0 makes agents'
   OpenSSL-linked tools and a distribution Caddy or nginx classical. The remedy is a host release
   upgrade, which is the owner's decision. Risk: high (host access). SSH needs no upgrade: OpenSSH
   8.9 already offers the sntrup hybrid. A move puts it first itself, and
   [operations](operations.md#post-quantum-tls-and-ssh) gives the pin for a person's own `ssh`,
   the instance copy included (SPEC-692).
7. **A check that says what is hybrid.** The proxy half is done: `yulius doctor --public-url`
   reports whether it takes X25519MLKEM768 and still X25519 (SPEC-692). The sshd half is done by
   task #686 (SPEC-701): every `yulius doctor` reads the KEXINIT of the sshd on 127.0.0.1:22
   (`crates/yulius/src/doctor/ssh_kex.rs`, the names of `PQ_KEX`) and says `ok` with the hybrids
   it offers, `warn` when it offers none of them (or hybrids only) or its answer cannot be read,
   and an `ok` note when nothing listens there; never a failure. It sends only its version line;
   sshd logs the run as a connection closed before authentication, and OpenSSH 9.8+ counts it
   towards `PerSourcePenalties` for 127.0.0.1 ([operations](operations.md#post-quantum-tls-and-ssh)).
   Still open: a move saying when its connection agreed on a classical kex. Risk: none for a run
   now and then.
8. ~~**Staging CD SSH.**~~ Done by task #686 (SPEC-701): `scripts/cd/lib.sh` names a hybrid-first
   `KexAlgorithms` built from the local `ssh -Q kex`, every default kept after it; a test against a
   real classical-only and a hybrid sshd proves both connect. `STAGING_VM_SSH_KEY` is Ed25519.
9. ~~**Antigravity's TLS.**~~ Probed by task #686 on 2026-12-05 (SPEC-701): the pinned CLI 1.5.12,
   run through a CONNECT proxy that hands every tunnel to the [Re-checking](#re-checking) server,
   offered X25519MLKEM768 first and negotiated it. Nothing to change; re-probe when the pin moves.

## Symmetric (out of scope)

XChaCha20-Poly1305 (vault, `master.key`), HKDF-SHA256, Argon2id, HMAC-SHA256 (webhooks), HMAC
TOTP, SHA-256/SHA-512 (pins, token digests, `Cargo.lock`), Git's object hashes. ADR-0485 leaves
them as they are.

## Re-checking

Which group a client negotiates: start an OpenSSL ≥ 3.5 server that accepts both, point the client
at it and read the server's ServerHello.

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout k.pem -out c.pem \
  -days 2 -subj /CN=localhost -addext subjectAltName=DNS:localhost
openssl s_server -accept 20111 -cert c.pem -key k.pem -www -trace \
  -groups X25519MLKEM768:SecP256r1MLKEM768:X25519:secp256r1:secp384r1 > server.log 2>&1 &
curl -s --cacert c.pem https://localhost:20111/ >/dev/null   # or any client under test
grep -A40 ServerHello server.log | grep -m1 NamedGroup       # X25519MLKEM768 = hybrid
```

A client with fixed hosts (a harness CLI): give it `HTTPS_PROXY=http://127.0.0.1:20112` and a
CONNECT proxy on 20112 that answers `200` to every `CONNECT` and joins the tunnel to the server
above; its TLS then ends there, whatever host it named. Run it with a throwaway `HOME` and a
dummy key, and set what reaches its model: for Antigravity `"modelProvider": "gemini"` in
`$HOME/.gemini/antigravity-cli/settings.json` with `GEMINI_API_KEY`, as Yulius writes it.

Whether a server accepts the hybrid group:
`openssl s_client -connect HOST:443 -servername HOST -groups X25519MLKEM768 </dev/null 2>&1 | grep 'Negotiated TLS1.3 group'`
(no line and a handshake failure: classical only). SSH: `ssh -v HOST 2>&1 | grep 'kex: algorithm'`.
