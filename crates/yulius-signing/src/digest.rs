//! The content digest of a tree (version 1): SHA-256 over a label, then, for each entry of
//! `git ls-tree -r -z --full-tree <commit>` in that order, `<mode> <type> <path>` NUL and the
//! 32-byte SHA-256 of its content (a blob's bytes; a submodule's commit id in hex).
//!
//! A commit id is SHA-1; this digest makes the signature bind the content with SHA-256 too. It is
//! computed from the Git objects the helper checks out, by the same code that signs.

use aws_lc_rs::digest;

const LABEL: &[u8] = b"yulius-tree-content-v1\n";

/// Builds a content digest entry by entry.
pub struct ContentDigest {
    tree: digest::Context,
    entries: u64,
}

impl Default for ContentDigest {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentDigest {
    /// An empty digest.
    #[must_use]
    pub fn new() -> Self {
        let mut tree = digest::Context::new(&digest::SHA256);
        tree.update(LABEL);
        Self { tree, entries: 0 }
    }

    /// Adds one entry: its mode (`100644`), type (`blob`, `commit`), path (no NUL) and the SHA-256
    /// of its content ([`content_sha256`]).
    pub fn add(&mut self, mode: &[u8], kind: &[u8], path: &[u8], content_sha256: &[u8; 32]) {
        self.tree.update(mode);
        self.tree.update(b" ");
        self.tree.update(kind);
        self.tree.update(b" ");
        self.tree.update(path);
        self.tree.update(b"\0");
        self.tree.update(content_sha256);
        self.entries += 1;
    }

    /// Entries added so far.
    #[must_use]
    pub fn entries(&self) -> u64 {
        self.entries
    }

    /// The digest in lowercase hex (64 digits).
    #[must_use]
    pub fn finish(self) -> String {
        hex::encode(self.tree.finish().as_ref())
    }
}

/// A streaming SHA-256 of one entry's content.
pub struct ContentHash(digest::Context);

impl Default for ContentHash {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentHash {
    /// An empty hash.
    #[must_use]
    pub fn new() -> Self {
        Self(digest::Context::new(&digest::SHA256))
    }

    /// Adds bytes.
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    /// The 32 bytes.
    #[must_use]
    pub fn finish(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.0.finish().as_ref());
        out
    }
}

/// The SHA-256 of `bytes`.
#[must_use]
pub fn content_sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hash = ContentHash::new();
    hash.update(bytes);
    hash.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    type Entry<'a> = (&'a str, &'a str, &'a str, &'a [u8]);

    fn digest_of(entries: &[Entry<'_>]) -> String {
        let mut d = ContentDigest::new();
        for (mode, kind, path, content) in entries {
            d.add(
                mode.as_bytes(),
                kind.as_bytes(),
                path.as_bytes(),
                &content_sha256(content),
            );
        }
        d.finish()
    }

    #[test]
    fn a_fixed_tree_has_a_fixed_digest() {
        // Version 1, computed independently (Python hashlib): a change here is a new version.
        let tree = [
            ("100644", "blob", "README.md", b"hello\n".as_slice()),
            ("100755", "blob", "scripts/run", b"#!/bin/sh\n".as_slice()),
        ];
        assert_eq!(
            digest_of(&tree),
            "af9f6a8e6eddd8fac7ece5b37e0441d858a6dd79ac548678c1acd85c48491505"
        );
    }

    #[test]
    fn content_mode_path_type_and_order_each_change_it() {
        let base = [
            ("100644", "blob", "a", b"x".as_slice()),
            ("100644", "blob", "b", b"y".as_slice()),
        ];
        let reference = digest_of(&base);
        let variants: [[Entry<'_>; 2]; 5] = [
            [base[0], ("100644", "blob", "b", b"z")],
            [base[0], ("100755", "blob", "b", b"y")],
            [base[0], ("100644", "blob", "c", b"y")],
            [base[0], ("160000", "commit", "b", b"y")],
            [base[1], base[0]],
        ];
        for variant in variants {
            assert_ne!(digest_of(&variant), reference, "{variant:?}");
        }
        // Git's modes and types have no space and paths no NUL, so the entry boundaries are
        // fixed: one entry is never read as two.
        assert_ne!(
            digest_of(&[("100644", "blob", "a", b""), ("100644", "blob", "b", b"")]),
            digest_of(&[("100644", "blob", "a b", b"")])
        );
    }
}
