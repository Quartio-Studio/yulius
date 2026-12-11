//! Merge-first staging end to end: a project whose `[cd.staging]`
//! is the merge-first target, the real Git adapter and process host deploying it, tasks' agents
//! asking through `cd_deploy`, and the full gate's verdicts recorded at exact revisions.

use crate::support::staging::{gate, recorded_gate_as, sandbox, token};
use std::time::Duration;

use serde_json::{Value, json};
use yulius_app::ports::store::{
    AuditStore as _, SandboxStore as _, TaskStore as _, UserStore as _,
};
use yulius_app::ports::store_ext::{
    CdStore as _, CiStore as _, DeliveryStore as _, StagingChange, StagingRequestRecord,
    StagingStore as _,
};
use yulius_domain::ci::{CiRef, RunState};
use yulius_domain::ids::{SandboxId, TaskId};
use yulius_domain::staging::StagingState;
use yulius_domain::task::TaskStatus;

use crate::support;
use crate::support::cd::{BoxResult, Fixture, TestResult, fixture};

const WAIT: Duration = Duration::from_secs(60);

/// Quick checks and an `after_merge` full suite; `[cd.staging]` deploys and verifies with the
/// fixture's scripts (the marks directory replaces `{marks}`).
fn staging_toml() -> String {
    "[[ci.jobs]]\nname = \"quick\"\ncommand = \"true\"\n\n\
     [[ci.jobs]]\nname = \"full\"\ncommand = \"true\"\nafter_merge = true\n\n\
     [cd.dev]\nabout = \"no dev machine\"\n\n[cd.prod]\nabout = \"nothing yet\"\n\n\
     [cd.staging]\nstage = \"dev\"\nmerge_first = true\n\
     deploy = \"MARKS={marks} sh scripts/cd/deploy.sh\"\n\
     verify = \"MARKS={marks} sh scripts/cd/verify.sh\"\n\
     rollback = \"true\"\nmigrations = \"none: the test app keeps no data\"\n"
        .to_owned()
}

/// [`staging_toml`] for a project whose merge queue a red gate does not stop: there its people
/// get the "nobody repairs" notices of SPEC-624 NTC-010 (a stopped queue routes the repair
/// instead, SPEC-688 GRR-002).
fn unstopped_toml() -> String {
    format!(
        "{}\n[merge_queue]\nstop_on_red_gate = false\n",
        staging_toml()
    )
}

/// A task with a live agent.
async fn agent(f: &Fixture, task: &str) -> TestResult {
    support::seed_task(&f.h, task, "s1", "u-alice", TaskStatus::Running, None).await?;
    support::seed_live_attempt(&f.h, task, &token(task)).await?;
    Ok(())
}

/// A new commit on `dev` that `task`'s pull request landed: its merged revision.
async fn land(f: &Fixture, task: &str, file: &str) -> BoxResult<String> {
    let sha = f.push("dev", &[(file, Some(task))])?;
    f.h.store
        .execute_for_tests(&format!(
            "INSERT INTO task_merges(task_id, sandbox_id, merged_sha, branch, pr_number, head_sha) \
             VALUES ('{task}', 's1', '{sha}', 'dev', NULL, '{sha}')"
        ))
        .await?;
    Ok(sha)
}

/// `task`'s agent asks for staging; the request it was given.
async fn staging_answer(f: &Fixture, task: &str) -> BoxResult<Value> {
    let answer = support::mcp_tool(
        &f.h,
        &token(task),
        "cd_deploy",
        json!({"environment": "staging"}),
    )
    .await?;
    assert_eq!(answer["isError"], false, "{answer}");
    Ok(support::tool_text(&answer))
}

async fn ask(f: &Fixture, task: &str) -> BoxResult<Value> {
    Ok(staging_answer(f, task).await?["staging"].clone())
}

async fn request(f: &Fixture, id: &str) -> BoxResult<StagingRequestRecord> {
    Ok(f.h.store.staging_request(id).await?.ok_or("request")?)
}

/// Rounds of the queue until no run of `[cd.staging]` runs and no request deploys.
async fn settle(f: &Fixture) -> TestResult {
    settle_env(f, "staging").await
}

/// Rounds of `env`'s queue until none of its runs runs and no request deploys.
async fn settle_env(f: &Fixture, env: &str) -> TestResult {
    let sandbox =
        f.h.store
            .sandbox(&SandboxId::parse("s1")?)
            .await?
            .ok_or("s1")?;
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        f.h.app.staging_advance(&sandbox, env).await?;
        let running =
            f.h.store
                .running_cd_runs()
                .await?
                .into_iter()
                .any(|run| run.environment == env);
        let deploying =
            f.h.store
                .pending_staging_requests(&sandbox.id, env)
                .await?
                .iter()
                .any(|r| matches!(r.state, StagingState::Deploying | StagingState::Ready));
        if !running && !deploying {
            return Ok(());
        }
        if tokio::time::Instant::now() > deadline {
            return Err("the staging queue did not settle".into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// What staging serves: the revision its deploy script marked.
fn serving(f: &Fixture) -> BoxResult<String> {
    Ok(std::fs::read_to_string(f.marks.join("staging"))?
        .trim()
        .to_owned())
}

/// The revisions the staging deploys ran, oldest first.
async fn deployed(f: &Fixture) -> BoxResult<Vec<String>> {
    let mut runs: Vec<_> = f
        .h
        .store
        .cd_runs(&SandboxId::parse("s1")?, 100)
        .await?
        .into_iter()
        .filter(|run| {
            run.environment == "staging" && run.kind == yulius_domain::rollback::CdRunKind::Deploy
        })
        .collect();
    runs.reverse();
    Ok(runs.into_iter().map(|run| run.sha).collect())
}

/// #1817: production's deploy is refused only for its unproven commit (dev's last drill ran at
/// another tree), and the dev deploy that would prove it cannot start because `[cd.dev]` is the
/// merge-first staging target: dev's head is a new commit with the staged revision's tree. The
/// answer names both refusals, production waits for nothing, and no CD run is added.
#[tokio::test]
async fn a_merge_first_dev_that_cannot_prove_production_names_both_refusals() -> TestResult {
    let toml = [
        "[[ci.jobs]]",
        "name = \"quick\"",
        "command = \"true\"",
        "",
        "[[ci.jobs]]",
        "name = \"full\"",
        "command = \"true\"",
        "after_merge = true",
        "",
        "[cd.dev]",
        "merge_first = true",
        "deploy = \"MARKS={marks} sh scripts/cd/deploy.sh\"",
        "verify = \"MARKS={marks} sh scripts/cd/verify.sh\"",
        "rollback = \"true\"",
        "migrations = \"none: the test app keeps no data\"",
        "",
        "[cd.prod]",
        "promote = true",
        "deploy = \"true\"",
        "rollback = \"true\"",
        "migrations = \"none: no data\"",
        "",
    ]
    .join("\n");
    let f = fixture(&toml).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    gate(&f, &r1, RunState::Passed).await?;
    let asked = support::mcp_tool(
        &f.h,
        &token("t1"),
        "cd_deploy",
        json!({"environment": "dev"}),
    )
    .await?;
    assert_eq!(asked["isError"], false, "{asked}");
    settle_env(&f, "dev").await?;
    // A passed drill of dev at another tree (the first commit).
    f.prove("main").await?;
    // dev's head: a new commit with the staged revision's tree.
    support::git(&f.work, &["checkout", "-q", "-B", "dev", "origin/dev"])?;
    support::git(
        &f.work,
        &["commit", "-q", "--allow-empty", "-m", "same tree"],
    )?;
    support::git(&f.work, &["push", "-q", "origin", "HEAD:dev"])?;
    let runs = || async {
        Ok::<_, Box<dyn std::error::Error>>(
            f.get("/api/sandboxes/s1/cd").await?["runs"]
                .as_array()
                .map_or(0, Vec::len),
        )
    };
    let before = runs().await?;

    let refused = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(refused.status.as_u16(), 409, "{}", refused.body);
    let message = refused.body["error"]["message"]
        .as_str()
        .unwrap_or_default();
    assert!(
        message.starts_with(
            "nothing ran: rollback is not proven for this commit: the last rollback drill of dev ran at"
        ),
        "{message}"
    );
    assert!(
        message.contains(
            "; dev could not be deployed to prove it: nothing ran: [cd.dev] is the merge-first staging target"
        ),
        "{message}"
    );
    let overview = f.get("/api/sandboxes/s1/cd").await?;
    let prod = overview["environments"]
        .as_array()
        .ok_or("environments")?
        .iter()
        .find(|e| e["name"] == "prod")
        .ok_or("prod")?;
    assert_eq!(prod["rollback"]["waiting"], Value::Null, "{prod}");
    assert_eq!(runs().await?, before, "no CD run was added");
    Ok(())
}

/// A gate run with the same retained test blocks the CI executor records.
async fn named_gate(f: &Fixture, revision: &str, tests: &[&str]) -> BoxResult<String> {
    let run = gate(f, revision, RunState::Failed).await?;
    let blocks = tests
        .iter()
        .map(|name| format!("---- {name} stdout ----\nassertion failed\n"))
        .collect::<Vec<_>>()
        .join("\n");
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_jobs SET failures = '{blocks}' WHERE id = '{run}-full'"
        ))
        .await?;
    Ok(run)
}

#[tokio::test]
async fn inherited_gate_receipts_preserve_the_origin_and_leave_finished_tasks_quiet() -> TestResult
{
    let f = fixture(&staging_toml()).await?;
    let mut inherited = Vec::new();
    let mut origin = String::new();
    let mut owner = String::new();
    for task in ["breaker", "later1", "later2", "later3", "mixed"] {
        agent(&f, task).await?;
        let revision = land(&f, task, task).await?;
        let tests: &[&str] = if task == "mixed" {
            &["delivery::gate", "store::writes"]
        } else {
            &["delivery::gate"]
        };
        let run = named_gate(&f, &revision, tests).await?;
        if task == "mixed" {
            f.h.store.execute_for_tests(&format!("UPDATE ci_jobs SET state = 'cancelled', reason = 'stopped early: job full failed', failures = '---- ui::dialog stdout ----' WHERE id = '{run}-quick'")).await?;
        }
        let row = ask(&f, task).await?;
        settle(&f).await?;
        let id = row["id"].as_str().ok_or("request id")?;
        let receipt = request(&f, id).await?;
        let note = receipt.note.as_deref().ok_or("failure attribution")?;
        assert!(note.contains("delivery::gate"), "{note}");
        if task == "breaker" {
            origin = revision;
            owner = format!(
                "task #{}",
                f.h.store
                    .task(&yulius_domain::ids::TaskId::parse(task)?)
                    .await?
                    .ok_or("task")?
                    .number
            );
            assert_eq!(receipt.state, StagingState::GateFailed);
        } else {
            assert!(
                note.contains(&origin[..12]) && note.contains(&owner),
                "{note}"
            );
            if task == "mixed" {
                assert_eq!(receipt.state, StagingState::GateFailed);
                assert!(
                    note.contains("store::writes") && note.contains("ui::dialog"),
                    "{note}"
                );
            } else {
                assert_eq!(receipt.state.as_str(), "inherited");
                inherited.push(id.to_owned());
            }
        }
    }
    // Their turns ended: a finished task mid-turn is decided once it is idle.
    for task in ["breaker", "later1", "later2", "later3", "mixed"] {
        f.h.store
            .set_activity(
                &TaskId::parse(task)?,
                Some(yulius_domain::task::Activity::Waiting),
                f.h.app.now(),
            )
            .await?;
    }
    assert_eq!(f.h.app.tell_staging_outcomes().await, 0);
    assert!(
        f.h.store.untold_staging_requests().await?.is_empty(),
        "recorded outcomes of finished tasks must consume no session input"
    );
    for id in ["breaker", "later1", "later2", "later3", "mixed"] {
        assert_eq!(f.h.store.attempts(&TaskId::parse(id)?).await?.len(), 1);
    }
    agent(&f, "fix").await?;
    let fix = land(&f, "fix", "fix").await?;
    gate(&f, &fix, RunState::Passed).await?;
    ask(&f, "fix").await?;
    settle(&f).await?;
    f.h.app.tell_staging_outcomes().await;
    for id in inherited {
        let receipt = request(&f, &id).await?;
        assert_eq!(receipt.state, StagingState::Included);
        assert!(
            receipt
                .note
                .as_deref()
                .is_some_and(|n| n.contains(&fix[..12]) && n.contains(&origin[..12])),
            "{receipt:?}"
        );
        assert!(receipt.told, "a carried delivery must not wake its task");
    }
    Ok(())
}

#[tokio::test]
async fn a_closed_merge_owners_failed_test_reaches_the_project_without_a_staging_request()
-> TestResult {
    let f = fixture(&staging_toml()).await?;
    support::seed_task(&f.h, "closed", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let revision = land(&f, "closed", "closed").await?;
    let run = named_gate(&f, &revision, &["flaky::result"]).await?;
    agent(&f, "answered").await?;
    f.h.store
        .execute_for_tests("UPDATE tasks SET activity='waiting' WHERE id='answered'")
        .await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    for view in [
        f.get("/api/sandboxes/s1/ci").await?,
        f.get("/api/status").await?,
    ] {
        let notices = view
            .get("gate_notices")
            .unwrap_or(&view["sandboxes"][0]["gate_notices"]);
        assert!(
            notices.to_string().contains("flaky::result") && notices.to_string().contains(&run),
            "{notices}"
        );
    }
    let fix = f.push("dev", &[("fixed", Some("yes"))])?;
    gate(&f, &fix, RunState::Passed).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let status = f.get("/api/status").await?;
    assert_eq!(status["sandboxes"][0]["gate_notices"], json!([]));
    Ok(())
}

/// A failure nobody repairs is one notice `gate:<test>` for the
/// project's people, posted once across ticks and removed once the gate passes.
#[tokio::test]
async fn an_unrepaired_failure_is_one_keyed_notice_until_it_passes() -> TestResult {
    use yulius_app::ports::store::UserStore as _;
    let f = fixture(&unstopped_toml()).await?;
    support::seed_task(&f.h, "closed", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let revision = land(&f, "closed", "closed").await?;
    named_gate(&f, &revision, &["flaky::result"]).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let alice =
        f.h.store
            .user(&yulius_domain::ids::UserId::parse("u-alice")?)
            .await?
            .ok_or("alice")?;
    let sandbox = sandbox(&f).await?;
    let gate_notices = || async {
        Ok::<_, Box<dyn std::error::Error>>(
            f.h.app
                .notices_for(&alice, Some(&sandbox.id))
                .await?
                .into_iter()
                .filter(|n| n.key.as_str().starts_with("gate:"))
                .map(|n| (n.id, n.key.to_string(), n.expires_at))
                .collect::<Vec<_>>(),
        )
    };
    f.h.app.tell_gate_repairs(&sandbox).await?;
    let first = gate_notices().await?;
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0].1, "gate:flaky::result");
    assert_eq!(first[0].2, None, "it waits until repaired");
    let status = f.get("/api/status").await?;
    assert_eq!(
        status["sandboxes"][0]["gate_notices"][0]["key"], "gate:flaky::result",
        "{status}"
    );
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert_eq!(
        gate_notices().await?,
        first,
        "the next tick posts nothing new"
    );

    let fix = f.push("dev", &[("fixed", Some("yes"))])?;
    gate(&f, &fix, RunState::Passed).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert!(gate_notices().await?.is_empty());
    Ok(())
}

/// SPEC-688 GRR-002 to GRR-006: while a red gate stops the merge queue, the people get no
/// notice per failing test and no working task is the repair's. The person of a breaker that
/// has ended is asked at once, and once; for a breaker with no session to take the message and
/// for a failure no task is named for, the person and the project's owner are asked after the
/// grace of ten ticks; `merge_queue` says who is asked; every request is gone at the first tick
/// after the gate passed, and nothing stays routed.
#[tokio::test]
async fn a_stopped_queue_asks_the_person_who_can_act_once() -> TestResult {
    use yulius_app::ports::store::UserStore as _;
    let f = fixture(&staging_toml()).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    let sandbox = sandbox(&f).await?;
    let alice =
        f.h.store
            .user(&yulius_domain::ids::UserId::parse("u-alice")?)
            .await?
            .ok_or("alice")?;
    let number = |task: &'static str| {
        let store = &f.h.store;
        async move {
            use yulius_app::ports::store::TaskStore as _;
            Ok::<_, Box<dyn std::error::Error>>(
                store
                    .task(&yulius_domain::ids::TaskId::parse(task)?)
                    .await?
                    .ok_or("task")?
                    .number,
            )
        }
    };
    let notices = |prefix: &'static str| {
        let (store, sandbox, now) = (&f.h.app.deps.store, &sandbox.id, f.h.app.now());
        async move {
            Ok::<_, Box<dyn std::error::Error>>(
                store
                    .notices_by_prefix(Some(sandbox), prefix, now)
                    .await?
                    .into_iter()
                    .map(|n| (n.key.to_string(), n.title, n.user, n.decision, n.category))
                    .collect::<Vec<_>>(),
            )
        }
    };
    // A closed task's merge broke one test: its person is asked at once.
    support::seed_task(&f.h, "closed", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let first = land(&f, "closed", "closed").await?;
    named_gate(&f, &first, &["flaky::result"]).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let closed = number("closed").await?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    let asked = notices("merge-stop:").await?;
    assert_eq!(
        asked,
        [(
            format!("merge-stop:task-{closed}"),
            format!("Task #{closed}'s merge turned the gate of `dev` red, and the task has ended"),
            Some(alice.id.clone()),
            true,
            yulius_domain::notify::NoticeKind::NeedsYou,
        )]
    );
    assert!(notices("gate:").await?.is_empty(), "no notice per test");
    let detail = f.h.app.notices_for(&alice, Some(&sandbox.id)).await?;
    let detail = detail[0].detail.clone().unwrap_or_default();
    assert!(
        detail.contains("`flaky::result`")
            && detail.contains("no armed pull request waits on it yet")
            && detail.contains("ends by itself when the gate is green"),
        "{detail}"
    );
    // The CI and Status pages still show the failure: nobody was told to repair it.
    let status = f.get("/api/status").await?;
    assert_eq!(
        status["sandboxes"][0]["gate_notices"][0]["key"], "gate:flaky::result",
        "{status}"
    );

    // A later merge of a running task without a session breaks a second test, and a revision
    // nobody's merge made a third: asked after the grace, each once.
    agent(&f, "live").await?;
    let second = land(&f, "live", "live").await?;
    named_gate(&f, &second, &["flaky::result", "live::broke"]).await?;
    let third = f.push("dev", &[("untracked", Some("by hand"))])?;
    named_gate(
        &f,
        &third,
        &["flaky::result", "live::broke", "nobody::broke"],
    )
    .await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let live = number("live").await?;
    for _ in 1..yulius_app::notice_producers::GATE_GRACE_TICKS {
        assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
        assert_eq!(notices("merge-stop:").await?, asked, "within the grace");
    }
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    let all = notices("merge-stop:").await?;
    let mut titles: Vec<&str> = all.iter().map(|n| n.1.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(
        titles,
        [
            format!("Task #{closed}'s merge turned the gate of `dev` red, and the task has ended"),
            format!(
                "Task #{live}'s merge turned the gate of `dev` red, and the task has no live \
                 session"
            ),
            "The gate of `dev` is red and no task is named for it".to_owned(),
        ]
    );
    assert!(
        all.iter().all(|n| n.2 == Some(alice.id.clone()) && n.3),
        "each to its person, here the project's owner too: {all:?}"
    );
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert_eq!(notices("merge-stop:").await?, all, "asked once");
    assert!(notices("gate:").await?.is_empty());
    // What the Superagent reads in `merge_queue`.
    let ctx = yulius_app::auth::AuthContext {
        user: alice.clone(),
        csrf_token: None,
        session_hash: None,
        token: None,
    };
    let queue = f.h.app.merge_queue_for_person(&ctx, &sandbox.id).await?;
    let routing = &queue["stop"]["routing"];
    assert_eq!(routing["told"], json!([]), "{queue}");
    assert_eq!(
        routing["asked"].as_array().map(Vec::len),
        Some(3),
        "{queue}"
    );
    assert_eq!(routing["asked"][0]["person"], "alice", "{queue}");
    let mut about: Vec<Value> = routing["asked"]
        .as_array()
        .ok_or("asked")?
        .iter()
        .map(|asked| asked["task"].clone())
        .collect();
    about.sort_by_key(|task| task.as_u64().unwrap_or(0));
    assert_eq!(about, [json!(null), json!(closed), json!(live)], "{queue}");
    // A restart of Yulius counts every grace anew and asks nobody twice: a request stays as it
    // was posted while its cause holds (review round 1 of slice 2).
    let posted = || {
        let (store, sandbox, now) = (&f.h.app.deps.store, &sandbox.id, f.h.app.now());
        async move {
            Ok::<_, Box<dyn std::error::Error>>(
                store
                    .notices_by_prefix(Some(sandbox), "merge-stop:", now)
                    .await?
                    .into_iter()
                    .map(|n| (n.key.to_string(), n.id))
                    .collect::<Vec<_>>(),
            )
        }
    };
    let before = posted().await?;
    let restarted = yulius_app::context::App::new(f.h.app.config.clone(), f.h.app.deps.clone());
    assert_eq!(restarted.tell_gate_repairs(&sandbox).await?, 0);
    assert_eq!(posted().await?, before, "the same requests after a restart");
    assert!(
        std::fs::read_to_string(f.h.app.config.data_dir.join("gate-routes.json"))?.contains("s1"),
        "the stop is routed"
    );

    // A fix passes: every request ends by itself.
    let fix = f.push("dev", &[("fixed", Some("yes"))])?;
    gate(&f, &fix, RunState::Passed).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert!(notices("merge-stop:").await?.is_empty());
    assert_eq!(
        std::fs::read_to_string(f.h.app.config.data_dir.join("gate-routes.json"))?,
        "{}"
    );
    Ok(())
}

/// The titles of the stop's requests in `s1`, sorted, each with the person it is for.
async fn stop_requests(
    f: &Fixture,
) -> BoxResult<Vec<(String, Option<yulius_domain::ids::UserId>)>> {
    let mut asked: Vec<_> =
        f.h.app
            .deps
            .store
            .notices_by_prefix(Some(&SandboxId::parse("s1")?), "merge-stop:", f.h.app.now())
            .await?
            .into_iter()
            .map(|notice| (notice.title, notice.user))
            .collect();
    asked.sort();
    Ok(asked)
}

/// The merge queue's stop in `sandbox`, read past what was kept for the queue.
async fn stop_now(
    f: &Fixture,
    sandbox: &yulius_app::model::SandboxRecord,
) -> Option<yulius_domain::merge_queue::MergeStop> {
    f.h.clock
        .0
        .fetch_add(16_000, std::sync::atomic::Ordering::SeqCst);
    f.h.app.merge_stop(sandbox).await
}

/// The number of task `id`.
async fn number_of(f: &Fixture, id: &str) -> BoxResult<u32> {
    Ok(f.h
        .store
        .task(&TaskId::parse(id)?)
        .await?
        .ok_or("task")?
        .number)
}

/// SPEC-688 GRR-003, AC-5 (reviews of slice 2: the states no test had): a breaker that only a
/// person brings back (parked, archived, deleted) asks at once; one that may still take the
/// message by itself (not started yet, waiting for a person, paused, holding a typed prompt for
/// a decision) asks after the grace of ten ticks, each with its reason. A breaker whose owner
/// is disabled asks the project's owner, and with that person disabled too the request goes
/// to the project's people.
#[tokio::test]
async fn each_state_of_a_breaker_asks_its_person_at_its_time() -> TestResult {
    use yulius_app::ports::store::UserStore as _;
    let f = fixture(&staging_toml()).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    let sandbox = sandbox(&f).await?;
    let alice = yulius_domain::ids::UserId::parse("u-alice")?;
    support::seed_task(&f.h, "parked", "s1", "u-alice", TaskStatus::Parked, None).await?;
    agent(&f, "archived").await?;
    support::seed_task(&f.h, "queued", "s1", "u-alice", TaskStatus::Queued, None).await?;
    agent(&f, "flagged").await?;
    agent(&f, "paused").await?;
    agent(&f, "held").await?;
    f.h.app
        .deps
        .store
        .set_person_pause(
            &TaskId::parse("paused")?,
            &alice,
            &yulius_domain::ids::AttemptId::parse("a-paused")?,
            f.h.app.now(),
        )
        .await?;
    f.h.app
        .deps
        .store
        .insert_hold(&yulius_app::intake::HoldRecord {
            id: "scope-decision".into(),
            task_id: TaskId::parse("held")?,
            class: yulius_domain::intake::PromptClass::NewScope,
            prompt: "Support another platform".into(),
            prompt_sha256: "0".repeat(64),
            percent: 91,
            typed_by: Some(alice.clone()),
            state: yulius_app::intake::hold_state::PENDING.into(),
            created_at: f.h.app.now(),
            resolved_by: None,
            resolved_at: None,
            new_task_id: None,
        })
        .await?;
    support::seed_task(&f.h, "bobs", "s1", "u-bob", TaskStatus::Closed, None).await?;
    support::seed_task(&f.h, "gone", "s1", "u-bob", TaskStatus::Closed, None).await?;
    f.h.store
        .execute_for_tests(
            "UPDATE tasks SET archived_at = 1 WHERE id = 'archived'; \
             UPDATE tasks SET activity = 'needs_attention' WHERE id = 'flagged'; \
             UPDATE users SET disabled_at = 1 WHERE id = 'u-bob'",
        )
        .await?;
    // Each task's merge breaks one more test of the gate.
    let mut failing: Vec<String> = Vec::new();
    for task in [
        "parked", "archived", "queued", "flagged", "paused", "held", "bobs", "gone",
    ] {
        let revision = land(&f, task, task).await?;
        failing.push(format!("{task}::broke"));
        let names: Vec<&str> = failing.iter().map(String::as_str).collect();
        named_gate(&f, &revision, &names).await?;
    }
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    // One of them was deleted since.
    let gone = number_of(&f, "gone").await?;
    f.h.store
        .execute_for_tests("DELETE FROM tasks WHERE id = 'gone'")
        .await?;
    let title = |number: u32, why: &str| {
        format!("Task #{number}'s merge turned the gate of `dev` red, and the task {why}")
    };
    let (parked, archived, queued, flagged, bobs) = (
        number_of(&f, "parked").await?,
        number_of(&f, "archived").await?,
        number_of(&f, "queued").await?,
        number_of(&f, "flagged").await?,
        number_of(&f, "bobs").await?,
    );
    let (paused, held) = (number_of(&f, "paused").await?, number_of(&f, "held").await?);
    let mut at_once = vec![
        (title(parked, "is parked"), Some(alice.clone())),
        (title(archived, "is archived"), Some(alice.clone())),
        (
            title(bobs, "has ended"),
            Some(alice.clone()), // its owner is disabled: the project's owner
        ),
        (title(gone, "no longer exists"), Some(alice.clone())),
    ];
    at_once.sort();
    for _ in 1..yulius_app::notice_producers::GATE_GRACE_TICKS {
        assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
        assert_eq!(stop_requests(&f).await?, at_once, "within the grace");
    }
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    let mut after_grace = at_once.clone();
    after_grace.push((title(queued, "is not running yet"), Some(alice.clone())));
    after_grace.push((
        title(flagged, "waits for a person itself"),
        Some(alice.clone()),
    ));
    after_grace.push((title(paused, "is paused"), Some(alice.clone())));
    after_grace.push((
        title(held, "holds a typed prompt for a decision"),
        Some(alice.clone()),
    ));
    after_grace.sort();
    assert_eq!(stop_requests(&f).await?, after_grace);

    // Nobody to ask by name: the request is the project's people's.
    let g = fixture(&staging_toml()).await?;
    let repo = g.h.app.config.data_dir.join("sandboxes/s1/repo");
    let sandbox = crate::support::staging::sandbox(&g).await?;
    support::seed_task(&g.h, "bobs", "s1", "u-bob", TaskStatus::Closed, None).await?;
    g.h.store
        .execute_for_tests("UPDATE users SET disabled_at = 1 WHERE id IN ('u-bob', 'u-alice')")
        .await?;
    assert!(
        g.h.store
            .user(&alice)
            .await?
            .is_some_and(|user| user.disabled_at.is_some())
    );
    let revision = land(&g, "bobs", "bobs").await?;
    named_gate(&g, &revision, &["bobs::broke"]).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    assert_eq!(g.h.app.tell_gate_repairs(&sandbox).await?, 0);
    let bobs = number_of(&g, "bobs").await?;
    assert_eq!(
        stop_requests(&g).await?,
        [(title(bobs, "has ended"), None)],
        "for the project's people"
    );
    Ok(())
}

/// SPEC-688 GRR-003 (review round 2 of slice 2): a told breaker whose repair merged is asked
/// nothing about while a gate run of the branch is on its way, also when its task ended since
/// (closed here; a finished task is parked after half an hour) and when the landed revision of
/// its repair is not confirmed yet (its delivery says merged). With no gate run for ten ticks
/// its person is asked to have the repair judged, not told that the task "has ended"; that
/// request ends when a run is on its way, and a red verdict on the repair asks about the ended
/// task at once.
#[tokio::test]
async fn an_ended_breaker_whose_repair_merged_waits_for_its_verdict() -> TestResult {
    use yulius_app::delivery::DeliveryRecord;
    use yulius_domain::delivery::DeliveryStage;
    let f = fixture(&staging_toml()).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    let sandbox = sandbox(&f).await?;
    support::seed_task(&f.h, "closed", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let revision = land(&f, "closed", "closed").await?;
    named_gate(&f, &revision, &["closed::broke"]).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let closed = number_of(&f, "closed").await?;
    let stop = stop_now(&f, &sandbox).await.ok_or("stopped")?;
    // It was told while it ran. Since then its repair merged and its person closed it.
    std::fs::write(
        f.h.app.config.data_dir.join("gate-routes.json"),
        json!({"s1": {"told": {closed.to_string(): {"key": stop.breaker_key(closed), "landed": revision}}}})
            .to_string(),
    )?;
    assert!(
        f.h.app
            .deps
            .store
            .transition_delivery(
                &DeliveryStage::None,
                &DeliveryRecord {
                    task_id: TaskId::parse("closed")?,
                    pr_number: Some(7),
                    stage: DeliveryStage::MergedIntegration,
                    updated_at: f.h.app.now(),
                },
            )
            .await?
    );
    let repair = f.push("dev", &[("repair", Some("yes"))])?;
    let judging = gate(&f, &repair, RunState::Running).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    for _ in 0..12 {
        assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
        assert!(
            stop_requests(&f).await?.is_empty(),
            "the gate judges its repair"
        );
    }
    // The run is cancelled, and nothing judges the repair: asked after the grace, once.
    finish(&f, &judging, RunState::Cancelled, &[]).await?;
    for _ in 1..yulius_app::notice_producers::GATE_GRACE_TICKS {
        assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
        assert!(stop_requests(&f).await?.is_empty(), "within the grace");
    }
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert_eq!(
        stop_requests(&f).await?,
        [(
            format!(
                "Task #{closed}'s merge turned the gate of `dev` red, and the task merged a \
                 repair, and no verdict of the gate on it is known"
            ),
            Some(yulius_domain::ids::UserId::parse("u-alice")?)
        )]
    );
    // Its person has the run started again: a verdict is on its way, and that request ends.
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET state = 'running' WHERE id = '{judging}'"
        ))
        .await?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert!(stop_requests(&f).await?.is_empty(), "it is being judged");
    // The landing is confirmed and the run judges the repair red. The task has ended and
    // cannot be told that the gate is still red: its person is asked at once, once, and what
    // was judged is kept with what it was told.
    f.h.store
        .execute_for_tests(&format!(
            "INSERT INTO task_merges(task_id, sandbox_id, merged_sha, branch, pr_number, head_sha) \
             VALUES ('closed', 's1', '{repair}', 'dev', 7, '{repair}')"
        ))
        .await?;
    finish(&f, &judging, RunState::Failed, &["closed::broke"]).await?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    let ended = [(
        format!("Task #{closed}'s merge turned the gate of `dev` red, and the task has ended"),
        Some(yulius_domain::ids::UserId::parse("u-alice")?),
    )];
    assert_eq!(stop_requests(&f).await?, ended);
    let kept = std::fs::read_to_string(f.h.app.config.data_dir.join("gate-routes.json"))?;
    assert!(kept.contains("\"judged\":\"#7\""), "{kept}");
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert_eq!(stop_requests(&f).await?, ended, "asked once");
    // That run is started again: while it runs, the stop reads the older red verdict, which
    // did not judge the repair, and a gate run is on its way. What was judged is kept, so the
    // request is not taken away and posted a second time (second review of #1873).
    let posted = || async {
        BoxResult::Ok(
            f.h.app
                .deps
                .store
                .notices_by_prefix(Some(&sandbox.id), "merge-stop:", f.h.app.now())
                .await?
                .into_iter()
                .map(|notice| notice.id)
                .collect::<Vec<_>>(),
        )
    };
    let before = posted().await?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET state = 'running' WHERE id = '{judging}'"
        ))
        .await?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert_eq!(stop_requests(&f).await?, ended, "it was judged");
    assert_eq!(posted().await?, before, "the same notice");
    Ok(())
}

