---
yulius-task: 8fecfef2-a7bf-4cb3-a778-ce2fc2e7d7e7
status: done
---

# SPEC-701 PQC migration 6: small gaps: rustup pin, sshd kex check, staging CD SSH, Antigravity probe

## Goal

Close four small gaps of the post-quantum migration ([cryptography.md](../../docs/cryptography.md#gaps),
ADR-0485): gap 8 (staging CD SSH names a hybrid-first key exchange), gap 7 (`yulius doctor` says
whether the host's sshd offers a hybrid kex), gap 2 (the rustup installer pinned) and gap 9
(Antigravity's TLS probed). One pull request each, delivered in that order. Additive only: no
classical algorithm is removed, and nothing may lock out a person, CD or Yulius.

## Context

- `scripts/cd/lib.sh` `ssh_vm` runs `ssh -F /dev/null …` with no `KexAlgorithms`, so the CD
  client's OpenSSH defaults apply. The CD runs in a Yulius sandbox (the host's `/usr`: OpenSSH
  10.2 today, which already prefers `mlkem768x25519-sha256`); the staging VM is Ubuntu 26.04
  (OpenSSH 10.2). A name the local `ssh` does not know stops it (`Bad SSH2 KexAlgorithms`,
  exit 255), so the list must be built from `ssh -Q kex`, as the move does
  (`instance/migrate/remote.rs`, `kex_preference`, SPEC-692).
- `STAGING_VM_SSH_KEY` is an agent secret "From the file yulius_dev_cd"; its type is not
  recorded anywhere (cryptography.md SSH table: "type not recorded").
- `scripts/test_cd.py` runs the CD scripts unchanged against a stub `ssh` and a fake VM; the
  gate discovers every `scripts/test_*.py`. Task #682 owns `crates/yulius/tests/**`, so the new
  tests live in `scripts/` and in crate-internal `#[cfg(test)]` modules.
- `yulius doctor --public-url` already reports the proxy's TLS groups (`doctor/tls_groups.rs`,
  a warning, never a failure). An SSH server sends its KEXINIT in the clear after the version
  exchange (RFC 4253 §7.1): its first name-list is the kex algorithms it accepts.
- `scripts/bootstrap.py --install-rustup` (and unattended runs: CI) downloads
  `https://sh.rustup.rs` and runs it unpinned; that script then fetches the latest
  `rustup-init` unpinned too. Versioned installers live at
  `https://static.rust-lang.org/rustup/archive/<version>/<target>/rustup-init`.
- The update build is the update helper's `cargo` (rustup's proxy), which installs the
  `rust-toolchain.toml` toolchain on first use. rustup checks every archive against the SHA-256
  in the channel manifest; the manifest itself is authenticated only by TLS. Task #685 claims
  `crates/yulius/src/update_helper.rs` and `update_helper/**`.
- The staging VM's port 22 is not reachable from this sandbox (timeout): staging proof comes
  from the CD deploy and the rollback drill after each merge.

## Requirements

- **KEX-001** The CD's `ssh` names `KexAlgorithms`: of `mlkem768x25519-sha256`,
  `sntrup761x25519-sha512`, `sntrup761x25519-sha512@openssh.com` those `ssh -Q kex` lists, in
  that order, then every algorithm of the client's defaults (`ssh -F /dev/null -G`), in their
  order, none removed.
