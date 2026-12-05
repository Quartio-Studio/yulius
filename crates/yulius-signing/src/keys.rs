//! The hybrid release key: an Ed25519 key and an ML-DSA-65 key used together.
//!
//! - The **signing key** is one line, `yulius-release-signing-key-v1:<ed25519 seed>:<ml-dsa-65
//!   seed>` (standard base64 of 32 bytes each), so the vault keeps it as a one-line secret and a
//!   CD run gets it in an environment variable. It is never printed.
//! - The **public key** is a text file: a header line, `ed25519 <base64>` and `ml-dsa-65
//!   <base64>` (raw encodings, 32 and 1952 bytes). Its **id** is the first 8 bytes, in hex, of
//!   SHA-256 over a label and both public keys.

use aws_lc_rs::digest;
use aws_lc_rs::rand::{SecureRandom as _, SystemRandom};
use aws_lc_rs::signature::{
    ED25519, Ed25519KeyPair, KeyPair as _, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair,
    UnparsedPublicKey,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use zeroize::Zeroizing;

/// Bytes of each seed.
pub const SEED_LEN: usize = 32;
/// Bytes of an Ed25519 public key.
pub const ED25519_PUBLIC_LEN: usize = 32;
/// Bytes of an Ed25519 signature.
pub const ED25519_SIGNATURE_LEN: usize = 64;
/// Bytes of an ML-DSA-65 public key (FIPS 204).
pub const ML_DSA_65_PUBLIC_LEN: usize = 1952;
/// Bytes of an ML-DSA-65 signature (FIPS 204).
pub const ML_DSA_65_SIGNATURE_LEN: usize = 3309;

const SIGNING_PREFIX: &str = "yulius-release-signing-key-v1";
const PUBLIC_HEADER: &str = "yulius-release-key-v1";
/// The label hashed in front of the public keys for the id.
const ID_LABEL: &[u8] = b"yulius-release-key-id-v1\n";

/// Why a key was refused (never its content).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyError(pub String);

impl std::fmt::Display for KeyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for KeyError {}

fn refused(why: &str) -> KeyError {
    KeyError(why.to_owned())
}

/// Both signatures over one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HybridSignature {
    /// Ed25519 (64 bytes).
    pub ed25519: Vec<u8>,
    /// ML-DSA-65 (3309 bytes).
    pub ml_dsa_65: Vec<u8>,
}

/// A hybrid private key.
pub struct SigningKey {
    ed25519: Ed25519KeyPair,
    ml_dsa_65: PqdsaKeyPair,
    public: PublicKey,
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SigningKey({})", self.public.id)
    }
}

impl SigningKey {
    /// A new key from the system's random source, and its one-line encoding (keep it secret).
    ///
    /// # Errors
    /// When the random source or a key construction fails.
    pub fn generate() -> Result<(Self, Zeroizing<String>), KeyError> {
        let rng = SystemRandom::new();
        let mut ed = Zeroizing::new([0u8; SEED_LEN]);
        let mut ml = Zeroizing::new([0u8; SEED_LEN]);
        rng.fill(ed.as_mut_slice())
            .and_then(|()| rng.fill(ml.as_mut_slice()))
            .map_err(|_| refused("the random source failed"))?;
        let line = Zeroizing::new(format!(
            "{SIGNING_PREFIX}:{}:{}",
            STANDARD.encode(ed.as_slice()),
            STANDARD.encode(ml.as_slice())
        ));
        Ok((Self::from_seeds(&ed, &ml)?, line))
    }

    /// Reads the one-line encoding (surrounding whitespace ignored).
    ///
    /// # Errors
    /// When it is not a signing key of this version.
    pub fn from_line(line: &str) -> Result<Self, KeyError> {
        let mut parts = line.trim().split(':');
        if parts.next() != Some(SIGNING_PREFIX) {
            return Err(refused(
                "not a Yulius release signing key (yulius-release-signing-key-v1)",
            ));
        }
        let (Some(ed), Some(ml), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(refused("the signing key needs exactly two seeds"));
        };
        let seed = |text: &str| -> Result<Zeroizing<[u8; SEED_LEN]>, KeyError> {
            let bytes = Zeroizing::new(
                STANDARD
                    .decode(text)
                    .map_err(|_| refused("a seed of the signing key is not base64"))?,
            );
            let mut out = Zeroizing::new([0u8; SEED_LEN]);
            if bytes.len() != SEED_LEN {
                return Err(refused("a seed of the signing key is not 32 bytes"));
            }
            out.copy_from_slice(&bytes);
            Ok(out)
        };
        Self::from_seeds(&*seed(ed)?, &*seed(ml)?)
    }

