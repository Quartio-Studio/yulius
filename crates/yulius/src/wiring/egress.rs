//! The egress proxy of agent runs on the internal listener (SPEC-002 ADR-20): a `CONNECT` or
//! an absolute-form request is a proxy request; everything else is the internal API.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, OnceLock, Weak};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use yulius_app::context::App;
use yulius_app::ports::egress::EgressPolicy;
use yulius_browser::{BrowserNetwork, NetworkLease};
use yulius_domain::ids::SandboxId;
use yulius_egress::{
    Authorities, BrowserEgress, CaAlgorithm, CertificateAuthority, EgressConfig, EgressProxy,
    generate_ca_material, generate_ca_material_of, run_ca_bundle, serve_browser,
};

/// The proxy and the internal listener's own authority (requests to it are not proxied).
#[derive(Clone)]
pub struct EgressLayer {
    proxy: Arc<EgressProxy>,
    own_authority: String,
}

/// Builds the proxy: loads (or creates and seals) the egress CAs ([`egress_authorities`]), gives
/// agent runs the CA bundle and the proxy environment ([`run_trust`]).
///
/// # Errors
/// The first CA cannot be loaded or created, or the upstream client cannot be built.
pub async fn egress_proxy(
    app: &Arc<App>,
    config: EgressConfig,
) -> Result<Arc<EgressProxy>, String> {
    let ca = egress_authorities(app).await?;
    let (bundle, named) = run_trust(&ca);
    if bundle.is_none() {
        tracing::warn!(
            "the host's CA roots were not found: agent runs get no CA bundle, so HTTPS to hosts bound to agent secrets fails verification in their clients"
        );
    }
    app.enable_egress_with(bundle, named);
    let policy: Arc<dyn EgressPolicy> = app.clone();
    // Its troubles are the app's to show (SPEC-361).
    let config = EgressConfig {
        health: app.connection_health(),
        ..config
    };
    EgressProxy::new(policy, ca, config)
        .map(Arc::new)
        .map_err(|e| format!("egress proxy: {e}"))
}

/// The instance's egress CAs (SPEC-693, ADR-0487): the first (P-256), still made when missing so
/// that a rollback to a release that knows only it keeps every run's egress, and the current one
/// (P-384). Runs that name no CA (started before the update) are served by the first. A current
/// CA that cannot be made or loaded leaves the first serving everyone, with an error logged: every
/// run trusts it, so egress goes on.
///
/// # Errors
/// The first CA cannot be loaded or created.
pub async fn egress_authorities(app: &Arc<App>) -> Result<Authorities, String> {
    let first = app
        .egress_ca_material(|| {
            generate_ca_material_of(CaAlgorithm::EcdsaP256).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("egress CA: {e}"))?;
    let first = CertificateAuthority::from_material(&first).map_err(|e| e.to_string())?;
    let current = app
        .egress_current_ca_material(|| generate_ca_material().map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())
        .and_then(|material| {
            CertificateAuthority::from_material(&material).map_err(|e| e.to_string())
        });
    Ok(match current {
        Ok(current) => Authorities::new(current, vec![first]),
        Err(error) => {
            tracing::error!(
                %error,
                "the P-384 egress CA could not be made or loaded: every run is served by the P-256 one"
            );
            Authorities::from(first)
        }
    })
}

/// What a run launched now gets: the CA bundle (the host's roots and every egress CA; `None`
/// without the host's roots) and the id of the CA its proxy user names, the current one (none
/// without a bundle).
#[must_use]
pub fn run_trust(ca: &Authorities) -> (Option<String>, Option<String>) {
    let bundle = run_ca_bundle(ca);
    let named = bundle.as_ref().map(|_| ca.current().id().to_owned());
    (bundle, named)
}

/// Adds the proxy in front of the internal router.
pub fn with_egress(router: Router, proxy: Arc<EgressProxy>, internal_url: &str) -> Router {
    let own_authority = internal_url
        .split_once("://")
        .map_or(internal_url, |(_, rest)| rest)
        .trim_end_matches('/')
        .to_ascii_lowercase();
    router.layer(axum::middleware::from_fn_with_state(
        EgressLayer {
            proxy,
            own_authority,
        },
        dispatch,
    ))
}

async fn dispatch(State(layer): State<EgressLayer>, request: Request, next: Next) -> Response {
    let absolute = request.uri().scheme().is_some()
        && request
            .uri()
            .authority()
            .is_some_and(|a| !a.as_str().eq_ignore_ascii_case(&layer.own_authority));
    if request.method() != Method::CONNECT && !absolute {
        return next.run(request).await;
    }
    layer.proxy.handle(request).await.map(axum::body::Body::new)
}

/// The sandbox browsers' way out (ADR-0321): for each browser a listener of its own on the
/// loopback, which the egress proxy serves as that sandbox's browser. Made before the
/// application (the browser adapter needs it) and bound to it and to the proxy once both
/// exist; a browser asked for before that is not started.
pub struct BrowserProxies {
    /// The listener of Yulius's pages for the browser and the beginnings of their paths.
    pages: (SocketAddr, Vec<String>),
    /// Yulius's other listeners (the public one), which no browser reaches.
    listeners: Vec<SocketAddr>,
    /// Both weakly: the application holds the browsers, which hold this, and the proxy holds
    /// the application (its policy). The server's router holds the proxy.
    bound: OnceLock<(Weak<App>, Weak<EgressProxy>)>,
}

impl std::fmt::Debug for BrowserProxies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserProxies")
            .field("pages", &self.pages)
            .field("listeners", &self.listeners)
            .field("bound", &self.bound.get().is_some())
            .finish()
    }
}

