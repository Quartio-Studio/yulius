//! Optional CD secrets (SPEC-700 SIG-012): `[cd_optional_secrets]` names secrets an
//! environment's runs get when they exist and are allowed for its stage; any other is left out,
//! the run says so and goes on. A secret named in `secrets` still refuses the run when it is not
//! allowed. End to end with the CD fixture of `support::cd` (real repository, ptyhost, vault).

use crate::support::call;
use crate::support::cd::{VALUE, fixture};

use axum::http::{Method, StatusCode};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Whether production's `main` holds `sha` (a promotion is a merge commit).
fn on_main(f: &crate::support::cd::Fixture, sha: &str) -> Result<bool, Box<dyn std::error::Error>> {
    Ok(std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", sha, "main"])
        .current_dir(&f.origin)
        .status()?
        .success())
}

/// Yulius's own production shape: it promotes, and its verify is the step that uses the secret
/// (the release signature, ADR-0488); no deploy, so no drill and no rollback command.
const PROD: &str = "[cd.dev]\n\n[cd.prod]\n\
    promote = true\n\
    verify = \"MARKS={marks} sh scripts/cd/deploy.sh\"\n\n\
    [cd_optional_secrets]\n\
    prod = \"DEV_TOKEN NOT_A_SECRET\"\n";

/// A production deploy promotes and verifies without an optional secret nobody allowed for
/// production, and one that does not exist, saying which; once a person allows it, the next
/// deploy's verify gets it.
#[tokio::test]
async fn production_runs_without_an_optional_secret_until_it_is_allowed() -> TestResult {
    let f = fixture(PROD).await?;
    let first = f.push("dev", &[("one", Some("1"))])?;

    let started = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    let run = f
        .ended(started.body["run_id"].as_str().ok_or("id")?)
        .await?;
    let output = run["output"].as_str().unwrap_or_default();
    assert_eq!(run["state"], "passed", "{output}");
    assert!(on_main(&f, &first)?, "promoted without the secret");
    assert!(!output.contains("token-ok"), "{output}");
    assert!(
        output.contains(
            "[yulius] optional secrets left out of this run: DEV_TOKEN, NOT_A_SECRET (not an \
             agent secret of this project, or not allowed for prod deploys); it runs without them"
        ),
        "{output}"
    );

    // A person who manages it allows it for production deploys, after their two-factor code.
    let person = crate::support::secrets::browser_session(&f.h, "u-alice").await?;
    crate::support::secrets::enroll(&f.h, &person).await?;
    let allowed = call(
        &f.h.router,
        Method::POST,
        &format!("/api/agent-secrets/{}/cd-prod", f.secret),
        Some(json!({"allow": true})),
        &person,
    )
    .await?;
    assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.body);

    // A new commit to promote.
    let next = f.push("dev", &[("next", Some("x"))])?;
    let started = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    let run = f
        .ended(started.body["run_id"].as_str().ok_or("id")?)
        .await?;
    let output = run["output"].as_str().unwrap_or_default();
    assert_eq!(run["state"], "passed", "{output}");
    assert!(on_main(&f, &next)?);
    assert!(
        output.contains("token-ok") && !output.contains(VALUE),
        "{output}"
    );
    assert!(
        output.contains("left out of this run: NOT_A_SECRET (")
            && !output.contains("DEV_TOKEN, NOT_A_SECRET"),
        "{output}"
    );
    Ok(())
}

/// The same secret named in `secrets` still refuses a production deploy before anything runs:
/// only `[cd_optional_secrets]` makes a secret optional.
#[tokio::test]
async fn a_required_secret_still_refuses_the_deploy() -> TestResult {
    let f = fixture(
        &PROD
            .replace(
                "promote = true\n",
                "promote = true\nsecrets = \"DEV_TOKEN\"\n",
            )
            .replace(
                "prod = \"DEV_TOKEN NOT_A_SECRET\"",
                "prod = \"NOT_A_SECRET\"",
            ),
    )
    .await?;
    let one = f.push("dev", &[("one", Some("1"))])?;
    let refused = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert!(
        refused.body.to_string().contains("for production deploys"),
        "{}",
        refused.body
    );
    assert!(
        !on_main(&f, &one)?,
        "a refusal never comes after a promotion"
    );
    Ok(())
}

/// A dev deploy gets an optional secret allowed outside the proxy, and runs without it before.
#[tokio::test]
async fn dev_gets_an_optional_secret_once_allowed() -> TestResult {
    let f = fixture(
        "[cd.dev]\n\
         deploy = \"MARKS={marks} sh scripts/cd/deploy.sh\"\n\n\
         [cd.prod]\n\n\
         [cd_optional_secrets]\n\
         dev = \"DEV_TOKEN\"\n",
    )
    .await?;
    let started = f.deploy(&f.alice, "dev", None).await?;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    let run = f
        .ended(started.body["run_id"].as_str().ok_or("id")?)
        .await?;
    let output = run["output"].as_str().unwrap_or_default();
    assert_eq!(run["state"], "passed", "{output}");
    assert!(!output.contains("token-ok"), "{output}");
    assert!(output.contains("not allowed for dev deploys"), "{output}");

    f.allow_secret().await?;
    f.push("dev", &[("next", Some("x"))])?;
    let started = f.deploy(&f.alice, "dev", None).await?;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    let run = f
        .ended(started.body["run_id"].as_str().ok_or("id")?)
        .await?;
    let output = run["output"].as_str().unwrap_or_default();
    assert_eq!(run["state"], "passed", "{output}");
    assert!(
        output.contains("token-ok") && !output.contains(VALUE),
        "{output}"
    );
    assert!(!output.contains("left out"), "{output}");
    Ok(())
}
