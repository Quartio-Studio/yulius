//! What a release signature signs, and the tag message that carries it.
//!
//! The signed bytes (version 1), one field per line, each line ending in `\n`:
//!
//! ```text
//! yulius-release-signature-v1
//! repository Quartio-Studio/yulius
//! commit <40 hex>
//! tree <40 hex>
//! content-sha256 <64 hex>
//! key <16 hex>
//! ```
//!
//! The first line separates these bytes from anything else the key could ever sign. The tag
//! message is those lines followed by `ed25519 <base64>` and `ml-dsa-65 <base64>`; a half may be
//! missing (then the release is not hybrid-signed), never repeated.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use crate::keys::{ED25519_SIGNATURE_LEN, HybridSignature, ML_DSA_65_SIGNATURE_LEN};

const VERSION_LINE: &str = "yulius-release-signature-v1";
/// Largest tag message read.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;

/// The signed statement about one release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// `owner/name` of the repository.
    pub repository: String,
    /// The commit (40 hex).
    pub commit: String,
    /// Its tree (40 hex).
    pub tree: String,
    /// [`crate::digest::ContentDigest`] of the tree (64 hex).
    pub content_sha256: String,
    /// The signing key's id (16 hex).
    pub key: String,
}

impl Manifest {
    /// The bytes both halves sign.
    #[must_use]
    pub fn signed_bytes(&self) -> Vec<u8> {
        format!(
            "{VERSION_LINE}\nrepository {}\ncommit {}\ntree {}\ncontent-sha256 {}\nkey {}\n",
            self.repository, self.commit, self.tree, self.content_sha256, self.key
        )
        .into_bytes()
    }
}

/// A manifest with whatever signature halves its tag carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedRelease {
    /// What was signed.
    pub manifest: Manifest,
    /// The Ed25519 half.
    pub ed25519: Option<Vec<u8>>,
    /// The ML-DSA-65 half.
    pub ml_dsa_65: Option<Vec<u8>>,
}

impl SignedRelease {
    /// A release signed with both halves.
    #[must_use]
    pub fn new(manifest: Manifest, signature: HybridSignature) -> Self {
        Self {
            manifest,
            ed25519: Some(signature.ed25519),
            ml_dsa_65: Some(signature.ml_dsa_65),
        }
    }

    /// The tag message.
    #[must_use]
    pub fn to_message(&self) -> String {
        let mut text = String::from_utf8_lossy(&self.manifest.signed_bytes()).into_owned();
        if let Some(sig) = &self.ed25519 {
            text.push_str(&format!("ed25519 {}\n", STANDARD.encode(sig)));
        }
        if let Some(sig) = &self.ml_dsa_65 {
            text.push_str(&format!("ml-dsa-65 {}\n", STANDARD.encode(sig)));
        }
        text
    }