- **KEX-002** No name the local `ssh` does not know is ever passed; when no hybrid is known or
  the defaults cannot be read, no `KexAlgorithms` is passed (today's behaviour).
- **KEX-003** A classical-only sshd still accepts the CD's connection; a hybrid sshd agrees on
  the hybrid. Both proven against a real `sshd`.
- **KEX-004** Each CD run's log names the key type of `STAGING_VM_SSH_KEY` and the key exchange
  offered; the documentation records the type.
- **DOC-001** `yulius doctor` reads the KEXINIT of the sshd on 127.0.0.1:22 and reports the
  hybrid kex it offers, a warning when it offers only classical ones, and a note when nothing
  answers. It never fails, never authenticates and sends only its version line.
- **DOC-002** The probe is bounded: one connection, a 5 s deadline, at most 35 000 bytes read.
- **RUP-001** `scripts/bootstrap.py` installs rustup from a pinned version of `rustup-init`
  whose SHA-256 for the host's target is pinned in the repository; a mismatch installs nothing
  and fails with both digests; an unknown target fails with what to do.
- **RUP-002** The toolchain archives of the update build are pinned only if that keeps the
  update path (install and rollback) safe; otherwise the reason is recorded under "Not done".
- **AGY-001** If the Antigravity CLI installs in the sandbox, the TLS group it negotiates is
  probed and recorded in cryptography.md.

## Plan

- [x] CD SSH offers the hybrid kex first, built from the local ssh's names
- [x] Real sshd proves the hybrid and the classical-only fallback for the CD
- [x] STAGING_VM_SSH_KEY type recorded and logged by each CD run
- [x] Gap 8 documented in cryptography, operations and changes
- [x] Independent review of the staging CD SSH change answered
- [x] Staging deploy and rollback drill pass with the hybrid kex list
- [x] sshd KEXINIT reader names the kex a server offers
- [x] yulius doctor reports the host sshd's hybrid kex without failing
- [x] Gap 7 documented in cryptography, operations and changes
- [x] Independent review of the sshd kex check answered
- [x] bootstrap.py installs a pinned rustup-init checked by SHA-256
- [x] Toolchain archive pin of the update build decided and recorded
- [x] Gap 2 documented in cryptography and changes
- [x] Independent review of the rustup pin answered
- [x] Antigravity CLI installed and its TLS group probed
- [x] Gap 9 recorded in cryptography
- [x] Independent review of the Antigravity record answered
- [x] Staging doctor shows the sshd kex line

## Acceptance criteria

- `scripts/test_cd.py` shows the `KexAlgorithms` option: hybrids first for a 10.x client, only
  `sntrup761x25519-sha512@openssh.com` first for an 8.9 client, none for a client without a
  hybrid, every default kept.
- A real sshd restricted to `curve25519-sha256` accepts the CD's options; one offering
  `mlkem768x25519-sha256` agrees on it (`kex: algorithm:` in `ssh -v`).
- `yulius doctor` on a host whose sshd offers a hybrid prints `ok  sshd key exchange …`; on a
  classical-only one `warn …`; with nothing on port 22 an `ok` note; the exit code is unchanged.
- `python3 scripts/bootstrap.py --install-rustup` on a clean home installs rustup from the
  pinned installer; a tampered download installs nothing.
- Staging: the CD deploy and the rollback drill of each merged revision pass.

## Test plan

- `scripts/test_cd.py` (stub `ssh -Q kex`/`-G` answers for 10.2, 8.9 and no hybrid) and a new
  `scripts/test_cd_kex.py` that starts a real unprivileged `sshd` on a port in 20100–20119 with
  a classical-only and a hybrid `KexAlgorithms` and connects with the CD's own `ssh_vm`.
- `doctor/ssh_kex.rs` unit tests: KEXINIT parsing (valid, truncated, oversized, not KEXINIT),
  verdicts, and a loopback fake server; one opt-in test against a real `sshd`.
- `scripts/test_rustup_install.py`: a local HTTP server stands in for the archive; the right
  digest installs, a wrong one does not; target mapping and host detection (Rosetta); and
  `scripts/bootstrap.py --install-rustup` itself, run without rustup on a patched glibc host.
- Each touched test binary run in full; Yulius CI on each head.

## Decisions

- **Build the CD's kex list in sh from `ssh -Q kex` and `ssh -G`**, as the move does in Rust,
  instead of a fixed list (fatal on OpenSSH below 9.9) or the `^` prefix (still fatal on an
  unknown name, and prepends only from OpenSSH 8.2). Naming it even when the defaults already
  start with the hybrids pins the order against a later default change.
- **The doctor probe reads KEXINIT itself** instead of running `ssh -v` (needs a client, a host
  key decision and authentication attempts) or `sshd -T` (needs root, reads the configuration
  rather than what the running daemon offers). It checks 127.0.0.1:22 only: the port the gap
  names; a non-default port is out of scope and reported as nothing answering.
- **Pin the rustup-init binary per target**, not `sh.rustup.rs`: that script fetches the latest
  binary itself, so pinning it pins nothing.

## Not done

- **RUP-002, the update build's toolchain archives pinned by SHA-256.** rustup verifies each
  archive against the channel manifest's SHA-256; only the manifest rests on TLS. rustup cannot
  pin a manifest digest, so a pin needs the update helper to download, check and serve the
  manifest itself (`RUSTUP_DIST_SERVER`): a change to the update path (ADR-0485 item 4, the most
  guarded) in files task #685 holds, where a wrong or stale pin would stop every later update.
  Under brief rule 6 the step stops here; cryptography.md gap 2 says when to revisit.

## Evidence

### PR 1, gap 8 (PR #1890, merged as a9baa66c1)

- `python3 -m unittest scripts.test_cd scripts.test_cd_kex`: 50 tests OK. Against a real
  OpenSSH 10.2 sshd, `curve25519-sha256` and `ecdh-sha2-nistp384,diffie-hellman-group14-sha256`
  servers still accept the CD, and hybrid servers agree on `mlkem768x25519-sha256` or on
  `sntrup761x25519-sha512@openssh.com`. Offering only the hybrids (a mutation) fails both
  classical cases with "no matching key exchange method found". The reviewer's 6 `lib.sh`
  mutations were all caught. Four parallel runs on a 12-port block passed (12/12).
- `STAGING_VM_SSH_KEY`: loaded into a private agent without printing it; `ssh-add -l` gives
  256 bits, ED25519, `SHA256:rTV57147ZCrszF9UXKCRUxO5yX+5P+4ilBFpsE6w9FI` (2026-12-05).
- Staging: deploy run `e4722603` and rollback drill `777907ed` (to 4496b2c, then forward) passed
  at 8c429ec, which contains a9baa66c1. Every connection logged `client key ED25519` and
  `key exchange: mlkem768x25519-sha256 first, then the local ssh's defaults, none removed`.
- Review: yulius-reviewer approved 198a1fe00 (3 minor, 3 nit, fixed in c5affbed1).

### PR 2, gap 7 (PR #1896, merged as 6ed9dc7cf)

- `cargo test -p yulius --lib doctor::ssh_kex`: 10 tests OK (rerun 2026-12-05 at 9b7d183b3),
  among them a real OpenSSH 10.2p1 sshd on loopback told apart by the kex it offers (hybrid,
  classical-only, hybrid-only), fake peers that send a version line and then nothing, close
  with a refusal, flood or trickle, and each malformed KEXINIT and kex name refused. The check
  never fails, only warns.
- Review: yulius-reviewer asked for changes at 2b0cb00a4 (2 major, 5 minor, 2 nit; 3 of its 3
  mutations survived: bytes sent after the version line, the size bound, the overall
  deadline), fixed in b642c7302 and 5823fb056. Round 2 approved 5823fb056 (7 of 8 mutations
  caught; 2 minor, 4 nit), fixed in 1127a0d02, which pins the read cap.

### PR 3, gap 2 (PR #1904, merged as 56a5153b4)

- `python3 -m unittest scripts.test_rustup_install scripts.test_bootstrap`: 15 tests OK, the
  review's surviving mutation (`libc_ver()[1]`) now fails 2 of them; 294 script tests OK.
- Clean home (`HOME`, `CARGO_HOME`, `RUSTUP_HOME` in /tmp): the pinned
  `x86_64-unknown-linux-gnu` rustup-init 1.29.3 downloaded, checked and run;
  `rustup 1.29.3 (edbc831ce 2026-11-02)`, no toolchain, no profile edits.
- The reviewer hashed all six pinned installers: each equals upstream's `.sha256` and the pin.

### PR 4, gap 9 (PR #1908, merged as cb204b41b)

- The pinned Antigravity CLI 1.5.12 (linux-x64 tarball, SHA-512 equal to the pin in
  `agent_cli.rs`) unpacked in `$HOME/.cache`. `openssl s_server -trace -groups
  X25519MLKEM768:SecP256r1MLKEM768:X25519:secp256r1:secp384r1` on 20111, a CONNECT proxy on 20112
  that hands every tunnel to it, then `HTTPS_PROXY=http://127.0.0.1:20112 antigravity -p hi` with a
  dummy key: three CONNECTs to play.googleapis.com:443. The ClientHello offered X25519MLKEM768,
  SecP256r1MLKEM768, SecP384r1MLKEM1024, x25519, P-256, P-384, P-521, with key shares
  X25519MLKEM768 and x25519. ServerHello: X25519MLKEM768 three times out of three. Against
  `-groups X25519:secp256r1` it got x25519. The CLI then stopped at "authentication required"
  (expected).
- Rerun after review round 1 with Yulius's API-key settings (`"modelProvider": "gemini"` in
  `.gemini/antigravity-cli/settings.json`): CONNECTs to play.googleapis.com (3) and
  generativelanguage.googleapis.com (1, the model request); all 4 ServerHellos X25519MLKEM768.
  The Google sign-in path was not observed from the CLI. Built with go1.28-20261102-RC01.
- `curl --curves X25519MLKEM768` (hybrid only) completed TLS with play.googleapis.com,
  generativelanguage.googleapis.com and cloudcode-pa.googleapis.com.
- `docs/changes.md` gets no line: the probe changes nothing a user notices (its rule).

### The whole delivery on staging (cb204b41b)

- Staging request `8327a4e9` for cb204b41b: full gate (CI run `7321b9f1`), then CD run
  `2ad61113` deployed and verified; rollback drill `35723df3` (to b84c74b, then forward to
  cb204b41b) passed. Its connection logged `client key ED25519` and
  `key exchange: mlkem768x25519-sha256 first`, and the contained doctor on the VM printed
  `ok    sshd key exchange      sshd offers mlkem768x25519-sha256, sntrup761x25519-sha512,
  sntrup761x25519-sha512@openssh.com (hybrid post-quantum) and 5 others (for older clients)`.
