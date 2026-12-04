//! SPEC-693 (ADR-0487): the egress CA's rotation from P-256 to P-384 keeps every run's egress:
//! a run started before the update (its bundle trusts only the P-256 CA, its proxy user names
//! none), a run started after it (both CAs, the P-384 one named), and that run after a rollback
//! to a release that holds only the P-256 CA. Each client trusts only its run's bundle, as a
//! sandbox's curl, git or Node does.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::http::{Request, Response};
use hyper_util::rt::TokioIo;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose,
};
use yulius_app::ports::egress::{
    EgressCaller, EgressClient, EgressDecision, EgressPolicy, EgressRequest, proxy_user,
};
use yulius_domain::ids::{SandboxId, TaskId};
use yulius_domain::vault::encode::needles;
use yulius_domain::vault::redact::PlainMatcher;
use yulius_egress::{
    Authorities, CaAlgorithm, CertificateAuthority, EgressConfig, EgressProxy,
    generate_ca_material, generate_ca_material_of,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const VALUE: &str = "sk_test_rotation_value_5c1e";
const BOUND: &str = "api.rotation.example";

/// DER of the OIDs of a leaf's key and signature.
const P256: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const P384: &[u8] = &[0x06, 0x05, 0x2b, 0x81, 0x04, 0x00, 0x22];
const ECDSA_SHA384: &[u8] = &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];

fn holds(der: &[u8], oid: &[u8]) -> bool {
    der.windows(oid.len()).any(|w| w == oid)
}

/// One run of sandbox s1; `BOUND` carries its secret as a bearer header.
struct Policy {
    matcher: Arc<PlainMatcher>,
}

#[async_trait]
impl EgressPolicy for Policy {
    async fn egress_client(&self, token: &str) -> Option<EgressClient> {
        if token != "run-token" {
            return None;
        }
        Some(EgressClient {
            caller: EgressCaller::Agent {
                attempt_id: "a1".into(),
                task_id: TaskId::parse("t1").ok()?,
                task_number: 1,
            },
            sandbox_id: SandboxId::parse("s1").ok()?,
        })
    }

    async fn egress_intercepts(&self, _: &EgressClient, host: &str, _: u16) -> bool {
        host == BOUND
    }

    async fn egress_apply(&self, _: &EgressClient, request: EgressRequest) -> EgressDecision {
        let mut headers = request.headers;
        headers.push((
            "authorization".into(),
            format!("Bearer {VALUE}").into_bytes(),
        ));
        EgressDecision::Forward {
            path_and_query: request.path_and_query,
            headers,
            used: vec!["API_KEY".into()],
        }
    }

    async fn egress_redactor(&self, _: &EgressClient) -> Option<Arc<PlainMatcher>> {
        Some(self.matcher.clone())
    }
}

/// The bound host's server: answers with the authorization it received.
async fn upstream(
    issuer: &CertifiedIssuer<'static, KeyPair>,
) -> Result<SocketAddr, Box<dyn std::error::Error>> {
    let key = KeyPair::generate()?;
    let cert = CertificateParams::new(vec![BOUND.into()])?.signed_by(&key, issuer)?;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.der().clone()],
        rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
    )?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(stream).await else {
                    return;
                };
                let service = hyper::service::service_fn(|request: Request<Incoming>| async move {
                    let auth = request
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("-")
                        .to_owned();
                    Ok::<_, std::io::Error>(Response::new(Full::new(Bytes::from(format!(
                        "auth={auth}"
                    )))))
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(tls), service)
                    .await;
            });
        }
    });
    Ok(addr)
}

/// The instance's two CAs (their material, as sealed) and the bound host's upstream.
struct Instance {
    first: String,
    current: String,
    upstream: SocketAddr,
    upstream_ca: String,
}