/// SPEC-688 GRR-004 (review round 1 of slice 2): a red verdict whose range is still narrowed
/// stops the queue with nobody named. While a gate run of the branch is on its way, the
/// attribution may still come, and nobody is asked; with no run on its way for ten ticks the
/// project's owner is asked once; the request stays when a run starts again, and ends when the
/// narrowing names the breaker.
#[tokio::test]
async fn an_unnamed_failure_asks_the_owner_once_no_gate_run_is_on_its_way() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    for task in ["a", "b", "c"] {
        agent(&f, task).await?;
    }
    let base = f.push("dev", &[("base", Some("base"))])?;
    gate(&f, &base, RunState::Passed).await?;
    let a = land(&f, "a", "a").await?;
    let b = land(&f, "b", "b").await?;
    let c = land(&f, "c", "c").await?;
    let judging_c = gate(&f, &c, RunState::Running).await?;
    for task in ["a", "b", "c"] {
        ask(&f, task).await?;
    }
    let sandbox = sandbox(&f).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    finish(&f, &judging_c, RunState::Failed, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(
        stop_now(&f, &sandbox).await.map(|stop| stop.breakers()),
        Some(Vec::new()),
        "stopped, nobody named"
    );
    // The narrowing run is on its way: twelve ticks, and nobody is asked.
    let middle = candidate(&f, &b).await?.ok_or("the narrowing run")?;
    let routes = f.h.app.config.data_dir.join("gate-routes.json");
    for _ in 0..12 {
        assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
        assert!(stop_requests(&f).await?.is_empty(), "it is being narrowed");
    }
    assert!(
        std::fs::read_to_string(&routes)?.contains("\"s1\""),
        "the stop is routed"
    );
    // The narrowing run is cancelled and nothing else runs: after ten ticks the owner is asked.
    finish(&f, &middle, RunState::Cancelled, &[]).await?;
    for _ in 1..yulius_app::notice_producers::GATE_GRACE_TICKS {
        assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
        assert!(stop_requests(&f).await?.is_empty(), "within the grace");
    }
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    // The request for the failure nobody is named for, with the notice it is.
    let unnamed = || async {
        BoxResult::Ok(
            f.h.app
                .deps
                .store
                .notices_by_prefix(Some(&sandbox.id), "merge-stop:unnamed", f.h.app.now())
                .await?
                .into_iter()
                .map(|notice| (notice.id, notice.title, notice.user))
                .collect::<Vec<_>>(),
        )
    };
    let asked = unnamed().await?;
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(
        (asked[0].1.as_str(), asked[0].2.clone()),
        (
            "The gate of `dev` is red and no task is named for it",
            Some(yulius_domain::ids::UserId::parse("u-alice")?)
        )
    );
    // A run starts again: the request stays as it is, and is not posted a second time.
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET state = 'running' WHERE id = '{middle}'"
        ))
        .await?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert_eq!(unnamed().await?, asked, "the same notice");
    // The narrowing names b: the request for nobody ends at the next tick.
    finish(&f, &middle, RunState::Failed, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    let oldest = candidate(&f, &a).await?.ok_or("the older half")?;
    finish(&f, &oldest, RunState::Passed, &[]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(
        stop_now(&f, &sandbox).await.map(|stop| stop.breakers()),
        Some(vec![number_of(&f, "b").await?])
    );
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert!(
        stop_requests(&f)
            .await?
            .iter()
            .all(|(title, _)| !title.contains("no task is named")),
        "named now"
    );
    Ok(())
}

/// SPEC-688 GRR-005 (review round 1 of slice 2): a stop that cannot be read for one tick is
/// not a stop that ended. The tick is deferred: the requests stay, what was told is kept, and
/// no working task is told that it owns the repair.
#[tokio::test]
async fn a_stop_that_cannot_be_read_changes_nothing() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    let sandbox = sandbox(&f).await?;
    support::seed_task(&f.h, "closed", "s1", "u-alice", TaskStatus::Closed, None).await?;
    agent(&f, "worker").await?;
    let revision = land(&f, "closed", "closed").await?;
    named_gate(&f, &revision, &["closed::broke"]).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    let asked = stop_requests(&f).await?;
    assert_eq!(asked.len(), 1, "{asked:?}");
    let routes = f.h.app.config.data_dir.join("gate-routes.json");
    let routed = std::fs::read_to_string(&routes)?;

    // Between the tick's read of the failures and its read of the stop, the clone is gone.
    let away = repo.with_extension("away");
    {
        let (repo, away) = (repo.clone(), away.clone());
        yulius_app::race::on(
            yulius_app::race::Point::GateFailuresRead,
            &repo.clone(),
            move || {
                std::fs::rename(&repo, &away).unwrap_or_else(|err| panic!("the clone: {err}"));
            },
        );
    }
    let deferred = f.h.app.tell_gate_repairs(&sandbox).await;
    std::fs::rename(&away, &repo)?;
    assert!(deferred.is_err(), "the tick is deferred: {deferred:?}");
    assert_eq!(stop_requests(&f).await?, asked, "the requests stay");
    assert_eq!(std::fs::read_to_string(&routes)?, routed, "the route stays");
    // Read again, the stop goes on as it was.
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert_eq!(stop_requests(&f).await?, asked);
    Ok(())
}

/// SPEC-688 GRR-002, GRR-003, GRR-005 (review round 1 of slice 2): with two breakers, each is
/// asked for itself, and the pages hide only the failure of the one that was told. A breaker
/// whose failure a later verdict no longer shows is forgotten, and its request ends, while the
/// other's stays as it is. A request left behind without its route (its file was not saved
/// before a restart) is removed at the first tick after the next start.
#[tokio::test]
async fn two_breakers_are_routed_apart_and_a_leftover_request_is_swept() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    let sandbox = sandbox(&f).await?;
    for task in ["first", "second"] {
        support::seed_task(&f.h, task, "s1", "u-alice", TaskStatus::Closed, None).await?;
    }
    let one = land(&f, "first", "first").await?;
    named_gate(&f, &one, &["first::broke"]).await?;
    let two = land(&f, "second", "second").await?;
    named_gate(&f, &two, &["first::broke", "second::broke"]).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let (first, second) = (
        number_of(&f, "first").await?,
        number_of(&f, "second").await?,
    );
    // The first was told (its session took the message before it ended).
    let stop = stop_now(&f, &sandbox).await.ok_or("stopped")?;
    assert_eq!(stop.breakers(), [first, second]);
    let routes = f.h.app.config.data_dir.join("gate-routes.json");
    std::fs::write(
        &routes,
        json!({"s1": {"told": {first.to_string(): {"key": stop.breaker_key(first), "landed": one}}}})
            .to_string(),
    )?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    let title = |number: u32| {
        format!("Task #{number}'s merge turned the gate of `dev` red, and the task has ended")
    };
    let alice = Some(yulius_domain::ids::UserId::parse("u-alice")?);
    assert_eq!(
        stop_requests(&f).await?,
        [
            (title(first), alice.clone()),
            (title(second), alice.clone())
        ]
    );
    let status = f.get("/api/status").await?;
    let shown: Vec<&str> = status["sandboxes"][0]["gate_notices"]
        .as_array()
        .ok_or("notices")?
        .iter()
        .filter_map(|notice| notice["test"].as_str())
        .collect();
    assert_eq!(
        shown,
        ["second::broke"],
        "the told breaker's failure is its own now: {status}"
    );

    // A later verdict no longer shows the first's failure: it is forgotten, its request ends.
    let ids = || async {
        BoxResult::Ok(
            f.h.app
                .deps
                .store
                .notices_by_prefix(Some(&sandbox.id), "merge-stop:", f.h.app.now())
                .await?
                .into_iter()
                .map(|notice| (notice.key.to_string(), notice.id))
                .collect::<Vec<_>>(),
        )
    };
    let before = ids().await?;
    let three = f.push("dev", &[("half", Some("fixed"))])?;
    named_gate(&f, &three, &["second::broke"]).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert_eq!(stop_requests(&f).await?, [(title(second), alice.clone())]);
    let after = ids().await?;
    assert_eq!(
        after,
        before
            .into_iter()
            .filter(|(key, _)| *key == format!("merge-stop:task-{second}"))
            .collect::<Vec<_>>(),
        "the second's request is the one posted before"
    );
    assert!(
        !std::fs::read_to_string(&routes)?.contains(&format!("\"{first}\"")),
        "forgotten"
    );

    // The gate passes: nothing is asked or routed.
    let fix = f.push("dev", &[("fixed", Some("yes"))])?;
    gate(&f, &fix, RunState::Passed).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert!(stop_requests(&f).await?.is_empty());
    // A request without its route: this server looked at the project already; the next start
    // looks once more, and removes it.
    let (leftover, _) = stop.breaker_request(first, "has ended", "dev", &[]);
    f.h.app
        .post_notice(yulius_app::notices::NewNotice {
            to: alice.clone(),
            decision: true,
            ..yulius_app::notices::NewNotice::new(
                Some(sandbox.id.clone()),
                yulius_domain::notice::NoticeKey::parse(&format!("merge-stop:task-{first}"))?,
                yulius_domain::notify::NoticeKind::NeedsYou,
                yulius_domain::notice::NoticeTone::Warn,
                leftover,
            )
        })
        .await?;
    assert_eq!(f.h.app.tell_gate_repairs(&sandbox).await?, 0);
    assert_eq!(stop_requests(&f).await?.len(), 1, "not looked for again");
    let next = yulius_app::context::App::new(f.h.app.config.clone(), f.h.app.deps.clone());
    assert_eq!(next.tell_gate_repairs(&sandbox).await?, 0);
    assert!(stop_requests(&f).await?.is_empty(), "swept after a start");
    Ok(())
}

/// A project with a working task does not tell its people
/// "nobody repairs it" while that task is only momentarily unable to take the notice (no
/// session to type into, a draft, typing); a test name posting changes is posted once.
#[tokio::test]
async fn a_momentarily_busy_worker_raises_no_gate_notice() -> TestResult {
    use yulius_app::ports::store::UserStore as _;
    let f = fixture(&unstopped_toml()).await?;
    support::seed_task(&f.h, "closed", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let revision = land(&f, "closed", "closed").await?;
    let long = format!("suite::a  spaced {}", "x".repeat(300));
    named_gate(&f, &revision, &[long.as_str()]).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let alice =
        f.h.store
            .user(&yulius_domain::ids::UserId::parse("u-alice")?)
            .await?
            .ok_or("alice")?;
    let sandbox = sandbox(&f).await?;
    let gate_ids = || async {
        Ok::<_, Box<dyn std::error::Error>>(
            f.h.app
                .notices_for(&alice, Some(&sandbox.id))
                .await?
                .into_iter()
                .filter(|n| n.key.as_str().starts_with("gate:"))
                .map(|n| n.id)
                .collect::<Vec<_>>(),
        )
    };
    // Nobody works: one notice, and the next tick keeps it although posting cut its name.
    f.h.app.tell_gate_repairs(&sandbox).await?;
    let first = gate_ids().await?;
    assert_eq!(first.len(), 1);
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert_eq!(gate_ids().await?, first, "a normalised name is no news");
    // A task works in the project but cannot take the repair yet (no session to type into),
    // as after a restart with a fresh grace count: the notice told stays, the same one, until a
    // worker can take it; nothing is told again (review round 3 of #1711).
    agent(&f, "worker").await?;
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert_eq!(gate_ids().await?, first, "kept within the grace period");
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert_eq!(gate_ids().await?, first, "no flapping");
    Ok(())
}

/// Review round 3 of #1711: a green branch ends the grace count, so a new failure soon after
/// waits its own grace period instead of being told at once.
#[tokio::test]
async fn a_green_branch_starts_the_grace_period_again() -> TestResult {
    use yulius_app::ports::store::UserStore as _;
    let f = fixture(&unstopped_toml()).await?;
    support::seed_task(&f.h, "closed", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let revision = land(&f, "closed", "closed").await?;
    named_gate(&f, &revision, &["flaky::result"]).await?;
    agent(&f, "worker").await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let alice =
        f.h.store
            .user(&yulius_domain::ids::UserId::parse("u-alice")?)
            .await?
            .ok_or("alice")?;
    let sandbox = sandbox(&f).await?;
    let gate_count = || async {
        Ok::<_, Box<dyn std::error::Error>>(
            f.h.app
                .notices_for(&alice, Some(&sandbox.id))
                .await?
                .into_iter()
                .filter(|n| n.key.as_str().starts_with("gate"))
                .count(),
        )
    };
    for _ in 1..yulius_app::notice_producers::GATE_GRACE_TICKS {
        f.h.app.tell_gate_repairs(&sandbox).await?;
    }
    let fix = f.push("dev", &[("fixed", Some("yes"))])?;
    gate(&f, &fix, RunState::Passed).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    f.h.app.tell_gate_repairs(&sandbox).await?;
    let broken = f.push("dev", &[("broken", Some("again"))])?;
    named_gate(&f, &broken, &["other::test"]).await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert_eq!(gate_count().await?, 0, "a new grace period");
    // ...which, run to its end, tells the new failure: the 0 above was a grace period, not a
    // failure missed (review round 5 of #1711).
    for _ in 1..yulius_app::notice_producers::GATE_GRACE_TICKS {
        f.h.app.tell_gate_repairs(&sandbox).await?;
    }
    assert_eq!(gate_count().await?, 1);
    Ok(())
}

/// Review round 2 of #1711: a worker that stays unable to take the repair for the grace period
/// (here: no session at all) no longer hides the failure from the project's people.
#[tokio::test]
async fn a_worker_unavailable_past_the_grace_period_raises_the_gate_notice() -> TestResult {
    use yulius_app::ports::store::UserStore as _;
    let f = fixture(&unstopped_toml()).await?;
    support::seed_task(&f.h, "closed", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let revision = land(&f, "closed", "closed").await?;
    named_gate(&f, &revision, &["flaky::result"]).await?;
    agent(&f, "worker").await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let alice =
        f.h.store
            .user(&yulius_domain::ids::UserId::parse("u-alice")?)
            .await?
            .ok_or("alice")?;
    let sandbox = sandbox(&f).await?;
    let gate = || async {
        Ok::<_, Box<dyn std::error::Error>>(
            f.h.app
                .notices_for(&alice, Some(&sandbox.id))
                .await?
                .into_iter()
                .filter(|n| n.key.as_str().starts_with("gate:"))
                .count(),
        )
    };
    for _ in 1..yulius_app::notice_producers::GATE_GRACE_TICKS {
        f.h.app.tell_gate_repairs(&sandbox).await?;
        assert_eq!(gate().await?, 0, "within the grace period");
    }
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert_eq!(gate().await?, 1, "past it, the people hear of it");
    Ok(())
}

/// Review of #1711: a red branch with many failing tests gives at most twenty notices and one
/// that counts the rest, stable across ticks.
#[tokio::test]
async fn many_unrepaired_failures_are_bounded_notices() -> TestResult {
    use yulius_app::ports::store::UserStore as _;
    let f = fixture(&unstopped_toml()).await?;
    support::seed_task(&f.h, "closed", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let revision = land(&f, "closed", "closed").await?;
    let names: Vec<String> = (0..25).map(|n| format!("suite::t{n:02}")).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    named_gate(&f, &revision, &refs).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let alice =
        f.h.store
            .user(&yulius_domain::ids::UserId::parse("u-alice")?)
            .await?
            .ok_or("alice")?;
    let sandbox = sandbox(&f).await?;
    let gate = || async {
        let mut list: Vec<(String, String)> =
            f.h.app
                .notices_for(&alice, Some(&sandbox.id))
                .await?
                .into_iter()
                .filter(|n| n.key.as_str().starts_with("gate"))
                .map(|n| (n.id, n.key.to_string()))
                .collect();
        list.sort();
        Ok::<_, Box<dyn std::error::Error>>(list)
    };
    f.h.app.tell_gate_repairs(&sandbox).await?;
    let first = gate().await?;
    assert_eq!(first.len(), 21, "{first:?}");
    assert!(
        first.iter().any(|(_, key)| key == "gates:more"),
        "{first:?}"
    );
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert_eq!(gate().await?, first, "stable across ticks");
    Ok(())
}

#[tokio::test]
async fn a_later_candidate_waits_for_the_older_full_gate() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "older").await?;
    agent(&f, "later").await?;
    let older = land(&f, "older", "older").await?;
    let judging = gate(&f, &older, RunState::Running).await?;
    ask(&f, "older").await?;
    let later = land(&f, "later", "later").await?;
    ask(&f, "later").await?;
    let sandbox = sandbox(&f).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert!(
        f.h.store
            .ci_runs_for_sha(&sandbox.id, &later)
            .await?
            .is_empty()
    );
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET state = 'failed' WHERE id = '{judging}'"
        ))
        .await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    let runs = f.h.store.ci_runs_for_sha(&sandbox.id, &later).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].reference, CiRef::Candidate(later));
    Ok(())
}

#[tokio::test]
async fn a_passed_rerun_clears_a_missing_owners_notice_and_resets_test_ownership() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let orphan = f.push("dev", &[("old", Some("old"))])?;
    named_gate(&f, &orphan, &["delivery::gate"]).await?;
    let descendant = f.push("dev", &[("later", Some("later"))])?;
    let run = named_gate(&f, &descendant, &["delivery::gate"]).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let notices = f.get("/api/status").await?["sandboxes"][0]["gate_notices"].clone();
    assert_eq!(notices[0]["revision"], orphan);
    assert_eq!(notices[0]["run_id"], run);
    let rerun = support::call(
        &f.h.router,
        axum::http::Method::POST,
        &format!("/api/sandboxes/s1/ci/runs/{run}/rerun"),
        None,
        &f.alice,
    )
    .await?;
    assert_eq!(rerun.status, axum::http::StatusCode::OK, "{}", rerun.body);
    assert_eq!(rerun.body["sha"], descendant);
    let rerun_id = rerun.body["id"].as_str().ok_or("rerun id")?;
    assert_eq!(
        f.get("/api/status").await?["sandboxes"][0]["gate_notices"],
        notices
    );
    f.h.store
        .transition_ci_run(
            rerun_id,
            &[RunState::Queued],
            RunState::Passed,
            &Default::default(),
        )
        .await?;
    assert_eq!(
        f.get("/api/status").await?["sandboxes"][0]["gate_notices"],
        json!([])
    );
    agent(&f, "new").await?;
    let new = land(&f, "new", "new").await?;
    named_gate(&f, &new, &["delivery::gate"]).await?;
    let asked = ask(&f, "new").await?;
    settle(&f).await?;
    let row = request(&f, asked["id"].as_str().ok_or("id")?).await?;
    assert_eq!(row.state, StagingState::GateFailed);
    assert!(
        row.note
            .as_deref()
            .is_some_and(|note| note.contains("new failures: delivery::gate"))
    );
    Ok(())
}

#[tokio::test]
async fn an_inherited_verification_step_waits_and_receives_its_inclusion() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let first = f.push("dev", &[("first", Some("first"))])?;
    named_gate(&f, &first, &["delivery::gate"]).await?;
    agent(&f, "verify").await?;
    let later = land(&f, "verify", "later").await?;
    named_gate(&f, &later, &["delivery::gate"]).await?;
    let task = TaskId::parse("verify")?;
    crate::support::pr_watch::leave_verification_step(&f.h.app, &task).await?;
    ask(&f, "verify").await?;
    settle(&f).await?;
    assert_eq!(
        f.h.store.task_staging_wait(&task).await?,
        Some(StagingState::Inherited)
    );
    agent(&f, "fix").await?;
    let fix = land(&f, "fix", "fix").await?;
    gate(&f, &fix, RunState::Passed).await?;
    ask(&f, "fix").await?;
    settle(&f).await?;
    assert!(
        f.h.store
            .untold_staging_requests()
            .await?
            .iter()
            .any(|r| r.task_id.as_ref() == Some(&task) && r.state == StagingState::Included)
    );
    Ok(())
}

