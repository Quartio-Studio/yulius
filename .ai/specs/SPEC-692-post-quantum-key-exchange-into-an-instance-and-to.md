---
yulius-task: 4c0dffd9-de5d-437f-b2b4-be841dfb7ef0
status: in-progress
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
  KexAlgorithms"), and `^list` (prepend to the default) needs OpenSSH 8.7: neither may reach an
  older client. A server ignores names it does not know and picks the client's first common
  one.
- `scripts/cd/lib.sh` `ssh_vm` runs CD's `ssh` from Yulius's own sandbox image (OpenSSH 10.2,
  mlkem first by default) to the staging VM.
- `yulius doctor` checks a host without changing anything; it knows nothing of the public URL.

## Requirements

- **PQI-001** A move's `ssh` offers, first and in this order, those of `mlkem768x25519-sha256`,
  `sntrup761x25519-sha512` and `sntrup761x25519-sha512@openssh.com` that the local `ssh` lists
  in `ssh -Q kex`, followed by every algorithm of its effective list (`ssh -G` with the same
  configuration choice: `-F none` for a run without sign-in, root's configuration otherwise),
  none removed. The option is passed as `-o KexAlgorithms=<full list>`, never with `^`, `+` or
  `-`.
- **PQI-002** No option is added when the local `ssh` knows none of the three, when its
  effective list already starts with all it knows in that order, or when `ssh -Q kex` or
  `ssh -G` fails, is slower than 10 s or says nothing usable: the move then runs exactly as
  before. The lists are read once per connection object.
- **PQI-003** A real OpenSSH client with the PQ kex reaches a real `sshd` that has it with
  `mlkem768x25519-sha256`, and one whose `sshd` offers only classical kex with a classical one,
  with the arguments of PQI-001 (test). A client without the PQ kex gets no option (test,
  plus a recorded run of OpenSSH 8.2 and 8.9 against both servers).
- **PQI-004** `yulius doctor --public-url <url>` (env `YULIUS_PUBLIC_URL`) for an `https` URL
  asks the proxy, with a TLS 1.3 ClientHello that offers one group and no key share, whether it
  takes X25519MLKEM768 and whether it still takes X25519, and prints one `public TLS` line:
  `ok` when both, `warn` when only X25519 (with the minimum Caddy and OpenSSL versions), `warn`
  when only X25519MLKEM768 (clients without it are refused: put the classical groups back),
  `warn` when it could not ask (with why). It never fails the doctor, sends nothing secret, and
  each attempt is bounded (5 s connect, 5 s answer). No line for no URL or an `http` URL.
- **PQI-005** `docs/operations.md` has a section "Post-quantum TLS and SSH": what to set for
  Caddy and nginx with the minimum versions, that TLS 1.2 stays as configured today, how to
  check (`yulius doctor --public-url`, `openssl s_client -groups X25519MLKEM768`, `ssh -Q kex`,
  `ssh -v`, the browser's security panel), a recommended `sshd_config` line with the warning to
  keep a session open while testing it, and how to roll each back. §4's examples stay valid on
  every proxy they were valid on.
- **PQI-006** Yulius rewrites no `sshd_config`, no Caddyfile and no nginx configuration, and
  changes no proxy, ssh or OpenSSL package; nothing is applied to a live host.

## Plan

- [ ] Migration ssh prefers mlkem768x25519 and sntrup761x25519 with the defaults kept
- [ ] Real OpenSSH test: a PQ server and a classical-only server both connect
- [ ] Doctor reports whether the public URL offers X25519MLKEM768 and keeps X25519
- [ ] Real TLS servers prove the doctor's probe (openssl, Caddy, nginx)
- [ ] Operations docs: Post-quantum TLS and SSH, checks and rollback
- [ ] Old OpenSSH and older Caddy continuity runs recorded in Evidence
- [ ] Independent review of the exact head, findings answered
- [ ] Staging deployed and its proxy checked with the doctor's probe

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

- **Prepend computed from the local client, not `^list` or a fixed list.** `^` needs OpenSSH
  8.7 (Ubuntu 20.04 and Debian 11 have 8.2 and 8.4) and a fixed list with
  `mlkem768x25519-sha256` makes OpenSSH before 9.9 refuse to start: both would stop a move
  from an older host. Reading `ssh -Q kex` and `ssh -G` keeps root's own `KexAlgorithms`
  (whatever its syntax) and only moves PQ names to the front. Rejected also: changing nothing
  (Ubuntu 22.04's 8.9 would keep preferring classical ECDH over a supported sntrup761).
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
- **CD's `ssh` is left as it is**: it runs from Yulius's own image with OpenSSH 10.2, whose
  default already offers `mlkem768x25519-sha256` first.