impl Instance {
    async fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut ca = CertificateParams::default();
        ca.distinguished_name
            .push(DnType::CommonName, "rotation upstream CA");
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::DigitalSignature,
        ];
        let issuer = CertifiedIssuer::self_signed(ca, KeyPair::generate()?)?;
        Ok(Self {
            first: generate_ca_material_of(CaAlgorithm::EcdsaP256)?,
            current: generate_ca_material()?,
            upstream: upstream(&issuer).await?,
            upstream_ca: issuer.pem(),
        })
    }

    fn ca(material: &str) -> Result<CertificateAuthority, Box<dyn std::error::Error>> {
        Ok(CertificateAuthority::from_material(material)?)
    }

    /// The proxy of a release before SPEC-693: only the first CA.
    fn before(&self) -> Result<Authorities, Box<dyn std::error::Error>> {
        Ok(Authorities::from(Self::ca(&self.first)?))
    }

    /// The proxy of this release: the current CA and the first.
    fn after(&self) -> Result<Authorities, Box<dyn std::error::Error>> {
        Ok(Authorities::new(
            Self::ca(&self.current)?,
            vec![Self::ca(&self.first)?],
        ))
    }

    /// Serves a proxy holding `authorities`, as a server start does.
    async fn serve(
        &self,
        authorities: Authorities,
    ) -> Result<SocketAddr, Box<dyn std::error::Error>> {
        let policy = Arc::new(Policy {
            matcher: Arc::new(PlainMatcher::new(vec![("API_KEY".into(), needles(VALUE))])),
        });
        let proxy = Arc::new(
            EgressProxy::new(
                policy,
                authorities,
                EgressConfig {
                    resolve: HashMap::from([(BOUND.into(), self.upstream)]),
                    extra_roots_pem: vec![self.upstream_ca.clone()],
                    ..EgressConfig::default()
                },
            )
            .map_err(|e| e.to_string())?,
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(yulius_egress::serve(listener, proxy));
        Ok(addr)
    }
}

/// A run's client as its launch set it up: the proxy user and the bundle's CAs.
struct Run {
    user: String,
    trusts: Vec<String>,
}

impl Run {
    /// Launched by a release before SPEC-693.
    fn before(instance: &Instance) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            user: "yulius".into(),
            trusts: vec![Instance::ca(&instance.first)?.cert_pem().to_owned()],
        })
    }

    /// Launched by this release (`App::egress_env`): both CAs, the current one named.
    fn after(instance: &Instance) -> Result<Self, Box<dyn std::error::Error>> {
        let current = Instance::ca(&instance.current)?;
        Ok(Self {
            user: proxy_user("yulius", Some(current.id())),
            trusts: vec![
                current.cert_pem().to_owned(),
                Instance::ca(&instance.first)?.cert_pem().to_owned(),
            ],
        })
    }

    /// Sends a request to the bound host through `proxy`, as the run's HTTPS client does; the
    /// leaf it was served and the body.
    async fn call(
        &self,
        proxy: SocketAddr,
    ) -> Result<(Vec<u8>, String), Box<dyn std::error::Error>> {
        let roots = self
            .trusts
            .iter()
            .map(|pem| reqwest::Certificate::from_pem(pem.as_bytes()))
            .collect::<Result<Vec<_>, _>>()?;
        let client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(format!(
                "http://{}:run-token@{proxy}",
                self.user
            ))?)
            .tls_certs_only(roots)
            .build()?;
        let response = client.get(format!("https://{BOUND}/v1/me")).send().await?;
        assert_eq!(response.status(), 200);
        let body = response.text().await?;
        Ok((self.leaf(proxy).await?, body))
    }

    /// The leaf `proxy` presents to the run for the bound host: a `CONNECT` with its
    /// credentials, then a handshake that verifies the chain against the run's bundle only.
    async fn leaf(&self, proxy: SocketAddr) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use base64::Engine as _;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut stream = tokio::net::TcpStream::connect(proxy).await?;
        let credentials =
            base64::engine::general_purpose::STANDARD.encode(format!("{}:run-token", self.user));
        stream
            .write_all(
                format!(
                    "CONNECT {BOUND}:443 HTTP/1.1\r\nHost: {BOUND}:443\r\n\
                     Proxy-Authorization: Basic {credentials}\r\n\r\n"
                )
                .as_bytes(),
            )
            .await?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            if stream.read(&mut byte).await? == 0 {
                return Err("the proxy closed the CONNECT".into());
            }
            head.push(byte[0]);
        }
        assert!(
            head.starts_with(b"HTTP/1.1 200"),
            "{}",
            String::from_utf8_lossy(&head)
        );
        let mut roots = rustls::RootCertStore::empty();
        for pem in &self.trusts {
            for der in yulius_egress::pem_certificates(pem) {
                roots.add(der)?;
            }
        }
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(BOUND.try_into()?, stream)
            .await?;
        let (_, session) = tls.get_ref();
        Ok(session
            .peer_certificates()
            .and_then(|chain| chain.first())
            .ok_or("no leaf")?
            .to_vec())
    }
}

