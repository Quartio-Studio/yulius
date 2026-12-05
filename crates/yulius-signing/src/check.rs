//! The verdict on one release: does its tag carry both halves of a pinned key's signature over
//! exactly this commit, tree and content?

use crate::RELEASE_REPOSITORY;
use crate::keys::PublicKey;
use crate::manifest::SignedRelease;

/// The verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Both halves verify under a pinned key, over this commit, tree and content.
    Verified,
    /// No signature tag, or one without both halves (not hybrid-signed).
    Unsigned,
    /// A signature that is wrong: a half does not verify, another commit, tree, content or
    /// repository, an unknown key, or a malformed tag.
    Invalid,
    /// The check could not run (the signatures could not be fetched or read).
    Unchecked,
}

impl State {
    /// Stable name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Unsigned => "unsigned",
            Self::Invalid => "invalid",
            Self::Unchecked => "unchecked",
        }
    }
}

/// One half of the signature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Half {
    /// It verifies.
    Valid,
    /// It is not there.
    Missing,
    /// It is there and does not verify (or its key is not trusted).
    Invalid,
}

impl Half {
    /// Stable name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::Missing => "missing",
            Self::Invalid => "invalid",
        }
    }
}

/// What the check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// The verdict.
    pub state: State,
    /// The Ed25519 half.
    pub ed25519: Half,
    /// The ML-DSA-65 half.
    pub ml_dsa_65: Half,
    /// The key the tag names, when it could be read.
    pub key: Option<String>,
    /// One sentence for people.
    pub reason: String,
}

/// What the signature must be about.
#[derive(Debug, Clone, Copy)]
pub struct Expected<'a> {
    /// The commit to install.
    pub commit: &'a str,
    /// Its tree.
    pub tree: &'a str,
    /// Its content digest.
    pub content_sha256: &'a str,
}

/// The verdict when the check could not run.
#[must_use]
pub fn unchecked(reason: impl Into<String>) -> Verdict {
    Verdict {
        state: State::Unchecked,
        ed25519: Half::Missing,
        ml_dsa_65: Half::Missing,
        key: None,
        reason: reason.into(),
    }
}

/// The verdict on a signature ref that is no readable tag of the commit.
#[must_use]
pub fn malformed(why: &str) -> Verdict {
    verdict(
        State::Invalid,
        (Half::Missing, Half::Missing),
        None,
        format!("The signature tag is malformed: {why}."),
    )
}

fn verdict(state: State, halves: (Half, Half), key: Option<String>, reason: String) -> Verdict {
    Verdict {
        state,
        ed25519: halves.0,
        ml_dsa_65: halves.1,
        key,
        reason,
    }
}

