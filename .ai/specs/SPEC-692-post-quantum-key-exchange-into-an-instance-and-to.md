---
yulius-task: 4c0dffd9-de5d-437f-b2b4-be841dfb7ef0
status: done
---

# SPEC-692 Post-quantum key exchange into an instance and to its host

## Goal

Connections into an instance (HTTPS through its reverse proxy) and to its host (the `ssh` a move
runs) use hybrid post-quantum key exchange where both ends support it, and nothing that worked
before stops working. Part 3 of 4 of the post-quantum migration the owner asked for on
2026-12-04 (brief: additive only, nobody loses access to any instance). Siblings: #674
inventory, #675 outbound TLS clients, #677 keys Yulius makes (the one-time SSH key's type stays
theirs).

## Context

Facts, read from the code and measured on 2026-12-04:

- **TLS into an instance ends at the reverse proxy**, not in Yulius: Yulius listens on plain
  HTTP on loopback (`YULIUS_BIND`). `docs/operations.md` §4 documents Caddy and nginx (the
  Yulius site and the preview hosts). `yulius host setup` writes no proxy configuration and
  leaves the proxy "still manual"; `yulius instance migrate` carries the old host's Caddyfile
  and Caddy package source as they are (`instance/migrate/profile.rs`), validates and restarts
  Caddy. Nothing in Yulius sets a TLS group or a TLS version, so the proxy's defaults apply.
- **Caddy** offers X25519MLKEM768 first by default from 2.10.0 (built with Go 1.24), with
  X25519, P-256, P-384 kept; older Caddy offers none. Ubuntu 24.04's `caddy` package is 2.6.2;
  Caddy's own apt repository has the current release. A `tls { curves … }` in a Caddyfile
  overrides the default.
- **nginx** takes its groups from OpenSSL: with OpenSSL 3.5+ and no `ssl_ecdh_curve` (or
  `auto`) OpenSSL's default list puts X25519MLKEM768 first and keeps X25519, P-256, X448,
  P-384, P-521 and the FFDHE groups. With an older OpenSSL the name is unknown and `nginx -t`
  refuses a configuration that names it. Ubuntu 24.04 has OpenSSL 3.0.13, Debian 13 and
  Ubuntu 26.04 3.5.
