//! SPEC-693 spanning fixture: one Yulius release's egress proxy, built from that release's own
//! `yulius-egress` (copied into `crates/yulius-egress/examples/` of a checkout of the release;
//! `span-build.sh` keeps the `OLD` or the `NEW` lines). It does what a server start does with the
//! instance's egress CAs: loads them from `<state>` (the sealed rows' stand-in), makes a
//! missing one as that release's wiring does, and writes what a run launched under it gets
//! (`launch-<release>.bundle`, `launch-<release>.user`). Then it serves on `<listen>`, the
//! fixed address runs keep across restarts, until SIGTERM.
//!
//! Usage: span_proxy <state> <listen> <upstream addr> <upstream CA pem> <release>

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use yulius_app::ports::egress::{
    EgressCaller, EgressClient, EgressDecision, EgressPolicy, EgressRequest,
};
use yulius_domain::ids::{SandboxId, TaskId};
use yulius_domain::vault::encode::needles;
use yulius_domain::vault::redact::PlainMatcher;
use yulius_egress::{CertificateAuthority, EgressConfig, EgressProxy, generate_ca_material};

const VALUE: &str = "sk_test_span_value_7a41";
const BOUND: &str = "api.span.example";

struct Policy {
    matcher: Arc<PlainMatcher>,
}

#[async_trait]
impl EgressPolicy for Policy {
    async fn egress_client(&self, token: &str) -> Option<EgressClient> {
        (token == "run-token").then_some(())?;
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

type Error = Box<dyn std::error::Error>;

/// A sealed row's stand-in: loaded when present, else made and kept.
fn material(path: &std::path::Path, make: impl Fn() -> Result<String, String>) -> Result<String, Error> {
    if let Ok(found) = std::fs::read_to_string(path) {
        return Ok(found);
    }
    let made = make()?;
    std::fs::write(path, &made)?;
    Ok(made)
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    let args: Vec<String> = std::env::args().collect();
    let [_, state, listen, upstream, upstream_ca, release] = args.as_slice() else {
        return Err("usage: span_proxy <state> <listen> <upstream> <upstream CA> <release>".into());
    };
    let state = std::path::Path::new(state);
    // OLD: let _ = rustls::crypto::ring::default_provider().install_default();
    // NEW: yulius_tls::install_client_provider();
    // OLD: let first = material(&state.join("egress-ca"), || generate_ca_material().map_err(|e| e.to_string()))?;
    // OLD: let ca = CertificateAuthority::from_material(&first)?;
    // OLD: let bundle = yulius_egress::run_ca_bundle(ca.cert_pem()).ok_or("no host CA roots")?;
    // OLD: let user = "yulius".to_owned();
    // NEW: let first = material(&state.join("egress-ca"), || yulius_egress::generate_ca_material_of(yulius_egress::CaAlgorithm::EcdsaP256).map_err(|e| e.to_string()))?;
    // NEW: let current = material(&state.join("egress-ca-p384"), || generate_ca_material().map_err(|e| e.to_string()))?;
    // NEW: let ca = yulius_egress::Authorities::new(CertificateAuthority::from_material(&current)?, vec![CertificateAuthority::from_material(&first)?]);
    // NEW: let bundle = yulius_egress::run_ca_bundle(&ca).ok_or("no host CA roots")?;
    // NEW: let user = yulius_app::ports::egress::proxy_user("yulius", Some(ca.current().id()));
    std::fs::write(state.join(format!("launch-{release}.bundle")), bundle)?;
    std::fs::write(state.join(format!("launch-{release}.user")), user)?;
    let policy = Arc::new(Policy {
        matcher: Arc::new(PlainMatcher::new(vec![("API_KEY".into(), needles(VALUE))])),
    });
    let proxy = Arc::new(
        EgressProxy::new(
            policy,
            ca,
            EgressConfig {
                resolve: HashMap::from([(BOUND.into(), upstream.parse()?)]),
                extra_roots_pem: vec![std::fs::read_to_string(upstream_ca)?],
                ..EgressConfig::default()
            },
        )
        .map_err(|e| e.to_string())?,
    );
    let listener = tokio::net::TcpListener::bind(listen.as_str()).await?;
    println!("{release} serving on {listen}");
    tokio::spawn(yulius_egress::serve(listener, proxy));
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?
        .recv()
        .await;
    Ok(())
}