    /// Reads a tag message (trailing blank lines ignored).
    ///
    /// # Errors
    /// Why it is not a release signature of this version (never echoing it).
    pub fn parse(message: &str) -> Result<Self, String> {
        if message.len() > MAX_MESSAGE_BYTES {
            return Err("the signature is too large".into());
        }
        let mut lines = message.trim_end_matches(['\n', '\r', ' ']).split('\n');
        if lines.next() != Some(VERSION_LINE) {
            return Err("it is not a release signature of version 1".into());
        }
        let mut field = |name: &str, valid: &dyn Fn(&str) -> bool| -> Result<String, String> {
            let value = lines
                .next()
                .and_then(|line| line.strip_prefix(name))
                .and_then(|rest| rest.strip_prefix(' '))
                .ok_or_else(|| format!("its {name} line is missing"))?;
            if valid(value) {
                Ok(value.to_owned())
            } else {
                Err(format!("its {name} is malformed"))
            }
        };
        let hex_of = |len: usize| {
            move |v: &str| {
                v.len() == len && v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            }
        };
        let repository = field("repository", &|v: &str| {
            v.split_once('/').is_some_and(|(owner, name)| {
                !owner.is_empty()
                    && !name.is_empty()
                    && v.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/')
                    })
            })
        })?;
        let commit = field("commit", &hex_of(40))?;
        let tree = field("tree", &hex_of(40))?;
        let content_sha256 = field("content-sha256", &hex_of(64))?;
        let key = field("key", &hex_of(16))?;
        let mut ed25519 = None;
        let mut ml_dsa_65 = None;
        for line in lines {
            let (name, value) = line
                .split_once(' ')
                .ok_or_else(|| "it has a line that is no signature".to_owned())?;
            let (slot, len) = match name {
                "ed25519" => (&mut ed25519, ED25519_SIGNATURE_LEN),
                "ml-dsa-65" => (&mut ml_dsa_65, ML_DSA_65_SIGNATURE_LEN),
                _ => return Err("it has a line that is no signature".into()),
            };
            if slot.is_some() {
                return Err(format!("its {name} signature is given twice"));
            }
            let bytes = STANDARD
                .decode(value)
                .map_err(|_| format!("its {name} signature is not base64"))?;
            if bytes.len() != len {
                return Err(format!("its {name} signature has the wrong length"));
            }
            *slot = Some(bytes);
        }
        Ok(Self {
            manifest: Manifest {
                repository,
                commit,
                tree,
                content_sha256,
                key,
            },
            ed25519,
            ml_dsa_65,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            repository: "Quartio-Studio/yulius".into(),
            commit: "a".repeat(40),
            tree: "b".repeat(40),
            content_sha256: "c".repeat(64),
            key: "0123456789abcdef".into(),
        }
    }

    fn release() -> SignedRelease {
        SignedRelease {
            manifest: manifest(),
            ed25519: Some(vec![1; ED25519_SIGNATURE_LEN]),
            ml_dsa_65: Some(vec![2; ML_DSA_65_SIGNATURE_LEN]),
        }
    }

    #[test]
    fn the_signed_bytes_are_fixed() {
        assert_eq!(
            String::from_utf8_lossy(&manifest().signed_bytes()),
            format!(
                "yulius-release-signature-v1\nrepository Quartio-Studio/yulius\ncommit {}\ntree {}\ncontent-sha256 {}\nkey 0123456789abcdef\n",
                "a".repeat(40),
                "b".repeat(40),
                "c".repeat(64)
            )
        );
    }

    #[test]
    fn a_message_round_trips_with_either_half_missing() -> Result<(), String> {
        let full = release();
        assert_eq!(SignedRelease::parse(&full.to_message())?, full);
        assert_eq!(
            SignedRelease::parse(&format!("{}\n\n", full.to_message()))?,
            full
        );
        let classical = SignedRelease {
            ml_dsa_65: None,
            ..full.clone()
        };
        assert_eq!(SignedRelease::parse(&classical.to_message())?, classical);
        let none = SignedRelease {
            ed25519: None,
            ml_dsa_65: None,
            ..full
        };
        assert_eq!(SignedRelease::parse(&none.to_message())?, none);
        Ok(())
    }

    #[test]
    fn a_message_of_the_largest_size_is_read() -> Result<(), String> {
        let good = release().to_message();
        let padded = format!("{good}{}", "\n".repeat(MAX_MESSAGE_BYTES - good.len()));
        assert_eq!(SignedRelease::parse(&padded)?, release());
        Ok(())
    }

    #[test]
    fn malformed_messages_are_refused() {
        let good = release().to_message();
        let ml_line = good
            .lines()
            .find(|l| l.starts_with("ml-dsa-65 "))
            .unwrap_or_default()
            .to_owned();
        let cases = [
            good.replace("signature-v1", "signature-v2"),
            good.replace("repository ", "repo "),
            good.replace("Quartio-Studio/yulius", "/yulius"),
            good.replace("Quartio-Studio/yulius", "Quartio-Studio/"),
            good.replace("Quartio-Studio/yulius", "Quartio Studio/yulius"),
            good.replace("Quartio-Studio/yulius", "Quartio-Studio"),
            good.replace(&format!("commit {}", "a".repeat(40)), "commit abc"),
            good.replace(&"b".repeat(40), &"B".repeat(40)),
            good.replace(&"c".repeat(64), &"c".repeat(63)),
            good.replace("key 0123456789abcdef", "key 0123"),
            format!("{good}{ml_line}\n"),
            format!("{good}slh-dsa AAAA\n"),
            format!("{good}free text\n"),
            good.replace("ed25519 ", "ed25519 !"),
            good.replace(&ml_line, "ml-dsa-65 AAAA"),
            format!("{good}{}", "\n".repeat(MAX_MESSAGE_BYTES + 1 - good.len())),
            String::new(),
        ];
        for bad in cases {
            assert!(SignedRelease::parse(&bad).is_err(), "{bad}");
        }
    }
}
