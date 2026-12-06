//! Optional CD secrets (SPEC-700 SIG-012): `[cd_optional_secrets]` names secrets an
//! environment's runs get when they exist and are allowed for its stage; any other is left out,
//! the run says so and goes on. A secret named in `secrets` still refuses the run when it is not
//! allowed. End to end with the CD fixture of `support::cd` (real repository, ptyhost, vault).

use crate::support::call;
use crate::support::cd::{BoxResult, Fixture, VALUE, fixture};

use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use yulius_app::ports::store_ext::AutomationStore as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The detail of the `cd.deploy` audit entry of `env`'s run `id`.
async fn audited(f: &Fixture, env: &str, id: &str) -> BoxResult<String> {
    let entries =
        f.h.store
            .automation_audit(&format!("app/{env}"), 20)
            .await?;
    let entry = entries
        .iter()
        .find(|e| {
            e.action == "cd.deploy"
                && e.detail
                    .as_deref()
                    .is_some_and(|d| d.starts_with(&format!("run {id} ")))
        })
        .ok_or_else(|| format!("no cd.deploy entry of run {id}: {entries:?}"))?;
    Ok(entry.detail.clone().unwrap_or_default())
}

/// A person allows the fixture's secret for production deploys (after their two-factor code).
async fn allow_for_production(f: &Fixture) -> BoxResult<()> {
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
    Ok(())
}

/// Starts a deploy of `env` as `who` and returns the ended run and its output.
async fn deployed(
    f: &Fixture,
    who: &crate::support::Creds,
    env: &str,
) -> BoxResult<(Value, String)> {
    let confirm = (env == "prod").then_some("app");
    let started = f.deploy(who, env, confirm).await?;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    let run = f
        .ended(started.body["run_id"].as_str().ok_or("id")?)
        .await?;
    let output = run["output"].as_str().unwrap_or_default().to_owned();
    assert_eq!(run["state"], "passed", "{output}");
    Ok((run, output))
}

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
             agent secret of this project, or not allowed for production deploys); it runs without \
             them"
        ),
        "{output}"
    );
    let audit = audited(&f, "prod", run["run_id"].as_str().ok_or("id")?).await?;
    assert!(
        audit.contains("optional secrets: [DEV_TOKEN (left out) NOT_A_SECRET (left out)]"),
        "{audit}"
    );

    // A person who manages it allows it for production deploys.
    allow_for_production(&f).await?;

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
    let audit = audited(&f, "prod", run["run_id"].as_str().ok_or("id")?).await?;
    assert!(
        audit.contains("optional secrets: [DEV_TOKEN NOT_A_SECRET (left out)]"),
        "{audit}"
    );
    Ok(())
}

/// Each stage keeps its own allowance: dev never gets an optional secret allowed for production
/// deploys only, and production never gets one agents use (allowed outside the proxy), just as
/// for a required secret.
#[tokio::test]
async fn an_optional_secret_reaches_only_the_stage_it_is_allowed_for() -> TestResult {
    let both = "[cd.dev]\n\
         deploy = \"MARKS={marks} sh scripts/cd/deploy.sh\"\n\n\
         [cd.prod]\n\
         promote = true\n\
         verify = \"MARKS={marks} sh scripts/cd/deploy.sh\"\n\n\
         [cd_optional_secrets]\n\
         dev = \"DEV_TOKEN\"\n\
         prod = \"DEV_TOKEN\"\n";

    // Allowed for production deploys only: production gets it, dev does not.
    let f = fixture(both).await?;
    allow_for_production(&f).await?;
    let (_, output) = deployed(&f, &f.alice, "dev").await?;
    assert!(!output.contains("token-ok"), "{output}");
    assert!(
        output.contains("left out of this run: DEV_TOKEN (") && output.contains("for dev deploys"),
        "{output}"
    );
    f.push("dev", &[("one", Some("1"))])?;
    let (_, output) = deployed(&f, &f.bob, "prod").await?;
    assert!(output.contains("token-ok"), "{output}");

    // Allowed outside the proxy (agents use it): dev gets it, production does not.
    let f = fixture(both).await?;
    f.allow_secret().await?;
    let (_, output) = deployed(&f, &f.alice, "dev").await?;
    assert!(output.contains("token-ok"), "{output}");
    let one = f.push("dev", &[("one", Some("1"))])?;
    let (_, output) = deployed(&f, &f.bob, "prod").await?;
    assert!(on_main(&f, &one)?, "promoted without it");
    assert!(!output.contains("token-ok"), "{output}");
    assert!(
        output.contains("left out of this run: DEV_TOKEN (")
            && output.contains("for production deploys"),
        "{output}"
    );
    Ok(())
}