#[tokio::test]
async fn a_partial_later_gate_keeps_the_unknown_job_and_offers_its_current_run() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let first = f.push("dev", &[("first", Some("first"))])?;
    gate(&f, &first, RunState::Error).await?;
    let later = f.push("dev", &[("later", Some("later"))])?;
    let run = named_gate(&f, &later, &["ui::fresh"]).await?;
    f.h.store.execute_for_tests(&format!("UPDATE ci_jobs SET state='cancelled',reason='stopped early: job quick failed',failures=NULL WHERE id='{run}-full';
        UPDATE ci_jobs SET state='failed',failures='---- ui::fresh stdout ----' WHERE id='{run}-quick'")).await?;
    crate::support::git(
        &f.h.app.config.data_dir.join("sandboxes/s1/repo"),
        &["fetch", "-q", "origin"],
    )?;
    let status = f.get("/api/status").await?;
    let notices = status["sandboxes"][0]["gate_notices"]
        .as_array()
        .ok_or("notices")?;
    assert!(
        notices
            .iter()
            .any(|n| n["test"] == "full" && n["revision"] == first && n["run_id"] == run)
    );
    assert!(
        notices
            .iter()
            .any(|n| n["test"] == "ui::fresh" && n["revision"] == later && n["run_id"] == run)
    );
    Ok(())
}

#[tokio::test]
async fn unsuccessful_reruns_keep_unresolved_jobs_at_the_same_revision_after_retention()
-> TestResult {
    let f = fixture(&staging_toml()).await?;
    let sha = f.push("dev", &[("broken", Some("broken"))])?;
    let first = gate(&f, &sha, RunState::Error).await?;
    let project = sandbox(&f).await?;
    crate::support::git(
        &f.h.app.config.data_dir.join("sandboxes/s1/repo"),
        &["fetch", "-q", "origin"],
    )?;
    let mut current = String::new();
    for retry in 1..=2 {
        current = format!("rerun-{retry}");
        let (mut run, mut quick) = crate::support::pr_watch::run(
            &project.id,
            &current,
            &sha,
            RunState::Failed,
            None,
            f.h.app.now().0 + retry,
        );
        run.reference = CiRef::Branch("dev".into());
        quick.name = "quick".into();
        quick.key = quick.name.clone();
        let mut full = quick.clone();
        full.id = format!("{current}-full");
        full.name = "full".into();
        full.key = full.name.clone();
        full.ordinal = 1;
        full.state = RunState::Cancelled;
        full.failures = None;
        full.reason = Some("stopped early: job quick failed".into());
        let quick_id = quick.id.clone();
        f.h.store.insert_ci_run(&run, &[quick, full]).await?;
        f.h.store
            .transition_ci_job(
                &quick_id,
                &[RunState::Failed],
                RunState::Failed,
                &yulius_app::ci::CiJobUpdate {
                    failures: Some("---- ui::fresh stdout ----".into()),
                    ..Default::default()
                },
            )
            .await?;
    }
    for prune in [false, true] {
        if prune {
            f.h.store.prune_ci_runs(0, f.h.app.now()).await?;
            assert!(f.h.store.ci_run(&first).await?.is_none());
            assert!(f.h.store.ci_run("rerun-1").await?.is_none());
        }
        let notices = f.get("/api/status").await?["sandboxes"][0]["gate_notices"].clone();
        assert_eq!(notices.as_array().ok_or("notices")?.len(), 2, "{notices}");
        for test in ["full", "ui::fresh"] {
            assert!(
                notices
                    .as_array()
                    .ok_or("notices")?
                    .iter()
                    .any(|n| n["test"] == test && n["revision"] == sha && n["run_id"] == current),
                "{notices}"
            );
        }
    }
    let (mut pass, job) = crate::support::pr_watch::run(
        &project.id,
        "passing-rerun",
        &sha,
        RunState::Passed,
        None,
        f.h.app.now().0 + 3,
    );
    pass.reference = CiRef::Branch("dev".into());
    f.h.store.insert_ci_run(&pass, &[job]).await?;
    assert_eq!(
        f.get("/api/status").await?["sandboxes"][0]["gate_notices"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn rerunning_an_ancestor_keeps_the_archived_red_heads_notice_and_rerun_target() -> TestResult
{
    let f = fixture(&staging_toml()).await?;
    let earlier = f.push("dev", &[("earlier", Some("earlier"))])?;
    let passed = gate(&f, &earlier, RunState::Passed).await?;
    agent(&f, "owner").await?;
    let head = land(&f, "owner", "broken").await?;
    let failed = named_gate(&f, &head, &["suite::broken"]).await?;
    crate::support::git(
        &f.h.app.config.data_dir.join("sandboxes/s1/repo"),
        &["fetch", "-q", "origin"],
    )?;
    let replay = support::call(
        &f.h.router,
        axum::http::Method::POST,
        &format!("/api/sandboxes/s1/ci/runs/{passed}/rerun"),
        None,
        &f.alice,
    )
    .await?;
    assert_eq!(replay.body["sha"], earlier);
    let replay_id = replay.body["id"].as_str().ok_or("ancestor rerun")?;
    f.h.store
        .transition_ci_run(
            replay_id,
            &[RunState::Queued],
            RunState::Passed,
            &Default::default(),
        )
        .await?;
    f.h.store.prune_ci_runs(0, f.h.app.now()).await?;
    assert!(f.h.store.ci_run(&failed).await?.is_none());
    let owner =
        f.h.store
            .task(&TaskId::parse("owner")?)
            .await?
            .ok_or("owner")?
            .number;
    for view in [
        f.get("/api/status").await?,
        f.get("/api/sandboxes/s1/ci").await?,
    ] {
        let notices = view
            .get("gate_notices")
            .unwrap_or(&view["sandboxes"][0]["gate_notices"]);
        assert_eq!(
            *notices,
            json!([{"key":"gate:suite::broken","test":"suite::broken","merge_task":owner,"revision":head,"run_id":failed}])
        );
    }
    let path = format!("/api/sandboxes/s1/ci/runs/{failed}");
    assert_eq!(f.get(&path).await?["sha"], head);
    let retry = support::call(
        &f.h.router,
        axum::http::Method::POST,
        &format!("{path}/rerun"),
        None,
        &f.alice,
    )
    .await?;
    assert_eq!(retry.status, axum::http::StatusCode::OK, "{}", retry.body);
    assert_eq!(retry.body["sha"], head);
    Ok(())
}

#[tokio::test]
async fn a_passed_retry_closes_its_failure_while_a_sibling_job_fails() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let origin = f.push("dev", &[("first", Some("first"))])?;
    named_gate(&f, &origin, &["full::retried"]).await?;
    agent(&f, "later").await?;
    let later = land(&f, "later", "later").await?;
    let run = named_gate(&f, &later, &["full::retried"]).await?;
    f.h.store.execute_for_tests(&format!(
        "UPDATE ci_jobs SET state='passed' WHERE id='{run}-full';
         UPDATE ci_jobs SET state='failed', failures='---- quick::new stdout ----' WHERE id='{run}-quick'"
    )).await?;
    let asked = ask(&f, "later").await?;
    settle(&f).await?;
    let receipt = request(&f, asked["id"].as_str().ok_or("receipt")?).await?;
    let note = receipt.note.ok_or("gate receipt")?;
    assert!(
        note.contains("quick::new") && !note.contains("full::retried"),
        "{note}"
    );
    let status = f.get("/api/status").await?;
    let notices = status["sandboxes"][0]["gate_notices"]
        .as_array()
        .ok_or("notices")?;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["test"], "quick::new");
    assert_eq!(notices[0]["revision"], later);
    Ok(())
}

#[tokio::test]
async fn a_red_descendant_records_inheritance_from_observed_and_unobserved_jobs() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "origin").await?;
    let origin = land(&f, "origin", "broken").await?;
    let first = named_gate(&f, &origin, &["full::broken"]).await?;
    f.h.store.execute_for_tests(&format!("UPDATE ci_jobs SET state='failed', failures='---- quick::broken stdout ----' WHERE id='{first}-quick'")).await?;
    let number =
        f.h.store
            .task(&TaskId::parse("origin")?)
            .await?
            .ok_or("origin")?
            .number;
    for (task, state) in [("skipped", "skipped"), ("short", "cancelled")] {
        agent(&f, task).await?;
        let sha = land(&f, task, task).await?;
        let run = gate(&f, &sha, RunState::Failed).await?;
        f.h.store.execute_for_tests(&format!("UPDATE ci_jobs SET state='{state}', failures=NULL, reason='stopped early: job quick failed' WHERE id='{run}-full';
            UPDATE ci_jobs SET state='failed', failures='---- quick::broken stdout ----' WHERE id='{run}-quick'")).await?;
        let asked = ask(&f, task).await?;
        settle(&f).await?;
        let receipt = request(&f, asked["id"].as_str().ok_or("receipt")?).await?;
        assert_eq!(receipt.state, StagingState::Inherited, "{receipt:?}");
        let note = receipt.note.ok_or("inheritance note")?;
        for test in ["full::broken", "quick::broken"] {
            assert!(
                note.contains(&format!("{test} from {} (task #{number})", &origin[..12])),
                "{note}"
            );
        }
    }
    agent(&f, "mixed").await?;
    let sha = land(&f, "mixed", "mixed").await?;
    let run = gate(&f, &sha, RunState::Failed).await?;
    f.h.store.execute_for_tests(&format!("UPDATE ci_jobs SET state='skipped', failures=NULL WHERE id='{run}-full';
        UPDATE ci_jobs SET state='failed', failures='---- quick::new stdout ----' WHERE id='{run}-quick'")).await?;
    let asked = ask(&f, "mixed").await?;
    settle(&f).await?;
    let receipt = request(&f, asked["id"].as_str().ok_or("mixed receipt")?).await?;
    assert_eq!(receipt.state, StagingState::GateFailed);
    let note = receipt.note.ok_or("mixed note")?;
    assert!(
        note.contains("new failures: quick::new")
            && note.contains(&format!(
                "full::broken from {} (task #{number})",
                &origin[..12]
            )),
        "{note}"
    );
    assert!(!note.contains("quick::broken"), "{note}");
    Ok(())
}

#[tokio::test]
async fn a_green_rerun_that_skips_an_unresolved_job_keeps_the_notice_and_staging_wait() -> TestResult
{
    let f = fixture(&staging_toml()).await?;
    agent(&f, "owner").await?;
    let sha = land(&f, "owner", "broken").await?;
    let first = gate(&f, &sha, RunState::Error).await?;
    let project = sandbox(&f).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    for id in ["skip-one", "skip-two"] {
        let (mut run, quick) = crate::support::pr_watch::run(
            &project.id,
            id,
            &sha,
            RunState::Passed,
            None,
            f.h.app.now().0,
        );
        run.reference = CiRef::Branch("dev".into());
        let mut skipped = quick.clone();
        skipped.name = "full".into();
        skipped.key = skipped.name.clone();
        skipped.id = format!("{id}-skipped");
        skipped.ordinal = 1;
        skipped.state = RunState::Skipped;
        f.h.store.insert_ci_run(&run, &[quick, skipped]).await?;
    }
    for prune in [false, true] {
        if prune {
            f.h.store.prune_ci_runs(0, f.h.app.now()).await?;
            assert!(f.h.store.ci_run(&first).await?.is_none());
            assert!(f.h.store.ci_run("skip-one").await?.is_none());
        }
        let notices = f.get("/api/status").await?["sandboxes"][0]["gate_notices"].clone();
        assert_eq!(notices[0]["test"], "full", "{notices}");
        assert_eq!(notices[0]["run_id"], "skip-two");
    }
    agent(&f, "later").await?;
    let descendant = land(&f, "later", "later").await?;
    let later = gate(&f, &descendant, RunState::Passed).await?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_jobs SET state='skipped' WHERE id='{later}-full'"
        ))
        .await?;
    let asked = ask(&f, "later").await?;
    settle(&f).await?;
    let receipt = request(&f, asked["id"].as_str().ok_or("receipt")?).await?;
    assert_eq!(receipt.state, StagingState::Inherited, "{receipt:?}");
    assert!(
        receipt
            .note
            .as_deref()
            .is_some_and(|n| n.contains("full") && n.contains(&sha[..12]))
    );
    agent(&f, "fix").await?;
    let fix = land(&f, "fix", "fixed").await?;
    gate(&f, &fix, RunState::Passed).await?;
    ask(&f, "fix").await?;
    settle(&f).await?;
    assert_eq!(
        request(&f, &receipt.id).await?.state,
        StagingState::Included
    );
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    assert_eq!(
        f.get("/api/status").await?["sandboxes"][0]["gate_notices"],
        json!([])
    );
    Ok(())
}

#[tokio::test]
async fn pruning_a_manually_cancelled_candidate_preserves_its_verdict_and_rerun() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "owner").await?;
    let sha = land(&f, "owner", "merge").await?;
    let stopped = gate(&f, &sha, RunState::Cancelled).await?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET reference='candidate/' || sha WHERE id='{stopped}'"
        ))
        .await?;
    f.h.store.prune_ci_runs(0, f.h.app.now()).await?;
    let id = ask(&f, "owner").await?;
    f.h.app
        .staging_advance(&sandbox(&f).await?, "staging")
        .await?;
    let row = request(&f, id["id"].as_str().ok_or("receipt")?).await?;
    assert_eq!(row.state, StagingState::GateFailed, "{row:?}");
    assert_eq!(row.ci_run_id.as_deref(), Some(stopped.as_str()));
    let project = sandbox(&f).await?;
    f.h.app.ci_sync_sandbox(&project).await?;
    assert_eq!(
        f.h.store.ci_runs_for_sha(&project.id, &sha).await?.len(),
        1,
        "inventory must also honor the cancelled suite"
    );
    let notes = f.get("/api/status").await?["sandboxes"][0]["gate_notices"].clone();
    assert_eq!(notes[0]["run_id"], stopped);
    let rerun = support::call(
        &f.h.router,
        axum::http::Method::POST,
        &format!("/api/sandboxes/s1/ci/runs/{stopped}/rerun"),
        None,
        &f.alice,
    )
    .await?;
    assert_eq!(rerun.body["sha"], sha);
    let rerun_id = rerun.body["id"].as_str().ok_or("rerun id")?;
    f.h.store.execute_for_tests(&format!(
        "UPDATE ci_jobs SET state='passed' WHERE run_id='{rerun_id}';
         UPDATE ci_jobs SET state='failed', failures='---- suite::broken stdout ----' WHERE run_id='{rerun_id}' AND name='full';
         UPDATE ci_runs SET state='failed' WHERE id='{rerun_id}'"
    )).await?;
    for view in [
        f.get("/api/status").await?,
        f.get("/api/sandboxes/s1/ci").await?,
    ] {
        let notices = view
            .get("gate_notices")
            .unwrap_or(&view["sandboxes"][0]["gate_notices"]);
        assert_eq!(notices.as_array().ok_or("notices")?.len(), 1, "{notices}");
        assert_eq!(notices[0]["test"], "suite::broken");
        assert_eq!(notices[0]["run_id"], rerun_id);
    }
    agent(&f, "later").await?;
    let later = land(&f, "later", "later").await?;
    named_gate(&f, &later, &["suite::broken"]).await?;
    let asked = ask(&f, "later").await?;
    settle(&f).await?;
    let receipt = request(&f, asked["id"].as_str().ok_or("later receipt")?).await?;
    assert_eq!(receipt.state, StagingState::Inherited);
    let note = receipt.note.ok_or("inheritance")?;
    assert!(
        note.contains("suite::broken") && !note.contains("cancelled"),
        "{note}"
    );
    Ok(())
}

#[tokio::test]
async fn a_pruned_gate_and_deleted_task_still_identify_the_inherited_test() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    support::seed_task(&f.h, "old", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let old = land(&f, "old", "old").await?;
    let first = named_gate(&f, &old, &["delivery::gate"]).await?;
    let number =
        f.h.store
            .task(&TaskId::parse("old")?)
            .await?
            .ok_or("old")?
            .number;
    f.h.store
        .execute_for_tests("DELETE FROM tasks WHERE id = 'old'")
        .await?;
    agent(&f, "later").await?;
    let later = land(&f, "later", "later").await?;
    let live_run = named_gate(&f, &later, &["delivery::gate"]).await?;
    f.h.store.prune_ci_runs(0, f.h.app.now()).await?;
    assert!(f.h.store.ci_run(&first).await?.is_none());
    let row = ask(&f, "later").await?;
    settle(&f).await?;
    let receipt = request(&f, row["id"].as_str().ok_or("id")?).await?;
    assert_eq!(receipt.state.as_str(), "inherited");
    let note = receipt.note.ok_or("note")?;
    assert!(
        note.contains(&format!("task #{number}")) && note.contains(&old[..12]),
        "{note}"
    );
    let notices = f.get("/api/status").await?["sandboxes"][0]["gate_notices"].clone();
    assert_eq!(
        notices,
        json!([{ "key": "gate:delivery::gate", "test": "delivery::gate", "revision": old, "run_id": live_run, "merge_task": number }])
    );
    Ok(())
}

#[tokio::test]
async fn two_requests_for_one_failed_landing_record_the_same_merge_origin() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "landing").await?;
    agent(&f, "duplicate").await?;
    let sha = land(&f, "landing", "landing").await?;
    f.h.store.execute_for_tests(&format!("INSERT INTO task_merges(task_id,sandbox_id,merged_sha,branch,head_sha) VALUES ('duplicate','s1','{sha}','dev','{sha}')")).await?;
    named_gate(&f, &sha, &["delivery::gate"]).await?;
    ask(&f, "landing").await?;
    let other = ask(&f, "duplicate").await?;
    settle(&f).await?;
    assert_eq!(
        request(&f, other["id"].as_str().ok_or("id")?)
            .await?
            .state
            .as_str(),
        "inherited"
    );
    let recipients = f.h.store.untold_staging_requests().await?;
    assert_eq!(recipients.len(), 1);
    assert_eq!(
        recipients[0].task_id.as_ref().map(TaskId::as_str),
        Some("landing")
    );
    Ok(())
}

/// SPEC-575 acceptance (failed candidate, then a fix; a duplicate request): a task's request
/// deploys its merged revision once its full gate passed. A later task's failing candidate is
/// reported with its run id while staging keeps serving the earlier release. Its fix lands,
/// passes and is the revision verified there. Asking again answers with the same request and
/// deploys nothing.
#[tokio::test]
async fn a_failing_candidate_leaves_staging_on_its_release_and_the_fix_deploys() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    agent(&f, "t2").await?;

    // Nothing merged yet: nothing to deploy.
    let early = support::mcp_tool(
        &f.h,
        &token("t1"),
        "cd_deploy",
        json!({"environment": "staging"}),
    )
    .await?;
    assert_eq!(early["isError"], true, "{early}");
    assert!(early.to_string().contains("merged nothing"), "{early}");
    // Nobody deploys the staging target's head directly.
    let direct = f.deploy(&f.alice, "staging", None).await?;
    assert!(
        direct
            .body
            .to_string()
            .contains("merge-first staging target"),
        "{}",
        direct.body
    );

    let r1 = land(&f, "t1", "one.txt").await?;
    let ci1 = gate(&f, &r1, RunState::Passed).await?;
    let first = ask(&f, "t1").await?;
    assert_eq!(first["revision"], r1.as_str(), "{first}");
    assert_eq!(first["state"], "testing", "{first}");
    settle(&f).await?;
    let one = request(&f, first["id"].as_str().ok_or("id")?).await?;
    assert_eq!(one.state, StagingState::Verified, "{one:?}");
    assert_eq!(one.ci_run_id.as_deref(), Some(ci1.as_str()));
    let release1 = one.cd_run_id.clone().ok_or("deploy run")?;
    assert_eq!(f.ended(&release1).await?["commit"], r1.as_str());
    assert_eq!(serving(&f)?, r1);

    // t2's merged candidate fails its full gate: staging stays on r1, the task reads why.
    let r2 = land(&f, "t2", "two.txt").await?;
    let ci2 = gate(&f, &r2, RunState::Failed).await?;
    let failing = ask(&f, "t2").await?;
    settle(&f).await?;
    let failed = request(&f, failing["id"].as_str().ok_or("id")?).await?;
    assert_eq!(failed.state, StagingState::GateFailed, "{failed:?}");
    assert_eq!(failed.ci_run_id.as_deref(), Some(ci2.as_str()));
    let note = failed.note.clone().unwrap_or_default();
    assert!(
        note.contains(&ci2) && note.contains("full") && note.contains("staging did not change"),
        "{note}"
    );
    assert_eq!(
        serving(&f)?,
        r1,
        "staging still serves the last verified release"
    );
    assert_eq!(
        deployed(&f).await?,
        std::slice::from_ref(&r1),
        "the failing candidate never deployed"
    );
    // Asking again for the same failing revision deploys nothing: it is fixed forward.
    assert!(f.h.store.mark_staging_told(&failed).await?);
    let repeated = staging_answer(&f, "t2").await?;
    assert_eq!(repeated["staging"]["id"], failing["id"]);
    let text = repeated["text"].as_str().ok_or("receipt text")?;
    assert!(
        text.contains("working task assigned the repair") && text.contains(&ci2),
        "{text}"
    );
    assert!(
        !text.contains("End this turn") && !text.contains("wakes the task"),
        "{text}"
    );

    // The fix lands at r3 and passes: that tested revision is the one verified on staging.
    let r3 = land(&f, "t2", "fix.txt").await?;
    let ci3 = gate(&f, &r3, RunState::Passed).await?;
    let fixed = ask(&f, "t2").await?;
    assert_ne!(fixed["id"], failing["id"]);
    settle(&f).await?;
    let three = request(&f, fixed["id"].as_str().ok_or("id")?).await?;
    assert_eq!(three.state, StagingState::Verified, "{three:?}");
    assert_eq!(three.ci_run_id.as_deref(), Some(ci3.as_str()));
    let release3 = three.cd_run_id.clone().ok_or("deploy run")?;
    assert_eq!(f.ended(&release3).await?["commit"], r3.as_str());
    assert_eq!(serving(&f)?, r3);
    assert_eq!(deployed(&f).await?, [r1.clone(), r3.clone()]);

    // A duplicate request is the same request; nothing deploys again.
    assert!(f.h.store.mark_staging_told(&three).await?);
    let again = staging_answer(&f, "t2").await?;
    assert_eq!(again["staging"]["id"], fixed["id"]);
    let text = again["text"].as_str().ok_or("receipt text")?;
    assert!(
        text.contains("this task's staging deployment is done") && !text.contains("wakes the task"),
        "{text}"
    );
    assert_eq!(again["staging"]["state"], "verified");
    settle(&f).await?;
    assert_eq!(deployed(&f).await?, [r1.clone(), r3.clone()]);

    // The queue as people and agents read it, with its run and revision ids.
    let overview = f.get("/api/sandboxes/s1/cd").await?;
    let staging = overview["environments"]
        .as_array()
        .ok_or("environments")?
        .iter()
        .find(|env| env["name"] == "staging")
        .ok_or("staging")?["staging"]
        .clone();
    assert_eq!(staging["verified"], r3.as_str(), "{staging}");
    let states: Vec<(&str, &str)> = staging["requests"]
        .as_array()
        .ok_or("requests")?
        .iter()
        .map(|r| {
            (
                r["revision"].as_str().unwrap_or_default(),
                r["state"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        states,
        [
            (r3.as_str(), "verified"),
            (r2.as_str(), "gate_failed"),
            (r1.as_str(), "verified")
        ],
        "{staging}"
    );
    let status = support::mcp_tool(&f.h, &token("t2"), "cd_status", json!({})).await?;
    let text = support::tool_text(&status)["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        text.contains(&format!("verified revision {}", &r3[..12]))
            && text.contains(&format!(
                "request {} task #",
                fixed["id"].as_str().unwrap_or("?")
            ))
            && text.contains(&format!("CI run {ci2}"))
            && text.contains(&format!("CD run {release3}")),
        "{text}"
    );
    Ok(())
}

/// A previously admitted request loses its gate before any run is queued. Restoring CI
/// leaves that revision's decision final. The next delivery can be judged on its own gate.
#[tokio::test]
async fn a_gate_failure_without_a_run_directs_the_task_to_a_new_landing() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let revision = land(&f, "t1", "one.txt").await?;
    let sandbox = sandbox(&f).await?;
    let pending = StagingRequestRecord {
        id: "sr_without_gate".into(),
        sandbox_id: sandbox.id.clone(),
        task_id: Some(TaskId::parse("t1")?),
        environment: "staging".into(),
        revision,
        state: StagingState::Testing,
        ci_run_id: None,
        cd_run_id: None,
        attempts: 0,
        note: None,
        requested_by: "task:1".into(),
        told: false,
        created_at: f.h.app.now(),
        updated_at: f.h.app.now(),
    };
    assert!(f.h.store.insert_staging_request(&pending).await?);
    let mut no_ci = f.h.app.config.clone();
    no_ci.ci.enabled = false;
    let disabled = yulius_app::context::App::new(no_ci, f.h.app.deps.clone());
    disabled.staging_advance(&sandbox, "staging").await?;
    let failed = request(&f, &pending.id).await?;
    assert_eq!(failed.state, StagingState::GateFailed);
    assert!(failed.ci_run_id.is_none());

    let repeated = staging_answer(&f, "t1").await?;
    assert_eq!(repeated["staging"]["id"], pending.id);
    let text = repeated["text"].as_str().ok_or("terminal receipt")?;
    assert!(
        text.contains("no CI run") && text.contains("working task to restore the gate"),
        "{text}"
    );
    assert!(deployed(&f).await?.is_empty());

    let fixed = land(&f, "t1", "restored-gate.txt").await?;
    gate(&f, &fixed, RunState::Passed).await?;
    let next = ask(&f, "t1").await?;
    assert_ne!(next["id"], pending.id);
    settle(&f).await?;
    assert_eq!(serving(&f)?, fixed);
    Ok(())
}

/// SPEC-575 acceptance (concurrent tasks, a retried deploy): a deploy lost to a restart is
/// tried again and verified. Two tasks asking together deploy in revision order, never back to
/// an older revision. A delivery staging already contains is answered without a deploy. Each
/// task has exactly one successful staging deployment.
#[tokio::test]
async fn a_lost_deploy_is_retried_and_concurrent_tasks_deploy_in_revision_order() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    for task in ["t1", "t2", "t3"] {
        agent(&f, task).await?;
    }
    let r1 = land(&f, "t1", "one.txt").await?;
    gate(&f, &r1, RunState::Passed).await?;
    let first = ask(&f, "t1").await?;
    let id1 = first["id"].as_str().ok_or("id")?.to_owned();
    // The server stopped while its deploy ran: the run reconciled as an error at the start.
    let lost = format!("lost-{}", &r1[..12]);
    let at = f.h.app.now();
    f.h.store
        .insert_cd_run(&yulius_app::ci::cd::CdRunRecord {
            id: lost.clone(),
            sandbox_id: SandboxId::parse("s1")?,
            environment: "staging".into(),
            stage: yulius_domain::cd::CdStage::Dev,
            branch: "dev".into(),
            sha: r1.clone(),
            state: RunState::Running,
            reason: None,
            requested_by: "alice".into(),
            task_id: None,
            deploy: Some("true".into()),
            verify: None,
            note: None,
            output: String::new(),
            exit_code: None,
            started_at: at,
            ended_at: None,
            kind: yulius_domain::rollback::CdRunKind::Deploy,
            source: None,
            steps: Vec::new(),
        })
        .await?;
    for (from, to) in [
        (StagingState::Testing, StagingState::Ready),
        (StagingState::Ready, StagingState::Deploying),
    ] {
        let change = StagingChange {
            cd_run_id: Some(lost.clone()),
            ..StagingChange::default()
        };
        assert!(
            f.h.store
                .move_staging_request(&id1, from, to, &change, at)
                .await?
        );
    }
    assert_eq!(
        f.h.app.reconcile_cd_runs().await?,
        1,
        "the restart's reconcile"
    );
    settle(&f).await?;
    let one = request(&f, &id1).await?;
    assert_eq!(one.state, StagingState::Verified, "{one:?}");
    assert_eq!(
        one.attempts, 2,
        "the lost attempt and the one that verified"
    );
    let retried = one.cd_run_id.clone().ok_or("deploy run")?;
    assert_ne!(retried, lost);
    assert_eq!(f.ended(&retried).await?["state"], "passed");
    assert_eq!(serving(&f)?, r1);

    // Two tasks land and ask together, the older one twice: staging moves forward in revision
    // order, never back to the older revision once the newer one is verified.
    let r2 = land(&f, "t2", "two.txt").await?;
    let r3 = land(&f, "t3", "three.txt").await?;
    gate(&f, &r2, RunState::Passed).await?;
    gate(&f, &r3, RunState::Passed).await?;
    let (two, three) = (ask(&f, "t2").await?, ask(&f, "t3").await?);
    assert_eq!(
        ask(&f, "t2").await?["id"],
        two["id"],
        "a duplicate is the same request"
    );
    settle(&f).await?;
    let two = request(&f, two["id"].as_str().ok_or("id")?).await?;
    let three = request(&f, three["id"].as_str().ok_or("id")?).await?;
    assert_eq!(three.state, StagingState::Verified, "{three:?}");
    assert!(two.state.is_success(), "{two:?}");
    assert_eq!(serving(&f)?, r3);
    let previous = staging_answer(&f, "t1").await?;
    assert_eq!(previous["staging"]["revision"], r1);
    let text = previous["text"].as_str().ok_or("verified receipt")?;
    assert!(
        text.contains("Staging deployed and verified your revision")
            && !text.contains("Staging serves your tested revision"),
        "the receipt for r1 is historical while staging serves r3: {text}"
    );
    let revisions = deployed(&f).await?;
    let after: Vec<&String> = revisions.iter().filter(|sha| **sha != r1).collect();
    assert!(
        after == [&r3] || after == [&r2, &r3],
        "in revision order, each at most once: {revisions:?}"
    );
    // A delivery staging already contains (here one recorded before merge-first, landing at r2)
    // is answered at once and deploys nothing.
    agent(&f, "t4").await?;
    f.h.store
        .execute_for_tests(&format!(
            "INSERT INTO task_merges(task_id, sandbox_id, merged_sha, branch, pr_number, head_sha) \
             VALUES ('t4', 's1', '{r2}', 'dev', NULL, '{r2}')"
        ))
        .await?;
    let inside = ask(&f, "t4").await?;
    assert_eq!(inside["state"], "included", "{inside}");
    assert_eq!(inside["cd_run_id"], json!(three.cd_run_id), "{inside}");
    let included = staging_answer(&f, "t4").await?;
    let text = included["text"].as_str().ok_or("included receipt")?;
    assert!(
        text.contains("included your revision")
            && text.contains(three.cd_run_id.as_deref().ok_or("containing run")?),
        "{text}"
    );
    settle(&f).await?;
    assert_eq!(deployed(&f).await?, revisions, "nothing deployed twice");
    // One successful staging deployment per task.
    for task in ["t1", "t2", "t3", "t4"] {
        let mine =
            f.h.store
                .staging_requests_of(
                    &SandboxId::parse("s1")?,
                    "staging",
                    Some(&TaskId::parse(task)?),
                    "",
                )
                .await?;
        assert_eq!(
            mine.iter().filter(|r| r.state.is_success()).count(),
            1,
            "{task}: {mine:?}"
        );
    }
    Ok(())
}

/// A revision no run judged gets one candidate run of the full gate at exactly
/// that commit, with the full suite in it. Another round queues no second one, and a run of the
/// revision that skipped the full suite judges nothing.
#[tokio::test]
async fn a_revision_nobody_judged_gets_one_candidate_run_of_the_full_gate() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    // A run at the revision that skipped the full suite (as off the merge) is no verdict.
    let skipped = gate(&f, &r1, RunState::Passed).await?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_jobs SET state = 'skipped', reason = '{}' WHERE id = '{skipped}-full'",
            yulius_domain::ci::AFTER_MERGE_SKIP_REASON
        ))
        .await?;
    let asked = ask(&f, "t1").await?;
    let sandbox =
        f.h.store
            .sandbox(&SandboxId::parse("s1")?)
            .await?
            .ok_or("s1")?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    let one = request(&f, asked["id"].as_str().ok_or("id")?).await?;
    assert_eq!(one.state, StagingState::Testing, "{one:?}");
    let runs = f.h.store.ci_runs_for_sha(&sandbox.id, &r1).await?;
    let candidates: Vec<_> = runs
        .iter()
        .filter(|run| run.reference == CiRef::Candidate(r1.clone()))
        .collect();
    assert_eq!(candidates.len(), 1, "{runs:?}");
    assert_eq!(one.ci_run_id.as_deref(), Some(candidates[0].id.as_str()));
    let jobs = f.h.store.ci_jobs(&candidates[0].id, false).await?;
    assert!(
        jobs.iter()
            .any(|j| j.key == "full" && j.state != RunState::Skipped),
        "the full suite runs on the candidate: {jobs:?}"
    );
    assert!(
        deployed(&f).await?.is_empty(),
        "nothing deploys before its verdict"
    );
    Ok(())
}

/// A rollback that redeploys the kept release (it marks the release's commit) and a verify that
/// checks what it should serve: the release's commit in a rollback, else the deployed one.
const ROLLBACK: &str = "#!/bin/sh\necho \"$YULIUS_CD_RELEASE_SHA\" > \"$MARKS/staging\"\necho restored >> \"$MARKS/restores\"\n";
const STAGING_VERIFY: &str = "#!/bin/sh\ntest \"$(cat \"$MARKS/staging\")\" = \"${YULIUS_CD_RELEASE_SHA:-$YULIUS_CD_SHA}\" && echo verified\n";

