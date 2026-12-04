//! The one place Yulius chooses the cryptography of its TLS connections (SPEC-691, ADR-0486).
//!
//! Every outbound HTTPS client is a `reqwest` client, and reqwest takes rustls's process-default
//! crypto provider; [`install_client_provider`] installs [`client_crypto_provider`] as that
//! default. The egress proxy's interception server takes [`server_crypto_provider`], which is
//! ring's provider unchanged.
//!
//! The client provider is ring's (cipher suites, certificate signature checks) with one group
//! added in front: the hybrid post-quantum key exchange X25519MLKEM768 of the aws-lc-rs provider,
//! which ring does not have. The classical groups stay, so a server without ML-KEM still connects.
//! rustls sends the X25519 half of the hybrid share as a separate X25519 share; when a server
//! picks X25519 from it, that half (aws-lc's X25519) completes the exchange. ring's own X25519
//! runs only after a HelloRetryRequest names X25519, and under TLS 1.2. A server with only P-384
//! or P-256 asks for that share in a HelloRetryRequest.
//!
//! `YULIUS_TLS_HYBRID=off` in a process's environment leaves the hybrid group out (an operator's
//! way back without a rebuild, should some network refuse the larger first message).

use std::ffi::OsStr;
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

/// The environment variable whose value `off` leaves the hybrid group out of the client provider.
pub const HYBRID_ENV: &str = "YULIUS_TLS_HYBRID";

/// The crypto provider of every TLS client Yulius makes: ring's, with [`CLIENT_KX_GROUPS`].
#[must_use]
pub fn client_crypto_provider() -> CryptoProvider {
    provider_with(true)
}

/// The crypto provider of the egress proxy's interception server: ring's, unchanged (its groups
/// X25519, P-256 and P-384). A hybrid group for it is a separate decision.
#[must_use]
pub fn server_crypto_provider() -> CryptoProvider {
    ring::default_provider()
}

/// Ring's provider with [`CLIENT_KX_GROUPS`], without the hybrid group when `hybrid` is false.
fn provider_with(hybrid: bool) -> CryptoProvider {
    let groups = if hybrid {
        CLIENT_KX_GROUPS
    } else {
        &CLIENT_KX_GROUPS[1..]
    };
    CryptoProvider {
        kx_groups: groups.to_vec(),
        ..ring::default_provider()
    }
}

/// Whether [`HYBRID_ENV`]'s value keeps the hybrid group: anything but `off` (any case) does.
fn hybrid_enabled(value: Option<&OsStr>) -> bool {
    value.is_none_or(|value| !value.to_string_lossy().trim().eq_ignore_ascii_case("off"))
}

/// Whether the process-default provider offers the hybrid group first (false with
/// `YULIUS_TLS_HYBRID=off`, or before [`install_client_provider`]).
#[must_use]
pub fn hybrid_offered_by_default() -> bool {
    CryptoProvider::get_default()
        .and_then(|provider| provider.kx_groups.first())
        .is_some_and(|group| group.name() == rustls::NamedGroup::X25519MLKEM768)
}

static INSTALL: Once = Once::new();

/// Installs the client provider as rustls's process default, once per process; reqwest clients
/// built afterwards use it. Call it before building a client. [`HYBRID_ENV`] is read here.
pub fn install_client_provider() {
    INSTALL.call_once(|| {
        let hybrid = hybrid_enabled(std::env::var_os(HYBRID_ENV).as_deref());
        // Err: a provider is already the process default. Nothing else in Yulius installs one
        // (a repository check), so that happens only in a test that installed its own on purpose.
        let _ = provider_with(hybrid).install_default();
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
        // Suite ids are the same in every provider; the implementations' names are not.
        assert_eq!(
            format!("{:?}", ours.key_provider),
            format!("{:?}", ring.key_provider)
        );
        assert_eq!(
            format!("{:?}", ours.secure_random),
            format!("{:?}", ring.secure_random)
        );
        let aws = aws_lc_rs::default_provider();
        assert_ne!(
            format!("{:?}", ours.key_provider),
            format!("{:?}", aws.key_provider)
        );
    }

    #[test]
    fn the_switch_turns_the_hybrid_group_off_only_when_it_says_off() {
        use std::ffi::OsStr;
        assert!(hybrid_enabled(None));
        assert!(hybrid_enabled(Some(OsStr::new(""))));
        assert!(hybrid_enabled(Some(OsStr::new("on"))));
        for off in ["off", "OFF", " Off "] {
            assert!(!hybrid_enabled(Some(OsStr::new(off))), "{off:?}");
        }
    }

    #[test]
    fn without_the_hybrid_group_the_classical_groups_stay_in_order() {
        let names: Vec<NamedGroup> = provider_with(false)
            .kx_groups
            .iter()
            .map(|group| group.name())
            .collect();
        assert_eq!(
            names,
            [
                NamedGroup::X25519,
                NamedGroup::secp384r1,
                NamedGroup::secp256r1
            ]
        );
        assert_eq!(
            provider_with(true).kx_groups.len(),
            client_crypto_provider().kx_groups.len()
        );
    }

    #[test]
    fn the_interception_server_keeps_rings_provider() {
        let names = |p: &CryptoProvider| -> Vec<NamedGroup> {
            p.kx_groups.iter().map(|group| group.name()).collect()
        };
        assert_eq!(
            names(&server_crypto_provider()),
            names(&ring::default_provider())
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
