# 0488. Releases carry a hybrid signature tag, checked by the update helper

## Status

Accepted (task #685, SPEC-700, 2026-12-05). Follows [ADR-0485](0485-post-quantum-migration-is-hybrid-first-and-additive.md)
and closes gap 1 of [cryptography.md](../cryptography.md#gaps) on the checking side.

## Context

A release is a commit of `main` of Quartio-Studio/yulius. Every instance builds it from source
([ADR-0013](0013-updates-from-main.md)): the root update helper fetches `main` over HTTPS, checks
the commit is on `main` and not older, compiles it and installs it. Its authenticity rested on
TLS to GitHub alone, which is classical (GitHub offers no hybrid group, and its WebPKI
certificate is ECDSA P-256). An attacker who can forge that certificate and sit on the path
could serve a different `main`. Git's SHA-1 object ids add a second classical weak point.

The helper that builds release N+1 is release N's binary. So whatever check this change adds,
the release that brings it is installed without it, and the check works from the release after.
The protocol between server and helper must not change: the helper parses requests strictly, and
the release before reads the helper's status.

## Decision

1. **Hybrid signature, both halves required.** Each released commit is signed with Ed25519 and
   ML-DSA-65 (FIPS 204). A signature counts only when both verify under the same pinned key. The
   new crate `yulius-signing` is the one place that signs and checks releases (ADR-0485 item 9).
2. **Library: aws-lc-rs**, the version `yulius-tls` already builds for ML-KEM (task #675, 1.18.1,
   features `aws-lc-sys` and `prebuilt-nasm`, as rustls builds it). It offers both ML-DSA-65 (from
   a 32-byte seed) and Ed25519, and adds no new dependency to the build. `ml-dsa` from RustCrypto
   was not chosen: a second, younger implementation of the same scheme, pre-1.0, unaudited.
3. **What is signed.** A text manifest (`yulius-release-signature-v1`) that names the repository,
   the commit, its tree, a SHA-256 digest of the tree's content and the key id. The content digest
   runs over each entry's mode, path and the SHA-256 of its bytes (`yulius-tree-content-v1`), so
   the binding does not rest on SHA-1 alone.
4. **How it travels.** As the annotated tag `yulius-signature/<commit>` in the same repository,
   message = manifest plus the two signatures in base64. The helper asks the remote for that one
   tag and its peeled id (`git ls-remote`, read as bounded bytes, exact names only), and only when
   it is an annotated tag of the commit fetches the tag object by the id the remote named. So no
   other object under `yulius-signature/` reaches the root-owned checkout, and a tag replaced
   between the two steps is not fetched instead; what remains is that one tag object, up to the
   host's object size limit. A failed listing or fetch is a verdict ("unchecked"), never a failed
   build; each step is bounded by 2 minutes and killed with its process group. Tags need no new
   service, no token and no API.
5. **Who signs, where.** Production CD, right after the promotion to `main`: `[cd.prod]`'s verify
   (`scripts/cd/release_signature.sh sign`) builds the signer from the promoted files, signs the new
   head, checks the tag with the keys that release pins, pushes it over SSH with the write deploy
   key `RELEASE_TAG_DEPLOY_KEY` (GitHub's host keys pinned in the repository) and reads it back from
   GitHub. It is the verify, not a deploy: a production deploy command would bring the rollback
   drill gate and a rollback command, and production still has nothing to roll back
   ([ADR-0264](0264-yulius-own-production-rolls-back-through-its-update-not-a-cd-command.md)
   stands). Best effort: signing never fails the run; whatever stops it leaves the release unsigned
   with a warning, as instances warn, so no release waits on signing. The private key is the
   production secret `RELEASE_SIGNING_KEY` (one line, two seeds), which only production CD may read
   once the owner allows it. Nothing in dev or staging, where agents run, can read it. Both secrets
   are named in a new top-level table, `[cd_optional_secrets]`: a run gets them when they are
   allowed and is told it runs without them otherwise, where a secret in `[cd.prod]`'s `secrets`
   that is not allowed would refuse the run before it promotes.
6. **What is trusted.** The public keys compiled into the binary (`crates/yulius-signing/release-keys/`,
   key `009674df0f8bdbe5`, generated in the sandbox without being printed). A new key is added
   beside the old one; the old leaves only once every release is signed with the new one and every
   instance runs a release that trusts it (ADR-0485 item 5).
7. **Verdicts.** `verified`, `unsigned` (no tag, or a half missing), `invalid` (a half that does not
   verify, a key not pinned, content that differs, a malformed tag), `unchecked` (the tag could not
   be read). The helper writes the verdict to files of its own (`signature.json` for the update
   view, `installed-signature.json` after a healthy install, for `yulius doctor`); the request and
   status files are unchanged.
8. **Additive, with a switch left off.** While `YULIUS_UPDATE_REQUIRE_SIGNATURE` is off (the
   default, `yulius_signing::REQUIRE_BY_DEFAULT`), every verdict lets the build go on, with a
   warning in the update view and in `yulius doctor`. With it on (in the root unit only), anything
   but `verified` refuses the build before cargo runs. When it may be turned on:
   [operations](../operations.md#release-signatures).

## Alternatives

- **Git's own commit signing (GPG or SSH signatures).** Rejected: OpenPGP and SSH signatures have
  no ML-DSA today, and they sign the SHA-1 commit object. The promotion's merge commit would have
  to be signed where it is made, inside the promotion itself.
- **Git notes** (`refs/notes/signatures`). Rejected: a single ref that every signing rewrites, so
  concurrent promotions race; notes are not fetched by default and are easy to lose in a mirror.
- **Release assets or commit statuses on GitHub.** Rejected: they need the API and a token on
  every instance (a public repository's Git fetch needs none), and a status is a mutable label,
  not a signature over content.
- **Signing in the server's promotion code or in staging CD.** Rejected: the key would live where
  agents work. Production CD is the one place that already acts only after a person's promotion.
- **Refusing unsigned commits at once.** Rejected (ADR-0485 item 3): the release that adds the
  check, and any instance whose signing tag failed, would be stuck with no path forward but a
  person on the host.

## Consequences

- The release that brings the check installs unchecked; the check applies from the next release.
  Instances that skip releases are fine: each build is checked by the binary that runs.
- Until production runs get the two secrets and the deploy key is on GitHub, no commit is signed
  and every instance warns "unsigned"; promotions go on meanwhile, each with a line that the
  optional secrets were left out.
- A release older than `[cd_optional_secrets]` ignores the table, so the instance's production
  runs get the secrets only once the instance runs a release that knows it.
- While the switch is off, an attacker who can serve a different `main` can also drop the tag; the
  instance then warns but installs. The switch closes that once releases are reliably signed.
- Anyone with push access (agents' tokens included) can create, delete or replace a signature
  tag; making a valid one needs the private key. While the switch is off that costs a warning;
  with it on, replacing the tag of `main`'s head blocks every opted-in instance's update until
  production CD signs again. A GitHub tag ruleset that lets only the signing deploy key write
  `yulius-signature/*` is therefore a condition for turning the switch on, and the owner's.
- Signing and checking add one Git fetch and a pass over the tree's content (a few seconds) per
  build.
