//! The egress certificate authorities (SPEC-002 ADR-20, SPEC-693): trusted only by agent runs
//! (through the run's CA bundle), signing short-lived leaf certificates for the hosts bound to
//! agent secrets. Their keys are sealed in the vault (`vault_meta`), never on disk in clear.
//!
//! An instance holds two (ADR-0487): its first, ECDSA P-256, which every bundle ever written
//! trusts, and the current one, ECDSA P-384, which bundles written since SPEC-693 also trust and
//! their runs name in their proxy user. Each run is served leaves of the CA it named, else of
//! the first, so a run started before an update or after a rollback keeps its egress.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose, SignatureAlgorithm, date_time_ymd,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::json;

/// Leaf certificates are reissued after this long (they are valid a few days longer).
const LEAF_REUSE: Duration = Duration::from_secs(5 * 24 * 3600);
/// Cached leaf configurations.
const LEAF_CACHE_MAX: usize = 512;

/// Errors creating or loading the CA, or issuing a leaf.
#[derive(Debug, thiserror::Error)]
#[error("egress certificate authority: {0}")]
pub struct CaError(String);

fn err(context: &str, cause: impl std::fmt::Display) -> CaError {
    CaError(format!("{context}: {cause}"))
}

/// Civil date of `days` after 1970-01-01 (proleptic Gregorian).
fn civil(days: i64) -> (i32, u8, u8) {
    yulius_domain::cron::CivilDate::from_days(days).map_or((1970, 1, 1), |date| {
        (
            i32::try_from(date.year()).unwrap_or(1970),
            date.month(),
            date.day(),
        )
    })
}

fn today() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    i64::try_from(secs / 86_400).unwrap_or(0)
}

/// The schemes of egress CAs; a CA's leaves take its scheme (SPEC-693 PQK-008).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaAlgorithm {
    /// ECDSA P-256 with SHA-256: every instance's first CA (SPEC-002 ADR-20). Kept, and still
    /// made when missing, because runs started before SPEC-693 and every release before it trust
    /// only this one.
    EcdsaP256,
    /// ECDSA P-384 with SHA-384 (ADR-0487): the strongest scheme every client of a sandbox
    /// accepts; git (GnuTLS), Go, Java and Bun refuse ML-DSA certificates.
    EcdsaP384,
}

impl CaAlgorithm {
    /// The scheme of the CA that new runs' bundles name. A move to ML-DSA is one more rotation
    /// like SPEC-693's, in three places: this scheme, the new CA's sealed name in the vault
    /// (`egress_current_ca_material`), and the wiring that loads the CAs (ADR-0487).
    pub const CURRENT: Self = Self::EcdsaP384;

    fn signature(self) -> &'static SignatureAlgorithm {
        match self {
            Self::EcdsaP256 => &rcgen::PKCS_ECDSA_P256_SHA256,
            Self::EcdsaP384 => &rcgen::PKCS_ECDSA_P384_SHA384,
        }
    }

    /// The CA's name: the first kind keeps the name it always had.
    fn name(self, nanos: u32) -> String {
        match self {
            Self::EcdsaP256 => format!("Yulius egress CA {nanos:08x}"),
            Self::EcdsaP384 => format!("Yulius egress CA P-384 {nanos:08x}"),
        }
    }
}

fn ca_params(name: &str) -> CertificateParams {
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, name);
    dn.push(DnType::OrganizationName, "Yulius");
    params.distinguished_name = dn;
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    params
}

/// Generates a new CA of the current scheme ([`CaAlgorithm::CURRENT`]); returns its material
/// (JSON with the certificate, the key and the name) for sealing in the vault.
///
/// # Errors
/// Key generation or signing failures.
pub fn generate_ca_material() -> Result<String, CaError> {
    generate_ca_material_of(CaAlgorithm::CURRENT)
}

/// [`generate_ca_material`] of `algorithm`.
///
/// # Errors
/// Key generation or signing failures.
pub fn generate_ca_material_of(algorithm: CaAlgorithm) -> Result<String, CaError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() ^ u32::try_from(d.as_secs() % 0xffff_ffff).unwrap_or(0))
        .unwrap_or(0);
    let name = algorithm.name(nanos);
    let key = KeyPair::generate_for(algorithm.signature()).map_err(|e| err("key", e))?;
    let mut params = ca_params(&name);
    let start = today() - 1;
    let ((y0, m0, d0), (y1, m1, d1)) = (civil(start), civil(start + 3650));
    params.not_before = date_time_ymd(y0, m0, d0);
    params.not_after = date_time_ymd(y1, m1, d1);
    let cert = params
        .self_signed(&key)
        .map_err(|e| err("self-signed", e))?;
    Ok(json!({"name": name, "cert_pem": cert.pem(), "key_pem": key.serialize_pem()}).to_string())
}