/// A revision whose full gate passed but whose deploy fails is
/// `deploy_failed` with that run. Yulius puts staging back on its last verified release with one
/// restore (a rollback run of that release, verified), never a second one, and the same
/// revision may be asked again (a retried deployment).
#[tokio::test]
async fn a_failed_deploy_puts_staging_back_on_its_last_verified_release() -> TestResult {
    let toml = staging_toml()
        .replace(
            "rollback = \"true\"",
            "rollback = \"MARKS={marks} sh scripts/cd/rollback.sh\"",
        )
        .replace(
            "verify = \"MARKS={marks} sh scripts/cd/verify.sh\"\n\
     rollback",
            "verify = \"MARKS={marks} sh scripts/cd/staging-verify.sh\"\n\
     rollback",
        );
    let f = fixture(&toml).await?;
    assert!(toml.contains("staging-verify.sh"), "{toml}");
    agent(&f, "t1").await?;
    agent(&f, "t2").await?;
    let r1 = f.push(
        "dev",
        &[
            ("scripts/cd/rollback.sh", Some(ROLLBACK)),
            ("scripts/cd/staging-verify.sh", Some(STAGING_VERIFY)),
        ],
    )?;
    f.h.store
        .execute_for_tests(&format!(
            "INSERT INTO task_merges(task_id, sandbox_id, merged_sha, branch, pr_number, head_sha) \
             VALUES ('t1', 's1', '{r1}', 'dev', NULL, '{r1}')"
        ))
        .await?;
    gate(&f, &r1, RunState::Passed).await?;
    let first = ask(&f, "t1").await?;
    settle(&f).await?;
    assert_eq!(
        request(&f, first["id"].as_str().ok_or("id")?).await?.state,
        StagingState::Verified
    );
    assert_eq!(serving(&f)?, r1);

    // r2 passes its gate, but its deploy fails (the deploy script exits on `fail`).
    let r2 = land(&f, "t2", "fail").await?;
    gate(&f, &r2, RunState::Passed).await?;
    let second = ask(&f, "t2").await?;
    settle(&f).await?;
    let failed = request(&f, second["id"].as_str().ok_or("id")?).await?;
    assert_eq!(failed.state, StagingState::DeployFailed, "{failed:?}");
    let failed_run = failed.cd_run_id.clone().ok_or("run")?;
    assert_eq!(f.ended(&failed_run).await?["state"], "failed");
    // One restore, verified, of r1's release; another round adds none.
    settle(&f).await?;
    let sandbox = SandboxId::parse("s1")?;
    let restores =
        |runs: Vec<yulius_app::ci::cd::CdRunRecord>| -> Vec<yulius_app::ci::cd::CdRunRecord> {
            runs.into_iter()
                .filter(|run| {
                    run.kind == yulius_domain::rollback::CdRunKind::Rollback
                        && run
                            .note
                            .as_deref()
                            .is_some_and(|n| n.contains(&format!("after failed run {failed_run}")))
                })
                .collect()
        };
    let deadline = tokio::time::Instant::now() + WAIT;
    let restore = loop {
        let found = restores(f.h.store.cd_runs(&sandbox, 50).await?);
        if let Some(run) = found.first()
            && run.state != RunState::Running
        {
            break run.clone();
        }
        if tokio::time::Instant::now() > deadline {
            return Err("no restore ended".into());
        }
        settle(&f).await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(restore.state, RunState::Passed, "{restore:?}");
    assert_eq!(serving(&f)?, r1, "back on the last verified release");
    settle(&f).await?;
    assert_eq!(restores(f.h.store.cd_runs(&sandbox, 50).await?).len(), 1);
    assert_eq!(
        std::fs::read_to_string(f.marks.join("restores"))?
            .lines()
            .count(),
        1,
        "restored once"
    );
    // The same revision may be asked again: a retried deployment of the failed request.
    let again = ask(&f, "t2").await?;
    assert_eq!(again["id"], second["id"]);
    assert_eq!(again["state"], "ready");
    Ok(())
}

/// With a merge-first target, a person's production deploy promotes only the
/// revision staging verified, including while the next integration commit is still checking.
#[tokio::test]
async fn production_is_promoted_only_from_the_verified_staging_revision() -> TestResult {
    let toml = staging_toml().replace(
        "[cd.prod]\nabout = \"nothing yet\"\n",
        "[cd.prod]\nabout = \"a push to main is the release\"\npromote = true\n",
    );
    let f = fixture(&toml).await?;
    agent(&f, "t1").await?;
    agent(&f, "t2").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    gate(&f, &r1, RunState::Passed).await?;
    // Nothing verified on staging yet: no promotion.
    let early = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(
        early
            .body
            .to_string()
            .contains("staging verified nothing yet"),
        "{}",
        early.body
    );
    assert_ne!(f.head("main")?, r1);
    ask(&f, "t1").await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);
    // A newer revision is checking. The page offers the verified revision for confirmation.
    let r2 = land(&f, "t2", "two.txt").await?;
    let checking = gate(&f, &r2, RunState::Running).await?;
    crate::support::git(
        &f.h.app.config.data_dir.join("sandboxes/s1/repo"),
        &["fetch", "-q", "origin"],
    )?;
    f.h.store
        .execute_for_tests(
            "INSERT INTO delivery (task_id, stage, pr_number, updated_at)
         VALUES ('t1', 'merged_integration', NULL, 1), ('t2', 'merged_integration', NULL, 1)",
        )
        .await?;
    let overview = f.get("/api/sandboxes/s1/cd").await?;
    let prod = overview["environments"]
        .as_array()
        .ok_or("envs")?
        .iter()
        .find(|env| env["name"] == "prod")
        .ok_or("prod")?;
    assert_eq!(prod["promotes_from"], r1);
    // An existing release ref pointing elsewhere is refused and never overwritten.
    let pin = format!("refs/heads/yulius/release/{r1}");
    crate::support::git(&f.origin, &["update-ref", &pin, &r2])?;
    let moved = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(moved.status, axum::http::StatusCode::CONFLICT);
    assert_eq!(crate::support::git(&f.origin, &["rev-parse", &pin])?, r2);
    assert!(!git_contains(&f, "main", &r1)?);
    crate::support::git(&f.origin, &["update-ref", "-d", &pin, &r2])?;
    // An open promotion PR for the moving dev head remains independent of A's release.
    use yulius_app::ports::github::{GitHubPort as _, NewPull};
    let current_head_pr =
        f.h.github
            .create_pull(
                &yulius_app::model::Secret::new("fixture-bob".into()),
                "acme",
                "app",
                &NewPull {
                    head: "dev".into(),
                    base: "main".into(),
                    title: "release: promote dev to main".into(),
                    body: String::new(),
                },
            )
            .await?;
    f.h.github
        .concurrent_release_ref
        .store(true, std::sync::atomic::Ordering::SeqCst);
    // GitHub lands the release, then reading its resulting commit fails. A retry must
    // reconcile the landed tasks after confirming the tree, without another merge.
    f.h.github
        .fail_pinned_merge_read
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let uncertain = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(!uncertain.status.is_success(), "{}", uncertain.body);
    assert!(git_contains(&f, "main", &r1)?);
    assert_eq!(
        f.h.github
            .pull(current_head_pr.number)
            .ok_or("other promotion")?
            .state,
        "open"
    );

    // The release reached GitHub, but its required checks must still permit the retry.
    let mut recheck =
        f.h.store
            .ci_run(&format!("ci-{}", &r1[..12]))
            .await?
            .ok_or("first gate")?;
    recheck.id = "recheck-staged-release".into();
    recheck.state = RunState::Failed;
    f.h.store.insert_ci_run(&recheck, &[]).await?;
    let refused = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        refused.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        refused.body
    );
    assert_eq!(
        f.h.store
            .delivery(&TaskId::parse("t1")?)
            .await?
            .ok_or("t1")?
            .stage,
        yulius_domain::delivery::DeliveryStage::MergedIntegration
    );
    f.h.store
        .execute_for_tests(
            "UPDATE ci_runs SET state = 'passed' WHERE id = 'recheck-staged-release'",
        )
        .await?;

    let deploy = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(deploy.status.is_success(), "{}", deploy.body);
    let run = f
        .ended(deploy.body["run_id"].as_str().ok_or("run")?)
        .await?;
    assert_eq!(run["state"], "passed");
    assert!(git_contains(&f, "main", &r1)?);
    assert!(!git_contains(&f, "main", &r2)?);
    use yulius_domain::delivery::DeliveryStage;
    assert_eq!(
        f.h.store
            .delivery(&TaskId::parse("t1")?)
            .await?
            .ok_or("t1 stage")?
            .stage,
        DeliveryStage::ProductionDone
    );
    assert_eq!(
        f.h.store
            .delivery(&TaskId::parse("t2")?)
            .await?
            .ok_or("t2 stage")?
            .stage,
        DeliveryStage::MergedIntegration
    );
    // Staging verifies r2: the same deploy now promotes it.
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET state = 'passed' WHERE id = '{checking}';
         UPDATE ci_jobs SET state = 'passed' WHERE run_id = '{checking}'"
        ))
        .await?;
    ask(&f, "t2").await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r2);
    let promoted = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(promoted.status.is_success(), "{}", promoted.body);
    let run = f
        .ended(promoted.body["run_id"].as_str().ok_or("run")?)
        .await?;
    assert_eq!(run["state"], "passed", "{run}");
    assert!(
        git_contains(&f, "main", &r2)?,
        "main holds the verified revision"
    );
    Ok(())
}

/// Without a staging target, branch CI supplies the release while the next head runs.
#[tokio::test]
async fn running_dev_ci_releases_only_the_preceding_green_revision() -> TestResult {
    let f = fixture(
        "[[ci.jobs]]\nname = \"full\"\ncommand = \"true\"\n[cd.dev]\n[cd.prod]\npromote = true\n",
    )
    .await?;
    fast_forward_profile(&f, false).await?;
    let a = f.push("dev", &[("a.txt", Some("verified"))])?;
    let b = f.push("dev", &[("b.txt", Some("still running"))])?;
    let active = gate(&f, &b, RunState::Running).await?;
    let first = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        first.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        first.body
    );
    // A pass retained from a former branch history cannot become a production candidate.
    let side = f.push("old-dev", &[("side.txt", Some("old history"))])?;
    gate(&f, &side, RunState::Passed).await?;
    let overview = f.get("/api/sandboxes/s1/cd").await?;
    assert!(
        overview["environments"][1]["promotes_from"].is_null(),
        "{overview}"
    );
    let off_branch = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        off_branch.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        off_branch.body
    );
    gate(&f, &a, RunState::Passed).await?;
    // Dev moves once more before the CI scheduler admits C. B is still verifying.
    let c = f.push("dev", &[("newest.txt", Some("awaiting CI admission"))])?;
    let deployed = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(deployed.status.is_success(), "{}", deployed.body);
    assert_eq!(f.head("main")?, a);
    assert_eq!(
        f.h.store.ci_run(&active).await?.ok_or("active")?.state,
        RunState::Running
    );
    // A green rerun of older A must not displace C when the next revision checks.
    gate(&f, &c, RunState::Passed).await?;
    let mut rerun =
        f.h.store
            .ci_run(&format!("ci-{}", &a[..12]))
            .await?
            .ok_or("A")?;
    rerun.id = "green-rerun-A".into();
    f.h.store.insert_ci_run(&rerun, &[]).await?;
    // Cross a complete batch of first-parent history without any intervening verdict.
    let mut d = f.push("dev", &[("d.txt", Some("checking"))])?;
    let tree = crate::support::git(&f.work, &["rev-parse", "HEAD^{tree}"])?;
    for _ in 0..128 {
        d = crate::support::git(&f.work, &["commit-tree", &tree, "-p", &d, "-m", "pending"])?;
    }
    crate::support::git(
        &f.work,
        &["push", "-q", "origin", &format!("{d}:refs/heads/dev")],
    )?;
    gate(&f, &d, RunState::Running).await?;
    let newest = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(newest.status.is_success(), "{}", newest.body);
    assert_eq!(f.head("main")?, c);
    Ok(())
}

async fn deploy_with_shared_ci(newer_pending: bool) -> TestResult {
    let f = fixture(concat!(
        "[[ci.jobs]]\nname = \"security\"\ncommand = \"yulius security-scan --ci\"\n",
        "[[ci.jobs]]\nname = \"full\"\ncommand = \"true\"\npaths = [\"src/**\"]\n",
        "[cd.prod]\npromote = true\n",
    ))
    .await?;
    fast_forward_profile(&f, false).await?;
    let a = f.push("dev", &[("verified.txt", Some("A"))])?;
    let id = gate(&f, &a, RunState::Passed).await?;
    // A disabled security scan is a legitimate skip of the configured job.
    f.h.store.execute_for_tests(&format!("UPDATE ci_jobs SET name='security', job_key='security', command='yulius security-scan --ci',
        state='skipped', reason=NULL, exit_code=78 WHERE run_id='{id}' AND name='quick'")).await?;
    if newer_pending {
        let b = f.push("dev", &[("pending.txt", Some("B"))])?;
        gate(&f, &b, RunState::Running).await?;
    }
    let original = f.head("main")?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET reference = 'train/1' WHERE id = '{id}'"
        ))
        .await?;
    let private = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        private.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        private.body
    );
    let skipped = yulius_domain::ci::AFTER_MERGE_SKIP_REASON;
    f.h.store.execute_for_tests(&format!("UPDATE ci_runs SET reference = 'pr/17' WHERE id = '{id}';
        UPDATE ci_jobs SET state = 'skipped', reason = '{skipped}' WHERE run_id = '{id}' AND name = 'full'")).await?;
    let partial = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        partial.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        partial.body
    );
    assert_eq!(f.head("main")?, original);
    f.h.store.execute_for_tests(&format!("UPDATE ci_jobs SET state = 'passed', reason = NULL WHERE run_id = '{id}' AND name = 'full'")).await?;
    // A copied path skip can carry a generic note. A non-final train verdict looks like
    // a PR run, although only the later combined tree ran its jobs. Neither verifies A.
    let (label, change) = if newer_pending {
        (
            "path skip",
            format!(
                "UPDATE ci_jobs SET state='skipped', reason='copied verdict' WHERE run_id='{id}' AND name='full'"
            ),
        )
    } else {
        (
            "non-final train step",
            format!(
                "UPDATE ci_runs SET requested_by='{}' WHERE id='{id}'",
                yulius_app::merge_train::TRAIN_VERDICT_BY
            ),
        )
    };
    f.h.store.execute_for_tests(&change).await?;
    let incomplete = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        incomplete.status,
        axum::http::StatusCode::CONFLICT,
        "{label}: {}",
        incomplete.body
    );
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_jobs SET state='passed', reason=NULL WHERE run_id='{id}' AND name='full';
         UPDATE ci_runs SET requested_by='yulius' WHERE id='{id}'"
        ))
        .await?;
    // A green job for an earlier command cannot satisfy this commit's gate.
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_jobs SET command='old command' WHERE run_id='{id}' AND name='full'"
        ))
        .await?;
    let changed = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        changed.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        changed.body
    );
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_jobs SET command='true' WHERE run_id='{id}' AND name='full'"
        ))
        .await?;
    let released = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(released.status.is_success(), "{}", released.body);
    assert_eq!(f.head("main")?, a);
    f.ended(released.body["run_id"].as_str().ok_or("run")?)
        .await?;
    let mut explicit = f.h.store.ci_run(&id).await?.ok_or("shared run")?;
    explicit.id = "explicit-branch-rerun".into();
    explicit.reference = CiRef::Branch("dev".into());
    explicit.state = RunState::Running;
    explicit.ended_at = None;
    let mut jobs = f.h.store.ci_jobs(&id, false).await?;
    for job in &mut jobs {
        job.id = format!("explicit-{}", job.key);
        job.run_id.clone_from(&explicit.id);
        if job.key == "full" {
            // Path filters do not prevent a branch job from running. It can start and
            // decide to skip, or have that executed verdict copied from the same tree.
            job.state = RunState::Skipped;
            job.exit_code = Some(yulius_domain::ci::SKIP_EXIT_CODE);
            job.reason = newer_pending.then(|| yulius_domain::ci::EXECUTED_SKIP_REASON.into());
        } else {
            job.state = RunState::Passed;
            job.exit_code = Some(0);
            job.reason = None;
        }
    }
    f.h.store.insert_ci_run(&explicit, &jobs).await?;
    let checking = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        checking.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        checking.body
    );
    f.h.store
        .execute_for_tests("UPDATE ci_runs SET state='passed' WHERE id='explicit-branch-rerun'")
        .await?;
    let checked = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(
        checked.status.is_success(),
        "executed path-scoped job: {}",
        checked.body
    );
    assert_eq!(f.head("main")?, a);
    Ok(())
}

/// Dev can deploy a fast-forwarded SHA that the ordinary scheduler already tested in full.
#[tokio::test]
async fn dev_head_accepts_its_full_shared_ci_verdict() -> TestResult {
    deploy_with_shared_ci(false).await
}

/// The same shared verification stays eligible after the next commit starts checking.
#[tokio::test]
async fn prior_dev_revision_accepts_its_full_shared_ci_verdict() -> TestResult {
    deploy_with_shared_ci(true).await
}

/// Rerunning A while B is current can apply B's job configuration to A.
async fn historical_rerun_covers_the_release(branch: bool) -> TestResult {
    let config = "[[ci.jobs]]\nname = \"full\"\ncommand = \"true\"\n[cd.prod]\npromote = true\n";
    let f = fixture(config).await?;
    fast_forward_profile(&f, false).await?;
    let a = f.push("dev", &[("candidate.txt", Some("A"))])?;
    let original = gate(&f, &a, RunState::Failed).await?;
    let revised = if branch {
        config.replace("command = \"true\"", "command = \"echo easier\"")
    } else {
        config.replace("[cd.prod]", "paths = [\"src/**\"]\n[cd.prod]")
    };
    let b = f.push("dev", &[("yulius.toml", Some(&revised))])?;
    gate(&f, &b, RunState::Running).await?;
    let mut run = f.h.store.ci_run(&original).await?.ok_or("old run")?;
    if !branch {
        run.reference = CiRef::PullRequest(17);
        f.h.store
            .execute_for_tests(&format!(
                "UPDATE ci_runs SET reference='pr/17' WHERE id='{original}'"
            ))
            .await?;
    }
    run.id = "historical-rerun".into();
    run.state = RunState::Passed;
    let mut jobs = f.h.store.ci_jobs(&original, false).await?;
    for job in &mut jobs {
        job.id = format!("rerun-{}", job.key);
        job.run_id.clone_from(&run.id);
        if job.key == "full" {
            if branch {
                job.state = RunState::Passed;
                job.exit_code = Some(0);
                job.command = "echo easier".into();
            } else {
                job.state = RunState::Skipped;
                job.exit_code = Some(yulius_domain::ci::SKIP_EXIT_CODE);
                job.reason = Some(yulius_domain::ci::PATHS_SKIP_REASON.into());
            }
        }
    }
    f.h.store.insert_ci_run(&run, &jobs).await?;
    let production = f.head("main")?;
    let refused = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        refused.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        refused.body
    );
    assert_eq!(f.head("main")?, production);
    if !branch {
        // Old copied verdicts have lost the reason for their skip.
        f.h.store
            .execute_for_tests(
                "UPDATE ci_jobs SET reason='not run again: same tree' WHERE id='rerun-full'",
            )
            .await?;
        let ambiguous = f.deploy(&f.bob, "prod", Some("app")).await?;
        assert_eq!(
            ambiguous.status,
            axum::http::StatusCode::CONFLICT,
            "{}",
            ambiguous.body
        );
        assert_eq!(f.head("main")?, production);
    }
    f.h.store.execute_for_tests("UPDATE ci_jobs SET state='passed', command='true', reason=NULL, exit_code=0 WHERE id='rerun-full'").await?;
    let released = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(released.status.is_success(), "{}", released.body);
    assert_eq!(f.head("main")?, a);
    Ok(())
}

#[tokio::test]
async fn an_explicit_dev_rerun_must_execute_the_releases_own_job() -> TestResult {
    historical_rerun_covers_the_release(true).await
}

#[tokio::test]
async fn a_pr_rerun_cannot_skip_an_unscoped_release_job() -> TestResult {
    historical_rerun_covers_the_release(false).await
}

/// Removing staging in a newer commit cannot release a candidate whose own staging never passed.
#[tokio::test]
async fn the_release_keeps_its_own_staging_requirement() -> TestResult {
    let f = fixture(&promoting_toml()).await?;
    let a = f.push("dev", &[("a.txt", Some("branch CI only"))])?;
    gate(&f, &a, RunState::Passed).await?;
    let config = "[[ci.jobs]]\nname = \"checks\"\ncommand = \"true\"\n[cd.prod]\npromote = true\n";
    let b = f.push("dev", &[("yulius.toml", Some(config))])?;
    gate(&f, &b, RunState::Running).await?;
    let production = f.head("main")?;
    let refused = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        refused.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        refused.body
    );
    assert_eq!(f.head("main")?, production);
    let overview = f.get("/api/sandboxes/s1/cd").await?;
    let prod = overview["environments"]
        .as_array()
        .ok_or("environments")?
        .iter()
        .find(|env| env["name"] == "prod")
        .ok_or("prod")?;
    assert!(prod["promotes_from"].is_null(), "{prod}");
    Ok(())
}

/// Staging can serve B while its own rollback proof is running. Its previous proof
/// supplies A only when both the drill and staging verified that revision.
#[tokio::test]
async fn staging_and_the_running_drill_agree_on_the_release_revision() -> TestResult {
    let config = promoting_toml()
        .replace(
            "[cd.prod]",
            "[cd.prod]\ndeploy = \"true\"\nrollback = \"true\"\nmigrations = \"none: no data\"",
        )
        .replace(
            "[cd.dev]",
            "[cd.dev]\ndeploy = \"true\"\nrollback = \"true\"\nmigrations = \"none: no data\"",
        );
    let f = fixture(&config).await?;
    let original = f.head("main")?;
    agent(&f, "t1").await?;
    let a = land(&f, "t1", "first.txt").await?;
    gate(&f, &a, RunState::Passed).await?;
    ask(&f, "t1").await?;
    settle(&f).await?;
    f.prove("dev").await?;
    agent(&f, "t2").await?;
    let b = land(&f, "t2", "second.txt").await?;
    gate(&f, &b, RunState::Passed).await?;
    ask(&f, "t2").await?;
    settle(&f).await?;
    let proof_id = format!("drill-{}", &a[..12]);
    let mut running =
        f.h.store
            .cd_run(&proof_id, false)
            .await?
            .ok_or("A's drill")?;
    running.id = "drill-current-staged".into();
    running.sha.clone_from(&b);
    running.state = RunState::Running;
    running.ended_at = None;
    f.h.store.insert_cd_run(&running).await?;
    crate::support::git(
        &f.h.app.config.data_dir.join("sandboxes/s1/repo"),
        &["fetch", "-q", "origin"],
    )?;
    let offered = |overview: Value| -> BoxResult<Value> {
        Ok(overview["environments"]
            .as_array()
            .ok_or("environments")?
            .iter()
            .find(|env| env["name"] == "prod")
            .ok_or("prod")?["promotes_from"]
            .clone())
    };
    assert_eq!(offered(f.get("/api/sandboxes/s1/cd").await?)?, a);
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE cd_runs SET state='failed' WHERE id='{proof_id}'"
        ))
        .await?;
    assert!(offered(f.get("/api/sandboxes/s1/cd").await?)?.is_null());
    // Rechecking the same commit cannot borrow its own old passing attempt.
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE cd_runs SET state='passed', sha='{b}' WHERE id='{proof_id}'"
        ))
        .await?;
    assert!(offered(f.get("/api/sandboxes/s1/cd").await?)?.is_null());
    // A drill for a revision that was never staged cannot stand in for the prior release.
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE cd_runs SET sha='{original}' WHERE id='{proof_id}'"
        ))
        .await?;
    assert!(offered(f.get("/api/sandboxes/s1/cd").await?)?.is_null());
    // A drill for C does not displace already-staged B.
    let c = f.push("dev", &[("third.txt", Some("checking"))])?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE cd_runs SET sha='{c}' WHERE id='drill-current-staged'"
        ))
        .await?;
    assert_eq!(offered(f.get("/api/sandboxes/s1/cd").await?)?, b);
    Ok(())
}

/// When dev retires staging, a previously verified staging release remains eligible while
/// its unstaged successor and the new configuration cannot qualify.
#[tokio::test]
async fn retiring_staging_keeps_its_last_verified_release_available() -> TestResult {
    let f = fixture(&promoting_toml()).await?;
    agent(&f, "t1").await?;
    let a = land(&f, "t1", "staged.txt").await?;
    gate(&f, &a, RunState::Passed).await?;
    ask(&f, "t1").await?;
    settle(&f).await?;
    let b = f.push("dev", &[("unstaged.txt", Some("only CI passed"))])?;
    gate(&f, &b, RunState::Passed).await?;
    let config = "[[ci.jobs]]\nname = \"checks\"\ncommand = \"true\"\n[cd.prod]\npromote = true\n";
    let c = f.push("dev", &[("yulius.toml", Some(config))])?;
    gate(&f, &c, RunState::Running).await?;
    crate::support::git(
        &f.h.app.config.data_dir.join("sandboxes/s1/repo"),
        &["fetch", "-q", "origin"],
    )?;
    let overview = f.get("/api/sandboxes/s1/cd").await?;
    let prod = overview["environments"]
        .as_array()
        .ok_or("environments")?
        .iter()
        .find(|env| env["name"] == "prod")
        .ok_or("prod")?;
    assert_eq!(prod["promotes_from"], a, "{prod}");
    let released = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(released.status.is_success(), "{}", released.body);
    assert!(git_contains(&f, "main", &a)?);
    assert!(!git_contains(&f, "main", &b)?);
    assert!(!git_contains(&f, "main", &c)?);
    Ok(())
}

/// If production changes in the hosting provider's merge window, CD refuses the resulting
/// tree and keeps the included task on integration.
#[tokio::test]
async fn a_concurrent_production_change_never_records_the_wrong_tree_as_released() -> TestResult {
    let f = fixture(&promoting_toml()).await?;
    let unrelated = f.push("other-release", &[("other.txt", Some("concurrent"))])?;
    agent(&f, "t1").await?;
    let a = land(&f, "t1", "a.txt").await?;
    gate(&f, &a, RunState::Passed).await?;
    ask(&f, "t1").await?;
    settle(&f).await?;
    f.push("dev", &[("b.txt", Some("pending"))])?;
    f.h.store.execute_for_tests("INSERT INTO delivery (task_id, stage, pr_number, updated_at) VALUES ('t1', 'merged_integration', NULL, 1)").await?;
    *f.h.github
        .advance_base_on_merge
        .lock()
        .map_err(|_| "poisoned")? = Some(unrelated);
    let refused = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        refused.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        refused.body
    );
    assert_eq!(
        f.h.store
            .delivery(&TaskId::parse("t1")?)
            .await?
            .ok_or("stage")?
            .stage,
        yulius_domain::delivery::DeliveryStage::MergedIntegration
    );
    Ok(())
}

/// A same-tree commit with an unexpected acknowledgement is rechecked before recording
/// deliveries. A retry honors the delivery profile's optional checks.
#[tokio::test]
async fn a_release_retry_verifies_the_merge_receipt_and_honors_optional_checks() -> TestResult {
    let f = fixture(&promoting_toml()).await?;
    agent(&f, "t1").await?;
    let a = land(&f, "t1", "verified.txt").await?;
    gate(&f, &a, RunState::Passed).await?;
    ask(&f, "t1").await?;
    settle(&f).await?;
    f.push("dev", &[("pending.txt", Some("B"))])?;
    f.h.store.execute_for_tests("INSERT INTO delivery (task_id, stage, pr_number, updated_at) VALUES ('t1', 'merged_integration', NULL, 1)").await?;
    f.h.github
        .report_source_as_merge
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let refused = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        refused.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        refused.body
    );
    let landed = f.head("main")?;
    assert_ne!(landed, a);
    assert_eq!(
        crate::support::git(&f.origin, &["rev-parse", "main^{tree}"])?,
        crate::support::git(&f.origin, &["rev-parse", &format!("{a}^{{tree}}")])?
    );
    let id = TaskId::parse("t1")?;
    assert_eq!(
        f.h.store.delivery(&id).await?.ok_or("t1")?.stage,
        yulius_domain::delivery::DeliveryStage::MergedIntegration
    );
    fast_forward_profile(&f, false).await?;
    let mut recheck =
        f.h.store
            .ci_run(&format!("ci-{}", &a[..12]))
            .await?
            .ok_or("gate")?;
    recheck.id = "optional-recheck".into();
    recheck.state = RunState::Failed;
    f.h.store.insert_ci_run(&recheck, &[]).await?;
    let retry = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert!(retry.status.is_success(), "{}", retry.body);
    assert_eq!(f.head("main")?, landed);
    assert_eq!(
        f.h.store.delivery(&id).await?.ok_or("t1")?.stage,
        yulius_domain::delivery::DeliveryStage::ProductionDone
    );
    Ok(())
}

/// Whether `branch` of origin contains `sha`.
fn git_contains(f: &Fixture, branch: &str, sha: &str) -> BoxResult<bool> {
    Ok(std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", sha, branch])
        .current_dir(&f.origin)
        .status()?
        .success())
}