- **SSH.** `instance/migrate/remote.rs` `Ssh::args` builds every `ssh` of a move (sign-in,
  one-time key, steps, copy). It sets no `KexAlgorithms`, so the local OpenSSH's own order
  (with root's ssh configuration unless `-F none`) applies. Measured with `ssh -Q kex` and
  `ssh -G`:

  | OpenSSH (distribution) | PQ kex known | default order |
  | --- | --- | --- |
  | 8.2 (Ubuntu 20.04) | none (only the withdrawn `sntrup4591761…@tinyssh.org`) | classical |
  | 8.9 (Ubuntu 22.04) | `sntrup761x25519-sha512@openssh.com` | after the ECDH curves |
  | 9.2 (Debian 12) | both `sntrup761x25519-sha512` names | sntrup first |
  | 9.6 (Ubuntu 24.04) | `sntrup761x25519-sha512@openssh.com` | sntrup first |
  | 10.2 (Ubuntu 26.04, this sandbox) | `mlkem768x25519-sha256` and the sntrup names | mlkem first |

  An `ssh` given a `KexAlgorithms` name it does not know refuses to run ("Bad SSH2
  KexAlgorithms"), also inside a `^list` (prepend to the default), so neither a fixed list nor a
  fixed `^list` may reach an older client. A server ignores names it does not know and picks the
  client's first common one.
- `scripts/cd/lib.sh` `ssh_vm` runs CD's `ssh` from Yulius's own sandbox image (OpenSSH 10.2,
  mlkem first by default) to the staging VM.
- `yulius doctor` checks a host without changing anything; it knew nothing of the public URL.
  Staging's CD verify (`scripts/cd/remote.sh`) runs it as the service user with the unit's
  environment, `YULIUS_PUBLIC_URL` included, and fails only on a `FAIL` line.
- In SSH the client's order decides (RFC 4253 §7.1: the first client algorithm the server also
  has). An sshd only has to offer a hybrid; its own order does not matter.

## Requirements

- **PQI-001** A move's `ssh` offers, first and in this order, those of `mlkem768x25519-sha256`,
  `sntrup761x25519-sha512` and `sntrup761x25519-sha512@openssh.com` that the local `ssh` lists
  in `ssh -Q kex`, followed by every algorithm of its effective list (`ssh -G` with the same
  configuration choice: `-F none` for a run without sign-in, root's configuration otherwise),
  none removed. The option is passed as `-o KexAlgorithms=<full list>`, never with `^`, `+` or
  `-`.
- **PQI-002** No option is added when the local `ssh` knows none of the three, when its
  effective list already starts with all it knows in that order, when root's or the system's ssh
  configuration sets `KexAlgorithms` for the host (a run that reads them: its effective list
  differs from `ssh -F none -G`'s, and is kept as it is), when the local `ssh` does not take the
  built list itself (`ssh -o KexAlgorithms=<list> -G` fails or answers another list), or when any
  of these questions fails, is slower than 10 s (then killed and reaped) or says nothing usable:
  the move then runs exactly as before. The answers are read once per connection object; a run
  without sign-in asks every question with `-F none`.
- **PQI-003** A real OpenSSH client with the PQ kex reaches a real `sshd` that has it with
  `mlkem768x25519-sha256`, and one whose `sshd` offers only classical kex with a classical one,
  with the arguments of PQI-001 (test). A client without the PQ kex gets no option (test,
  plus a recorded run of OpenSSH 8.2 and 8.9 against both servers).
- **PQI-004** `yulius doctor --public-url <url>` (env `YULIUS_PUBLIC_URL`) for an `https` URL
  asks the proxy, with a TLS 1.3 ClientHello that offers one group and no key share, whether it
  takes X25519MLKEM768 and whether it still takes X25519, and prints one `public TLS` line:
  `ok` when both, `warn` when only X25519 (with the minimum Caddy and OpenSSL versions), `warn`
  when only X25519MLKEM768 (clients without it are refused: put the classical groups back),
  `warn` when it could not ask (with why). It never fails the doctor and sends nothing secret.
  Each ask ends within 5 s in all (connection, hello and answer, however the peer spreads its
  bytes), and the second ask is not made when the first one could not ask. No line for no URL or
  an `http` URL.
- **PQI-005** `docs/operations.md` has a section "Post-quantum TLS and SSH": what to set for
  Caddy and nginx with the minimum versions, that TLS 1.2 stays as configured today, how to
  check (`yulius doctor --public-url`, `openssl s_client -groups X25519MLKEM768`, `ssh -Q kex`,
  `ssh -v`, the browser's security panel), a recommended `sshd_config` line with the warning to
  keep a session open while testing it, and how to roll each back. §4's examples stay valid on
  every proxy they were valid on.
- **PQI-006** Yulius rewrites no `sshd_config`, no Caddyfile and no nginx configuration, and
  changes no proxy, ssh or OpenSSL package; nothing is applied to a live host.

## Plan

- [x] Migration ssh prefers mlkem768x25519 and sntrup761x25519 with the defaults kept
- [x] Real OpenSSH test: a PQ server and a classical-only server both connect
- [x] Doctor reports whether the public URL offers X25519MLKEM768 and keeps X25519
- [x] Real TLS servers prove the doctor's probe (openssl, Caddy, nginx)
- [x] Operations docs: Post-quantum TLS and SSH, checks and rollback
- [x] Old OpenSSH and older Caddy continuity runs recorded in Evidence
- [x] Independent review of the exact head, findings answered
- [x] Follow-up docs: both sshd systemctl lines name the host's unit
- [x] Delta review of the follow-up, findings answered

## Acceptance criteria

- PQI-001/002: unit tests of the list builder for each row of the table above, a configuration
  that already sets `KexAlgorithms`, an unreadable `ssh -G`; `Ssh::args` carries the option
  before `--` and the existing argument tests still pass.
- PQI-003: a test starts a throwaway unprivileged `sshd` twice (default kex; classical only),
  connects with `Ssh::args` and reads the negotiated kex from `ssh -v`.
- PQI-004: unit tests of the ClientHello bytes and of reading a HelloRetryRequest, a
  ServerHello and an alert; a test against `openssl s_server` with and without
  X25519MLKEM768; recorded runs against Caddy 2.10+ and an older Caddy, and nginx on OpenSSL
  3.5.
- PQI-005/006: the docs section exists with exact commands; the diff touches no code that writes
  proxy or sshd files.

## Test plan

- `scripts/cargo nextest run -p yulius -E 'test(/migrate::tests::remote/) | test(/doctor/)'`
  and the whole `yulius` lib test binary for the touched modules.
- Manual, in Docker: OpenSSH 8.2/8.9/9.6 clients and servers against this sandbox's 10.2;
  Caddy 2.6.2 (Ubuntu 24.04 package) and the current Caddy; nginx on Debian 13 (OpenSSL 3.5),
  each checked with `openssl s_client -groups …` and `yulius doctor --public-url`.

## Decisions

- **Prepend computed from the local client, not `^list` or a fixed list.** A fixed list or a
  fixed `^list` naming `mlkem768x25519-sha256` makes OpenSSH before 9.9 refuse to start, which
  would stop a move from an older host. Reading `ssh -Q kex` and `ssh -G` offers only names the
  local `ssh` knows and only moves them to the front of what it offers anyway; asking it to take
  the built list once (`-o KexAlgorithms=<list> -G`) closes the "ssh refuses to run" class for
  builds not measured here (a FIPS-patched OpenSSH, for example). Rejected also: changing
  nothing (Ubuntu 22.04's 8.9 would keep preferring classical ECDH over a supported sntrup761).
- **A configured `KexAlgorithms` is kept as it is** (review round 1). An operator who set the
  kex for the host in root's or the system's ssh configuration may have had a reason (a
  middlebox, a policy); widening it would make a move that worked before fail where that reason
  holds. A run without sign-in reads no such configuration and gets the preference. Rejected:
  widening it anyway (the brief's continuity rule wins over a stronger kex); a switch to turn
  the preference off (one more flag to learn for a case the rule above already covers).
- **The real-binary tests skip with the reason** where `/usr/sbin/sshd`, `setpriv` (as root) or
  an OpenSSL 3.5 command line is missing, as the archive tests do without `tar`; the CI image
  (Ubuntu 26.04) has all three, so CI runs them.
- **The doctor's probe is a hand-built ClientHello with an empty key share.** The server's
  HelloRetryRequest names the group it would use, so no ML-KEM key is needed and no handshake
  completes. Rejected: shelling out to `openssl s_client` (Ubuntu 24.04's OpenSSL 3.0 does not
  know the group, so the check would be missing exactly where it matters); a rustls client with
  the aws-lc-rs provider (the provider is #675's change to Cargo.toml and would make this task
  wait for it; a full handshake also needs trust roots that a proxy with a private CA lacks).
- **nginx: recommend OpenSSL's default over an explicit `ssl_ecdh_curve`.** The default of
  OpenSSL 3.5 already puts X25519MLKEM768 first and keeps every classical group; an explicit
  list such as `X25519MLKEM768:X25519:prime256v1:secp384r1` would drop X448, P-521 and FFDHE
  that the default offers today. The explicit form is documented for configurations that
  already set a list, as "put X25519MLKEM768 in front of what you have".
- **No ADR.** Nothing here is a build or run choice someone would reverse in Yulius: the proxy
  and sshd settings are the operator's and are documented with their rollback; the migration's
  preference falls back by itself. The migration-wide decision is #674's ADR.
- **The doctor's ask has one deadline** (review round 1): a read timeout per read let a peer
  that trickles bytes hold the doctor, and staging's CD verify with it, for hours.
- **Staging is verified by its own CD verify**: the doctor it runs gets the unit's public URL,
  so the deployed revision prints the `public TLS` line for staging's proxy in the verify log.
- **CD's `ssh` is left as it is**: it runs from Yulius's own image with OpenSSH 10.2, whose
  default already offers `mlkem768x25519-sha256` first.

## Evidence

Run on 2026-12-04 in this sandbox (Ubuntu 26.04, OpenSSH 10.2p1, OpenSSL 3.5.5) and Docker.

- `scripts/cargo nextest run -p yulius --lib -E 'test(/migrate::tests::remote::/) | test(/doctor::/)'`:
  29 passed at the first review, 34 after round 1. Among them `a_real_openssh_agrees_on_the_hybrid_with_a_pq_host_and_on_classical_without`
  (a throwaway sshd as `nobody`: `mlkem768x25519-sha256` with its defaults,
  `curve25519-sha256` with `KexAlgorithms curve25519-sha256,ecdh-sha2-nistp256`, both with the
  local `ssh`'s own list and with the list made from a classical-only configuration) and
  `a_real_server_is_told_apart_by_the_groups_it_takes` (`openssl s_server -groups`
  `X25519MLKEM768:X25519:P-256:P-384` ok, `X25519:P-256:P-384` warn classical, `X25519MLKEM768`
  warn "refused X25519").
- Hand mutation: `kex_preference` returning the list without the hybrids fails
  `a_move_offers_…` and `a_real_openssh_agrees_…`.
- **Review round 1** (on 81a41035e: 2 major, 3 minor, 3 nits, all own code; all fixed):
  - A stub `ssh` now drives the production path (`Ssh::kex`): the exact questions asked (all
    with `-F none` without sign-in), asked once over several calls, no option when it fails,
    refuses or answers another list, when root's configuration sets the kex, and a hanging
    `ssh` killed and reaped within an injected 300 ms. Hand mutants caught: `kex()` always
    none; no reset in `without_sign_in`; the configured-kex check removed; the list check
    removed (caught once the stub's `other-list` mode was added).
  - The doctor: a trickling peer (header, then a byte every 100 ms) is given up on within the
    0.5 s injected deadline; a silent proxy is connected to once. Hand mutants caught: a
    per-read timeout (the trickle test hangs until killed) and a second ask after a failed one.
  - The docs' sshd recipe, extracted verbatim from `docs/operations.md` and run in Ubuntu
    20.04, 22.04, 24.04 and Debian 12: written only when `sshd -T` answered and a hybrid is
    known (with `/run/sshd` removed, so `sshd -T` fails: no drop-in); no algorithm lost; the
    rollback gives back the list from before.
- **Review round 2** approved 5ccf0b5fc (3 minors, 5 nits, all own code). Fixed after it, in
  documents and tests (no product lines but a `#[cfg(test)]` on `with_kex` and the timeout
  wording): the inventory names functions instead of line numbers and lists the move's
  classical-kex report as open (gap 7); the older migration tests no longer ask the machine's
  real `ssh`; a silent peer reads "no answer in time"; the docs say "offers sntrup761 by default
  from 8.9" and that a failed reload removes the drop-in too. Left: name resolution outside the
  doctor's 5 s deadline and one address able to use the whole deadline (warn-only; the line still
  says why).
- `scripts/dev quick` and `scripts/dev docs`: exit 0. `scripts/cargo clippy -p yulius --lib --tests`:
  no warnings.
- **SSH continuity matrix** (real clients in Docker with `--network host`, each with exactly the
  option PQI-001 gives it, the one-time-key arguments of a move, signing in as root and running a
  command; servers: Ubuntu 20.04's sshd 8.2p1 without any hybrid, Debian 13's sshd 10.0p2):

  | client | option added | to sshd 8.2 | to sshd 10.0 |
  | --- | --- | --- | --- |
  | 8.2p1 (Ubuntu 20.04) | none | curve25519-sha256, signed in | curve25519-sha256, signed in |
  | 8.9p1 (Ubuntu 22.04) | `sntrup761x25519-sha512@openssh.com,` + its defaults | curve25519-sha256, signed in | sntrup761x25519-sha512@openssh.com, signed in |
  | 9.6p1 (Ubuntu 24.04) | none (already first) | curve25519-sha256, signed in | sntrup761x25519-sha512@openssh.com, signed in |
  | 10.2p1 (this sandbox) | none (already first) | curve25519-sha256, signed in | mlkem768x25519-sha256, signed in |

  The 8.9 list is the unit test's expectation for the same real `ssh -Q kex` and `ssh -G`.
- **sshd recipe** of the docs, run as written in Ubuntu 22.04 (8.9p1) and Debian 12 (9.2p1):
  `sshd -t` ok; the effective list gains the hybrids in front and loses nothing; a 10.2 client
  and a classical-only client (`-o KexAlgorithms=curve25519-sha256`) both sign in; the rollback
  (`rm` of the drop-in, `sshd -t`) gives back the list from before, byte for byte.
- **Proxies**, checked with the built `yulius doctor --public-url` and `openssl s_client`:
  - Caddy 2.11.9, default: `ok … takes X25519MLKEM768 … and X25519`; `Negotiated TLS1.3 group:
    X25519MLKEM768`; TLS 1.2 still served. Same Caddy with
    `curves x25519 secp256r1 secp384r1`: `warn … classical key exchange only`.
  - Ubuntu 24.04: Caddy 2.6.2 and nginx on OpenSSL 3.0.13: `warn … classical key exchange only`.
    There `nginx -t` refuses `ssl_ecdh_curve X25519MLKEM768:…` ("group 'X25519MLKEM768' cannot
    be set"), also with a `?` prefix: hence the docs' "OpenSSL 3.5+ only".
  - Debian 13, nginx on OpenSSL 3.5.10: without `ssl_ecdh_curve` and with the documented
    explicit list, both `ok`, `Negotiated TLS1.3 group: X25519MLKEM768`, TLS 1.2 still served.
  - An old classical client against the hybrid Caddy: Ubuntu 20.04's curl 7.68.0 on OpenSSL
    1.1.1f: TLS 1.3 200, `--tls-max 1.2` 200.
- Not tested here: a real browser's security panel (the docs name what it shows), GitHub's
  webhook sender (classical TLS, served by the X25519 and TLS 1.2 kept above), Caddy installed
  from Caddy's apt repository on a real host, and an sshd without the `Include` line.
- Vidoc security scan: disabled for this project (`yulius security-scan` prints "Security scan
  disabled"); not run, not passed.
- Follow-up after PR #1879 merged (dev 58fb8c3): the staging request for 58fb8c3 failed its
  full gate on infra (run 93c49ad6, e2e `ERR_INSUFFICIENT_RESOURCES`); rerun c9aa5f6f of the
  same revision passed every job, but a task's `gate_failed` request is final and the schedule
  does not ask for a revision already tried (filed as #1883). Review round 3's leftover nit, the
  rollback line also naming the `ssh` unit, ships as a docs follow-up whose revision reaches
  staging with a new request.
