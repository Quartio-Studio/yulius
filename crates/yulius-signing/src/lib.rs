//! The one place Yulius signs and checks its releases (SPEC-700, ADR-0488).
//!
//! A release is a commit of `main` of Quartio-Studio/yulius; every instance builds it from source.
//! Production CD signs each promoted commit with a hybrid key: **Ed25519 and ML-DSA-65** (FIPS
//! 204), both from aws-lc-rs, the library `yulius-tls` already builds for TLS. The signature
//! holds while either half holds, and counts only when both verify under one key.
//!
//! - [`keys`]: the signing key (one line, two seeds) and the public key (a text file), with its id.
//! - [`manifest`]: what is signed (repository, commit, tree, a SHA-256 digest of the tree's
//!   content, key id) and the annotated tag `yulius-signature/<commit>` that carries it.
//! - [`digest`]: the content digest, over each entry's mode, path and SHA-256 of its content.
//! - [`git`]: reading a commit's tree, digest and signature tag from a Git repository.
//! - [`check`]: the verdict (verified, unsigned, invalid, unchecked) and each half's state.
//! - [`pinned`]: the public keys a release trusts, compiled in.
//!
//! Swapping a scheme (ML-DSA-87, SLH-DSA) is a change here and a new pinned key.

pub mod check;
pub mod digest;
pub mod git;
pub mod keys;
pub mod manifest;
pub mod pinned;

/// The repository whose commits are released (the manifest names it).
pub const RELEASE_REPOSITORY: &str = "Quartio-Studio/yulius";

/// The tag prefix: `yulius-signature/<commit>` carries the signature of `<commit>`.
pub const TAG_PREFIX: &str = "yulius-signature/";

/// Whether an update refuses a commit without a verified signature when its unit says nothing
/// (`YULIUS_UPDATE_REQUIRE_SIGNATURE`). Off: turning it on is the owner's decision (ADR-0488).
pub const REQUIRE_BY_DEFAULT: bool = false;

/// The signature tag of `commit`.
#[must_use]
pub fn tag_name(commit: &str) -> String {
    format!("{TAG_PREFIX}{commit}")
}

/// Whether `text` is a full commit id: 40 lowercase hex digits.
#[must_use]
pub fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_commit_id_is_40_lowercase_hex_digits() {
        assert!(super::is_commit(&"0a".repeat(20)));
        for bad in [
            "0a".repeat(19),
            "0A".repeat(20),
            "g".repeat(40),
            "0a".repeat(21),
        ] {
            assert!(!super::is_commit(&bad), "{bad}");
        }
        assert_eq!(super::tag_name("abc"), "yulius-signature/abc");
    }
}