/// The agent's `cd_deploy` of staging when it is refused: its error text.
async fn refused(f: &Fixture, task: &str) -> BoxResult<String> {
    let answer = support::mcp_tool(
        &f.h,
        &token(task),
        "cd_deploy",
        json!({"environment": "staging"}),
    )
    .await?;
    assert_eq!(answer["isError"], true, "{answer}");
    Ok(answer.to_string())
}

/// Staging deploys for a task under its owner's write
/// access, as every deploy for a task does. A request is refused without it, and a request
/// whose owner lost it before its turn ends `deploy_failed` with nothing deployed.
#[tokio::test]
async fn staging_deploys_only_under_the_owners_write_access() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    let drop_access = |f: &Fixture| {
        f.h.github
            .set_perm("alice", "acme/app", support::perms("read"));
        f.h.clock.0.fetch_add(
            f.h.app.config.permission_ttl_ms + 1,
            std::sync::atomic::Ordering::SeqCst,
        );
    };
    // Asked while the owner has write access, then the access goes before the gate's verdict.
    let asked = ask(&f, "t1").await?;
    drop_access(&f);
    gate(&f, &r1, RunState::Passed).await?;
    settle(&f).await?;
    let one = request(&f, asked["id"].as_str().ok_or("id")?).await?;
    assert_eq!(one.state, StagingState::DeployFailed, "{one:?}");
    assert!(
        one.note
            .as_deref()
            .unwrap_or_default()
            .contains("write access"),
        "{one:?}"
    );
    assert!(deployed(&f).await?.is_empty(), "nothing deployed for it");
    // A new request is refused at once.
    agent(&f, "t2").await?;
    land(&f, "t2", "two.txt").await?;
    let said = refused(&f, "t2").await?;
    assert!(said.contains("write access"), "{said}");
    Ok(())
}

/// SPEC-631 SWK-004 (quartio-v2 #377: CD run 982a24b6 read "requested by MrFishPL" although its
/// note said "a task's delivery"): the deploy of a task's staging request is that task's CD run,
/// requested by `task:<n>`, still deployed with its owner's access; the task's `yulius wait`
/// sees it.
#[tokio::test]
async fn a_staging_deploy_is_the_requesting_tasks_cd_run() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let revision = land(&f, "t1", "one.txt").await?;
    gate(&f, &revision, RunState::Passed).await?;
    let asked = ask(&f, "t1").await?;
    settle(&f).await?;
    let verified = request(&f, asked["id"].as_str().ok_or("id")?).await?;
    assert_eq!(verified.state, StagingState::Verified, "{verified:?}");
    let run =
        f.h.store
            .cd_run(verified.cd_run_id.as_deref().ok_or("its run")?, false)
            .await?
            .ok_or("run")?;
    let task = TaskId::parse("t1")?;
    let number = f.h.store.task(&task).await?.ok_or("task")?.number;
    assert_eq!(run.requested_by, format!("task:{number}"));
    assert_eq!(run.task_id.as_ref(), Some(&task));
    assert!(
        run.note
            .as_deref()
            .is_some_and(|n| n.contains("a task's delivery")),
        "{run:?}"
    );
    let waits = f.h.app.agent_wait_state(&token("t1"), None).await?;
    assert_eq!(waits.cd_run.as_deref(), Some(run.id.as_str()));
    Ok(())
}

/// A person's cancel of a staging deploy stands. The request
/// ends `deploy_failed` saying so, and nothing deploys that revision again by itself.
#[tokio::test]
async fn a_cancelled_staging_deploy_is_not_started_again() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    // Its deploy sleeps (the deploy script waits on `slow`), so a person can cancel it.
    let r1 = land(&f, "t1", "slow").await?;
    gate(&f, &r1, RunState::Passed).await?;
    let asked = ask(&f, "t1").await?;
    let id = asked["id"].as_str().ok_or("id")?.to_owned();
    let deadline = tokio::time::Instant::now() + WAIT;
    let run = loop {
        f.h.app
            .staging_advance(&sandbox(&f).await?, "staging")
            .await?;
        if let Some(run) = request(&f, &id).await?.cd_run_id {
            break run;
        }
        if tokio::time::Instant::now() > deadline {
            return Err("the deploy did not start".into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let stop = support::call(
        &f.h.router,
        axum::http::Method::POST,
        &format!("/api/sandboxes/s1/cd/runs/{run}/cancel"),
        None,
        &f.alice,
    )
    .await?;
    assert!(stop.status.is_success(), "{}", stop.body);
    assert_eq!(f.ended(&run).await?["state"], "cancelled");
    settle(&f).await?;
    let one = request(&f, &id).await?;
    assert_eq!(one.state, StagingState::DeployFailed, "{one:?}");
    assert!(
        one.note
            .as_deref()
            .unwrap_or_default()
            .contains("cancelled"),
        "{one:?}"
    );
    assert_eq!(deployed(&f).await?, [r1], "one deploy, the cancelled one");
    Ok(())
}

/// While another run of the environment goes on (a person's
/// rollback, a drill), a ready request waits for it, costing no attempt, then deploys.
#[tokio::test]
async fn a_ready_request_waits_for_another_run_of_the_environment() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    gate(&f, &r1, RunState::Passed).await?;
    let other = "other-run";
    let at = f.h.app.now();
    f.h.store
        .insert_cd_run(&yulius_app::ci::cd::CdRunRecord {
            id: other.into(),
            sandbox_id: SandboxId::parse("s1")?,
            environment: "staging".into(),
            stage: yulius_domain::cd::CdStage::Dev,
            branch: "dev".into(),
            sha: r1.clone(),
            state: RunState::Running,
            reason: None,
            requested_by: "alice".into(),
            task_id: None,
            deploy: Some("true".into()),
            verify: None,
            note: Some("a person's rollback".into()),
            output: String::new(),
            exit_code: None,
            started_at: at,
            ended_at: None,
            kind: yulius_domain::rollback::CdRunKind::Rollback,
            source: None,
            steps: Vec::new(),
        })
        .await?;
    let asked = ask(&f, "t1").await?;
    let id = asked["id"].as_str().ok_or("id")?.to_owned();
    for _ in 0..4 {
        f.h.app
            .staging_advance(&sandbox(&f).await?, "staging")
            .await?;
    }
    let waiting = request(&f, &id).await?;
    assert_eq!(
        (waiting.state, waiting.attempts),
        (StagingState::Ready, 0),
        "{waiting:?}"
    );
    f.h.store
        .finish_cd_run(
            other,
            &yulius_app::ci::cd::CdRunEnd {
                state: RunState::Cancelled,
                reason: Some("ended".into()),
                exit_code: None,
                output: String::new(),
                ended_at: f.h.app.now(),
                usage: None,
            },
        )
        .await?;
    settle(&f).await?;
    let one = request(&f, &id).await?;
    assert_eq!(
        (one.state, one.attempts),
        (StagingState::Verified, 1),
        "{one:?}"
    );
    Ok(())
}

async fn fill_planning_window(f: &Fixture) -> TestResult {
    f.h.store.execute_for_tests("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < 201)
        INSERT INTO ci_runs(id,sandbox_id,reference,sha,source,state,requested_by,queued_at)
        SELECT 'pr-noise-'||i,'s1','pr/'||i,'unrelated-'||i,'yulius_toml','passed','yulius',(SELECT MAX(queued_at) FROM ci_runs)+i FROM n").await?;
    Ok(())
}

#[tokio::test]
async fn a_completed_old_candidate_is_still_the_current_heads_verdict() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let sha = f.push("dev", &[("broken", Some("broken"))])?;
    let run = named_gate(&f, &sha, &["gate::broken"]).await?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET reference='candidate/' || sha WHERE id='{run}'"
        ))
        .await?;
    fill_planning_window(&f).await?;
    let project = sandbox(&f).await?;
    f.h.app.ci_sync_sandbox(&project).await?;
    let at_head = f.h.store.ci_runs_for_sha(&project.id, &sha).await?;
    assert_eq!(
        at_head.len(),
        1,
        "the failed candidate already judged this commit"
    );
    assert_eq!(at_head[0].id, run);
    Ok(())
}

#[tokio::test]
async fn an_old_pr_that_skipped_the_full_suite_cannot_cover_the_integration_head() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let sha = f.push("dev", &[("merged", Some("merged"))])?;
    let pr = gate(&f, &sha, RunState::Passed).await?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET reference='pr/17' WHERE id='{pr}';
         UPDATE ci_jobs SET state='skipped',reason='{}' WHERE id='{pr}-full'",
            yulius_domain::ci::AFTER_MERGE_SKIP_REASON
        ))
        .await?;
    fill_planning_window(&f).await?;
    let project = sandbox(&f).await?;
    f.h.app.ci_sync_sandbox(&project).await?;
    let runs = f.h.store.ci_runs_for_sha(&project.id, &sha).await?;
    assert!(
        runs.iter().any(
            |run| run.reference == CiRef::Branch("dev".into()) && run.state == RunState::Queued
        ),
        "the merged revision still needs its full gate: {runs:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_later_configuration_refusal_invalidates_an_old_candidate_outside_recent_history()
-> TestResult {
    let f = fixture(&staging_toml()).await?;
    let sha = f.push("dev", &[("merged", Some("merged"))])?;
    let earlier = gate(&f, &sha, RunState::Failed).await?;
    let project = sandbox(&f).await?;
    let (mut refusal, job) = crate::support::pr_watch::run(
        &project.id,
        "refused",
        &sha,
        RunState::Failed,
        None,
        f.h.app.now().0 + 1,
    );
    refusal.reason =
        Some("yulius.toml is invalid on dev and this change does not repair it".into());
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET reference='candidate/' || sha WHERE id='{earlier}'"
        ))
        .await?;
    f.h.store.insert_ci_run(&refusal, &[job]).await?;
    fill_planning_window(&f).await?;
    f.h.app.ci_sync_sandbox(&project).await?;
    let runs = f.h.store.ci_runs_for_sha(&project.id, &sha).await?;
    assert!(
        runs.iter().any(
            |run| run.reference == CiRef::Branch("dev".into()) && run.state == RunState::Queued
        ),
        "the current valid configuration still needs its gate: {runs:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_test_that_moves_cells_keeps_its_origin_until_the_new_cell_passes() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let first = f.push("dev", &[("first", Some("first"))])?;
    named_gate(&f, &first, &["moved::test"]).await?;
    let second = f.push("dev", &[("second", Some("second"))])?;
    let run = named_gate(&f, &second, &["moved::test"]).await?;
    f.h.store.execute_for_tests(&format!("UPDATE ci_jobs SET state='passed',failures=NULL WHERE id='{run}-full';
        UPDATE ci_jobs SET state='failed',failures='---- moved::test stdout ----' WHERE id='{run}-quick'")).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let notices = f.get("/api/status").await?["sandboxes"][0]["gate_notices"].clone();
    assert_eq!(notices[0]["revision"], first);
    let third = f.push("dev", &[("third", Some("third"))])?;
    let run = named_gate(&f, &third, &["new::test"]).await?;
    // The quick cell passed, a different cell failed, and full did not run.
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_jobs SET name='other' WHERE id='{run}-full'"
        ))
        .await?;
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let notices = f.get("/api/status").await?["sandboxes"][0]["gate_notices"].clone();
    assert_eq!(notices.as_array().ok_or("notices")?.len(), 1, "{notices}");
    assert_eq!(notices[0]["test"], "new::test");
    Ok(())
}

/// The candidate run queued for a revision is not
/// superseded when the branch moves on, CI runs it to its verdict, the request deploys on that
/// verdict, and the branch reaching the same commit queues no second full run of it.
#[tokio::test]
async fn a_candidate_run_survives_the_branch_moving_on_and_decides() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    let asked = ask(&f, "t1").await?;
    let id = asked["id"].as_str().ok_or("id")?.to_owned();
    let s = sandbox(&f).await?;
    f.h.app.staging_advance(&s, "staging").await?;
    // More recent PR runs can fill CI's bounded planning history while this suite runs.
    fill_planning_window(&f).await?;
    // CI's round at the same commit adds no branch run of it, and dev moving on keeps it.
    f.h.app.ci_sync_sandbox(&s).await?;
    let later = f.push("dev", &[("later.txt", Some("later"))])?;
    f.h.app.ci_sync_sandbox(&s).await?;
    assert!(
        f.h.store.ci_runs_for_sha(&s.id, &later).await?.is_empty(),
        "the active suite still owns the gate outside the planning window"
    );
    let at_r1 = f.h.store.ci_runs_for_sha(&s.id, &r1).await?;
    assert_eq!(
        at_r1
            .iter()
            .map(|r| (r.reference.key(), r.state.is_active()))
            .collect::<Vec<_>>(),
        [(format!("candidate/{r1}"), true)],
        "one full run of the revision, still active"
    );
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        f.h.app.ci_dispatch().await;
        f.h.app.staging_advance(&s, "staging").await?;
        let one = request(&f, &id).await?;
        if one.state == StagingState::Verified {
            assert_eq!(one.ci_run_id.as_deref(), Some(at_r1[0].id.as_str()));
            break;
        }
        if tokio::time::Instant::now() > deadline {
            return Err(format!("the candidate's verdict did not deploy: {one:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(deployed(&f).await?, [r1]);
    Ok(())
}

/// A task with an open step is
/// refused, a project with no CI gate is refused, and a newer landing of the same task
/// supersedes its waiting request.
#[tokio::test]
async fn requests_are_refused_or_superseded_as_the_task_stands() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    gate(&f, &r1, RunState::Running).await?;
    let steps = support::mcp_tool(
        &f.h,
        &token("t1"),
        "steps_set",
        json!({"steps": [{"title": "Ship it", "status": "pending"}]}),
    )
    .await?;
    assert_eq!(steps["isError"], false, "{steps}");
    let said = refused(&f, "t1").await?;
    assert!(said.contains("still open"), "{said}");
    let done = support::mcp_tool(
        &f.h,
        &token("t1"),
        "step_update",
        json!({"ordinal": 1, "status": "done"}),
    )
    .await?;
    assert_eq!(done["isError"], false, "{done}");
    let first = ask(&f, "t1").await?;
    let r2 = land(&f, "t1", "two.txt").await?;
    let receipt = delivery_text(&f, "t1").await?;
    assert!(
        receipt.contains(&format!("your merged revision {}", &r2[..12]))
            && receipt.contains("cd_deploy {\"environment\":\"staging\"}"),
        "{receipt}"
    );
    let second = ask(&f, "t1").await?;
    assert_eq!(second["revision"], r2.as_str());
    let old = request(&f, first["id"].as_str().ok_or("id")?).await?;
    assert_eq!(old.state, StagingState::Superseded, "{old:?}");

    let bare = fixture(
        "[cd.dev]\n[cd.prod]\n\n[cd.staging]\nstage = \"dev\"\nmerge_first = true\n\
         deploy = \"true\"\nverify = \"true\"\nrollback = \"true\"\nmigrations = \"none\"\n",
    )
    .await?;
    agent(&bare, "t1").await?;
    land(&bare, "t1", "one.txt").await?;
    let said = refused(&bare, "t1").await?;
    assert!(said.contains("no CI gate"), "{said}");
    Ok(())
}

/// A waiting request whose revision left the
/// integration branch's own history, or whose environment stopped being the merge-first target,
/// is superseded, saying why, and never deploys.
#[tokio::test]
async fn a_request_whose_revision_or_target_went_away_is_superseded() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    agent(&f, "t2").await?;
    let before = f.head("dev")?;
    let r1 = land(&f, "t1", "one.txt").await?;
    let gone = ask(&f, "t1").await?;
    // dev is reset past r1 (a force push): r1 is no commit of its history any more.
    git_origin(&f, &["update-ref", "refs/heads/dev", &before])?;
    f.h.app
        .staging_advance(&sandbox(&f).await?, "staging")
        .await?;
    let one = request(&f, gone["id"].as_str().ok_or("id")?).await?;
    assert_eq!(one.state, StagingState::Superseded, "{one:?}");
    assert!(
        one.note
            .as_deref()
            .unwrap_or_default()
            .contains("no longer on"),
        "{one:?}"
    );
    let _ = r1;
    // The environment stops being the target.
    let r2 = land(&f, "t2", "two.txt").await?;
    let waiting = ask(&f, "t2").await?;
    let toml =
        std::fs::read_to_string(f.work.join("yulius.toml"))?.replace("merge_first = true\n", "");
    f.push("dev", &[("yulius.toml", Some(&toml))])?;
    f.h.app
        .staging_advance(&sandbox(&f).await?, "staging")
        .await?;
    let two = request(&f, waiting["id"].as_str().ok_or("id")?).await?;
    assert_eq!(two.state, StagingState::Superseded, "{two:?}");
    assert!(
        two.note
            .as_deref()
            .unwrap_or_default()
            .contains("no longer the merge-first staging target"),
        "{two:?}"
    );
    let _ = r2;
    assert!(deployed(&f).await?.is_empty());
    Ok(())
}

fn git_origin(f: &Fixture, args: &[&str]) -> BoxResult<String> {
    crate::support::git(&f.origin, args)
}

/// A deploy script that runs an irreversible migration, says so, and fails.
const DEPLOY_PAST_A_BARRIER: &str = "#!/bin/sh\necho migrated > \"$MARKS/schema\"\necho \"::yulius-rollback-barrier dropped column x\"\nexit 3\n";

/// `staging_toml` whose rollback redeploys the kept release and whose verify checks it.
fn restoring_toml() -> String {
    staging_toml()
        .replace(
            "rollback = \"true\"",
            "rollback = \"MARKS={marks} sh scripts/cd/rollback.sh\"",
        )
        .replace(
            "verify = \"MARKS={marks} sh scripts/cd/verify.sh\"\n\
     rollback",
            "verify = \"MARKS={marks} sh scripts/cd/staging-verify.sh\"\n\
     rollback",
        )
}

/// t1's first revision with the restoring scripts, deployed and verified on staging.
async fn first_verified(f: &Fixture) -> BoxResult<String> {
    let r1 = f.push(
        "dev",
        &[
            ("scripts/cd/rollback.sh", Some(ROLLBACK)),
            ("scripts/cd/staging-verify.sh", Some(STAGING_VERIFY)),
        ],
    )?;
    f.h.store
        .execute_for_tests(&format!(
            "INSERT INTO task_merges(task_id, sandbox_id, merged_sha, branch, pr_number, head_sha) \
             VALUES ('t1', 's1', '{r1}', 'dev', NULL, '{r1}')"
        ))
        .await?;
    gate(f, &r1, RunState::Passed).await?;
    ask(f, "t1").await?;
    settle(f).await?;
    assert_eq!(serving(f)?, r1);
    Ok(r1)
}

/// SPEC-575 MFS-007 with RBK-022 (review round 2 of slice 2): a failed deploy that announced a
/// rollback barrier is not restored past it. Its request says why, and nothing rolls staging
/// back.
#[tokio::test]
async fn a_failed_deploy_past_a_rollback_barrier_is_not_restored() -> TestResult {
    let f = fixture(&restoring_toml()).await?;
    agent(&f, "t1").await?;
    agent(&f, "t2").await?;
    first_verified(&f).await?;
    let r2 = f.push(
        "dev",
        &[("scripts/cd/deploy.sh", Some(DEPLOY_PAST_A_BARRIER))],
    )?;
    f.h.store
        .execute_for_tests(&format!(
            "INSERT INTO task_merges(task_id, sandbox_id, merged_sha, branch, pr_number, head_sha) \
             VALUES ('t2', 's1', '{r2}', 'dev', NULL, '{r2}')"
        ))
        .await?;
    gate(&f, &r2, RunState::Passed).await?;
    let second = ask(&f, "t2").await?;
    settle(&f).await?;
    settle(&f).await?;
    let failed = request(&f, second["id"].as_str().ok_or("id")?).await?;
    assert_eq!(failed.state, StagingState::DeployFailed, "{failed:?}");
    let note = failed.note.clone().unwrap_or_default();
    assert!(
        note.contains("rollback barrier (dropped column x)") && note.contains("a person decides"),
        "{note}"
    );
    let runs = f.h.store.cd_runs(&SandboxId::parse("s1")?, 50).await?;
    assert!(
        !runs
            .iter()
            .any(|run| run.kind == yulius_domain::rollback::CdRunKind::Rollback),
        "nothing rolled staging back past the barrier: {runs:?}"
    );
    assert!(!f.marks.join("restores").exists());
    Ok(())
}

/// After a person's rollback of staging, the queue shows
/// what staging serves, not the newest verified request, and production would promote that.
#[tokio::test]
async fn the_queue_shows_what_staging_serves_after_a_rollback() -> TestResult {
    let f = fixture(&restoring_toml()).await?;
    agent(&f, "t1").await?;
    agent(&f, "t2").await?;
    let r1 = first_verified(&f).await?;
    let r2 = land(&f, "t2", "two.txt").await?;
    gate(&f, &r2, RunState::Passed).await?;
    ask(&f, "t2").await?;
    settle(&f).await?;
    // Each passed deploy's drill moves staging back and forth: wait for it to end on r2.
    settle(&f).await?;
    assert_eq!(serving(&f)?, r2);
    let back = support::call(
        &f.h.router,
        axum::http::Method::POST,
        "/api/sandboxes/s1/cd/staging/rollback",
        Some(json!({})),
        &f.alice,
    )
    .await?;
    assert!(back.status.is_success(), "{}", back.body);
    f.ended(back.body["run_id"].as_str().ok_or("run")?).await?;
    assert_eq!(serving(&f)?, r1);
    let overview = f.get("/api/sandboxes/s1/cd").await?;
    let staging = overview["environments"]
        .as_array()
        .ok_or("environments")?
        .iter()
        .find(|env| env["name"] == "staging")
        .ok_or("staging")?["staging"]
        .clone();
    assert_eq!(staging["verified"], r1.as_str(), "{staging}");
    Ok(())
}

/// While an update holds new deploys, a ready
/// request waits, costing no attempt, and deploys once the gate opens.
#[tokio::test]
async fn a_ready_request_waits_while_an_update_holds_deploys() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    gate(&f, &r1, RunState::Passed).await?;
    f.h.app.hold_deploys_for_tests(true);
    let asked = ask(&f, "t1").await?;
    let id = asked["id"].as_str().ok_or("id")?.to_owned();
    for _ in 0..4 {
        f.h.app
            .staging_advance(&sandbox(&f).await?, "staging")
            .await?;
    }
    let waiting = request(&f, &id).await?;
    assert_eq!(
        (waiting.state, waiting.attempts),
        (StagingState::Ready, 0),
        "{waiting:?}"
    );
    f.h.app.hold_deploys_for_tests(false);
    settle(&f).await?;
    let one = request(&f, &id).await?;
    assert_eq!(
        (one.state, one.attempts),
        (StagingState::Verified, 1),
        "{one:?}"
    );
    Ok(())
}

/// A pinned deploy runs only a full
/// commit of the integration head's own first-parent history, and only for a dev-stage
/// environment.
#[tokio::test]
async fn a_pinned_deploy_runs_only_a_commit_of_the_branchs_own_history() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let s = sandbox(&f).await?;
    let alice =
        f.h.store
            .user(&yulius_domain::ids::UserId::parse("u-alice")?)
            .await?
            .ok_or("alice")?;
    let r1 = f.push("dev", &[("one.txt", Some("one"))])?;
    // A commit of another branch, never merged into dev.
    let side = f.push("side", &[("side.txt", Some("side"))])?;
    git_origin(&f, &["update-ref", "refs/heads/dev", &r1])?;
    let deploy = |revision: String| {
        let (f, s, alice) = (&f, &s, &alice);
        async move {
            f.h.app
                .cd_deploy_revision_for_tests(s, "staging", alice, &revision)
                .await
        }
    };
    for (revision, says) in [
        (side.clone(), "is not a commit of dev's own history"),
        (r1[..12].to_owned(), "is not a commit of dev's own history"),
        ("z".repeat(40), "is not a commit of dev's own history"),
    ] {
        let refused = deploy(revision.clone()).await.err().ok_or("refused")?;
        assert!(refused.to_string().contains(says), "{revision}: {refused}");
    }
    let prod =
        f.h.app
            .cd_deploy_revision_for_tests(&s, "prod", &alice, &r1)
            .await
            .err()
            .ok_or("refused")?;
    assert!(
        prod.to_string().contains("only a dev-stage environment"),
        "{prod}"
    );
    let run = deploy(r1.clone()).await?;
    assert_eq!(f.ended(&run.id).await?["commit"], r1.as_str());
    Ok(())
}

/// SPEC-575 acceptance (an existing project adopts the default): a project whose staging was
/// deployed by hand before merge-first lands the bootstrap change that marks it merge-first.
/// A delivery staging already serves is answered `included` without a deploy. The next task's
/// merged revision passes its full gate, is deployed by the queue, and is the revision verified
/// there.
#[tokio::test]
async fn a_project_that_adopts_merge_first_deploys_its_next_delivery_through_the_queue()
-> TestResult {
    let before = staging_toml().replace("merge_first = true\n", "");
    let f = fixture(&before).await?;
    agent(&f, "t0").await?;
    agent(&f, "t1").await?;
    // Before the switch: a person deploys staging's head by hand, carrying t0's landing.
    let r0 = land(&f, "t0", "zero.txt").await?;
    let by_hand = f.deploy(&f.alice, "staging", None).await?;
    assert!(by_hand.status.is_success(), "{}", by_hand.body);
    f.ended(by_hand.body["run_id"].as_str().ok_or("run")?)
        .await?;
    assert_eq!(serving(&f)?, r0);
    // The bootstrap change lands: staging is merge-first from now on.
    f.push(
        "dev",
        &[(
            "yulius.toml",
            Some(&staging_toml().replace("{marks}", f.marks.to_str().ok_or("marks")?)),
        )],
    )?;
    let refused = f.deploy(&f.alice, "staging", None).await?;
    assert!(
        refused
            .body
            .to_string()
            .contains("merge-first staging target"),
        "{}",
        refused.body
    );
    // t0's delivery is already on staging: answered at once, deployed again never.
    let inside = ask(&f, "t0").await?;
    assert_eq!(inside["state"], "included", "{inside}");
    // t1's delivery goes through the queue.
    let r1 = land(&f, "t1", "one.txt").await?;
    let ci = gate(&f, &r1, RunState::Passed).await?;
    let asked = ask(&f, "t1").await?;
    settle(&f).await?;
    let one = request(&f, asked["id"].as_str().ok_or("id")?).await?;
    assert_eq!(one.state, StagingState::Verified, "{one:?}");
    assert_eq!(one.ci_run_id.as_deref(), Some(ci.as_str()));
    assert_eq!(serving(&f)?, r1);
    let revisions = deployed(&f).await?;
    assert_eq!(revisions, [r0, r1], "one deploy by hand, one by the queue");
    Ok(())
}

/// What `task`'s agent reads in `delivery_status`.
async fn delivery_text(f: &Fixture, task: &str) -> BoxResult<String> {
    let answer = support::mcp_tool(&f.h, &token(task), "delivery_status", json!({})).await?;
    assert_eq!(answer["isError"], false, "{answer}");
    Ok(answer["content"][0]["text"]
        .as_str()
        .ok_or("text")?
        .to_owned())
}