/// The loaded CA: it issues leaf certificates and their TLS configurations.
pub struct CertificateAuthority {
    issuer: Issuer<'static, KeyPair>,
    /// The first 8 bytes of its key identifier, in hex: how a run names it (SPEC-693 PQK-002).
    id: String,
    cert_pem: String,
    cert_der: CertificateDer<'static>,
    leaves: Mutex<HashMap<String, (Arc<ServerConfig>, Instant)>>,
}

impl std::fmt::Debug for CertificateAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CertificateAuthority")
            .finish_non_exhaustive()
    }
}

impl CertificateAuthority {
    /// Loads material made by [`generate_ca_material`], also of a release before SPEC-693 (its
    /// key says its scheme).
    ///
    /// # Errors
    /// Malformed material.
    pub fn from_material(material: &str) -> Result<Self, CaError> {
        let value: serde_json::Value =
            serde_json::from_str(material).map_err(|e| err("material", e))?;
        let field = |name: &str| {
            value
                .get(name)
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| CaError(format!("material without {name}")))
        };
        let name = field("name")?;
        let cert_pem = field("cert_pem")?;
        let key = KeyPair::from_pem(&field("key_pem")?).map_err(|e| err("key", e))?;
        let cert_der = pem_certificates(&cert_pem)
            .into_iter()
            .next()
            .ok_or_else(|| CaError("material without a certificate".into()))?;
        let params = ca_params(&name);
        let id = params
            .key_identifier(&key)
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok(Self {
            issuer: Issuer::new(params, key),
            id,
            cert_pem,
            cert_der,
            leaves: Mutex::new(HashMap::new()),
        })
    }

    /// The CA certificate (PEM) that agent runs trust.
    #[must_use]
    pub fn cert_pem(&self) -> &str {
        &self.cert_pem
    }

    /// Its id (16 hex digits, from its key identifier), which a run names in its proxy user.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// A new leaf certificate for `host` and its key, of the CA's own scheme.
    fn leaf(&self, host: &str) -> Result<(CertificateDer<'static>, KeyPair), CaError> {
        let key =
            KeyPair::generate_for(self.issuer.key().algorithm()).map_err(|e| err("leaf key", e))?;
        let mut params =
            CertificateParams::new(vec![host.to_owned()]).map_err(|e| err("leaf name", e))?;
        params.distinguished_name.push(DnType::CommonName, host);
        let start = today() - 1;
        let ((y0, m0, d0), (y1, m1, d1)) = (civil(start), civil(start + 8));
        params.not_before = date_time_ymd(y0, m0, d0);
        params.not_after = date_time_ymd(y1, m1, d1);
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.use_authority_key_identifier_extension = true;
        let cert = params
            .signed_by(&key, &self.issuer)
            .map_err(|e| err("leaf", e))?;
        Ok((cert.der().clone(), key))
    }

    #[cfg(test)]
    fn leaf_der(&self, host: &str) -> Result<Vec<u8>, CaError> {
        self.leaf(host).map(|(der, _)| der.to_vec())
    }

    /// A TLS server configuration presenting a leaf certificate for `host` (HTTP/1.1 only),
    /// cached for a few days.
    ///
    /// # Errors
    /// Key generation, signing or TLS configuration failures.
    pub fn server_config(&self, host: &str) -> Result<Arc<ServerConfig>, CaError> {
        let host = host.to_ascii_lowercase();
        if let Ok(leaves) = self.leaves.lock()
            && let Some((config, at)) = leaves.get(&host)
            && at.elapsed() < LEAF_REUSE
        {
            return Ok(config.clone());
        }
        let (cert, key) = self.leaf(&host)?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| err("tls", e))?
            .with_no_client_auth()
            .with_single_cert(
                vec![cert, self.cert_der.clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
            .map_err(|e| err("tls", e))?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let config = Arc::new(config);
        if let Ok(mut leaves) = self.leaves.lock() {
            if leaves.len() >= LEAF_CACHE_MAX {
                leaves.clear();
            }
            leaves.insert(host, (config.clone(), Instant::now()));
        }
        Ok(config)
    }
}

/// The instance's egress CAs (SPEC-693 PQK-003): the current one, which new runs' bundles name,
/// and the older ones runs started before a rotation still trust.
pub struct Authorities {
    current: CertificateAuthority,
    /// Oldest last.
    older: Vec<CertificateAuthority>,
}

