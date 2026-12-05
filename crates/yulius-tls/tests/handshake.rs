//! A reqwest client built after `install_client_provider()`, the way every Yulius client is,
//! against local TLS servers that offer chosen key exchange groups; the server reports the group
//! the handshake negotiated (SPEC-691).

use std::sync::Arc;

use rustls::crypto::{CryptoProvider, SupportedKxGroup, aws_lc_rs, ring};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{HandshakeKind, NamedGroup, ProtocolVersion, ServerConfig, SupportedProtocolVersion};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// What the server saw of one handshake.
struct Seen {
    group: Option<NamedGroup>,
    version: Option<ProtocolVersion>,
    /// `Full` when the client's first key shares fit; `FullWithHelloRetryRequest` when the server
    /// had to ask for another group's share (one more round trip).
    kind: Option<HandshakeKind>,
}

/// Serves one HTTPS request on loopback with `provider`, `groups` and `versions`; answers the
/// client's GET with `200 ok` and reports the handshake. Returns the URL and the report.
async fn one_shot_server(
    provider: CryptoProvider,
    groups: &[&'static dyn SupportedKxGroup],
    versions: &[&'static SupportedProtocolVersion],
) -> Result<
    (
        String,
        CertificateDer<'static>,
        tokio::task::JoinHandle<Result<Seen, BoxError>>,
    ),
    BoxError,
> {
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()])?;
    let der = cert.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
    let provider = CryptoProvider {
        kx_groups: groups.to_vec(),
        ..provider
    };
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(versions)?
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key)?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("https://127.0.0.1:{}/", listener.local_addr()?.port());
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let mut tls = acceptor.accept(tcp).await?;
        let (_, connection) = tls.get_ref();
        let seen = Seen {
            group: connection.negotiated_key_exchange_group().map(|g| g.name()),
            version: connection.protocol_version(),
            kind: connection.handshake_kind(),
        };
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let read = tls.read(&mut buffer).await?;
            if read == 0 {
                return Err("the client closed before its request ended".into());
            }
            request.extend_from_slice(&buffer[..read]);
        }
        tls.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
            .await?;
        tls.shutdown().await?;
        Ok(seen)
    });
    Ok((url, der, server))
}

/// Connects the way Yulius's clients do (the installed process-default provider) and returns
/// what the server saw.
async fn connect(
    provider: CryptoProvider,
    groups: &[&'static dyn SupportedKxGroup],
    versions: &[&'static SupportedProtocolVersion],
) -> Result<Seen, BoxError> {
    yulius_tls::install_client_provider();
    let (url, der, server) = one_shot_server(provider, groups, versions).await?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .tls_certs_only([reqwest::Certificate::from_der(&der)?])
        .build()?;
    let body = client
        .get(&url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    assert_eq!(body, "ok");
    server.await?
}

const TLS13: &[&SupportedProtocolVersion] = &[&rustls::version::TLS13];
const TLS12: &[&SupportedProtocolVersion] = &[&rustls::version::TLS12];

#[tokio::test]
async fn a_post_quantum_server_negotiates_x25519mlkem768() -> Result<(), BoxError> {
    let aws = aws_lc_rs::default_provider();
    let groups = aws.kx_groups.clone();
    let seen = connect(aws, &groups, TLS13).await?;
    assert!(yulius_tls::hybrid_offered_by_default());
    assert_eq!(seen.group, Some(NamedGroup::X25519MLKEM768));
    assert_eq!(seen.kind, Some(HandshakeKind::Full));
    Ok(())
}

#[tokio::test]
async fn a_server_with_only_x25519_still_connects() -> Result<(), BoxError> {
    let seen = connect(ring::default_provider(), &[ring::kx_group::X25519], TLS13).await?;
    assert_eq!(seen.group, Some(NamedGroup::X25519));
    // The X25519 share goes out beside the hybrid one: no extra round trip.
    assert_eq!(seen.kind, Some(HandshakeKind::Full));
    Ok(())
}

#[tokio::test]
async fn a_server_with_ring_defaults_still_connects_on_x25519() -> Result<(), BoxError> {
    // The groups every Yulius peer offered before this change (ring's defaults).
    let ring = ring::default_provider();
    let groups = ring.kx_groups.clone();
    let seen = connect(ring, &groups, TLS13).await?;
    assert_eq!(seen.group, Some(NamedGroup::X25519));
    assert_eq!(seen.kind, Some(HandshakeKind::Full));
    Ok(())
}

#[tokio::test]
async fn a_server_with_only_p384_still_connects() -> Result<(), BoxError> {
    let seen = connect(
        ring::default_provider(),
        &[ring::kx_group::SECP384R1],
        TLS13,
    )
    .await?;
    assert_eq!(seen.group, Some(NamedGroup::secp384r1));
    assert_eq!(seen.kind, Some(HandshakeKind::FullWithHelloRetryRequest));
    Ok(())
}

#[tokio::test]
async fn a_server_with_only_p256_still_connects() -> Result<(), BoxError> {
    let seen = connect(
        ring::default_provider(),
        &[ring::kx_group::SECP256R1],
        TLS13,
    )
    .await?;
    assert_eq!(seen.group, Some(NamedGroup::secp256r1));
    assert_eq!(seen.kind, Some(HandshakeKind::FullWithHelloRetryRequest));
    Ok(())
}

#[tokio::test]
async fn a_tls12_server_still_connects_on_a_classical_group() -> Result<(), BoxError> {
    let ring = ring::default_provider();
    let groups = ring.kx_groups.clone();
    let seen = connect(ring, &groups, TLS12).await?;
    assert_eq!(seen.version, Some(ProtocolVersion::TLSv1_2));
    assert_eq!(seen.group, Some(NamedGroup::X25519));
    Ok(())
}

/// Set in the child run of `yulius_tls_hybrid_off_reaches_the_installed_default`.
const CHILD: &str = "YULIUS_TLS_TEST_CHILD";

#[tokio::test]
async fn yulius_tls_hybrid_off_reaches_the_installed_default() -> Result<(), BoxError> {
    if std::env::var_os(CHILD).is_some() {
        // The child: its environment says `off`, so even a post-quantum server gets X25519.
        let aws = aws_lc_rs::default_provider();
        let groups = aws.kx_groups.clone();
        let seen = connect(aws, &groups, TLS13).await?;
        assert!(!yulius_tls::hybrid_offered_by_default());
        assert_eq!(seen.group, Some(NamedGroup::X25519));
        assert_eq!(seen.kind, Some(HandshakeKind::Full));
        return Ok(());
    }
    // This process's provider may be installed already; the switch is read at install, so the
    // check runs in a fresh process of this test binary with the variable set.
    let child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "yulius_tls_hybrid_off_reaches_the_installed_default",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env(yulius_tls::HYBRID_ENV, "off")
        .output()?;
    let stdout = String::from_utf8_lossy(&child.stdout);
    // An `--exact` name that matches nothing (a renamed test) also exits 0: require the one run.
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "the child run failed: {}\n{stdout}\n{}",
        child.status,
        String::from_utf8_lossy(&child.stderr)
    );
    Ok(())
}