/// Slice A is confirmed. Slice B's merge command succeeded and the closed PR cannot yet be read.
#[tokio::test]
async fn the_final_request_never_stages_an_earlier_slice_while_the_current_landing_is_unconfirmed()
-> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let first = land(&f, "t1", "first.txt").await?;
    f.h.store
        .execute_for_tests("UPDATE task_merges SET pr_number = 7 WHERE task_id = 't1'")
        .await?;
    let second = f.push("dev", &[("second.txt", Some("second"))])?;
    f.h.store
        .execute_for_tests(&format!(
        "INSERT INTO delivery(task_id, stage, pr_number, updated_at) VALUES ('t1','pr_open',8,1);
         INSERT INTO task_merge_recovery(task_id, pr_number, branch, head_sha, merged_sha)
           VALUES ('t1',8,'dev','{second}','{second}')"))
        .await?;
    // The person merged PR 8 externally. Until reconciliation its local row still reads open.
    assert!(refused(&f, "t1").await?.contains("delivery_status"));
    f.h.store
        .execute_for_tests("UPDATE delivery SET stage = 'merged_integration' WHERE task_id = 't1'")
        .await?;
    let text = delivery_text(&f, "t1").await?;
    assert!(
        !text.contains(&format!("your merged revision {}", &first[..12])),
        "{text}"
    );
    assert!(!text.contains("ask once with cd_deploy"), "{text}");
    assert!(refused(&f, "t1").await?.contains("delivery_status"));
    f.h.store
        .execute_for_tests(&format!(
            "INSERT INTO task_merges(task_id, sandbox_id, merged_sha, branch, pr_number, head_sha)
           VALUES ('t1','s1','{second}','dev',8,'{second}')"
        ))
        .await?;
    assert_eq!(ask(&f, "t1").await?["revision"], second);
    Ok(())
}

#[tokio::test]
async fn a_busy_task_view_cannot_hold_the_staging_queue() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    f.h.store
        .execute_for_tests("UPDATE tasks SET activity = 'waiting' WHERE id = 't1'")
        .await?;
    let sha = land(&f, "t1", "one.txt").await?;
    let run = gate(&f, &sha, RunState::Failed).await?;
    let sandbox = sandbox(&f).await?;
    let staged = StagingRequestRecord {
        id: "sr_held_view".into(),
        sandbox_id: sandbox.id.clone(),
        environment: "staging".into(),
        task_id: Some(TaskId::parse("t1")?),
        revision: sha,
        state: StagingState::Testing,
        ci_run_id: Some(run),
        cd_run_id: None,
        attempts: 0,
        note: None,
        requested_by: "task:1".into(),
        told: false,
        created_at: f.h.app.now(),
        updated_at: f.h.app.now(),
    };
    assert!(f.h.store.insert_staging_request(&staged).await?);
    let browser =
        std::sync::Arc::new(crate::support::delivery::HeldBrowserLookup::for_publication());
    let mut deps = f.h.app.deps.clone();
    deps.browser = browser.clone();
    let app = yulius_app::context::App::new(f.h.app.config.clone(), deps);
    let mut events = app.events.subscribe();
    let start = std::sync::Arc::new(tokio::sync::Notify::new());
    let advance = tokio::spawn({
        let start = start.clone();
        async move {
            start.notified().await;
            app.staging_advance(&sandbox, "staging").await
        }
    });
    let (entered, _release) = browser.hold_lookup_for(advance.id());
    start.notify_one();
    tokio::time::timeout(WAIT, entered.notified()).await?;
    tokio::time::timeout(Duration::from_secs(5), advance)
        .await??
        .map_err(|e| e.to_string())?;
    assert_eq!(
        request(&f, &staged.id).await?.state,
        StagingState::GateFailed
    );
    let mut resync = false;
    while let Ok(event) = events.try_recv() {
        resync |= matches!(event.event, yulius_contracts::events::UiEvent::Resync);
    }
    assert!(resync, "a view that missed the update must refetch");
    Ok(())
}

#[tokio::test]
async fn the_final_step_waits_for_staging_until_its_answer_is_delivered() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let revision = land(&f, "t1", "one.txt").await?;
    let run = gate(&f, &revision, RunState::Running).await?;
    let steps = support::mcp_tool(
        &f.h,
        &token("t1"),
        "steps_set",
        json!({"steps": [{"title": "Verify staging", "status": "in_progress"}]}),
    )
    .await?;
    assert_eq!(steps["isError"], false, "{steps}");
    let asked = ask(&f, "t1").await?;
    let id = asked["id"].as_str().ok_or("request id")?;
    f.h.store
        .execute_for_tests("UPDATE tasks SET activity = 'waiting' WHERE id = 't1'")
        .await?;
    let task = TaskId::parse("t1")?;
    let summary = || async {
        let task = f.h.app.deps.store.task(&task).await?.ok_or("task")?;
        BoxResult::Ok(serde_json::to_value(f.h.app.task_summary(&task).await?)?)
    };
    let view = summary().await?;
    assert!(view["needs_you_notice"].is_null(), "{view}");
    assert_eq!(
        view["staging_wait"],
        "Waiting for the merged revision’s full suite"
    );
    let brief = support::mcp_tool(&f.h, &token("t1"), "task_get", json!({"number": 1})).await?;
    let fields = support::tool_text(&brief);
    assert_eq!(fields["shows"], "working", "{fields}");
    assert_eq!(fields["staging_wait"], view["staging_wait"]);
    assert!(
        brief["content"][0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("Waiting for the merged revision’s full suite"))
    );
    f.h.store
        .execute_for_tests("UPDATE tasks SET status = 'parked' WHERE id = 't1'")
        .await?;
    let parked = summary().await?;
    assert!(
        parked["needs_you_notice"]["action"]
            .as_str()
            .is_some_and(|action| action.contains("resume")),
        "{parked}"
    );
    assert!(parked["staging_wait"].is_null());
    f.h.store
        .execute_for_tests("UPDATE tasks SET status = 'running' WHERE id = 't1'")
        .await?;
    assert!(
        f.h.store
            .transition_ci_job(
                &format!("{run}-full"),
                &[RunState::Running],
                RunState::Failed,
                &yulius_app::ci::CiJobUpdate::default()
            )
            .await?
    );
    assert!(
        f.h.store
            .transition_ci_run(
                &run,
                &[RunState::Running],
                RunState::Failed,
                &yulius_app::ci::CiRunUpdate::default()
            )
            .await?
    );
    f.h.app
        .staging_advance(&sandbox(&f).await?, "staging")
        .await?;
    let failed = request(&f, id).await?;
    assert_eq!(failed.state, StagingState::GateFailed);
    assert_eq!(
        summary().await?["staging_wait"],
        "Waiting for the staging outcome to reach the agent"
    );
    assert!(f.h.store.mark_staging_told(&failed).await?);
    let answered = summary().await?;
    assert!(answered["staging_wait"].is_null());
    assert!(answered["needs_you_notice"].is_object(), "{answered}");
    Ok(())
}

/// A task whose work merged into a merge-first project reads in
/// `delivery_status` that staging waits for its request, then where its request stands. A task
/// whose session began before its project switched (the switch's own task) learns it there,
/// since every merge receipt sends the agent to `delivery_status`.
#[tokio::test]
async fn delivery_status_asks_a_merged_task_for_its_staging_request() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let before = delivery_text(&f, "t1").await?;
    assert!(!before.contains("Staging"), "nothing merged yet: {before}");
    let r1 = land(&f, "t1", "one.txt").await?;
    let asks = delivery_text(&f, "t1").await?;
    let short = &r1[..12];
    assert!(
        asks.contains(&format!(
            "Staging ([cd.staging], merge-first): your merged revision {short} has no staging \
             request. Once your whole delivery has landed, ask once with cd_deploy {{\"environment\":\"staging\"}} \
             before ending your turn. Yulius runs the full suite, then deploys and verifies that revision. \
             If your final step requires the outcome, leave it in progress. A running task with work left receives the outcome."
        )),
        "{asks}"
    );
    // The agent's delivery_status reads this receipt locally even at the reserve.
    let mut budget = yulius_app::ports::github::GitHubBudget::empty();
    budget.display_paused = true;
    *f.h.github.budget_view.lock().map_err(|_| "budget")? = Some(budget);
    f.h.github
        .branch_read_purposes
        .lock()
        .map_err(|_| "purposes")?
        .clear();
    let paused = delivery_text(&f, "t1").await?;
    assert!(paused.contains("has no staging request"), "{paused}");
    assert!(
        f.h.github
            .branch_read_purposes
            .lock()
            .map_err(|_| "purposes")?
            .is_empty()
    );
    f.h.store
        .execute_for_tests("UPDATE tasks SET activity = 'waiting' WHERE id = 't1'")
        .await?;
    let mut updates = f.h.app.events.subscribe();
    let ci = gate(&f, &r1, RunState::Passed).await?;
    let asked = ask(&f, "t1").await?;
    assert_eq!(
        f.h.github
            .branch_read_purposes
            .lock()
            .map_err(|_| "purposes")?
            .first(),
        Some(&yulius_app::ports::github::GitHubPurpose::Staging)
    );
    settle(&f).await?;
    let id = asked["id"].as_str().ok_or("id")?;
    let done = request(&f, id).await?;
    assert_eq!(done.state, StagingState::Verified, "{done:?}");
    let mut receipts = Vec::new();
    while let Ok(event) = updates.try_recv() {
        if let yulius_contracts::events::UiEvent::TaskUpdated { task } = event.event
            && task.id == "t1"
            && let Some(receipt) = task.staging_outcome
        {
            receipts.push(receipt);
        }
    }
    assert!(
        receipts
            .iter()
            .any(|receipt| receipt.contains("Staging verified")),
        "the finished task view must retain its verified receipt: {receipts:?}"
    );
    let after = delivery_text(&f, "t1").await?;
    assert!(
        after.contains(&format!(
            "Staging ([cd.staging], merge-first): request {id} for revision {short} is verified, \
             CI run {ci}, CD run {}",
            done.cd_run_id.as_deref().ok_or("cd run")?
        )),
        "{after}"
    );
    assert!(!after.contains("has no staging request"), "{after}");
    let r2 = land(&f, "t1", "two.txt").await?;
    let cold = delivery_text(&f, "t1").await?;
    assert!(
        cold.contains("Live staging status refresh is paused"),
        "{cold}"
    );
    *f.h.github.budget_view.lock().map_err(|_| "budget")? = None;
    let later = delivery_text(&f, "t1").await?;
    assert!(
        later.contains(&r2[..12]) && later.contains("already has its staging deployment"),
        "{later}"
    );
    assert!(!later.contains("ask once with cd_deploy"), "{later}");
    // Without a merge-first target a merge asks for nothing.
    let plain = fixture(&staging_toml().replace("merge_first = true\n", "")).await?;
    agent(&plain, "t2").await?;
    land(&plain, "t2", "two.txt").await?;
    let none = delivery_text(&plain, "t2").await?;
    assert!(!none.contains("Staging"), "{none}");
    Ok(())
}

/// `yulius wait` follows a merged task's staging request (#1727, #1831): while the request is
/// testing, the merged head's ended checks do not end the wait, which has no time limit; it ends
/// on the request's outcome, which names the request instead of "has no staging request".
#[tokio::test]
async fn yulius_wait_follows_a_merged_tasks_staging_request() -> TestResult {
    use yulius::wait_cli::{limit_line, settled};
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    let state = |head: String| {
        let app = f.h.app.clone();
        async move { app.agent_wait_state(&token("t1"), Some(&head)).await }
    };
    // Merged, no request yet: the wait says nothing of staging.
    let none = state(r1.clone()).await?;
    assert_eq!(none.staging_request, None);
    let answer = staging_answer(&f, "t1").await?;
    let receipt = answer["text"].as_str().unwrap_or_default();
    assert!(
        receipt.contains(
            "to wait for it instead, start `yulius wait` with run_in_background: it ends with \
             the outcome"
        ),
        "{receipt}"
    );
    let id = answer["staging"]["id"].as_str().ok_or("id")?.to_owned();
    let testing = state(r1.clone()).await?;
    assert_eq!(testing.staging_request.as_deref(), Some(id.as_str()));
    assert_eq!(testing.staging_state.as_deref(), Some("testing"));
    assert_eq!(testing.staging_outcome, None);
    // The head's checks passed before the request: they no longer end the wait.
    let ci = gate(&f, &r1, RunState::Passed).await?;
    let gated = state(r1.clone()).await?;
    assert!(gated.checks_ended(), "{gated:?}");
    assert_eq!(settled(&gated, None), None, "{gated:?}");
    assert_eq!(limit_line(&gated, 30), None);
    settle(&f).await?;
    let verified = state(r1.clone()).await?;
    assert_eq!(verified.staging_state.as_deref(), Some("verified"));
    let deploy = request(&f, &id).await?.cd_run_id.ok_or("its deploy")?;
    assert_eq!(verified.staging_cd_run.as_deref(), Some(deploy.as_str()));
    let line = settled(&verified, Some(&gated)).ok_or("the outcome ends the wait")?;
    assert!(
        line.contains(&format!(
            "staging request {id} for revision {} of [cd.staging] is verified",
            &r1[..12]
        )) && line.contains(&format!("CI run {ci}"))
            && line.contains(&format!("CD run {deploy}")),
        "{line}"
    );
    assert!(!line.contains("has no staging request"), "{line}");
    // A wait that starts afterwards ends on the same outcome, at once.
    assert_eq!(settled(&verified, None).as_deref(), Some(line.as_str()));
    // A retry clears the request's run before its new run is recorded: the task's latest run,
    // the earlier attempt, is still the request's deploy, so its end does not end the wait.
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE staging_requests SET cd_run_id = NULL, state = 'deploying' WHERE id = '{id}'"
        ))
        .await?;
    let retrying = state(r1.clone()).await?;
    assert_eq!(retrying.cd_run.as_deref(), Some(deploy.as_str()));
    assert_eq!(retrying.staging_cd_run.as_deref(), Some(deploy.as_str()));
    let unreported = yulius_app::agent_wait::WaitState {
        cd_unreported: true,
        ..retrying.clone()
    };
    assert_eq!(settled(&unreported, None), None, "{unreported:?}");
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE staging_requests SET cd_run_id = '{deploy}', state = 'verified' WHERE id = '{id}'"
        ))
        .await?;
    // While the task's next pull request is open, its merged revision's request is not followed.
    f.h.store
        .execute_for_tests(
            "INSERT INTO delivery(task_id, stage, pr_number, updated_at) VALUES ('t1','pr_open',9,1)",
        )
        .await?;
    let next = state(r1.clone()).await?;
    assert_eq!(next.staging_request, None, "{next:?}");
    f.h.store
        .execute_for_tests("DELETE FROM delivery WHERE task_id = 't1'")
        .await?;
    assert!(state(r1).await?.staging_request.is_some());
    // A later landing has no request yet: an older revision's request is not followed.
    let r2 = land(&f, "t1", "two.txt").await?;
    let later = state(r2).await?;
    assert_eq!(later.staging_request, None, "{later:?}");
    Ok(())
}

/// After a failed gate the line says how to go on,
/// and once the fix merged it names the fix's revision as due, then the newer request.
#[tokio::test]
async fn delivery_status_after_a_failed_gate_names_the_fix() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    let ci1 = gate(&f, &r1, RunState::Failed).await?;
    let failing = ask(&f, "t1").await?;
    settle(&f).await?;
    let id1 = failing["id"].as_str().ok_or("id")?;
    assert_eq!(request(&f, id1).await?.state, StagingState::GateFailed);
    let failed = delivery_text(&f, "t1").await?;
    assert!(
        failed.contains(&format!(
            "request {id1} for revision {} is gate_failed, CI run {ci1}",
            &r1[..12]
        )) && failed.contains("working task assigned the repair"),
        "{failed}"
    );
    let r2 = land(&f, "t1", "fix.txt").await?;
    let due = delivery_text(&f, "t1").await?;
    assert!(
        due.contains(&format!(
            "your merged revision {} has no staging request",
            &r2[..12]
        )),
        "{due}"
    );
    gate(&f, &r2, RunState::Passed).await?;
    let fixed = ask(&f, "t1").await?;
    settle(&f).await?;
    let id2 = fixed["id"].as_str().ok_or("id")?;
    assert_ne!(id1, id2);
    let verified = delivery_text(&f, "t1").await?;
    assert!(
        verified.contains(&format!(
            "request {id2} for revision {} is verified",
            &r2[..12]
        )),
        "{verified}"
    );
    Ok(())
}

/// `staging_toml` whose production promotes.
fn promoting_toml() -> String {
    staging_toml().replace(
        "[cd.prod]\nabout = \"nothing yet\"\n",
        "[cd.prod]\nabout = \"a push to main is the release\"\npromote = true\n",
    )
}

/// Yulius's own `yulius.toml` makes `[cd.dev]` its merge-first staging target, so
/// a person's production deploy and the Delivery page's promotion are refused while staging has
/// not verified a revision whose full suite passed: a red or untested dev is fixed forward, never
/// promoted.
#[tokio::test]
async fn yuliuss_own_config_promotes_only_what_staging_verified() -> TestResult {
    let f = fixture(include_str!("../../../yulius.toml")).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    let deploy = f.deploy(&f.bob, "prod", Some("app")).await?;
    assert_eq!(
        deploy.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        deploy.body
    );
    let why = deploy.body.to_string();
    assert!(
        why.contains("[cd.dev] staging verified nothing yet"),
        "{why}"
    );
    let page = promote_page(&f).await?;
    assert_eq!(
        page.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        page.body
    );
    let page_why = page.body.to_string();
    assert!(
        page_why.contains("[cd.dev]") && page_why.contains("staging verified nothing yet"),
        "{page_why}"
    );
    assert_ne!(f.head("main")?, r1);
    assert!(!git_contains(&f, "main", &r1)?);
    Ok(())
}

/// The Delivery page's promotion, as an administrator who typed the slug.
async fn promote_page(f: &Fixture) -> BoxResult<support::Resp> {
    support::call(
        &f.h.router,
        axum::http::Method::POST,
        "/api/sandboxes/s1/delivery/promote",
        Some(json!({"confirm": "app"})),
        &f.bob,
    )
    .await
}

/// The Delivery page's promotion waits, like a
/// production deploy, until staging serves the integration head, verified. It reads that through
/// the verified CD mirror: an agent rewriting the `yulius.toml` object in its clone only makes
/// it refuse. Once staging verified the head, the same promotion promotes exactly it.
#[tokio::test]
async fn every_promotion_waits_for_the_revision_staging_verified() -> TestResult {
    let f = fixture(&promoting_toml()).await?;
    fast_forward_profile(&f, false).await?;
    agent(&f, "t1").await?;
    agent(&f, "t2").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    gate(&f, &r1, RunState::Passed).await?;
    ask(&f, "t1").await?;
    settle(&f).await?;
    let r2 = land(&f, "t2", "two.txt").await?;
    // What an agent can do in its own clone: rewrite the table's object without merge_first.
    // The mirror keeps the object it already holds, so the promotion is refused as unverified.
    let clone = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&clone, &["fetch", "-q", "origin"])?;
    let blob = crate::support::git(&clone, &["rev-parse", &format!("{r2}:yulius.toml")])?;
    let text = std::fs::read_to_string(f.work.join("yulius.toml"))?;
    let object = clone.join(".git/objects").join(&blob[..2]).join(&blob[2..]);
    let rewrite = "import sys, zlib, os\nc = open(sys.argv[2], 'rb').read()\np = sys.argv[1]\n\
                   os.makedirs(os.path.dirname(p), exist_ok=True)\n\
                   os.path.exists(p) and os.unlink(p)\n\
                   open(p, 'wb').write(zlib.compress(b'blob %d\\x00' % len(c) + c))\n";
    let write_object = |contents: &str, name: &str| -> TestResult {
        let path = f.marks.join(name);
        std::fs::write(&path, contents)?;
        assert!(
            std::process::Command::new("python3")
                .args(["-I", "-c", rewrite])
                .arg(&object)
                .arg(&path)
                .status()?
                .success()
        );
        Ok(())
    };
    write_object(&text.replace("merge_first = true\n", ""), "tampered.toml")?;
    let tampered = promote_page(&f).await?;
    assert_eq!(
        tampered.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        tampered.body
    );
    assert!(
        !git_contains(&f, "main", &r2)?,
        "the tampered clone promoted nothing"
    );
    write_object(&text, "original.toml")?;
    // The verified head cannot be read (the CD mirror is broken): refused, naming why, rather
    // than promoted unchecked.
    let mirror = f.h.app.config.data_dir.join("cd/s1/source.git");
    let aside = f.marks.join("mirror-aside");
    std::fs::rename(&mirror, &aside)?;
    std::fs::write(&mirror, "not a repository")?;
    let unreadable = promote_page(&f).await?;
    assert_eq!(
        unreadable.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        unreadable.body
    );
    assert!(
        unreadable.body.to_string().contains("cannot be read now"),
        "{}",
        unreadable.body
    );
    assert!(
        !git_contains(&f, "main", &r2)?,
        "an unreadable head promoted nothing"
    );
    std::fs::remove_file(&mirror)?;
    std::fs::rename(&aside, &mirror)?;
    // Read as it is: the head is not what staging verified.
    let refused = promote_page(&f).await?;
    assert_eq!(
        refused.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        refused.body
    );
    assert!(
        refused
            .body
            .to_string()
            .contains(&format!("staging verified {}", &r1[..12])),
        "{}",
        refused.body
    );
    assert!(!git_contains(&f, "main", &r2)?);
    // Staging verifies r2: the page's promotion now promotes it.
    gate(&f, &r2, RunState::Passed).await?;
    ask(&f, "t2").await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r2);
    let promoted = promote_page(&f).await?;
    assert!(promoted.status.is_success(), "{}", promoted.body);
    assert_eq!(f.head("main")?, r2, "exactly the verified revision");
    Ok(())
}

/// With the profile's automatic promotion, a merge
/// promotes nothing while staging has not verified it. The queue's verified deploy of that
/// revision runs the promotion that waited, and production gets exactly it.
#[tokio::test]
async fn automatic_promotion_follows_the_verified_staging_deploy() -> TestResult {
    let f = fixture(&promoting_toml()).await?;
    fast_forward_profile(&f, true).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    f.h.store
        .execute_for_tests(
            "INSERT INTO delivery (task_id, stage, pr_number, updated_at) \
             VALUES ('t1', 'merged_integration', NULL, 1)",
        )
        .await?;
    assert!(!git_contains(&f, "main", &r1)?);
    gate(&f, &r1, RunState::Passed).await?;
    ask(&f, "t1").await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);
    assert!(
        git_contains(&f, "main", &r1)?,
        "promoted once staging verified it"
    );
    Ok(())
}

/// The sandbox's delivery profile: promotion by fast-forward (so `main` shows what was
/// promoted), automatic or not.
async fn fast_forward_profile(f: &Fixture, auto_promote: bool) -> TestResult {
    f.h.store
        .set_profile(
            &SandboxId::parse("s1")?,
            &json!({
                "preset": "custom", "integration_branch": "dev", "production_branch": "main",
                "merge": "squash", "promote": "fast_forward", "auto_promote": auto_promote,
                "require_checks": false, "environments": []
            })
            .to_string(),
        )
        .await?;
    Ok(())
}

/// SPEC-575 MFS-009 (review round 1 of slice 4, probe R7-A): a merge-first project that has no
/// staging request yet (right after it adopted merge-first) is refused a promotion when its
/// verified head cannot be read. An agent breaking its clone never promotes an unverified head.
#[tokio::test]
async fn a_promotion_whose_verified_head_cannot_be_read_is_refused() -> TestResult {
    let f = fixture(&promoting_toml()).await?;
    fast_forward_profile(&f, false).await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    let refused = promote_page(&f).await?;
    assert_eq!(
        refused.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        refused.body
    );
    assert!(
        refused
            .body
            .to_string()
            .contains("staging verified nothing yet"),
        "{}",
        refused.body
    );
    // What an agent can do in its own clone: break its Git configuration.
    let config =
        f.h.app
            .config
            .data_dir
            .join("sandboxes/s1/repo/.git/config");
    let original = std::fs::read_to_string(&config)?;
    std::fs::write(&config, format!("{original}\n[broken\n"))?;
    let broken = promote_page(&f).await?;
    assert_eq!(
        broken.status,
        axum::http::StatusCode::CONFLICT,
        "{}",
        broken.body
    );
    assert!(
        broken.body.to_string().contains("cannot be read now"),
        "{}",
        broken.body
    );
    assert!(
        !git_contains(&f, "main", &r1)?,
        "nothing unverified was promoted"
    );
    std::fs::write(&config, original)?;
    Ok(())
}

/// With automatic promotion, staging verifying an
/// older revision while the integration head moved on promotes nothing; the verified deploy of
/// the head promotes exactly it.
#[tokio::test]
async fn automatic_promotion_never_takes_an_unverified_head() -> TestResult {
    let f = fixture(&promoting_toml()).await?;
    fast_forward_profile(&f, true).await?;
    agent(&f, "t1").await?;
    agent(&f, "t2").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    gate(&f, &r1, RunState::Passed).await?;
    f.h.store
        .execute_for_tests(
            "INSERT INTO delivery (task_id, stage, pr_number, updated_at) \
             VALUES ('t1', 'merged_integration', NULL, 1), ('t2', 'merged_integration', NULL, 1)",
        )
        .await?;
    ask(&f, "t1").await?;
    // t2 lands before the queue deploys r1: the head is r2, which nothing verified.
    let r2 = land(&f, "t2", "two.txt").await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);
    assert!(
        !git_contains(&f, "main", &r1)? && !git_contains(&f, "main", &r2)?,
        "staging verified r1, the head is r2: nothing is promoted"
    );
    // That is waiting for staging, not a failed promotion (review round 2 of slice 4).
    let audit = |action: &'static str| {
        let store = f.h.store.clone();
        async move {
            store
                .audit_of_sandbox("app", &[], &[action], None, None, 10)
                .await
        }
    };
    let waits = audit("delivery.promote.waiting").await?;
    assert!(
        waits.iter().any(|(_, e)| e
            .detail
            .as_deref()
            .is_some_and(|d| d.contains(&format!("staging verified {}", &r1[..12])))),
        "{waits:?}"
    );
    assert!(audit("delivery.promote.failed").await?.is_empty());
    gate(&f, &r2, RunState::Passed).await?;
    ask(&f, "t2").await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r2);
    assert_eq!(f.head("main")?, r2, "the verified head is promoted");
    Ok(())
}

/// SPEC-575 MFS-009 (review round 3 of slice 4, probe R9-A): an automatic promotion whose
/// verified head cannot be read fails (audited as failed, not as waiting for staging), and
/// production stays where it was. It runs outside the queue: a person confirms a manual
/// integration environment.
#[tokio::test]
async fn an_unreadable_head_fails_the_automatic_promotion() -> TestResult {
    let f = fixture(&promoting_toml()).await?;
    f.h.store
        .set_profile(
            &SandboxId::parse("s1")?,
            &json!({
                "preset": "custom", "integration_branch": "dev", "production_branch": "main",
                "merge": "squash", "promote": "fast_forward", "auto_promote": true,
                "require_checks": false,
                "environments": [
                    {"name": "check", "after": "integration", "verify": "manual", "command": null}
                ]
            })
            .to_string(),
        )
        .await?;
    agent(&f, "t1").await?;
    let r1 = land(&f, "t1", "one.txt").await?;
    f.h.store
        .execute_for_tests(
            "INSERT INTO delivery (task_id, stage, pr_number, updated_at) \
             VALUES ('t1', 'merged_integration', NULL, 1)",
        )
        .await?;
    let config =
        f.h.app
            .config
            .data_dir
            .join("sandboxes/s1/repo/.git/config");
    let original = std::fs::read_to_string(&config)?;
    std::fs::write(&config, format!("{original}\n[broken\n"))?;
    let confirmed = support::call(
        &f.h.router,
        axum::http::Method::POST,
        "/api/sandboxes/s1/delivery/environments/check/confirm",
        Some(json!({"confirm": true})),
        &f.bob,
    )
    .await?;
    std::fs::write(&config, original)?;
    assert!(
        confirmed
            .body
            .to_string()
            .contains("Automatic promotion did not happen"),
        "{}",
        confirmed.body
    );
    let rows = |action: &'static str| {
        let store = f.h.store.clone();
        async move {
            store
                .audit_of_sandbox("app", &[], &[action], None, None, 10)
                .await
        }
    };
    let failed = rows("delivery.promote.failed").await?;
    assert!(
        failed.iter().any(|(_, e)| e
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("cannot be read now"))),
        "{failed:?}"
    );
    assert!(rows("delivery.promote.waiting").await?.is_empty());
    assert!(!git_contains(&f, "main", &r1)?, "nothing was promoted");
    Ok(())
}

/// A person asks the merge-first target for the integration head.
async fn person_asks(f: &Fixture, who: &crate::support::Creds) -> BoxResult<Value> {
    let answer = crate::support::call(
        &f.h.router,
        axum::http::Method::POST,
        "/api/sandboxes/s1/cd/staging/staging",
        Some(json!({})),
        who,
    )
    .await?;
    assert_eq!(answer.status, axum::http::StatusCode::OK, "{}", answer.body);
    Ok(answer.body)
}

/// The staging section of the CD page.
async fn staging_view(f: &Fixture) -> BoxResult<Value> {
    let overview = f.get("/api/sandboxes/s1/cd").await?;
    Ok(overview["environments"]
        .as_array()
        .ok_or("environments")?
        .iter()
        .find(|env| env["name"] == "staging")
        .ok_or("staging")?["staging"]
        .clone())
}

/// With no task finishing anything, a person's request
/// deploys the green head; a red head waits, in plain words, and the next green head deploys
/// and includes it.
#[tokio::test]
async fn a_persons_request_deploys_the_green_head_and_a_red_one_waits_for_the_next_green()
-> TestResult {
    let f = fixture(&staging_toml()).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Passed).await?;
    let first = person_asks(&f, &f.alice).await?;
    assert_eq!(first["revision"], r1.as_str(), "{first}");
    assert_eq!(first["asked_by"], "alice", "{first}");
    assert_eq!(first["task_number"], Value::Null, "{first}");
    settle(&f).await?;
    let one = request(&f, first["id"].as_str().ok_or("id")?).await?;
    assert_eq!(one.state, StagingState::Verified, "{one:?}");
    assert_eq!(one.requested_by, "user:u-alice");
    assert_eq!(serving(&f)?, r1);

    // A red head: the request waits for the next green revision, and the page says so.
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    let ci2 = gate(&f, &r2, RunState::Failed).await?;
    let second = person_asks(&f, &f.alice).await?;
    settle(&f).await?;
    let two = request(&f, second["id"].as_str().ok_or("id")?).await?;
    assert_eq!(two.state, StagingState::Inherited, "{two:?}");
    let note = two.note.clone().unwrap_or_default();
    assert!(
        note.contains("waiting for green tests") && note.contains(&ci2),
        "{note}"
    );
    let view = staging_view(&f).await?;
    assert_eq!(
        view["waiting"],
        format!(
            "Waiting for green tests: {} failed; the next merged revision is tested",
            &r2[..7]
        ),
        "{view}"
    );
    assert_eq!(serving(&f)?, r1, "a red head never deploys");
    // Asking again answers with the waiting request.
    assert_eq!(person_asks(&f, &f.alice).await?["id"], second["id"]);

    // The next merged revision is green: it is asked for by itself, deploys, includes the wait.
    let r3 = f.push("dev", &[("three.txt", Some("3"))])?;
    gate(&f, &r3, RunState::Passed).await?;
    settle(&f).await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r3);
    assert_eq!(deployed(&f).await?, [r1.clone(), r3.clone()]);
    let two = request(&f, &two.id).await?;
    assert_eq!(two.state, StagingState::Included, "{two:?}");
    let view = staging_view(&f).await?;
    let newest = &view["requests"][0];
    assert_eq!(newest["revision"], r3.as_str(), "{view}");
    assert_eq!(newest["state"], "verified", "{view}");
    assert_eq!(newest["asked_by"], "alice", "{view}");
    assert_eq!(view["waiting"], Value::Null, "{view}");
    // Nobody's session hears a request of no task.
    assert!(f.h.store.untold_staging_requests().await?.is_empty());
    Ok(())
}

