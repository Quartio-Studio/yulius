//! The public keys a release of Yulius trusts, compiled into the binary (`release-keys/`).
//!
//! Each key is a file `release-keys/<id>.pub` listed below. A new key is added beside the old
//! one, and the old one leaves only once every release is signed with the new one and every
//! instance runs a release that trusts it (rotations overlap, ADR-0485, ADR-0488).

use crate::keys::PublicKey;

/// `(id, text)` of each pinned key.
const PINNED: &[(&str, &str)] = &[(
    "009674df0f8bdbe5",
    include_str!("../release-keys/009674df0f8bdbe5.pub"),
)];

/// The pinned keys. A key that does not parse is left out (the tests forbid one).
#[must_use]
pub fn keys() -> Vec<PublicKey> {
    PINNED
        .iter()
        .filter_map(|(id, text)| PublicKey::parse(text).ok().filter(|k| k.id() == *id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pinned_key_parses_under_its_id() {
        for (id, text) in PINNED {
            let key = PublicKey::parse(text);
            assert_eq!(key.as_ref().map(PublicKey::id).ok(), Some(*id), "{id}");
        }
        assert_eq!(keys().len(), PINNED.len());
        assert!(!keys().is_empty(), "a release trusts at least one key");
    }
}