/// Deploys `v<version>`, naming the release; says whether it got the secret.
const RB_DEPLOY: &str = r#"#!/bin/sh
if [ "$DEV_TOKEN" = "dev-deploy-token-9q2w7e5r" ]; then echo token-ok; fi
v="v$(cat version)"
echo "::yulius-release $v"
echo "$v" > "$MARKS/$YULIUS_CD_ENV"
"#;

const RB_VERIFY: &str = r#"#!/bin/sh
want="${YULIUS_CD_RELEASE:-v$(cat version)}"
test "$(cat "$MARKS/$YULIUS_CD_ENV")" = "$want" && echo "verified $want"
"#;

/// Redeploys the release it is given; says whether it got the secret.
const RB_ROLLBACK: &str = r#"#!/bin/sh
if [ "$DEV_TOKEN" = "dev-deploy-token-9q2w7e5r" ]; then echo rollback-token-ok; fi
echo "$YULIUS_CD_RELEASE" > "$MARKS/$YULIUS_CD_ENV"
"#;

/// Waits for the sandbox's first drill to end and returns its output.
async fn first_drill(f: &Fixture) -> BoxResult<String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let overview = f.get("/api/sandboxes/s1/cd").await?;
        let drill = overview["runs"]
            .as_array()
            .ok_or("runs")?
            .iter()
            .find(|r| r["kind"] == "drill" && r["state"] != "running")
            .and_then(|r| r["run_id"].as_str().map(str::to_owned));
        if let Some(id) = drill {
            let run = f.ended(&id).await?;
            let output = run["output"].as_str().unwrap_or_default().to_owned();
            assert_eq!(run["state"], "passed", "{output}");
            return Ok(output);
        }
        if tokio::time::Instant::now() > deadline {
            return Err(format!("no drill: {}", overview["runs"]).into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A drill and a rollback get the optional secrets as a deploy does: left out while not allowed,
/// given once allowed.
#[tokio::test]
async fn drills_and_rollbacks_get_optional_secrets_like_deploys() -> TestResult {
    let f = fixture(
        "[cd.dev]\n\
         deploy = \"MARKS={marks} sh scripts/cd/rb-deploy.sh\"\n\
         verify = \"MARKS={marks} sh scripts/cd/rb-verify.sh\"\n\
         rollback = \"MARKS={marks} sh scripts/cd/rb-rollback.sh\"\n\
         migrations = \"none: the test app keeps no data\"\n\n\
         [cd.prod]\n\n\
         [cd_optional_secrets]\n\
         dev = \"DEV_TOKEN\"\n",
    )
    .await?;
    f.push(
        "dev",
        &[
            ("scripts/cd/rb-deploy.sh", Some(RB_DEPLOY)),
            ("scripts/cd/rb-verify.sh", Some(RB_VERIFY)),
            ("scripts/cd/rb-rollback.sh", Some(RB_ROLLBACK)),
            ("version", Some("1\n")),
        ],
    )?;
    let (_, output) = deployed(&f, &f.alice, "dev").await?;
    assert!(
        output.contains("optional secrets left out of this run: DEV_TOKEN"),
        "{output}"
    );

    // Allowed: the second release's deploy, its drill (back to v1 and forward again) and a
    // person's rollback all get it.
    f.allow_secret().await?;
    f.push("dev", &[("version", Some("2\n"))])?;
    let (_, output) = deployed(&f, &f.alice, "dev").await?;
    assert!(
        output.contains("token-ok") && !output.contains("left out"),
        "{output}"
    );
    let drill = first_drill(&f).await?;
    assert!(
        drill.contains("rollback-token-ok")
            && !drill.contains("left out")
            && !drill.contains(VALUE),
        "{drill}"
    );
    let started = call(
        &f.h.router,
        Method::POST,
        "/api/sandboxes/s1/cd/dev/rollback",
        Some(json!({})),
        &f.alice,
    )
    .await?;
    assert_eq!(started.status, StatusCode::OK, "{}", started.body);
    let run = f
        .ended(started.body["run_id"].as_str().ok_or("id")?)
        .await?;
    let output = run["output"].as_str().unwrap_or_default();
    assert_eq!(run["state"], "passed", "{output}");
    assert!(
        output.contains("rollback-token-ok") && !output.contains("left out"),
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