/// Stops a served proxy when the browser it was for ended.
struct Serving(tokio::task::JoinHandle<()>);

impl Drop for Serving {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl BrowserProxies {
    /// Proxies that give a browser, of Yulius itself, the plain paths beginning with one of
    /// `paths` on `listener` (the welcome page on the internal listener) and nothing of its
    /// `others` (the public listener).
    #[must_use]
    pub fn new(listener: SocketAddr, paths: Vec<String>, others: Vec<SocketAddr>) -> Self {
        Self {
            pages: (listener, paths),
            listeners: others,
            bound: OnceLock::new(),
        }
    }

    /// Binds the proxies to the application (which knows a sandbox's ports) and to the egress
    /// proxy, for as long as the caller keeps both; the first binding stands.
    pub fn bind(&self, app: &Arc<App>, proxy: &Arc<EgressProxy>) {
        let _ = self.bound.set((Arc::downgrade(app), Arc::downgrade(proxy)));
    }
}

impl BrowserNetwork for BrowserProxies {
    fn open(&self, sandbox: &SandboxId) -> std::io::Result<NetworkLease> {
        let not_running = || std::io::Error::other("the egress proxy is not running");
        let (app, proxy) = self.bound.get().ok_or_else(not_running)?;
        let proxy = proxy.upgrade().ok_or_else(not_running)?;
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let app = Weak::clone(app);
        let (sandbox, pages) = (sandbox.clone(), self.pages.clone());
        let listeners = self.listeners.clone();
        let serving = tokio::spawn(async move {
            // The sandbox's ports are read once: they are given at its creation. Connections
            // made meanwhile wait in the listener's queue.
            let ports = match app.upgrade() {
                Some(app) => app.lease_sandbox_ports(&sandbox).await,
                None => return,
            };
            let (sandbox, ports) = match ports {
                Ok(Some(ports)) => ports,
                Ok(None) => return,
                Err(error) => {
                    // No port of the loopback then; the rest of the web still loads.
                    tracing::error!(%sandbox, %error, "a sandbox's ports could not be read for its browser");
                    #[allow(clippy::reversed_empty_ranges)]
                    {
                        (Arc::from(sandbox.as_str()), 1..=0)
                    }
                }
            };
            let browser = BrowserEgress {
                sandbox,
                ports,
                pages: Some(pages),
                listeners,
            };
            serve_browser(listener, proxy, Arc::new(browser)).await;
        });
        Ok(NetworkLease {
            proxy: addr,
            hold: Box::new(Serving(serving)),
        })
    }
}