/// Checks the tag message `message` (`None`: no tag) against `expected` with the `trusted` keys.
#[must_use]
pub fn check(message: Option<&str>, expected: &Expected<'_>, trusted: &[PublicKey]) -> Verdict {
    let missing = (Half::Missing, Half::Missing);
    let Some(message) = message else {
        return verdict(
            State::Unsigned,
            missing,
            None,
            format!(
                "Not signed: there is no tag {}.",
                crate::tag_name(expected.commit)
            ),
        );
    };
    let release = match SignedRelease::parse(message) {
        Ok(release) => release,
        Err(why) => {
            return verdict(
                State::Invalid,
                missing,
                None,
                format!("The signature tag is malformed: {why}."),
            );
        }
    };
    let manifest = &release.manifest;
    let key_id = Some(manifest.key.clone());
    let Some(key) = trusted.iter().find(|k| k.id() == manifest.key) else {
        let present = |half: &Option<Vec<u8>>| {
            if half.is_some() {
                Half::Invalid
            } else {
                Half::Missing
            }
        };
        return verdict(
            State::Invalid,
            (present(&release.ed25519), present(&release.ml_dsa_65)),
            key_id,
            format!(
                "Signed with key {}, which this release does not trust.",
                manifest.key
            ),
        );
    };
    let signed = manifest.signed_bytes();
    let half = |sig: &Option<Vec<u8>>, verify: &dyn Fn(&[u8], &[u8]) -> bool| match sig {
        None => Half::Missing,
        Some(sig) if verify(&signed, sig) => Half::Valid,
        Some(_) => Half::Invalid,
    };
    let halves = (
        half(&release.ed25519, &|m, s| key.verify_ed25519(m, s)),
        half(&release.ml_dsa_65, &|m, s| key.verify_ml_dsa_65(m, s)),
    );
    let mismatch = if manifest.repository != RELEASE_REPOSITORY {
        Some("The signature names another repository.")
    } else if manifest.commit != expected.commit {
        Some("The signature is of another commit.")
    } else if manifest.tree != expected.tree {
        Some("The signature is of another tree.")
    } else if manifest.content_sha256 != expected.content_sha256 {
        Some("The content differs from what was signed.")
    } else {
        None
    };
    if let Some(why) = mismatch {
        return verdict(State::Invalid, halves, key_id, why.to_owned());
    }
    let (state, reason) = match halves {
        (Half::Valid, Half::Valid) => (
            State::Verified,
            format!(
                "Signed with key {}: Ed25519 and ML-DSA-65 both verify.",
                manifest.key
            ),
        ),
        (Half::Invalid, Half::Invalid) => (
            State::Invalid,
            "Neither half of the signature verifies.".to_owned(),
        ),
        (Half::Invalid, _) => (
            State::Invalid,
            "The Ed25519 half of the signature does not verify.".to_owned(),
        ),
        (_, Half::Invalid) => (
            State::Invalid,
            "The ML-DSA-65 half of the signature does not verify.".to_owned(),
        ),
        (Half::Valid, Half::Missing) => (
            State::Unsigned,
            "Not hybrid-signed: the ML-DSA-65 half is missing.".to_owned(),
        ),
        (Half::Missing, Half::Valid) => (
            State::Unsigned,
            "Not hybrid-signed: the Ed25519 half is missing.".to_owned(),
        ),
        (Half::Missing, Half::Missing) => (
            State::Unsigned,
            "Not signed: the tag carries no signature.".to_owned(),
        ),
    };
    verdict(state, halves, key_id, reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::SigningKey;
    use crate::manifest::Manifest;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct Fixture {
        key: SigningKey,
        commit: String,
        tree: String,
        content: String,
    }

    impl Fixture {
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            Ok(Self {
                key: SigningKey::generate()?.0,
                commit: "1".repeat(40),
                tree: "2".repeat(40),
                content: "3".repeat(64),
            })
        }

        fn manifest(&self) -> Manifest {
            Manifest {
                repository: RELEASE_REPOSITORY.into(),
                commit: self.commit.clone(),
                tree: self.tree.clone(),
                content_sha256: self.content.clone(),
                key: self.key.public().id().into(),
            }
        }

        fn signed(&self, manifest: Manifest) -> Result<SignedRelease, Box<dyn std::error::Error>> {
            let sig = self.key.sign(&manifest.signed_bytes())?;
            Ok(SignedRelease::new(manifest, sig))
        }

        fn expected(&self) -> Expected<'_> {
            Expected {
                commit: &self.commit,
                tree: &self.tree,
                content_sha256: &self.content,
            }
        }

        fn check(&self, release: &SignedRelease) -> Verdict {
            check(
                Some(&release.to_message()),
                &self.expected(),
                std::slice::from_ref(self.key.public()),
            )
        }
    }

    #[test]
    fn states_and_halves_have_stable_names() {
        let names: Vec<&str> = [
            State::Verified,
            State::Unsigned,
            State::Invalid,
            State::Unchecked,
        ]
        .iter()
        .map(|s| s.as_str())
        .collect();
        assert_eq!(names, ["verified", "unsigned", "invalid", "unchecked"]);
        let halves: Vec<&str> = [Half::Valid, Half::Missing, Half::Invalid]
            .iter()
            .map(|h| h.as_str())
            .collect();
        assert_eq!(halves, ["valid", "missing", "invalid"]);
    }

    #[test]
    fn both_halves_under_a_trusted_key_verify() -> TestResult {
        let f = Fixture::new()?;
        let v = f.check(&f.signed(f.manifest())?);
        assert_eq!(v.state, State::Verified, "{}", v.reason);
        assert_eq!((v.ed25519, v.ml_dsa_65), (Half::Valid, Half::Valid));
        assert_eq!(v.key.as_deref(), Some(f.key.public().id()));
        Ok(())
    }

    #[test]
    fn a_missing_ml_dsa_half_is_unsigned_and_a_forged_one_invalid() -> TestResult {
        let f = Fixture::new()?;
        let good = f.signed(f.manifest())?;
        let missing = SignedRelease {
            ml_dsa_65: None,
            ..good.clone()
        };
        let v = f.check(&missing);
        assert_eq!(v.state, State::Unsigned);
        assert_eq!((v.ed25519, v.ml_dsa_65), (Half::Valid, Half::Missing));
        assert!(
            v.reason.contains("ML-DSA-65 half is missing"),
            "{}",
            v.reason
        );
        let mut forged = good.clone();
        if let Some(sig) = forged.ml_dsa_65.as_mut() {
            sig[5] ^= 0x40;
        }
        let v = f.check(&forged);
        assert_eq!(v.state, State::Invalid);
        assert_eq!((v.ed25519, v.ml_dsa_65), (Half::Valid, Half::Invalid));
        assert!(v.reason.contains("ML-DSA-65 half"), "{}", v.reason);
        // Another key's ML-DSA half beside a valid Ed25519 one.
        let other = SigningKey::generate()?.0;
        let swapped = SignedRelease {
            ml_dsa_65: Some(other.sign(&f.manifest().signed_bytes())?.ml_dsa_65),
            ..good
        };
        assert_eq!(f.check(&swapped).ml_dsa_65, Half::Invalid);
        Ok(())
    }

    #[test]
    fn a_missing_or_forged_ed25519_half_counts_too() -> TestResult {
        let f = Fixture::new()?;
        let good = f.signed(f.manifest())?;
        let v = f.check(&SignedRelease {
            ed25519: None,
            ..good.clone()
        });
        assert_eq!((v.state, v.ed25519), (State::Unsigned, Half::Missing));
        let mut forged = good;
        if let Some(sig) = forged.ed25519.as_mut() {
            sig[0] ^= 1;
        }
        let v = f.check(&forged);
        assert_eq!(
            (v.state, v.ed25519, v.ml_dsa_65),
            (State::Invalid, Half::Invalid, Half::Valid)
        );
        Ok(())
    }

    #[test]
    fn another_commit_tree_content_repository_or_key_is_invalid() -> TestResult {
        let f = Fixture::new()?;
        let base = f.manifest();
        for (manifest, why) in [
            (
                Manifest {
                    commit: "4".repeat(40),
                    ..base.clone()
                },
                "another commit",
            ),
            (
                Manifest {
                    tree: "4".repeat(40),
                    ..base.clone()
                },
                "another tree",
            ),
            (
                Manifest {
                    content_sha256: "4".repeat(64),
                    ..base.clone()
                },
                "content differs",
            ),
            (
                Manifest {
                    repository: "someone/else".into(),
                    ..base.clone()
                },
                "another repository",
            ),
        ] {
            // Validly signed, but about something else.
            let v = f.check(&f.signed(manifest)?);
            assert_eq!(v.state, State::Invalid, "{why}");
            assert!(v.reason.contains(why), "{}", v.reason);
        }
        let stranger = Fixture {
            key: SigningKey::generate()?.0,
            ..Fixture::new()?
        };
        let by_stranger = stranger.signed(Manifest {
            key: stranger.key.public().id().into(),
            ..base
        })?;
        let v = f.check(&by_stranger);
        assert_eq!(v.state, State::Invalid);
        assert!(v.reason.contains("does not trust"), "{}", v.reason);
        assert_eq!((v.ed25519, v.ml_dsa_65), (Half::Invalid, Half::Invalid));
        Ok(())
    }

    #[test]
    fn a_relabelled_manifest_does_not_verify() -> TestResult {
        // A signature over one commit moved onto a manifest naming the expected one.
        let f = Fixture::new()?;
        let other = f.signed(Manifest {
            commit: "4".repeat(40),
            ..f.manifest()
        })?;
        let moved = SignedRelease {
            manifest: f.manifest(),
            ..other
        };
        let v = f.check(&moved);
        assert_eq!(
            (v.state, v.ed25519, v.ml_dsa_65),
            (State::Invalid, Half::Invalid, Half::Invalid)
        );
        Ok(())
    }

    #[test]
    fn no_tag_is_unsigned_and_a_malformed_one_invalid() -> TestResult {
        let f = Fixture::new()?;
        let keys = [f.key.public().clone()];
        let v = check(None, &f.expected(), &keys);
        assert_eq!(v.state, State::Unsigned);
        assert!(
            v.reason.contains(&crate::tag_name(&f.commit)),
            "{}",
            v.reason
        );
        let v = check(Some("hello"), &f.expected(), &keys);
        assert_eq!(v.state, State::Invalid);
        let v = check(
            Some(&f.signed(f.manifest())?.to_message()),
            &f.expected(),
            &[],
        );
        assert_eq!(v.state, State::Invalid);
        Ok(())
    }
}