/// While the head's full gate runs, a person's request waits for it
/// and the page says so; the plain deploy of the target names the request that works.
#[tokio::test]
async fn a_persons_request_waits_while_the_heads_gate_runs() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Running).await?;
    let asked = person_asks(&f, &f.alice).await?;
    settle(&f).await?;
    let waiting = request(&f, asked["id"].as_str().ok_or("id")?).await?;
    assert_eq!(waiting.state, StagingState::Testing, "{waiting:?}");
    assert_eq!(
        staging_view(&f).await?["waiting"],
        format!("Waiting for green tests on {}", &r1[..7])
    );
    assert!(deployed(&f).await?.is_empty());
    let direct = f.deploy(&f.alice, "staging", None).await?;
    let text = direct.body.to_string();
    assert!(
        text.contains("Deploy staging on the CD page") && text.contains("Superagent's cd_deploy"),
        "{text}"
    );
    Ok(())
}

/// Alice answers her Superagent's request `id` as from her browser, typing `confirm`.
async fn alice_answers(
    f: &Fixture,
    id: &Value,
    approve: bool,
) -> BoxResult<yulius_app::error::AppResult<Value>> {
    let alice = yulius_domain::ids::UserId::parse("u-alice")?;
    let ctx = yulius_app::auth::AuthContext {
        user: f.h.store.user(&alice).await?.ok_or("alice")?,
        csrf_token: Some("csrf".into()),
        session_hash: None,
        token: None,
    };
    let answer = if approve {
        yulius_app::cross_sandbox::RequestAnswer {
            confirm: Some("app".into()),
            ..yulius_app::cross_sandbox::RequestAnswer::approve()
        }
    } else {
        yulius_app::cross_sandbox::RequestAnswer::default()
    };
    Ok(f.h
        .app
        .superagent_request_answer(&ctx, "s1", id.as_str().ok_or("id")?, &answer)
        .await)
}

/// The Superagent's `cd_deploy` of the merge-first target waits on its panel
/// as a production deploy does, for a person with write access; approved with the slug, it
/// records the person's staging request; declined, nothing.
#[tokio::test]
async fn the_superagents_staging_deploy_waits_on_the_panel_then_asks_the_queue() -> TestResult {
    use yulius_app::cross_sandbox::CrossAction;
    let f = fixture(&staging_toml()).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Passed).await?;
    let alices = crate::support::cd_rollback::superagent("u-alice", "alice")?;
    assert!(f.h.app.superagent_staging(&alices, "staging").await?);
    assert!(!f.h.app.superagent_staging(&alices, "dev").await?);
    assert!(!f.h.app.superagent_production(&alices, "staging").await?);

    // Declined: nothing is recorded.
    let declined = f.ask_release(
        &alices,
        CrossAction::Deploy,
        json!({"environment": "staging"}),
    );
    let card = f.panel(&f.alice, 1).await?.remove(0);
    assert_eq!(card["action"], "deploy", "{card}");
    assert_eq!(card["options"]["environment"], "staging", "{card}");
    alice_answers(&f, &card["id"], false).await??;
    let answer = declined.await??;
    assert_eq!(answer["outcome"], "declined", "{answer}");
    assert!(
        staging_view(&f).await?["requests"]
            .as_array()
            .ok_or("requests")?
            .is_empty()
    );

    // Approved with the typed slug: the person's request, deployed once its gate passed.
    let asking = f.ask_release(
        &alices,
        CrossAction::Deploy,
        json!({"environment": "staging"}),
    );
    let card = f.panel(&f.alice, 1).await?.remove(0);
    alice_answers(&f, &card["id"], true).await??;
    let answer = asking.await??;
    assert_eq!(answer["outcome"], "approved", "{answer}");
    assert_eq!(answer["staging"]["revision"], r1.as_str(), "{answer}");
    assert_eq!(answer["staging"]["asked_by"], "alice", "{answer}");
    let note = answer["note"].as_str().unwrap_or_default();
    assert!(note.contains("Waiting for green tests on"), "{note}");
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);
    Ok(())
}

/// A person's staging request recorded as the queue would, without kicking a round: the tests
/// that change who may deploy before its deploy starts.
async fn recorded_ask(
    f: &Fixture,
    id: &str,
    revision: &str,
    requested_by: &str,
    task: Option<&str>,
) -> BoxResult<StagingRequestRecord> {
    let now = f.h.app.now();
    let record = StagingRequestRecord {
        id: id.to_owned(),
        sandbox_id: SandboxId::parse("s1")?,
        environment: "staging".into(),
        task_id: task.map(TaskId::parse).transpose()?,
        revision: revision.to_owned(),
        state: StagingState::Testing,
        ci_run_id: None,
        cd_run_id: None,
        attempts: 0,
        note: None,
        requested_by: requested_by.to_owned(),
        told: true,
        created_at: now,
        updated_at: now,
    };
    assert!(f.h.store.insert_staging_request(&record).await?);
    Ok(record)
}

/// The CD runs of `[cd.staging]` that deployed, with who asked, oldest first.
async fn deploys_by(f: &Fixture) -> BoxResult<Vec<(String, String)>> {
    let mut runs: Vec<_> = f
        .h
        .store
        .cd_runs(&SandboxId::parse("s1")?, 100)
        .await?
        .into_iter()
        .filter(|run| {
            run.environment == "staging" && run.kind == yulius_domain::rollback::CdRunKind::Deploy
        })
        .collect();
    runs.reverse();
    Ok(runs
        .into_iter()
        .map(|run| (run.sha, run.requested_by))
        .collect())
}

/// Review round 1, findings 1 and 7: a red head's follow-up whose deploy failed is never deployed
/// again by the queue (a person's cancel and a failed script stand); staging is restored to its
/// last verified release. A person who asks again gets a new request, deployed as them.
#[tokio::test]
async fn a_carried_request_whose_deploy_failed_is_not_deployed_again() -> TestResult {
    let f = fixture(&restoring_toml()).await?;
    let r1 = f.push(
        "dev",
        &[
            ("scripts/cd/rollback.sh", Some(ROLLBACK)),
            ("scripts/cd/staging-verify.sh", Some(STAGING_VERIFY)),
        ],
    )?;
    gate(&f, &r1, RunState::Passed).await?;
    person_asks(&f, &f.alice).await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Failed).await?;
    let waiting = person_asks(&f, &f.alice).await?;
    settle(&f).await?;
    // r3 is green, and its deploy fails (the deploy script exits on `fail`).
    let r3 = f.push("dev", &[("fail", Some("x"))])?;
    gate(&f, &r3, RunState::Passed).await?;
    for _ in 0..4 {
        settle(&f).await?;
    }
    let view = staging_view(&f).await?;
    let carried = view["requests"]
        .as_array()
        .ok_or("requests")?
        .iter()
        .find(|r| r["revision"] == r3.as_str())
        .ok_or("the follow-up")?
        .clone();
    assert_eq!(carried["state"], "deploy_failed", "{view}");
    // Review round 2, nit: the page says the failed deploy waits for a press, not for tests.
    assert_eq!(
        view["waiting"],
        format!(
            "The deploy of {} failed: Deploy asks for it again",
            &r3[..7]
        ),
        "{view}"
    );
    assert_eq!(
        deployed(&f).await?,
        [r1.clone(), r3.clone()],
        "the failed follow-up deployed once"
    );
    assert_eq!(
        request(&f, waiting["id"].as_str().ok_or("id")?)
            .await?
            .state,
        StagingState::Inherited
    );
    assert_eq!(serving(&f)?, r1, "restored to its last verified release");
    assert!(f.marks.join("restores").exists(), "a restore ran");
    // Bob asks for the same head: a new request, deployed as him.
    let again = person_asks(&f, &f.bob).await?;
    assert_ne!(again["id"], carried["id"], "{again}");
    assert_eq!(again["asked_by"], "bob", "{again}");
    settle(&f).await?;
    let by = deploys_by(&f).await?;
    assert_eq!(by.len(), 3, "{by:?}");
    assert_eq!(by[2], (r3.clone(), "bob".to_owned()), "{by:?}");
    Ok(())
}

/// After a rollback of staging, a person's ask for the head deploys
/// it again instead of answering with its old verified request.
#[tokio::test]
async fn a_persons_ask_after_a_rollback_deploys_the_head_again() -> TestResult {
    let f = fixture(&restoring_toml()).await?;
    let r1 = f.push(
        "dev",
        &[
            ("scripts/cd/rollback.sh", Some(ROLLBACK)),
            ("scripts/cd/staging-verify.sh", Some(STAGING_VERIFY)),
        ],
    )?;
    gate(&f, &r1, RunState::Passed).await?;
    person_asks(&f, &f.alice).await?;
    settle(&f).await?;
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Passed).await?;
    let first = person_asks(&f, &f.alice).await?;
    settle(&f).await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r2);
    // Asking again while staging serves it answers with the verified request.
    assert_eq!(person_asks(&f, &f.alice).await?["id"], first["id"]);
    let back = support::call(
        &f.h.router,
        axum::http::Method::POST,
        "/api/sandboxes/s1/cd/staging/rollback",
        Some(json!({})),
        &f.alice,
    )
    .await?;
    assert!(back.status.is_success(), "{}", back.body);
    f.ended(back.body["run_id"].as_str().ok_or("run")?).await?;
    assert_eq!(serving(&f)?, r1);
    let again = person_asks(&f, &f.alice).await?;
    assert_ne!(again["id"], first["id"], "{again}");
    assert_eq!(again["revision"], r2.as_str());
    settle(&f).await?;
    assert_eq!(serving(&f)?, r2, "the head is deployed again");
    Ok(())
}

/// A deleted task's request (its task id cleared, `task:<n>` kept)
/// stays a task's: its red gate fails as a task's does, nothing is carried for it, it never
/// answers a person's ask, and the page names a deleted task.
#[tokio::test]
async fn a_deleted_tasks_request_is_never_taken_for_a_persons() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    let orphan = recorded_ask(&f, "sr-orphan", &r1, "task:12", None).await?;
    gate(&f, &r1, RunState::Failed).await?;
    settle(&f).await?;
    assert_eq!(
        request(&f, &orphan.id).await?.state,
        StagingState::GateFailed
    );
    let view = staging_view(&f).await?;
    assert_eq!(view["requests"][0]["asked_by"], Value::Null, "{view}");
    assert_eq!(view["requests"][0]["task_number"], Value::Null, "{view}");
    assert_eq!(view["waiting"], Value::Null, "{view}");
    // A person's ask at that head is a request of its own.
    let asked = person_asks(&f, &f.alice).await?;
    assert_ne!(asked["id"], orphan.id.as_str(), "{asked}");
    settle(&f).await?;
    assert_eq!(
        staging_view(&f).await?["requests"].as_array().map(Vec::len),
        Some(2)
    );
    // The head moves: only the person's waiting request is carried.
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Running).await?;
    settle(&f).await?;
    let view = staging_view(&f).await?;
    let requests = view["requests"].as_array().ok_or("requests")?;
    assert_eq!(requests.len(), 3, "{view}");
    assert_eq!(requests[0]["revision"], r2.as_str(), "{view}");
    assert_eq!(requests[0]["asked_by"], "alice", "{view}");
    Ok(())
}

/// A person's red request moves on once a rerun of its revision
/// passed the full gate, without a new merge.
#[tokio::test]
async fn a_persons_red_request_deploys_once_a_rerun_passes() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Failed).await?;
    let asked = person_asks(&f, &f.alice).await?;
    settle(&f).await?;
    let id = asked["id"].as_str().ok_or("id")?;
    assert_eq!(request(&f, id).await?.state, StagingState::Inherited);
    recorded_gate_as(
        &f.h.app,
        &SandboxId::parse("s1")?,
        &r1,
        RunState::Passed,
        None,
        "ci-rerun".into(),
    )
    .await?;
    settle(&f).await?;
    settle(&f).await?;
    let done = request(&f, id).await?;
    assert_eq!(done.state, StagingState::Verified, "{done:?}");
    assert_eq!(done.ci_run_id.as_deref(), Some("ci-rerun"));
    assert_eq!(serving(&f)?, r1);
    Ok(())
}

/// Who may ask, and who a request deploys as.
/// - A reader is refused, and so is an environment that is not the target.
/// - A second person's ask answers the pending request.
/// - A request whose asker lost write access before its deploy fails, saying why; the next
///   person's ask deploys as them.
/// - The Superagent of a person without write access is refused before a card.
#[tokio::test]
async fn who_asks_for_staging_and_who_it_deploys_as() -> TestResult {
    use yulius_app::cross_sandbox::CrossAction;
    let f = fixture(&staging_toml()).await?;
    let carol = support::seed_github_user(&f.h, "u-carol", "carol").await?;
    f.h.github
        .set_perm("carol", "acme/app", support::perms("read"));
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Running).await?;
    let path = "/api/sandboxes/s1/cd/staging/staging";
    let read = support::call(
        &f.h.router,
        axum::http::Method::POST,
        path,
        Some(json!({})),
        &carol,
    )
    .await?;
    assert!(
        matches!(read.status.as_u16(), 403 | 404),
        "{}: {}",
        read.status,
        read.body
    );
    let dev = support::call(
        &f.h.router,
        axum::http::Method::POST,
        "/api/sandboxes/s1/cd/dev/staging",
        Some(json!({})),
        &f.alice,
    )
    .await?;
    assert_eq!(dev.status.as_u16(), 409, "{}", dev.body);
    assert!(
        dev.body
            .to_string()
            .contains("not the merge-first staging target"),
        "{}",
        dev.body
    );
    let carols = crate::support::cd_rollback::superagent("u-carol", "carol")?;
    let refused = f
        .ask_release(
            &carols,
            CrossAction::Deploy,
            json!({"environment": "staging"}),
        )
        .await?;
    assert!(refused.is_err(), "{refused:?}");
    f.panel(&carol, 0).await?;
    assert!(
        f.h.app
            .superagent_on_panel(
                &crate::support::cd_rollback::superagent("u-alice", "alice")?,
                CrossAction::Deploy,
                "staging"
            )
            .await?,
        "the Superagent's staging deploy waits on its panel"
    );

    // Alice's pending request answers Bob's ask; it deploys once r1's gate passed.
    let alices = person_asks(&f, &f.alice).await?;
    assert_eq!(person_asks(&f, &f.bob).await?["id"], alices["id"]);
    recorded_gate_as(
        &f.h.app,
        &SandboxId::parse("s1")?,
        &r1,
        RunState::Passed,
        None,
        "ci-r1-passed".into(),
    )
    .await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);

    // Next head: alice's recorded request, and she loses write access before it deploys.
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Passed).await?;
    f.h.github
        .set_perm("alice", "acme/app", support::perms("read"));
    f.h.clock.0.fetch_add(
        f.h.app.config.permission_ttl_ms + 1,
        std::sync::atomic::Ordering::SeqCst,
    );
    let lost = recorded_ask(&f, "sr-lost", &r2, "user:u-alice", None).await?;
    settle(&f).await?;
    let lost = request(&f, &lost.id).await?;
    assert_eq!(lost.state, StagingState::DeployFailed, "{lost:?}");
    assert!(
        lost.note
            .as_deref()
            .is_some_and(|n| n.contains("no longer active or lost write access")),
        "{lost:?}"
    );
    let bobs = person_asks(&f, &f.bob).await?;
    assert_ne!(bobs["id"], lost.id.as_str());
    settle(&f).await?;
    assert_eq!(serving(&f)?, r2);
    assert_eq!(
        deploys_by(&f).await?.last().map(|(_, by)| by.as_str()),
        Some("bob")
    );
    Ok(())
}

/// A rerun that passes with a skipped job moves a person's red request
/// on when nothing is left open in that job, as a first verdict does; a rerun that skipped the
/// job that failed leaves it waiting.
#[tokio::test]
async fn a_rerun_with_a_skipped_job_moves_a_red_request_only_when_nothing_is_open() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Failed).await?;
    let asked = person_asks(&f, &f.alice).await?;
    settle(&f).await?;
    let id = asked["id"].as_str().ok_or("id")?;
    assert_eq!(request(&f, id).await?.state, StagingState::Inherited);
    let sandbox = SandboxId::parse("s1")?;
    let rerun = |id: &'static str, skipped: &'static str| {
        let f = &f;
        let sandbox = sandbox.clone();
        let r1 = r1.clone();
        async move {
            recorded_gate_as(&f.h.app, &sandbox, &r1, RunState::Passed, None, id.into()).await?;
            f.h.store
                .execute_for_tests(&format!(
                    "UPDATE ci_jobs SET state='skipped' WHERE id='{id}-{skipped}'"
                ))
                .await?;
            BoxResult::Ok(())
        }
    };
    // The failed job itself was skipped: its failure is still open.
    rerun("ci-skipped-full", "full").await?;
    settle(&f).await?;
    assert_eq!(request(&f, id).await?.state, StagingState::Inherited);
    // The failed job passed; only a job that never failed was skipped.
    rerun("ci-skipped-quick", "quick").await?;
    settle(&f).await?;
    settle(&f).await?;
    let done = request(&f, id).await?;
    assert_eq!(done.state, StagingState::Verified, "{done:?}");
    assert_eq!(done.ci_run_id.as_deref(), Some("ci-skipped-quick"));
    Ok(())
}

/// A deleted task's inherited request is never carried for a person;
/// only the person's own waiting request is.
#[tokio::test]
async fn a_deleted_tasks_inherited_request_is_not_carried() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Failed).await?;
    person_asks(&f, &f.alice).await?;
    settle(&f).await?;
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Failed).await?;
    let orphan = recorded_ask(&f, "sr-orphan", &r2, "task:12", None).await?;
    f.h.store
        .move_staging_request(
            &orphan.id,
            StagingState::Testing,
            StagingState::Inherited,
            &StagingChange::default(),
            f.h.app.now(),
        )
        .await?;
    let r3 = f.push("dev", &[("three.txt", Some("3"))])?;
    gate(&f, &r3, RunState::Running).await?;
    settle(&f).await?;
    let view = staging_view(&f).await?;
    let at_head: Vec<&Value> = view["requests"]
        .as_array()
        .ok_or("requests")?
        .iter()
        .filter(|r| r["revision"] == r3.as_str())
        .collect();
    assert_eq!(at_head.len(), 1, "{view}");
    assert_eq!(at_head[0]["asked_by"], "alice", "{view}");
    Ok(())
}

/// The schedule of `[cd.staging]` (`staging_toml` with the two keys appended to its table).
fn scheduled_toml(every_minutes: u32, after_merges: u32) -> String {
    format!(
        "{}serve_every_minutes = {every_minutes}\nserve_after_merges = {after_merges}\n",
        staging_toml()
    )
}

/// SPEC-650 PST-006 (the stall of 2026-11-24/25: a dozen merges, no task finished its plan):
/// once the head is `serve_after_merges` merged revisions ahead of staging and nothing is on its
/// way, Yulius asks for the head by itself; it deploys as the project's creator, once.
#[tokio::test]
async fn the_schedule_asks_for_the_head_after_the_configured_merges() -> TestResult {
    let f = fixture(&scheduled_toml(0, 2)).await?;
    let project = sandbox(&f).await?;
    // Nothing served yet: the first green head is asked for at once.
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Passed).await?;
    let first = f.h.app.staging_schedule(&project).await?.ok_or("first")?;
    assert_eq!(first.requested_by, "yulius:schedule");
    assert_eq!(first.revision, r1);
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);
    assert!(
        f.h.app.staging_schedule(&project).await?.is_none(),
        "it serves the head"
    );
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Passed).await?;
    assert!(
        f.h.app.staging_schedule(&project).await?.is_none(),
        "one merge ahead"
    );
    let r3 = f.push("dev", &[("three.txt", Some("3"))])?;
    gate(&f, &r3, RunState::Passed).await?;
    let asked = f.h.app.staging_schedule(&project).await?.ok_or("asked")?;
    assert_eq!(asked.revision, r3);
    assert!(
        asked
            .note
            .as_deref()
            .is_some_and(|n| n.contains("2 merged revisions")),
        "{asked:?}"
    );
    assert!(
        f.h.app.staging_schedule(&project).await?.is_none(),
        "never a second while one is on its way"
    );
    settle(&f).await?;
    assert_eq!(serving(&f)?, r3);
    assert_eq!(
        deploys_by(&f).await?,
        [
            (r1.clone(), "alice".to_owned()),
            (r3.clone(), "alice".to_owned())
        ]
    );
    let view = staging_view(&f).await?;
    assert_eq!(view["requests"][0]["scheduled"], true, "{view}");
    assert_eq!(view["requests"][0]["asked_by"], Value::Null, "{view}");
    Ok(())
}

/// With only the timer on, staging behind the head is asked for once it has
/// not changed for `serve_every_minutes`; `0` for both keys never asks.
#[tokio::test]
async fn the_schedule_asks_for_the_head_on_its_timer() -> TestResult {
    let f = fixture(&scheduled_toml(30, 0)).await?;
    let project = sandbox(&f).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Passed).await?;
    f.h.app.staging_schedule(&project).await?.ok_or("first")?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Passed).await?;
    let minutes = |m: i64| {
        f.h.clock
            .0
            .fetch_add(m * 60_000, std::sync::atomic::Ordering::SeqCst);
    };
    minutes(29);
    assert!(f.h.app.staging_schedule(&project).await?.is_none());
    minutes(2);
    let asked = f.h.app.staging_schedule(&project).await?.ok_or("asked")?;
    assert_eq!(asked.revision, r2);
    assert!(
        asked
            .note
            .as_deref()
            .is_some_and(|n| n.contains("30 minutes")),
        "{asked:?}"
    );
    settle(&f).await?;
    assert_eq!(serving(&f)?, r2);

    let off = fixture(&scheduled_toml(0, 0)).await?;
    let r1 = off.push("dev", &[("one.txt", Some("1"))])?;
    gate(&off, &r1, RunState::Passed).await?;
    off.h
        .clock
        .0
        .fetch_add(24 * 60 * 60_000, std::sync::atomic::Ordering::SeqCst);
    assert!(
        off.h
            .app
            .staging_schedule(&sandbox(&off).await?)
            .await?
            .is_none()
    );
    Ok(())
}

/// The background tick checks each project's schedule, at most every 5
/// minutes (each check reads the head from GitHub).
#[tokio::test]
async fn the_staging_tick_checks_the_schedule_at_most_every_5_minutes() -> TestResult {
    let f = fixture(&scheduled_toml(0, 1)).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Passed).await?;
    f.h.app.staging_tick().await;
    let deadline = tokio::time::Instant::now() + WAIT;
    while staging_view(&f).await?["requests"]
        .as_array()
        .is_none_or(Vec::is_empty)
    {
        if tokio::time::Instant::now() > deadline {
            return Err("the tick recorded no scheduled request".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);
    // One merge ahead is due, but the project was checked a moment ago.
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Passed).await?;
    f.h.clock
        .0
        .fetch_add(4 * 60_000, std::sync::atomic::Ordering::SeqCst);
    f.h.app.staging_tick().await;
    assert_eq!(
        staging_view(&f).await?["requests"].as_array().map(Vec::len),
        Some(1)
    );
    f.h.clock
        .0
        .fetch_add(60_000, std::sync::atomic::Ordering::SeqCst);
    f.h.app.staging_tick().await;
    assert_eq!(
        staging_view(&f).await?["requests"][0]["revision"],
        r2.as_str()
    );
    Ok(())
}

/// Moves request `id` from `from` to `to` as a round of the queue would.
async fn moved(f: &Fixture, id: &str, from: StagingState, to: StagingState) -> TestResult {
    assert!(
        f.h.store
            .move_staging_request(id, from, to, &StagingChange::default(), f.h.app.now())
            .await?
    );
    Ok(())
}

/// Review round 1 of PR 2, findings 1 and 3: a task's request on its way keeps the schedule
/// quiet, and a task's inherited one (it waits for someone else's deploy) does not.
#[tokio::test]
async fn the_schedule_waits_for_a_request_on_its_way_but_not_an_inherited_one() -> TestResult {
    let f = fixture(&scheduled_toml(0, 2)).await?;
    let project = sandbox(&f).await?;
    agent(&f, "t1").await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Passed).await?;
    let first = f.h.app.staging_schedule(&project).await?.ok_or("first")?;
    assert!(
        first
            .note
            .as_deref()
            .is_some_and(|n| n.contains("serves no revision")),
        "{first:?}"
    );
    settle(&f).await?;
    assert_eq!(serving(&f)?, r1);
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Failed).await?;
    let tasks = recorded_ask(&f, "sr-t1", &r2, "task:1", Some("t1")).await?;
    let r3 = f.push("dev", &[("three.txt", Some("3"))])?;
    gate(&f, &r3, RunState::Passed).await?;
    assert!(
        f.h.app.staging_schedule(&project).await?.is_none(),
        "a task's request is testing"
    );
    moved(
        &f,
        &tasks.id,
        StagingState::Testing,
        StagingState::Inherited,
    )
    .await?;
    let asked = f.h.app.staging_schedule(&project).await?.ok_or("asked")?;
    assert_eq!(asked.revision, r3);
    settle(&f).await?;
    assert_eq!(serving(&f)?, r3);
    assert_eq!(request(&f, &tasks.id).await?.state, StagingState::Included);
    Ok(())
}

/// Review round 1 of PR 2, findings 2 and 3: the schedule never asks again for a head any request
/// already tried (its own failed deploy, a task's request a person cancelled); a newer head is
/// asked for; a red head waits and is carried once.
#[tokio::test]
async fn the_schedule_never_asks_again_for_a_head_already_tried() -> TestResult {
    let f = fixture(&scheduled_toml(0, 1)).await?;
    let project = sandbox(&f).await?;
    agent(&f, "t1").await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Passed).await?;
    f.h.app.staging_schedule(&project).await?.ok_or("first")?;
    settle(&f).await?;
    // Its own deploy fails: never deployed again by the schedule.
    let r2 = f.push("dev", &[("fail", Some("x"))])?;
    gate(&f, &r2, RunState::Passed).await?;
    let failing = f.h.app.staging_schedule(&project).await?.ok_or("failing")?;
    settle(&f).await?;
    assert_eq!(
        request(&f, &failing.id).await?.state,
        StagingState::DeployFailed
    );
    for _ in 0..3 {
        assert!(f.h.app.staging_schedule(&project).await?.is_none());
        settle(&f).await?;
    }
    assert_eq!(deployed(&f).await?, [r1.clone(), r2.clone()]);
    // A task's request for the head that a person cancelled stands too.
    let r3 = f.push("dev", &[("gone", Some("fail"))])?;
    gate(&f, &r3, RunState::Passed).await?;
    let cancelled = recorded_ask(&f, "sr-cancelled", &r3, "task:1", Some("t1")).await?;
    moved(
        &f,
        &cancelled.id,
        StagingState::Testing,
        StagingState::DeployFailed,
    )
    .await?;
    assert!(f.h.app.staging_schedule(&project).await?.is_none());
    // A newer head is asked for.
    let r4 = f.push("dev", &[("fail", None)])?;
    gate(&f, &r4, RunState::Passed).await?;
    f.h.app.staging_schedule(&project).await?.ok_or("r4")?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r4);
    // A red head: its request waits, nothing more is asked for it, a newer head is carried once.
    let r5 = f.push("dev", &[("five.txt", Some("5"))])?;
    gate(&f, &r5, RunState::Failed).await?;
    let red = f.h.app.staging_schedule(&project).await?.ok_or("red")?;
    settle(&f).await?;
    assert_eq!(request(&f, &red.id).await?.state, StagingState::Inherited);
    assert!(f.h.app.staging_schedule(&project).await?.is_none());
    let r6 = f.push("dev", &[("six.txt", Some("6"))])?;
    gate(&f, &r6, RunState::Running).await?;
    settle(&f).await?;
    assert!(f.h.app.staging_schedule(&project).await?.is_none());
    let at_r6 = staging_view(&f).await?["requests"]
        .as_array()
        .ok_or("requests")?
        .iter()
        .filter(|r| r["revision"] == r6.as_str())
        .count();
    assert_eq!(at_r6, 1);
    Ok(())
}