/// PQK-003, PQK-004: a run launched before the update keeps its egress through the update: the
/// new proxy serves it a P-256 leaf of the first CA, the only one its bundle trusts, and injects
/// its secret as before.
#[tokio::test]
async fn a_run_from_before_the_update_keeps_its_egress() -> TestResult {
    let instance = Instance::new().await?;
    let run = Run::before(&instance)?;
    for proxy in [instance.before()?, instance.after()?] {
        let (leaf, body) = run.call(instance.serve(proxy).await?).await?;
        assert!(holds(&leaf, P256) && !holds(&leaf, P384), "a P-256 leaf");
        assert_eq!(body, "auth=Bearer [secret:API_KEY]");
    }
    Ok(())
}

/// PQK-002, PQK-003: a run launched by this release is served a P-384 leaf signed with
/// ECDSA-SHA384 by the current CA.
#[tokio::test]
async fn a_run_from_after_the_update_gets_a_p384_chain() -> TestResult {
    let instance = Instance::new().await?;
    let (leaf, body) = Run::after(&instance)?
        .call(instance.serve(instance.after()?).await?)
        .await?;
    assert!(
        holds(&leaf, P384) && holds(&leaf, ECDSA_SHA384),
        "a P-384 leaf"
    );
    assert!(!holds(&leaf, P256));
    assert_eq!(body, "auth=Bearer [secret:API_KEY]");
    Ok(())
}

/// PQK-004: after a rollback to a release that holds only the first CA and ignores the proxy
/// user, a run launched by this release keeps its egress (its bundle trusts the first CA too),
/// and once the instance updates again it is served by the current CA again.
#[tokio::test]
async fn a_run_from_after_the_update_survives_a_rollback_and_a_new_update() -> TestResult {
    let instance = Instance::new().await?;
    let run = Run::after(&instance)?;
    let (leaf, body) = run.call(instance.serve(instance.before()?).await?).await?;
    assert!(holds(&leaf, P256), "the rolled-back proxy's P-256 leaf");
    assert_eq!(body, "auth=Bearer [secret:API_KEY]");
    let (leaf, _) = run.call(instance.serve(instance.after()?).await?).await?;
    assert!(holds(&leaf, P384), "the current CA again");
    Ok(())
}

/// A manual probe of real clients (SPEC-693 Evidence), not run by the gate: serves a proxy that
/// holds only the P-256 CA and ignores the user (as a release before SPEC-693 does) and one of
/// this release, writes their addresses, the two runs' bundles and proxy users to
/// `$YULIUS_ROTATION_PROBE_DIR`, and serves until interrupted (Ctrl-C, at most 10 minutes).
/// `.ai/specs/evidence/SPEC-693/live-clients.sh <dir>` then runs curl, git, Python, Node, Go, Java
/// and Bun through both. The bound host is `api.rotation.example`, token `run-token`.
#[tokio::test]
#[ignore = "manual probe of real clients"]
async fn serve_for_real_clients() -> TestResult {
    let Some(dir) = std::env::var_os("YULIUS_ROTATION_PROBE_DIR").map(std::path::PathBuf::from)
    else {
        return Err("set YULIUS_ROTATION_PROBE_DIR".into());
    };
    let instance = Instance::new().await?;
    let before = instance.serve(instance.before()?).await?;
    let after = instance.serve(instance.after()?).await?;
    for (name, run) in [
        ("old", Run::before(&instance)?),
        ("new", Run::after(&instance)?),
    ] {
        std::fs::write(dir.join(format!("{name}-bundle.pem")), run.trusts.concat())?;
        std::fs::write(dir.join(format!("{name}-user")), &run.user)?;
    }
    std::fs::write(dir.join("before-proxy"), before.to_string())?;
    std::fs::write(dir.join("after-proxy"), after.to_string())?;
    let _ =
        tokio::time::timeout(std::time::Duration::from_secs(600), tokio::signal::ctrl_c()).await;
    Ok(())
}