impl std::fmt::Debug for Authorities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Authorities")
            .field("current", &self.current.id)
            .field(
                "older",
                &self.older.iter().map(|ca| &ca.id).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl From<CertificateAuthority> for Authorities {
    fn from(current: CertificateAuthority) -> Self {
        Self::new(current, Vec::new())
    }
}

impl Authorities {
    /// `current` and the `older` CAs, oldest last.
    #[must_use]
    pub fn new(current: CertificateAuthority, older: Vec<CertificateAuthority>) -> Self {
        Self { current, older }
    }

    /// The CA new runs' bundles name.
    #[must_use]
    pub fn current(&self) -> &CertificateAuthority {
        &self.current
    }

    /// The CA whose leaves a client gets: the one its proxy user named (`id`) when held; else
    /// the oldest, which every bundle written since the instance's first start trusts (a run
    /// started before the rotation names none).
    #[must_use]
    pub fn for_client(&self, id: Option<&str>) -> &CertificateAuthority {
        std::iter::once(&self.current)
            .chain(&self.older)
            .find(|ca| id == Some(ca.id.as_str()))
            .or_else(|| self.older.last())
            .unwrap_or(&self.current)
    }

    fn all(&self) -> impl Iterator<Item = &CertificateAuthority> {
        std::iter::once(&self.current).chain(&self.older)
    }
}

/// DER certificates of a PEM text.
#[must_use]
pub fn pem_certificates(pem: &str) -> Vec<CertificateDer<'static>> {
    use base64::Engine as _;
    let mut out = Vec::new();
    let mut inside = false;
    let mut body = String::new();
    for line in pem.lines() {
        let line = line.trim();
        if line == "-----BEGIN CERTIFICATE-----" {
            inside = true;
            body.clear();
        } else if line == "-----END CERTIFICATE-----" {
            inside = false;
            if let Ok(der) = base64::engine::general_purpose::STANDARD.decode(body.as_bytes()) {
                out.push(CertificateDer::from(der));
            }
        } else if inside {
            body.push_str(line);
        }
    }
    out
}

/// Where hosts keep their trusted roots (Debian/Ubuntu, Fedora/RHEL, Alpine/macOS, SUSE).
const SYSTEM_BUNDLES: &[&str] = &[
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/cert.pem",
    "/etc/ssl/ca-bundle.pem",
];

/// The CA bundle agent runs use: the host's trusted roots plus every egress CA, the current one
/// first (SPEC-693 PQK-002). `None` when the host's roots are not found: replacing a client's
/// roots with the egress CAs alone would break every other HTTPS connection.
#[must_use]
pub fn run_ca_bundle(authorities: &Authorities) -> Option<String> {
    let roots = SYSTEM_BUNDLES
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
        .filter(|text| text.contains("BEGIN CERTIFICATE"))?;
    Some(bundle_with_roots(roots, authorities))
}