/// Review round 1 of PR 2, finding 3: a scheduled deploy acts as the project's creator, else the
/// newest requester with write access; with nobody, it fails saying why.
#[tokio::test]
async fn a_scheduled_deploy_acts_for_someone_with_write_access_or_fails() -> TestResult {
    let f = fixture(&scheduled_toml(0, 1)).await?;
    let project = sandbox(&f).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Passed).await?;
    person_asks(&f, &f.bob).await?;
    settle(&f).await?;
    let ttl = || {
        f.h.clock.0.fetch_add(
            f.h.app.config.permission_ttl_ms + 1,
            std::sync::atomic::Ordering::SeqCst,
        );
    };
    // The creator (alice) lost write access: bob, the newest requester, deploys it.
    f.h.github
        .set_perm("alice", "acme/app", support::perms("read"));
    ttl();
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Passed).await?;
    f.h.app.staging_schedule(&project).await?.ok_or("r2")?;
    settle(&f).await?;
    assert_eq!(
        deploys_by(&f).await?.last(),
        Some(&(r2.clone(), "bob".to_owned()))
    );
    // Nobody may: it fails, saying why.
    f.h.github
        .set_perm("bob", "acme/app", support::perms("read"));
    ttl();
    let r3 = f.push("dev", &[("three.txt", Some("3"))])?;
    gate(&f, &r3, RunState::Passed).await?;
    let nobody = f.h.app.staging_schedule(&project).await?.ok_or("r3")?;
    settle(&f).await?;
    let nobody = request(&f, &nobody.id).await?;
    assert_eq!(nobody.state, StagingState::DeployFailed, "{nobody:?}");
    assert!(
        nobody
            .note
            .as_deref()
            .is_some_and(|n| n.contains("nobody can deploy for it")),
        "{nobody:?}"
    );
    assert_eq!(serving(&f)?, r2);
    Ok(())
}

/// Review round 1 of PR 2, finding 3: the timer counts from the environment's last request or
/// run, whichever is newer: a person's rollback restarts it.
#[tokio::test]
async fn the_schedules_timer_counts_from_the_last_request_or_run() -> TestResult {
    let toml = format!(
        "{}serve_every_minutes = 30\nserve_after_merges = 0\n",
        restoring_toml()
    );
    let f = fixture(&toml).await?;
    let project = sandbox(&f).await?;
    let minutes = |m: i64| {
        f.h.clock
            .0
            .fetch_add(m * 60_000, std::sync::atomic::Ordering::SeqCst);
    };
    let r1 = f.push(
        "dev",
        &[
            ("scripts/cd/rollback.sh", Some(ROLLBACK)),
            ("scripts/cd/staging-verify.sh", Some(STAGING_VERIFY)),
        ],
    )?;
    gate(&f, &r1, RunState::Passed).await?;
    f.h.app.staging_schedule(&project).await?.ok_or("r1")?;
    settle(&f).await?;
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Passed).await?;
    minutes(31);
    f.h.app.staging_schedule(&project).await?.ok_or("r2")?;
    settle(&f).await?;
    settle(&f).await?;
    assert_eq!(serving(&f)?, r2);
    // 25 minutes later a person rolls staging back; a new head lands.
    minutes(25);
    let back = support::call(
        &f.h.router,
        axum::http::Method::POST,
        "/api/sandboxes/s1/cd/staging/rollback",
        Some(json!({})),
        &f.alice,
    )
    .await?;
    assert!(back.status.is_success(), "{}", back.body);
    f.ended(back.body["run_id"].as_str().ok_or("run")?).await?;
    let r3 = f.push("dev", &[("three.txt", Some("3"))])?;
    gate(&f, &r3, RunState::Passed).await?;
    // 35 minutes after the last request, 10 after the rollback: not due.
    minutes(10);
    assert!(f.h.app.staging_schedule(&project).await?.is_none());
    minutes(21);
    let asked = f.h.app.staging_schedule(&project).await?.ok_or("r3")?;
    assert_eq!(asked.revision, r3);
    Ok(())
}

/// Review round 2 of PR 2: a project without a merge-first target costs the schedule one head
/// read an hour, not one every 5 minutes.
#[tokio::test]
async fn a_project_without_a_merge_first_target_is_rechecked_hourly() -> TestResult {
    let toml = "[[ci.jobs]]\nname = \"quick\"\ncommand = \"true\"\n\n\
                [cd.dev]\nabout = \"no dev machine\"\n\n[cd.prod]\nabout = \"nothing yet\"\n";
    let f = fixture(toml).await?;
    f.push("dev", &[("one.txt", Some("1"))])?;
    let reads = || -> BoxResult<usize> {
        let mut seen =
            f.h.github
                .branch_read_purposes
                .lock()
                .map_err(|_| "purposes")?;
        let staging = seen
            .iter()
            .filter(|p| **p == yulius_app::ports::github::GitHubPurpose::Staging)
            .count();
        seen.clear();
        Ok(staging)
    };
    let minutes = |m: i64| {
        f.h.clock
            .0
            .fetch_add(m * 60_000, std::sync::atomic::Ordering::SeqCst);
    };
    reads()?;
    f.h.app.staging_tick().await;
    assert!(reads()? > 0, "the first check reads the head");
    minutes(6);
    f.h.app.staging_tick().await;
    assert_eq!(reads()?, 0, "no target: not again within the hour");
    minutes(55);
    f.h.app.staging_tick().await;
    assert!(reads()? > 0, "rechecked after an hour");
    Ok(())
}

/// SPEC-650 PST-007 (cards told people to "press Deploy dev on the CD page" while it was
/// disabled): the CD page's Deploy buttons are decided by the server for their reader, and a
/// `needs_you` card that sends the task's owner to one that is disabled for them is refused,
/// naming what works; one that names a working button, or no button, is asked.
#[tokio::test]
async fn a_needs_you_card_never_sends_its_owner_to_a_disabled_deploy() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "t1").await?;
    // Alice, the task's owner, may write but not administer.
    let overview = f.get("/api/sandboxes/s1/cd").await?;
    let action = |name: &str| -> BoxResult<Value> {
        Ok(overview["environments"]
            .as_array()
            .ok_or("environments")?
            .iter()
            .find(|env| env["name"] == name)
            .ok_or("env")?["deploy_action"]
            .clone())
    };
    assert_eq!(action("staging")?["label"], "Deploy staging");
    assert_eq!(action("staging")?["enabled"], true);
    assert_eq!(action("prod")?["label"], "Deploy production…");
    assert_eq!(action("prod")?["enabled"], false);
    assert_eq!(action("dev")?["why"], "Nothing to deploy yet");
    let ask = |text: &'static str| {
        let f = &f;
        async move {
            support::mcp_tool(
                &f.h,
                &token("t1"),
                "needs_you",
                json!({"kind": "external", "action": text}),
            )
            .await
        }
    };
    // Each refusal says why and the advice for that reason (review round 1 of PR 3).
    for (text, says, works) in [
        (
            "Press Deploy production… on the CD page",
            "Only an administrator deploys production",
            "an administrator of this project deploys it",
        ),
        (
            "Deploy production on the CD page, please",
            "Only an administrator deploys production",
            "an administrator of this project deploys it",
        ),
        (
            "Click Deploy dev on the CD page to test it",
            "Nothing to deploy yet",
            "[cd.dev] has nothing to deploy yet",
        ),
    ] {
        let refused = ask(text).await?;
        assert_eq!(refused["isError"], true, "{text}: {refused}");
        let said = refused.to_string();
        assert!(
            said.contains(says) && said.contains("alice") && said.contains(works),
            "{text}: {said}"
        );
    }
    {
        use yulius_app::ports::store_ext::NeedsYouStore as _;
        assert!(
            f.h.store
                .task_needs_you(&TaskId::parse("t1")?)
                .await?
                .is_none()
        );
    }
    for text in [
        "Press Deploy staging on the CD page to put the head on staging",
        "Ask an administrator of this project to deploy production",
    ] {
        let asked = ask(text).await?;
        assert_eq!(asked["isError"], false, "{text}: {asked}");
    }
    // Only the to-do is read: what happened may name a button.
    let told = support::mcp_tool(
        &f.h,
        &token("t1"),
        "needs_you",
        json!({"kind": "external", "action": "Read the run", "happened": "Deploy dev has nothing to deploy yet"}),
    )
    .await?;
    assert_eq!(told["isError"], false, "{told}");
    // A named person who cannot press it either: the refusal gives their reason and names them
    // (review round 2 of PR 3), never "ask an administrator" for an administrator.
    let named = support::mcp_tool(
        &f.h,
        &token("t1"),
        "needs_you",
        json!({"kind": "production", "action": "Deploy production on the CD page", "who": ["bob"]}),
    )
    .await?;
    assert_eq!(named["isError"], true, "{named}");
    let said = named.to_string();
    assert!(
        said.contains("bob")
            && said.contains("Nothing to deploy yet")
            && said.contains("[cd.prod] has nothing to deploy yet")
            && !said.contains("an administrator of this project deploys it"),
        "{said}"
    );

    // An administrator owner: production's button is disabled for another reason, with its own
    // advice, never "ask an administrator".
    support::seed_task(&f.h, "t2", "s1", "u-bob", TaskStatus::Running, None).await?;
    support::seed_live_attempt(&f.h, "t2", &token("t2")).await?;
    let admin = support::mcp_tool(
        &f.h,
        &token("t2"),
        "needs_you",
        json!({"kind": "production", "action": "Press Deploy production on the CD page"}),
    )
    .await?;
    assert_eq!(admin["isError"], true, "{admin}");
    let said = admin.to_string();
    assert!(
        said.contains("Nothing to deploy yet")
            && said.contains("[cd.prod] has nothing to deploy yet")
            && !said.contains("an administrator of this project deploys it"),
        "{said}"
    );
    Ok(())
}

/// Review round 1 of PR 3: a card may ask a person it names (`who`) to press a Deploy button
/// that works for them, though not for the task's owner.
#[tokio::test]
async fn a_needs_you_card_may_ask_a_named_person_who_can_press_the_deploy() -> TestResult {
    let toml = staging_toml().replace(
        "[cd.prod]\nabout = \"nothing yet\"\n",
        "[cd.prod]\ndeploy = \"true\"\nverify = \"true\"\nrollback = \"true\"\n\
         migrations = \"none: the test app keeps no data\"\n",
    );
    assert!(toml.contains("[cd.prod]\ndeploy"), "{toml}");
    let f = fixture(&toml).await?;
    agent(&f, "t1").await?;
    let card = |who: Value| {
        let f = &f;
        async move {
            support::mcp_tool(
                &f.h,
                &token("t1"),
                "needs_you",
                json!({"kind": "production", "action": "Press Deploy production on the CD page", "who": who}),
            )
            .await
        }
    };
    let alone = card(json!([])).await?;
    assert_eq!(alone["isError"], true, "{alone}");
    assert!(
        alone
            .to_string()
            .contains("an administrator of this project deploys it")
    );
    let bob = card(json!(["bob"])).await?;
    assert_eq!(bob["isError"], false, "{bob}");
    Ok(())
}

/// The candidate run judging `sha`, if one was queued.
async fn candidate(f: &Fixture, sha: &str) -> BoxResult<Option<String>> {
    let runs =
        f.h.store
            .ci_runs_for_sha(&SandboxId::parse("s1")?, sha)
            .await?;
    let mut candidates = runs
        .iter()
        .filter(|run| run.reference == CiRef::Candidate(sha.to_owned()));
    let first = candidates.next().map(|run| run.id.clone());
    assert!(candidates.next().is_none(), "one candidate run: {runs:?}");
    Ok(first)
}

/// Ends run `id` with the full suite `full`, naming its failing `tests` as CI retains them.
async fn finish(f: &Fixture, id: &str, full: RunState, tests: &[&str]) -> TestResult {
    let blocks = tests
        .iter()
        .map(|name| format!("---- {name} stdout ----\nassertion failed\n"))
        .collect::<Vec<_>>()
        .join("\n");
    let state = full.as_str();
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_jobs SET state = CASE WHEN job_key = 'full' THEN '{state}' ELSE 'passed' END, \
             exit_code = CASE WHEN job_key = 'full' AND '{state}' <> 'passed' THEN 1 ELSE 0 END, \
             failures = CASE WHEN job_key = 'full' AND '{blocks}' <> '' THEN '{blocks}' END \
             WHERE run_id = '{id}'; \
             UPDATE ci_runs SET state = '{state}' WHERE id = '{id}'"
        ))
        .await?;
    Ok(())
}

/// A request below a newer revision whose full gate passed gets no run of its
/// own. Nobody asked for the green revision and a red head sits above it, yet Yulius asks for the
/// green revision itself, deploys it and includes the request (review round 1, finding 1).
#[tokio::test]
async fn a_request_under_a_green_newer_revision_gets_no_run() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "older").await?;
    agent(&f, "newer").await?;
    let older = land(&f, "older", "older").await?;
    let newer = land(&f, "newer", "newer").await?;
    let green = gate(&f, &newer, RunState::Passed).await?;
    let red = f.push("dev", &[("red", Some("red"))])?;
    named_gate(&f, &red, &["gate::red"]).await?;
    let asked = ask(&f, "older").await?;
    let sandbox = sandbox(&f).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(candidate(&f, &older).await?, None, "no run of its own");
    let row = request(&f, asked["id"].as_str().ok_or("id")?).await?;
    assert_eq!(row.state, StagingState::Inherited, "{row:?}");
    let note = row.note.unwrap_or_default();
    assert!(
        note.contains(&newer[..12]) && note.contains(&green) && note.contains("no run of its own"),
        "{note}"
    );
    for _ in 0..3 {
        f.h.app.staging_advance(&sandbox, "staging").await?;
    }
    settle(&f).await?;
    assert_eq!(deployed(&f).await?, std::slice::from_ref(&newer));
    let row = request(&f, asked["id"].as_str().ok_or("id")?).await?;
    assert_eq!(row.state, StagingState::Included, "{row:?}");
    assert_eq!(candidate(&f, &newer).await?, None, "its own pass judged it");
    Ok(())
}

/// SPEC-653 NWF-001 for a person's request (review round 1, finding 2): covered by a newer green
/// revision, it says so instead of a failure, and the green revision deploys and includes it.
#[tokio::test]
async fn a_persons_request_under_a_green_newer_revision_says_so_and_is_included() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    let r1 = f.push("dev", &[("one.txt", Some("1"))])?;
    gate(&f, &r1, RunState::Running).await?;
    let asked = person_asks(&f, &f.alice).await?;
    let id = asked["id"].as_str().ok_or("id")?.to_owned();
    let r2 = f.push("dev", &[("two.txt", Some("2"))])?;
    gate(&f, &r2, RunState::Passed).await?;
    let sandbox = sandbox(&f).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(request(&f, &id).await?.state, StagingState::Inherited);
    let view = staging_view(&f).await?;
    let mine = view["requests"]
        .as_array()
        .ok_or("requests")?
        .iter()
        .find(|r| r["id"] == id.as_str())
        .ok_or("the request")?
        .clone();
    assert_eq!(
        mine["waiting"],
        format!(
            "Tests passed on a newer revision containing {}: it deploys with that revision",
            &r1[..7]
        ),
        "{view}"
    );
    for _ in 0..3 {
        f.h.app.staging_advance(&sandbox, "staging").await?;
    }
    settle(&f).await?;
    assert_eq!(deployed(&f).await?, std::slice::from_ref(&r2));
    assert_eq!(request(&f, &id).await?.state, StagingState::Included);
    Ok(())
}

/// Of three waiting requests the newest gets the only run. Its new
/// failure narrows the range: the middle request is judged, then the older one, and only the
/// merge that brought the failure fails its gate; the newest inherits it.
#[tokio::test]
async fn the_newest_goes_first_and_a_new_failure_is_narrowed_to_its_merge() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    for task in ["a", "b", "c"] {
        agent(&f, task).await?;
    }
    // The integration branch's run of an earlier revision holds the lane while they ask.
    let base = f.push("dev", &[("base", Some("base"))])?;
    let holding = gate(&f, &base, RunState::Running).await?;
    let a = land(&f, "a", "a").await?;
    let b = land(&f, "b", "b").await?;
    let c = land(&f, "c", "c").await?;
    let mut ids = Vec::new();
    for task in ["a", "b", "c"] {
        ids.push(ask(&f, task).await?["id"].as_str().ok_or("id")?.to_owned());
    }
    let sandbox = sandbox(&f).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    for sha in [&a, &b, &c] {
        assert_eq!(candidate(&f, sha).await?, None, "the lane is held");
    }
    finish(&f, &holding, RunState::Passed, &[]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(candidate(&f, &a).await?, None);
    assert_eq!(candidate(&f, &b).await?, None);
    let newest = candidate(&f, &c)
        .await?
        .ok_or("the newest is judged first")?;

    // It fails with a new failure: the middle request of its range is judged, and nobody is
    // told who broke the gate yet.
    finish(&f, &newest, RunState::Failed, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(candidate(&f, &a).await?, None);
    let middle = candidate(&f, &b)
        .await?
        .ok_or("a narrowing run on the middle")?;
    assert_eq!(request(&f, &ids[2]).await?.state, StagingState::Testing);
    finish(&f, &middle, RunState::Failed, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    let oldest = candidate(&f, &a).await?.ok_or("then the older half")?;
    assert_eq!(request(&f, &ids[1]).await?.state, StagingState::Testing);
    finish(&f, &oldest, RunState::Passed, &[]).await?;
    settle(&f).await?;

    let breaker = request(&f, &ids[1]).await?;
    assert_eq!(breaker.state, StagingState::GateFailed, "{breaker:?}");
    let note = breaker.note.unwrap_or_default();
    assert!(note.contains("new failures: gate::x"), "{note}");
    let newest = request(&f, &ids[2]).await?;
    assert_eq!(newest.state, StagingState::Inherited, "{newest:?}");
    let note = newest.note.unwrap_or_default();
    assert!(
        note.contains(&format!("gate::x from {}", &b[..12])),
        "{note}"
    );
    assert_eq!(deployed(&f).await?, std::slice::from_ref(&a));
    assert_eq!(request(&f, &ids[0]).await?.state, StagingState::Verified);
    Ok(())
}

/// While a red revision's range still holds a waiting request, nobody is
/// named as the breaker, even when the lane is busy and the narrowing run cannot start yet.
/// Once it is narrowed, the notice names the merge that brought the failure.
#[tokio::test]
async fn no_repair_owner_is_named_before_a_new_failure_is_narrowed() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    for task in ["a", "b", "c"] {
        agent(&f, task).await?;
    }
    let base = f.push("dev", &[("base", Some("base"))])?;
    gate(&f, &base, RunState::Passed).await?;
    let a = land(&f, "a", "a").await?;
    let b = land(&f, "b", "b").await?;
    let c = land(&f, "c", "c").await?;
    // The integration branch's run judges c while they ask.
    let judging_c = gate(&f, &c, RunState::Running).await?;
    let mut ids = Vec::new();
    for task in ["a", "b", "c"] {
        ids.push(ask(&f, task).await?["id"].as_str().ok_or("id")?.to_owned());
    }
    let sandbox = sandbox(&f).await?;
    // A later merge's run holds the lane when c fails with a new failure.
    let d = f.push("dev", &[("d", Some("d"))])?;
    let judging_d = gate(&f, &d, RunState::Running).await?;
    finish(&f, &judging_c, RunState::Failed, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(candidate(&f, &b).await?, None, "the lane is busy");
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    let notices = || async {
        BoxResult::Ok(f.get("/api/status").await?["sandboxes"][0]["gate_notices"].clone())
    };
    f.h.app.tell_gate_repairs(&sandbox).await?;
    assert_eq!(notices().await?, json!([]), "c may not be the breaker");
    assert_eq!(request(&f, &ids[2]).await?.state, StagingState::Testing);

    finish(&f, &judging_d, RunState::Failed, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    let middle = candidate(&f, &b).await?.ok_or("the narrowing run")?;
    finish(&f, &middle, RunState::Failed, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(notices().await?, json!([]), "a may still be the breaker");
    let oldest = candidate(&f, &a).await?.ok_or("the older half")?;
    finish(&f, &oldest, RunState::Passed, &[]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    f.h.app.tell_gate_repairs(&sandbox).await?;
    let notices = notices().await?;
    assert_eq!(notices[0]["test"], "gate::x", "{notices}");
    assert_eq!(notices[0]["revision"], b.as_str(), "{notices}");
    assert_eq!(request(&f, &ids[1]).await?.state, StagingState::GateFailed);
    assert_eq!(request(&f, &ids[2]).await?.state, StagingState::Inherited);
    Ok(())
}

/// SPEC-676 RGS-002 (review round 1 of task #660): a red verdict stops the merge queue at
/// once, while its range is still narrowed and nobody is named yet; only a marked repair would
/// go through. Once narrowed, the stop names the breaker, whose merge goes through.
#[tokio::test]
async fn a_red_verdict_stops_the_merge_queue_while_it_is_narrowed() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    for task in ["a", "b", "c"] {
        agent(&f, task).await?;
    }
    let base = f.push("dev", &[("base", Some("base"))])?;
    gate(&f, &base, RunState::Passed).await?;
    let a = land(&f, "a", "a").await?;
    let b = land(&f, "b", "b").await?;
    let c = land(&f, "c", "c").await?;
    let judging_c = gate(&f, &c, RunState::Running).await?;
    for task in ["a", "b", "c"] {
        ask(&f, task).await?;
    }
    let sandbox = sandbox(&f).await?;
    let repo = f.h.app.config.data_dir.join("sandboxes/s1/repo");
    crate::support::git(&repo, &["fetch", "-q", "origin"])?;
    assert_eq!(
        f.h.app.merge_stop(&sandbox).await,
        None,
        "c is still judged"
    );
    finish(&f, &judging_c, RunState::Failed, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    f.h.clock
        .0
        .fetch_add(16_000, std::sync::atomic::Ordering::SeqCst);
    let stop = f.h.app.merge_stop(&sandbox).await.ok_or("stopped")?;
    assert_eq!(stop.failures.len(), 1, "{stop:?}");
    assert_eq!(
        (stop.failures[0].test.as_str(), stop.failures[0].merge_task),
        ("gate::x", None),
        "nobody is named before the range is narrowed"
    );
    assert!(stop.breakers().is_empty());
    let number = |id: &str| {
        let f = &f;
        let id = id.to_owned();
        async move {
            BoxResult::Ok(
                f.h.store
                    .task(&TaskId::parse(&id)?)
                    .await?
                    .ok_or("task")?
                    .number,
            )
        }
    };
    assert!(!stop.lets_through(number("b").await?, false));
    assert!(
        stop.lets_through(number("a").await?, true),
        "a marked repair"
    );

    let middle = candidate(&f, &b).await?.ok_or("the narrowing run")?;
    finish(&f, &middle, RunState::Failed, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    let oldest = candidate(&f, &a).await?.ok_or("the older half")?;
    finish(&f, &oldest, RunState::Passed, &[]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    f.h.clock
        .0
        .fetch_add(16_000, std::sync::atomic::Ordering::SeqCst);
    let stop = f.h.app.merge_stop(&sandbox).await.ok_or("still stopped")?;
    assert_eq!(stop.breakers(), [number("b").await?], "{stop:?}");
    assert!(stop.lets_through(number("b").await?, false));
    assert!(!stop.lets_through(number("c").await?, false));
    Ok(())
}

/// SPEC-676 RGS-009 (review round 1 of task #660): a new repair owner is the breaker when one
/// is available, before a lower number; an owner already assigned keeps the repair when a
/// breaker becomes available.
#[tokio::test]
async fn the_repair_goes_to_the_breaker_but_stays_with_its_owner() -> TestResult {
    use yulius_app::ports::store_ext::CiStore as _;
    let f = fixture(&staging_toml()).await?;
    for task in ["a", "b"] {
        agent(&f, task).await?;
    }
    let sid = SandboxId::parse("s1")?;
    let (a, b) = (TaskId::parse("a")?, TaskId::parse("b")?);
    let number = |id: &TaskId| {
        let f = &f;
        let id = id.clone();
        async move { BoxResult::Ok(f.h.store.task(&id).await?.ok_or("task")?.number) }
    };
    let (na, nb) = (number(&a).await?, number(&b).await?);
    assert!(na < nb);
    let owner =
        |recipients: Vec<yulius_app::ci::RepairRecipient>| recipients.first().map(|r| r.owner);
    let both = [a.clone(), b.clone()];
    assert_eq!(
        owner(
            f.h.store
                .reconcile_gate_repair(&sid, "x", &both, &[nb])
                .await?
        ),
        Some(nb),
        "the breaker before a lower number"
    );
    f.h.store.reconcile_gate_repair(&sid, "", &[], &[]).await?;
    assert_eq!(
        owner(
            f.h.store
                .reconcile_gate_repair(&sid, "x", std::slice::from_ref(&a), &[nb])
                .await?
        ),
        Some(na),
        "the breaker is not available"
    );
    let later =
        f.h.store
            .reconcile_gate_repair(&sid, "x", &both, &[nb])
            .await?;
    assert!(
        later.iter().all(|r| r.owner == na),
        "the owner keeps it: {later:?}"
    );
    Ok(())
}

/// A person's cancel of a request's own candidate stands,
/// also when a newer red revision with only earlier failures would answer it without a run.
#[tokio::test]
async fn a_cancelled_candidate_fails_its_gate_under_a_red_revision() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "a").await?;
    let base = f.push("dev", &[("base", Some("base"))])?;
    named_gate(&f, &base, &["gate::x"]).await?;
    let a = land(&f, "a", "a").await?;
    let asked = ask(&f, "a").await?;
    let id = asked["id"].as_str().ok_or("id")?.to_owned();
    let sandbox = sandbox(&f).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    let own = candidate(&f, &a).await?.ok_or("its own candidate")?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE ci_runs SET state = 'cancelled' WHERE id = '{own}'; \
             UPDATE ci_jobs SET state = 'cancelled' WHERE run_id = '{own}'"
        ))
        .await?;
    let later = f.push("dev", &[("later", Some("later"))])?;
    named_gate(&f, &later, &["gate::x"]).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    let row = request(&f, &id).await?;
    assert_eq!(row.state, StagingState::GateFailed, "{row:?}");
    assert_eq!(row.ci_run_id.as_deref(), Some(own.as_str()));
    Ok(())
}

/// A request between two red revisions with the same failure
/// needs no run. The queue reads below the lowest request down to the judged revision whose
/// failures the newer red one is compared with.
#[tokio::test]
async fn a_request_between_red_revisions_with_the_same_failure_gets_no_run() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "a").await?;
    let base = f.push("dev", &[("base", Some("base"))])?;
    named_gate(&f, &base, &["gate::x"]).await?;
    let a = land(&f, "a", "a").await?;
    let later = f.push("dev", &[("later", Some("later"))])?;
    named_gate(&f, &later, &["gate::x"]).await?;
    let asked = ask(&f, "a").await?;
    let sandbox = sandbox(&f).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(candidate(&f, &a).await?, None, "no narrowing run");
    let row = request(&f, asked["id"].as_str().ok_or("id")?).await?;
    assert_eq!(row.state, StagingState::Inherited, "{row:?}");
    assert!(
        row.note
            .is_some_and(|note| note.contains("failed only on failures from earlier merges")),
    );
    Ok(())
}

/// A round that moved a covered request to `inherited` and
/// ended before it asked for the green revision (an error, a restart) is made good by a later
/// round, although no request is testing any more.
#[tokio::test]
async fn a_covered_request_left_by_an_interrupted_round_is_still_served() -> TestResult {
    let f = fixture(&staging_toml()).await?;
    agent(&f, "older").await?;
    let older = land(&f, "older", "older").await?;
    let newer = f.push("dev", &[("newer", Some("newer"))])?;
    let judging = gate(&f, &newer, RunState::Running).await?;
    let asked = ask(&f, "older").await?;
    let id = asked["id"].as_str().ok_or("id")?.to_owned();
    let sandbox = sandbox(&f).await?;
    f.h.app.staging_advance(&sandbox, "staging").await?;
    assert_eq!(candidate(&f, &older).await?, None, "the lane is held");
    // The interrupted round: covered, and nothing asked for the green revision.
    finish(&f, &judging, RunState::Passed, &[]).await?;
    f.h.store
        .execute_for_tests(&format!(
            "UPDATE staging_requests SET state = 'inherited', \
             note = 'the full gate passed on revision {}, which contains it' WHERE id = '{id}'",
            &newer[..12]
        ))
        .await?;
    for _ in 0..3 {
        f.h.app.staging_advance(&sandbox, "staging").await?;
    }
    settle(&f).await?;
    assert_eq!(deployed(&f).await?, std::slice::from_ref(&newer));
    assert_eq!(request(&f, &id).await?.state, StagingState::Included);
    Ok(())
}
