//! The one place Yulius chooses the cryptography of the TLS connections it makes (SPEC-691).
//!
//! Every outbound HTTPS client is a `reqwest` client, and reqwest takes rustls's process-default
//! crypto provider; [`install_client_provider`] installs [`client_crypto_provider`] as that
//! default. Servers (the egress proxy's interception) name their own provider and are not
//! changed by it.
//!
//! The provider is ring's (its cipher suites and certificate signature verification) with one
//! group added in front: the hybrid post-quantum key exchange X25519MLKEM768 of the aws-lc-rs
//! provider, which ring does not have. The classical groups stay, so a server without ML-KEM
//! still connects: rustls sends the X25519 half of the hybrid share as a separate X25519 share,
//! and a server with only P-384 or P-256 asks for that share in a HelloRetryRequest.

use std::sync::Once;

use rustls::crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs, ring};

/// The key exchange groups a Yulius client offers, most preferred first: the hybrid
/// X25519MLKEM768, then the classical X25519, P-384 and P-256 (P-384 before P-256 where only a
/// classical curve is possible).
pub const CLIENT_KX_GROUPS: &[&dyn SupportedKxGroup] = &[
    aws_lc_rs::kx_group::X25519MLKEM768,
    ring::kx_group::X25519,
    ring::kx_group::SECP384R1,
    ring::kx_group::SECP256R1,
];

/// The crypto provider of every TLS client Yulius makes: ring's, with [`CLIENT_KX_GROUPS`].
#[must_use]
pub fn client_crypto_provider() -> CryptoProvider {
    CryptoProvider {
        kx_groups: CLIENT_KX_GROUPS.to_vec(),
        ..ring::default_provider()
    }
}

static INSTALL: Once = Once::new();

/// Installs [`client_crypto_provider`] as rustls's process default, once per process; reqwest
/// clients built afterwards use it. Call it before building a client.
pub fn install_client_provider() {
    INSTALL.call_once(|| {
        // Err: a provider is already the process default. Nothing else in Yulius installs one
        // (a repository check), so that happens only in a test that installed its own on purpose.
        let _ = client_crypto_provider().install_default();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::NamedGroup;

    #[test]
    fn hybrid_group_first_then_every_classical_group() {
        let names: Vec<NamedGroup> = client_crypto_provider()
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect();
        assert_eq!(
            names,
            [
                NamedGroup::X25519MLKEM768,
                NamedGroup::X25519,
                NamedGroup::secp384r1,
                NamedGroup::secp256r1,
            ]
        );
    }

    #[test]
    fn ciphers_and_signature_checks_stay_rings() {
        let ours = client_crypto_provider();
        let ring = ring::default_provider();
        let suites =
            |p: &CryptoProvider| -> Vec<_> { p.cipher_suites.iter().map(|s| s.suite()).collect() };
        assert_eq!(suites(&ours), suites(&ring));
        assert_eq!(
            format!("{:?}", ours.signature_verification_algorithms),
            format!("{:?}", ring.signature_verification_algorithms)
        );
    }

    #[test]
    fn installs_itself_as_the_process_default() {
        install_client_provider();
        install_client_provider();
        let first = CryptoProvider::get_default()
            .and_then(|installed| installed.kx_groups.first())
            .map(|group| group.name());
        assert_eq!(first, Some(NamedGroup::X25519MLKEM768));
    }
}
