# 0485. The post-quantum migration is hybrid-first and additive

## Status

Accepted (task #674, 2026-12-04). The owner asked for a full migration to post-quantum cryptography
on 2026-12-04. The inventory it rests on is [cryptography.md](../cryptography.md).

## Context

On 2026-11-30 Anthropic published a quantum quasi-polynomial algorithm for some Module-LWE
problems. The Cryptography Incident Review Group judged it not a practical threat to ML-KEM or
ML-DSA at standard parameters, but expects the attack to improve. On 2026-12-02 the NSA advisory
PP-26-4956 and a joint ONCD/NSA/CISA statement reported undisclosed discoveries that "impact the
security of some cryptographic systems currently in use". Some read them as distrusting P-256,
X25519 and Ed25519. On 2026-12-02 and 03, large vendors urged moving to the NIST PQC standards as
soon as possible.

So both halves are in doubt: classical public-key cryptography (RSA, ECC) against a quantum
computer, and the young lattice schemes against cryptanalysis. Yulius's public-key cryptography
(inventory) is almost all key exchange in TLS and SSH, plus a few signatures: the egress CA, SSH
keys and the GitHub App JWT. Several parts are dictated by others: GitHub, the host's OpenSSH and
reverse proxy, the distribution's TLS libraries, the harness CLIs. Yulius runs on instances that
people and agents must keep reaching: a lock-out is worse than a delay.

## Decision

1. **Hybrid first.** Every place that can combine a classical scheme with a NIST PQC scheme does.
   The connection or signature then holds while either half holds: TLS `X25519MLKEM768`, SSH
   `mlkem768x25519-sha256` (`sntrup761x25519-sha512@openssh.com` where ML-KEM is missing; an
   algorithm list is built from what the local binary knows, since an unknown name stops `ssh`),
   signatures classical plus ML-DSA. No place switches to a PQC scheme alone.
2. **The highest level each place supports.** Where only a classical scheme is possible, prefer
   P-384 to P-256.
3. **Additive only.** PQC is added beside the classical scheme. No classical algorithm, curve, key
   or certificate is removed or disabled in this migration, so a peer that knows only classical
   cryptography still connects. Removal is a later, separate decision of the owner.
4. **Continuity.** No change may lock a person or Yulius out of an instance. Sign-in (GitHub
   OAuth, the superadmin's password and TOTP) is not touched. A change to any of these proves with a
   test that both an old and a new peer still work:
   - TLS to an instance and SSH to its host;
   - the update path (install the new release from the current one, and roll back);
   - instance migration between hosts;
   - agents' egress through the vault proxy;
   - Git and GitHub access.
5. **Rotations overlap.** A new key or CA is trusted beside the old one until every consumer has
   the new one; nothing is rotated in place.
6. **Nothing on production by hand.** Changes ship through the normal delivery: pull request,
   review, merge into `dev`, staging verified with its deploy and rollback drill. Nobody changes a
   live host by hand, and promotion to `main` stays the owner's.
7. **When in doubt, stop that step.** A step that cannot keep these rules is not done: it is
   recorded as not done with the reason, or the owner is asked, and the rest goes on.
8. **Builds keep shipping.** A dependency change (a crypto provider) still builds every target
   the repository builds (Linux, the macOS cross build of `scripts/zig_macos.py`) and keeps the
   update helper working.
9. **Crypto-agility.** One place per kind of cryptography, so a scheme can be swapped in one
   change: one function chooses the TLS provider and its groups, one the SSH algorithm lists.
10. **Symmetric cryptography is out of scope.** XChaCha20-Poly1305, AES-256, SHA-256, HMAC, HKDF
    and Argon2id with 256-bit keys stay as they are.
11. **Order of work.** Highest harvest-now-decrypt-later exposure first, signatures last:
    1. the inventory and this decision;
    2. outbound TLS: rustls with a provider that offers `X25519MLKEM768` first, classical groups
       kept (protects agent secrets, tokens and subscription credentials);
    3. inbound TLS and SSH: the reverse proxy guidance, host setup, and the migration's SSH (which
       carries `master.key`);
    4. keys Yulius makes: a P-384 egress CA beside the P-256 one; the one-time SSH keys stay
       Ed25519 (item 12), and that task checks them for anything else it finds;
    5. the [gaps](../cryptography.md#gaps): the update path's authenticity, the check that reports
       what is hybrid, and the rest.
12. **What stays classical because a third party dictates it**, re-checked each quarter:
    - the GitHub App JWT (RS256);
    - GitHub's HTTPS endpoints (API, Git, OAuth);
    - WebPKI certificates of the instance and of every server (no public CA issues ML-DSA);
    - SSH host and user keys (OpenSSH has no PQC signature);
    - the distribution's package signatures (OpenPGP RSA-4096);
    - npm's registry, the Docker layer CDN and Let's Encrypt's ACME endpoint;
    - the TLS of the host's Git (GnuTLS without a hybrid group) and of rustup.

## Alternatives

- **Replace classical schemes with PQC alone.** Rejected: it would refuse every classical-only
  peer (GitHub's HTTPS, older SSH and TLS clients, people's laptops) and lock people out. It would
  also rest everything on lattice schemes that the 2026-11-30 result puts under new study.
- **Wait until vendors and standards settle.** Rejected: traffic recorded today (agent secrets,
  the migration's `master.key`) stays exposed to later decryption, and the NSA advises acting now.
- **Let each component choose its own scheme.** Rejected: the nine places that pick a TLS
  provider today would drift, and a scheme found weak could not be swapped in one change.

## Consequences

- A connection is only as hybrid as both ends: until GitHub moves, GitHub traffic stays classical
  whatever Yulius offers. The inventory records each such case and how to re-probe it.
- Classical algorithms remain enabled everywhere, so a downgrade by an active attacker who can
  break them is still possible. This migration accepts that risk for continuity until the owner
  decides on removal.
- The outbound TLS change adds a C-compiled crypto dependency (`aws-lc-rs`, as rustls offers
  ML-KEM only there) unless a pure-Rust provider is chosen; its task proves the release and macOS
  builds.
- Every change that adds, removes or replaces a key, certificate, TLS or SSH configuration or
  crypto dependency updates [cryptography.md](../cryptography.md) in the same pull request.
