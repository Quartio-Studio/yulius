//! The update view shows the helper's check of the target commit's release signature
//! (SPEC-700): the verdict of this run's build only, and also when the build was refused.
//! The helper itself: `src/update_helper/tests/signature.rs`.

use crate::support;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use support::updates::{FakeHelper, FakeSource, NEW, OLD, services};
use support::{
    Creds, Harness, TestResult, call, configure_github_app, harness, setup_superadmin_creds,
};
use yulius_app::ports::updates::UpdateHelper;
use yulius_app::updates::UpdateServices;
use yulius_contracts::update::{
    HelperRequest, HelperState, HelperStatus, HostCheckReport, ReleaseSignature, SignatureHalf,
    SignatureState,
};

/// The fake helper, plus a kept signature verdict.
struct SigningHelper {
    inner: Arc<FakeHelper>,
    signature: Mutex<Option<ReleaseSignature>>,
}

impl UpdateHelper for SigningHelper {
    fn installed(&self) -> bool {
        self.inner.installed()
    }
    fn request(&self, request: &HelperRequest) -> Result<(), String> {
        self.inner.request(request)
    }
    fn status(&self) -> Option<HelperStatus> {
        self.inner.status()
    }
    fn clear_request(&self) {
        self.inner.clear_request();
    }
    fn host_check(&self) -> Option<HostCheckReport> {
        self.inner.host_check()
    }
    fn signature(&self) -> Option<ReleaseSignature> {
        self.signature.lock().ok()?.clone()
    }
}

struct Instance {
    h: Harness,
    admin: Creds,
    helper: Arc<SigningHelper>,
}

async fn instance() -> Result<Instance, Box<dyn std::error::Error>> {
    let h = harness()?;
    let admin = setup_superadmin_creds(&h).await?;
    configure_github_app(&h).await?;
    let source = FakeSource::behind();
    let inner = FakeHelper::installed();
    let helper = Arc::new(SigningHelper {
        inner: inner.clone(),
        signature: Mutex::new(None),
    });
    let mut wired: UpdateServices = services(OLD, &source, &inner);
    wired.helper = Some(helper.clone() as Arc<dyn UpdateHelper>);
    assert!(h.app.set_updates(wired));
    Ok(Instance { h, admin, helper })
}

fn verdict(
    id: &str,
    commit: &str,
    state: SignatureState,
    ml_dsa_65: SignatureHalf,
) -> ReleaseSignature {
    ReleaseSignature {
        id: id.into(),
        commit: commit.into(),
        state,
        ed25519: SignatureHalf::Valid,
        ml_dsa_65,
        key: Some("009674df0f8bdbe5".into()),
        reason: "Not hybrid-signed: the ML-DSA-65 half is missing.".into(),
        required: false,
        checked_at: 1,
    }
}

/// Starts the update to NEW; the id of its build request.
async fn start(i: &Instance) -> Result<HelperRequest, Box<dyn std::error::Error>> {
    call(
        &i.h.router,
        Method::POST,
        "/api/admin/update/check",
        None,
        &i.admin,
    )
    .await?;
    let r = call(
        &i.h.router,
        Method::POST,
        "/api/admin/update",
        Some(json!({"commit": NEW, "confirm": true})),
        &i.admin,
    )
    .await?;
    assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
    Ok(i.helper.inner.last().ok_or("no build request")?)
}

async fn run_signature(i: &Instance) -> Result<Value, Box<dyn std::error::Error>> {
    let r = call(&i.h.router, Method::GET, "/api/update", None, &i.admin).await?;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    Ok(r.body["run"]["signature"].clone())
}

#[tokio::test]
async fn the_run_shows_its_build_s_signature_verdict_only() -> TestResult {
    let i = instance().await?;
    let build = start(&i).await?;
    assert!(run_signature(&i).await?.is_null(), "not checked yet");
    // A verdict of another request, or of another commit, is not this run's.
    for other in [
        verdict(
            "older-run-build",
            NEW,
            SignatureState::Verified,
            SignatureHalf::Valid,
        ),
        verdict(
            &build.id,
            OLD,
            SignatureState::Verified,
            SignatureHalf::Valid,
        ),
    ] {
        *i.helper.signature.lock().map_err(|_| "lock")? = Some(other);
        assert!(run_signature(&i).await?.is_null());
    }
    *i.helper.signature.lock().map_err(|_| "lock")? = Some(verdict(
        &build.id,
        NEW,
        SignatureState::Unsigned,
        SignatureHalf::Missing,
    ));
    let shown = run_signature(&i).await?;
    assert_eq!(shown["state"], "unsigned", "{shown}");
    assert_eq!(shown["ml_dsa_65"], "missing");
    assert_eq!(shown["ed25519"], "valid");
    assert_eq!(shown["required"], false);
    // Built anyway (the switch is off): the verdict stays with the run.
    i.helper
        .inner
        .report(&build, HelperState::Done, "built", None);
    let _ = i.h.app.update_round().await;
    assert_eq!(run_signature(&i).await?["state"], "unsigned");
    Ok(())
}

#[tokio::test]
async fn a_refused_build_keeps_the_verdict_that_refused_it() -> TestResult {
    let i = instance().await?;
    let build = start(&i).await?;
    let mut refused = verdict(
        &build.id,
        NEW,
        SignatureState::Invalid,
        SignatureHalf::Invalid,
    );
    refused.required = true;
    *i.helper.signature.lock().map_err(|_| "lock")? = Some(refused);
    i.helper.inner.report(
        &build,
        HelperState::Failed,
        "failed",
        Some("Refused: The ML-DSA-65 half of the signature does not verify."),
    );
    let _ = i.h.app.update_round().await;
    let r = call(&i.h.router, Method::GET, "/api/update", None, &i.admin).await?;
    let run = &r.body["run"];
    assert_eq!(run["state"], "failed", "{run}");
    assert_eq!(run["signature"]["state"], "invalid");
    assert_eq!(run["signature"]["required"], true);
    assert!(
        run["error"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Refused: ")
    );
    Ok(())
}