fn bundle_with_roots(roots: String, authorities: &Authorities) -> String {
    let mut bundle = roots;
    for ca in authorities.all() {
        if !bundle.ends_with('\n') {
            bundle.push('\n');
        }
        bundle.push_str("# Yulius egress CA (agent secrets, SPEC-002 ADR-20, SPEC-693)\n");
        bundle.push_str(ca.cert_pem());
    }
    bundle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issues_cached_leaves_and_reloads() -> Result<(), Box<dyn std::error::Error>> {
        let material = generate_ca_material()?;
        let ca = CertificateAuthority::from_material(&material)?;
        assert!(ca.cert_pem().contains("BEGIN CERTIFICATE"));
        let a = ca.server_config("API.example.com")?;
        let b = ca.server_config("api.example.com")?;
        assert!(Arc::ptr_eq(&a, &b), "cached per host");
        assert_eq!(a.alpn_protocols, vec![b"http/1.1".to_vec()]);
        let again = CertificateAuthority::from_material(&material)?;
        assert_eq!(again.cert_pem(), ca.cert_pem());
        assert!(CertificateAuthority::from_material("{}").is_err());
        assert_eq!(pem_certificates(ca.cert_pem()).len(), 1);
        Ok(())
    }

    /// DER of the OIDs a certificate's signature and key name (SPEC-693).
    const ECDSA_SHA256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
    const ECDSA_SHA384: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
    const P256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    const P384: &[u8] = &[0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22];

    fn holds(der: &[u8], oid: &[u8]) -> bool {
        der.windows(oid.len()).any(|w| w == oid)
    }

    /// SPEC-693 PQK-001, PQK-008: a new CA is P-384 and signs with SHA-384, as its leaves do;
    /// the CA of the first kind still loads and still issues what it issued before.
    #[test]
    fn a_new_ca_is_p384_and_the_first_kind_still_issues_p256()
    -> Result<(), Box<dyn std::error::Error>> {
        let current = CertificateAuthority::from_material(&generate_ca_material()?)?;
        let ca = &pem_certificates(current.cert_pem())[0];
        assert!(holds(ca, P384) && holds(ca, ECDSA_SHA384), "a P-384 CA");
        assert!(!holds(ca, P256) && !holds(ca, ECDSA_SHA256));
        let leaf = current.leaf_der("api.example.com")?;
        assert!(
            holds(&leaf, P384) && holds(&leaf, ECDSA_SHA384),
            "a P-384 leaf"
        );
        assert!(!holds(&leaf, P256) && !holds(&leaf, ECDSA_SHA256));

        let first =
            CertificateAuthority::from_material(&generate_ca_material_of(CaAlgorithm::EcdsaP256)?)?;
        let ca = &pem_certificates(first.cert_pem())[0];
        assert!(holds(ca, P256) && holds(ca, ECDSA_SHA256), "a P-256 CA");
        let leaf = first.leaf_der("api.example.com")?;
        assert!(
            holds(&leaf, P256) && holds(&leaf, ECDSA_SHA256),
            "a P-256 leaf"
        );
        assert!(!holds(&leaf, P384) && !holds(&leaf, ECDSA_SHA384));
        Ok(())
    }

    /// Material sealed by a release before SPEC-693 (no algorithm in it) loads as the P-256 CA
    /// it is.
    #[test]
    fn material_of_an_earlier_release_loads() -> Result<(), Box<dyn std::error::Error>> {
        let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let name = "Yulius egress CA 0badc0de";
        let cert = ca_params(name).self_signed(&key)?;
        let material =
            json!({"name": name, "cert_pem": cert.pem(), "key_pem": key.serialize_pem()})
                .to_string();
        let ca = CertificateAuthority::from_material(&material)?;
        assert_eq!(ca.cert_pem(), cert.pem());
        assert!(holds(&ca.leaf_der("x.example")?, P256));
        Ok(())
    }

    /// SPEC-693 PQK-002, PQK-003: each CA has a stable id of its own; a set of CAs serves the
    /// one a client names, and every other client (none named, an unknown or malformed id) the
    /// oldest, which every bundle ever written trusts. A bundle trusts all of them.
    #[test]
    fn a_set_serves_the_named_ca_else_the_oldest() -> Result<(), Box<dyn std::error::Error>> {
        let first_material = generate_ca_material_of(CaAlgorithm::EcdsaP256)?;
        let current_material = generate_ca_material()?;
        let first = CertificateAuthority::from_material(&first_material)?;
        let current = CertificateAuthority::from_material(&current_material)?;
        assert_eq!(current.id().len(), 16);
        assert_ne!(first.id(), current.id());
        assert_eq!(
            CertificateAuthority::from_material(&current_material)?.id(),
            current.id(),
            "stable across loads"
        );
        let (first_pem, current_pem, current_id) = (
            first.cert_pem().to_owned(),
            current.cert_pem().to_owned(),
            current.id().to_owned(),
        );
        let set = Authorities::new(current, vec![first]);
        assert_eq!(set.current().cert_pem(), current_pem);
        assert_eq!(set.for_client(Some(&current_id)).cert_pem(), current_pem);
        for other in [None, Some("0123456789abcdef"), Some("")] {
            assert_eq!(set.for_client(other).cert_pem(), first_pem, "{other:?}");
        }
        // A host root of its own (any certificate), without a final line break.
        let root =
            CertificateAuthority::from_material(&generate_ca_material_of(CaAlgorithm::EcdsaP256)?)?
                .cert_pem()
                .trim_end()
                .to_owned();
        let bundle = bundle_with_roots(root.clone(), &set);
        assert!(
            bundle.starts_with(&format!("{root}\n# Yulius egress CA")),
            "{bundle}"
        );
        assert!(bundle.contains(&current_pem) && bundle.contains(&first_pem));
        assert_eq!(pem_certificates(&bundle).len(), 3);
        // One CA alone (a release's set before a rotation) serves everyone.
        let alone = Authorities::from(CertificateAuthority::from_material(&first_material)?);
        assert_eq!(alone.for_client(Some(&current_id)).cert_pem(), first_pem);
        Ok(())
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(19_723), (2024, 1, 1));
    }
}