    fn from_seeds(ed: &[u8; SEED_LEN], ml: &[u8; SEED_LEN]) -> Result<Self, KeyError> {
        let ed25519 = Ed25519KeyPair::from_seed_unchecked(ed)
            .map_err(|_| refused("the Ed25519 seed is refused"))?;
        let ml_dsa_65 = PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, ml)
            .map_err(|_| refused("the ML-DSA-65 seed is refused"))?;
        let ed_public: [u8; ED25519_PUBLIC_LEN] = ed25519
            .public_key()
            .as_ref()
            .try_into()
            .map_err(|_| refused("the Ed25519 public key has another length"))?;
        let public = PublicKey::new(ed_public, ml_dsa_65.public_key().as_ref().to_vec())?;
        Ok(Self {
            ed25519,
            ml_dsa_65,
            public,
        })
    }

    /// Its public key.
    #[must_use]
    pub fn public(&self) -> &PublicKey {
        &self.public
    }

    /// Signs `message` with both halves.
    ///
    /// # Errors
    /// When a half fails to sign.
    pub fn sign(&self, message: &[u8]) -> Result<HybridSignature, KeyError> {
        let ed25519 = self
            .ed25519
            .try_sign(message)
            .map_err(|_| refused("Ed25519 signing failed"))?
            .as_ref()
            .to_vec();
        let mut ml_dsa_65 = vec![0u8; ML_DSA_65_SIGNATURE_LEN];
        let written = self
            .ml_dsa_65
            .sign(message, &mut ml_dsa_65)
            .map_err(|_| refused("ML-DSA-65 signing failed"))?;
        ml_dsa_65.truncate(written);
        Ok(HybridSignature { ed25519, ml_dsa_65 })
    }
}

/// A hybrid public key and its id.
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey {
    ed25519: [u8; ED25519_PUBLIC_LEN],
    ml_dsa_65: Vec<u8>,
    id: String,
}

impl std::fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PublicKey({})", self.id)
    }
}

impl PublicKey {
    fn new(ed25519: [u8; ED25519_PUBLIC_LEN], ml_dsa_65: Vec<u8>) -> Result<Self, KeyError> {
        if ml_dsa_65.len() != ML_DSA_65_PUBLIC_LEN {
            return Err(refused("the ML-DSA-65 public key is not 1952 bytes"));
        }
        let mut hash = digest::Context::new(&digest::SHA256);
        hash.update(ID_LABEL);
        hash.update(&ed25519);
        hash.update(&ml_dsa_65);
        let id = hex::encode(&hash.finish().as_ref()[..8]);
        Ok(Self {
            ed25519,
            ml_dsa_65,
            id,
        })
    }

    /// Reads the text form ([`PublicKey::to_text`]); lines starting with `#` are comments.
    ///
    /// # Errors
    /// When it is not a public key of this version.
    pub fn parse(text: &str) -> Result<Self, KeyError> {
        let mut lines = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'));
        if lines.next() != Some(PUBLIC_HEADER) {
            return Err(refused(
                "not a Yulius release public key (yulius-release-key-v1)",
            ));
        }
        let mut field = |name: &str| -> Result<Vec<u8>, KeyError> {
            let line = lines
                .next()
                .ok_or_else(|| KeyError(format!("the public key has no {name} line")))?;
            let value = line
                .strip_prefix(name)
                .and_then(|rest| rest.strip_prefix(' '))
                .ok_or_else(|| KeyError(format!("the public key's {name} line is missing")))?;
            STANDARD
                .decode(value)
                .map_err(|_| KeyError(format!("the public key's {name} is not base64")))
        };
        let ed25519: [u8; ED25519_PUBLIC_LEN] = field("ed25519")?
            .try_into()
            .map_err(|_| refused("the Ed25519 public key is not 32 bytes"))?;
        let ml_dsa_65 = field("ml-dsa-65")?;
        if lines.next().is_some() {
            return Err(refused("the public key has more lines than it should"));
        }
        Self::new(ed25519, ml_dsa_65)
    }

    /// The text form: header, `ed25519 <base64>`, `ml-dsa-65 <base64>`.
    #[must_use]
    pub fn to_text(&self) -> String {
        format!(
            "{PUBLIC_HEADER}\ned25519 {}\nml-dsa-65 {}\n",
            STANDARD.encode(self.ed25519),
            STANDARD.encode(&self.ml_dsa_65)
        )
    }

    /// Its id: 16 hex digits.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether `signature` is this key's Ed25519 signature of `message`.
    #[must_use]
    pub fn verify_ed25519(&self, message: &[u8], signature: &[u8]) -> bool {
        UnparsedPublicKey::new(&ED25519, &self.ed25519)
            .verify(message, signature)
            .is_ok()
    }

    /// Whether `signature` is this key's ML-DSA-65 signature of `message` (pure ML-DSA, empty
    /// context, FIPS 204).
    #[must_use]
    pub fn verify_ml_dsa_65(&self, message: &[u8], signature: &[u8]) -> bool {
        UnparsedPublicKey::new(&ML_DSA_65, &self.ml_dsa_65)
            .verify(message, signature)
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_generated_key_signs_and_both_halves_verify() -> TestResult {
        let (key, line) = SigningKey::generate()?;
        let again = SigningKey::from_line(&line)?;
        assert_eq!(again.public(), key.public());
        let signature = key.sign(b"message")?;
        assert_eq!(signature.ed25519.len(), ED25519_SIGNATURE_LEN);
        assert_eq!(signature.ml_dsa_65.len(), ML_DSA_65_SIGNATURE_LEN);
        let public = PublicKey::parse(&key.public().to_text())?;
        assert_eq!(public.id(), key.public().id());
        assert!(public.verify_ed25519(b"message", &signature.ed25519));
        assert!(public.verify_ml_dsa_65(b"message", &signature.ml_dsa_65));
        Ok(())
    }

    #[test]
    fn each_half_refuses_another_message_a_changed_byte_and_another_key() -> TestResult {
        let (key, _) = SigningKey::generate()?;
        let (other, _) = SigningKey::generate()?;
        let signature = key.sign(b"message")?;
        let public = key.public();
        assert!(!public.verify_ed25519(b"messagE", &signature.ed25519));
        assert!(!public.verify_ml_dsa_65(b"messagE", &signature.ml_dsa_65));
        let mut ed = signature.ed25519.clone();
        ed[10] ^= 1;
        assert!(!public.verify_ed25519(b"message", &ed));
        let mut ml = signature.ml_dsa_65.clone();
        ml[100] ^= 1;
        assert!(!public.verify_ml_dsa_65(b"message", &ml));
        assert!(
            !other
                .public()
                .verify_ed25519(b"message", &signature.ed25519)
        );
        assert!(
            !other
                .public()
                .verify_ml_dsa_65(b"message", &signature.ml_dsa_65)
        );
        // A half is no stand-in for the other.
        assert!(!public.verify_ml_dsa_65(b"message", &signature.ed25519));
        assert!(!public.verify_ed25519(b"message", &signature.ml_dsa_65));
        Ok(())
    }

    #[test]
    fn the_same_seeds_give_the_same_public_key_and_id() -> TestResult {
        let line = format!(
            "{SIGNING_PREFIX}:{}:{}",
            STANDARD.encode([7u8; 32]),
            STANDARD.encode([9u8; 32])
        );
        let a = SigningKey::from_line(&line)?;
        let b = SigningKey::from_line(&format!("  {line}\n"))?;
        assert_eq!(a.public(), b.public());
        assert_eq!(a.public().id().len(), 16);
        let swapped = format!(
            "{SIGNING_PREFIX}:{}:{}",
            STANDARD.encode([9u8; 32]),
            STANDARD.encode([7u8; 32])
        );
        assert_ne!(
            SigningKey::from_line(&swapped)?.public().id(),
            a.public().id()
        );
        Ok(())
    }

    #[test]
    fn keys_show_only_their_id() -> TestResult {
        let (key, line) = SigningKey::generate()?;
        let id = key.public().id().to_owned();
        assert_eq!(format!("{key:?}"), format!("SigningKey({id})"));
        assert_eq!(format!("{:?}", key.public()), format!("PublicKey({id})"));
        assert!(!format!("{key:?}").contains(line.as_str()));
        assert_eq!(KeyError("why".into()).to_string(), "why");
        Ok(())
    }

    #[test]
    fn malformed_keys_are_refused_without_their_content() {
        let seed = STANDARD.encode([1u8; 32]);
        for bad in [
            String::new(),
            "yulius-release-signing-key-v2:a:b".to_owned(),
            format!("{SIGNING_PREFIX}:{seed}"),
            format!("{SIGNING_PREFIX}:{seed}:{seed}:{seed}"),
            format!("{SIGNING_PREFIX}:{seed}:not-base64!"),
            format!("{SIGNING_PREFIX}:{seed}:{}", STANDARD.encode([1u8; 31])),
        ] {
            let err = SigningKey::from_line(&bad).err();
            assert!(err.is_some(), "{bad}");
            assert!(!format!("{err:?}").contains(&seed), "{err:?}");
        }
    }

    #[test]
    fn malformed_public_keys_are_refused() -> TestResult {
        let (key, _) = SigningKey::generate()?;
        let text = key.public().to_text();
        assert!(PublicKey::parse(&format!("# made 2026-12-05\n{text}")).is_ok());
        let lines: Vec<&str> = text.lines().collect();
        for bad in [
            text.replace(PUBLIC_HEADER, "yulius-release-key-v2"),
            format!("{}\n{}\n", lines[0], lines[1]),
            format!("{}\n{}\n{}\n", lines[0], lines[2], lines[1]),
            format!("{text}extra 1\n"),
            text.replace("ed25519 ", "ed25519 !"),
            format!(
                "{}\ned25519 {}\n{}\n",
                lines[0],
                STANDARD.encode([1u8; 31]),
                lines[2]
            ),
            format!(
                "{}\n{}\nml-dsa-65 {}\n",
                lines[0],
                lines[1],
                STANDARD.encode([1u8; 64])
            ),
        ] {
            assert!(PublicKey::parse(&bad).is_err(), "{bad}");
        }
        Ok(())
    }
}
