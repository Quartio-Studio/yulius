//! Antigravity armed green PRs parked with background `yulius wait`,
//! fresh PR conflict reporting and immediate arm drop on conflict, and bounded
//! check-in -> Needs You escalation for stalled armed green PRs.

use crate::support;
use crate::support::BareRemote;
use crate::support::git;
use crate::support::live::pool::{pool, pool_live};
use crate::support::live::{Live, UNSERVED};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    Creds, HarnessOptions, call, configure_github_app, harness_with, perms, seed_github_user,
    seed_sandbox,
};
use yulius::wiring::session::PtySessionHost;
use yulius_app::ci::{CiJobRecord, CiRunRecord};
use yulius_app::context::App;
use yulius_app::model::{AttemptRecord, LaunchKind, Sealed, TaskOrigin, TaskRecord};
use yulius_app::ports::session::{BackgroundProbe, SessionHost};
use yulius_app::ports::store::TaskStore;
use yulius_app::pr_watch::WatchBounds;
use yulius_domain::ci::{CiRef, GateSource, RunState};
use yulius_domain::harness::Harness;
use yulius_domain::ids::{AttemptId, SandboxId, TaskId, UserId};
use yulius_domain::resources::Need;
use yulius_domain::task::{Activity, AttemptState, TaskStatus};
use yulius_domain::time::Timestamp;

type BoxResult<T> = Result<T, Box<dyn std::error::Error>>;
type TestResult = BoxResult<()>;

const BUDGET: Duration = Duration::from_secs(90);

const YULIUS_TOML: &str = r#"[[ci.jobs]]
name = "check"
command = 'echo ok'
"#;

fn valid_spec(task: &str) -> String {
    format!(
        "---\nyulius-task: {task}\nstatus: done\n---\n# Change {task}\n\n\
         ## Goal\nShip change {task}.\n\n\
         ## Context\nSpec 580 test fixture.\n\n\
         ## Requirements\n- It lands.\n\n\
         ## Plan\n- [x] Write the spec\n- [x] Make the change\n\n\
         ## Acceptance criteria\n- It is merged.\n\n\
         ## Test plan\n- Integration test.\n\n\
         ## Decisions\n- None.\n\n\
         ## Evidence\n- Passed.\n"
    )
}

struct Fixture {
    h: support::Harness,
    alice: Creds,
    sandbox: SandboxId,
    origin: PathBuf,
    repo: PathBuf,
    shells: Arc<AtomicU32>,
    waits: Arc<AtomicU32>,
    deadline: tokio::time::Instant,
}

async fn fixture() -> BoxResult<Fixture> {
    let deadline = tokio::time::Instant::now() + BUDGET;
    let dir = tempfile::Builder::new().prefix("yag").tempdir_in("/tmp")?;
    let root = dir.path().canonicalize()?;
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_yulius"));
    let shells = Arc::new(AtomicU32::new(0));
    let waits = Arc::new(AtomicU32::new(0));
    // A synthetic live attempt (pid 42 424) whose background probe the test sets, without a
    // real container; every other run goes to the real host.
    let real = Arc::new(PtySessionHost::new(exe));
    let host = Arc::new(crate::support::ScriptedHost {
        inner: Some(real.clone()),
        background_shells: Some(Box::new({
            let (inner, shells) = (Arc::clone(&real), Arc::clone(&shells));
            move |pid| {
                if pid == 42_424 {
                    return Some(shells.load(Ordering::SeqCst));
                }
                inner.background_shells(pid)
            }
        })),
        background_probe: Some(Box::new({
            let inner = Arc::clone(&real);
            let (shells, waits) = (Arc::clone(&shells), Arc::clone(&waits));
            move |pid| {
                if pid == 42_424 {
                    return Some(BackgroundProbe {
                        shells: shells.load(Ordering::SeqCst),
                        waits: waits.load(Ordering::SeqCst),
                        strays: Vec::new(),
                    });
                }
                inner.background_probe(pid)
            }
        })),
        ..crate::support::ScriptedHost::default()
    });
    let h = harness_with(HarnessOptions {
        session_host: Some(host),
        git: Some(Arc::new(crate::support::confined_git())),
        dir: Some(dir),
        configure: Some(Box::new(|config| {
            config.ci.job_timeout = Duration::from_secs(60);
            config.ci.max_jobs = 3;
        })),
        ..HarnessOptions::default()
    })?;
    support::setup_superadmin_creds(&h).await?;
    configure_github_app(&h).await?;
    let alice = seed_github_user(&h, "u-alice", "alice").await?;
    h.github.set_perm("alice", "acme/app", perms("write"));
    let sandbox = seed_sandbox(&h, "s1", "app", "u-alice").await?;

    let origin = root.join("origin.git");
    std::fs::create_dir_all(&origin)?;
    git(&origin, &["init", "--bare", "-q", "-b", "main"])?;
    let work = root.join("work");
    git(
        &root,
        &["clone", "-q", origin.to_str().ok_or("path")?, "work"],
    )?;
    std::fs::write(work.join("README.md"), "# app\n")?;
    std::fs::write(work.join("yulius.toml"), YULIUS_TOML)?;
    std::fs::write(work.join(".gitattributes"), "CHANGES.md merge=union\n")?;
    std::fs::write(work.join("CHANGES.md"), "# Changes\n\n- first\n")?;
    std::fs::write(work.join("shared.txt"), "base\n")?;
    git(&work, &["add", "-A"])?;
    git(&work, &["commit", "-q", "-m", "init"])?;
    git(&work, &["push", "-q", "origin", "HEAD:main", "HEAD:dev"])?;
    h.github.set_remote(Arc::new(BareRemote(origin.clone())));
    h.github.strict.store(true, Ordering::SeqCst);

    let data = h.app.config.data_dir.clone();
    let repo = data.join("sandboxes/s1/repo");
    std::fs::create_dir_all(repo.parent().ok_or("parent")?)?;
    git(
        &root,
        &[
            "clone",
            "-q",
            origin.to_str().ok_or("path")?,
            repo.to_str().ok_or("path")?,
        ],
    )?;
    git(&repo, &["config", "commit.gpgsign", "false"])?;
    git(&repo, &["config", "user.name", "Alice"])?;
    git(&repo, &["config", "user.email", "alice@yulius.test"])?;
    Ok(Fixture {
        h,
        alice,
        sandbox: sandbox.id,
        origin,
        repo,
        shells,
        waits,
        deadline,
    })
}

impl Fixture {
    async fn task_with(
        &self,
        n: u32,
        harness: Harness,
        activity: Activity,
        files: &[(&str, &str)],
    ) -> BoxResult<PathBuf> {
        let id = format!("t{n}");
        let branch = format!("feat/{n}-agy");
        let worktree = self
            .h
            .app
            .config
            .data_dir
            .join(format!("sandboxes/s1/worktrees/{id}"));
        git(&self.repo, &["fetch", "-q", "origin"])?;
        git(
            &self.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &branch,
                worktree.to_str().ok_or("path")?,
                "origin/dev",
            ],
        )?;
        for (path, text) in files {
            let file = worktree.join(path);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(file, text)?;
        }
        std::fs::write(
            worktree.join("CHANGES.md"),
            format!("# Changes\n\n- entry {n}\n- first\n"),
        )?;
        std::fs::create_dir_all(worktree.join("docs/specs"))?;
        std::fs::write(
            worktree.join(format!("docs/specs/{id}.md")),
            valid_spec(&id),
        )?;
        git(&worktree, &["add", "-A"])?;
        git(&worktree, &["commit", "-q", "-m", &format!("change {n}")])?;
        self.h
            .store
            .insert_task(&TaskRecord {
                resume_attempt_id: None,
                id: TaskId::parse(&id)?,
                sandbox_id: self.sandbox.clone(),
                number: n,
                title: format!("Change {n}"),
                prompt: format!("Make change {n}"),
                harness,
                model: None,
                effort: None,
                workflow_id: None,
                status: TaskStatus::Running,
                activity: Some(activity),
                branch: Some(branch),
                worktree_path: Some(worktree.to_string_lossy().into_owned()),
                spec_path: None,
                origin: TaskOrigin::Ui,
                automation_run: None,
                created_by: UserId::parse("u-alice")?,
                owner: UserId::parse("u-alice")?,
                created_at: Timestamp(1_000),
                updated_at: Timestamp(1_000),
                closed_at: None,
                archived_at: None,
                queued_at: None,
                gate_blocks: 0,
                wake_enabled: true,
                mode: yulius_app::model::TaskMode::Prompt,
                supertask: false,
            })
            .await?;
        self.h
            .store
            .insert_attempt(&AttemptRecord {
                id: AttemptId::parse(&format!("a{n}"))?,
                task_id: TaskId::parse(&id)?,
                seq: 1,
                harness,
                account_id: None,
                provider_session_id: None,
                launch_kind: LaunchKind::New,
                model: None,
                state: AttemptState::Live,
                run_dir: "/tmp/none".into(),
                token_hash: self
                    .h
                    .app
                    .deps
                    .crypto
                    .sha256_hex(format!("tok-{id}").as_bytes()),
                host_token: Sealed(vec![0]),
                ptyhost_pid: None,
                child_pid: Some(42_424),
                started_at: Timestamp(1_000),
                ended_at: None,
                exit_code: None,
                exit_reason: None,
            })
            .await?;
        let opened = call(
            &self.h.router,
            Method::POST,
            &format!("/api/tasks/{id}/delivery/pr"),
            None,
            &self.alice,
        )
        .await?;
        assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
        Ok(worktree)
    }

    async fn arm(&self, n: u32, worktree: &Path) -> TestResult {
        self.h.clock.0.fetch_add(1_000, Ordering::SeqCst);
        let head = git(worktree, &["rev-parse", "HEAD"])?;
        let result = support::mcp_tool(
            &self.h,
            &format!("tok-t{n}"),
            "delivery_merge",
            json!({"reviewed_head": head, "review_summary": "approve"}),
        )
        .await?;
        assert_eq!(support::tool_text(&result)["armed"], true, "{result}");
        Ok(())
    }

    async fn record_passed(&self, app: &App, pr: u64, head: &str) -> TestResult {
        let now = app.now();
        let id = format!("run-own-{pr}-{}", &head[..8]);
        let run = CiRunRecord {
            id: id.clone(),
            sandbox_id: self.sandbox.clone(),
            reference: CiRef::PullRequest(pr),
            sha: head.to_owned(),
            source: GateSource::ProjectConfig,
            state: RunState::Passed,
            reason: None,
            requested_by: "test".into(),
            status_for: Some(RunState::Passed),
            status_note: None,
            status_attempts: 1,
            queued_at: now,
            started_at: Some(now),
            ended_at: Some(now),
        };
        let job = CiJobRecord {
            id: format!("{id}-check"),
            run_id: id,
            ordinal: 0,
            name: "check".into(),
            key: "check".into(),
            command: "echo ok".into(),
            matrix: None,
            state: RunState::Passed,
            reason: None,
            exit_code: Some(0),
            output: "ok\n".into(),
            failures: None,
            started_at: Some(now),
            ended_at: Some(now),
            need: Need::default(),
            timeout_minutes: None,
            exclusive: false,
            waited_ms: None,
        };
        app.deps.store.insert_ci_run(&run, &[job]).await?;
        self.h.github.statuses.lock().map_err(|_| "lock")?.push((
            head.to_owned(),
            yulius_app::ports::github::NewCommitStatus {
                state: "success".into(),
                context: yulius_domain::ci::STATUS_CONTEXT.into(),
                description: "Passed".into(),
                target_url: None,
            },
        ));
        Ok(())
    }

    /// Advances `dev` directly on `origin` (optionally without fetching `self.repo`, to simulate a
    /// stale sandbox clone when another PR lands on GitHub).
    fn advance_origin_dev(
        &self,
        file: &str,
        contents: &str,
        fetch_local: bool,
    ) -> BoxResult<String> {
        let scratch = tempfile::tempdir()?;
        let clone = scratch.path().join("c");
        git(
            scratch.path(),
            &[
                "clone",
                "-q",
                "--branch",
                "dev",
                self.origin.to_str().ok_or("path")?,
                clone.to_str().ok_or("path")?,
            ],
        )?;
        std::fs::write(clone.join(file), contents)?;
        git(&clone, &["add", file])?;
        git(
            &clone,
            &["commit", "-q", "-m", &format!("dev update {file}")],
        )?;
        git(&clone, &["push", "-q", "origin", "HEAD:dev"])?;
        let sha = git(&clone, &["rev-parse", "HEAD"])?;
        if fetch_local {
            git(&self.repo, &["fetch", "-q", "origin"])?;
        }
        Ok(sha)
    }

    async fn settle(&self, app: &Arc<App>) -> TestResult {
        loop {
            app.ci_dispatch().await;
            let runs = app.deps.store.ci_runs(&self.sandbox, 100).await?;
            let busy = runs.iter().any(|r| {
                r.state.is_active() || (r.status_for != Some(r.state) && r.status_note.is_none())
            });
            if !busy {
                return Ok(());
            }
            if tokio::time::Instant::now() > self.deadline {
                return Err(format!("CI did not settle: {runs:?}").into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn merged(&self, app: &App, n: u32) -> BoxResult<bool> {
        let id = TaskId::parse(&format!("t{n}"))?;
        let stage = app.deps.store.delivery(&id).await?.map(|r| r.stage);
        Ok(stage == Some(yulius_domain::delivery::DeliveryStage::MergedIntegration))
    }

    async fn wait_state(&self, n: u32, worktree: &Path) -> BoxResult<Value> {
        let head = git(worktree, &["rev-parse", "HEAD"])?;
        let r = call(
            &self.h.internal,
            Method::POST,
            "/internal/agent/wait",
            Some(json!({"head": head, "since": Value::Null, "timeout_secs": 1})),
            &Creds {
                bearer: Some(format!("tok-t{n}")),
                ..Creds::default()
            },
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK, "{}", r.body);
        Ok(r.body)
    }

    /// Runs the real `yulius_harness::hook_client::run_hook_with` adapter against a real loopback
    /// HTTP server serving `self.h.internal` for any harness (`antigravity`, `claude`, `codex`).
    /// Uses `HoldPolicy::NEVER` and a bounded 10 s timeout so a test can never hang on a `202` hold.
    async fn run_harness_hook(
        &self,
        harness: &str,
        token: &str,
        event: &str,
        payload: Value,
    ) -> BoxResult<Value> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let router = self.h.internal.clone();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let base_url = format!("http://{addr}");
        let harness = harness.to_owned();
        let token = token.to_owned();
        let event = event.to_owned();
        let body = serde_json::to_vec(&payload)?;
        let out = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::task::spawn_blocking(move || {
                let mut input = body.as_slice();
                let mut output = Vec::new();
                let code = yulius_harness::hook_client::run_hook_with(
                    &harness,
                    &event,
                    &mut input,
                    &mut output,
                    &|key| match key {
                        "YULIUS_URL" => Some(base_url.clone()),
                        "YULIUS_TASK_TOKEN" => Some(token.clone()),
                        _ => None,
                    },
                    yulius_harness::hook_client::HoldPolicy::NEVER,
                );
                (code, output)
            }),
        )
        .await
        .map_err(|_| "run_harness_hook timed out after 10s")??;
        server.abort();
        assert_eq!(out.0, 0, "hook client must exit 0");
        if out.1.is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_slice(&out.1)?)
    }

    async fn run_antigravity_hook(
        &self,
        token: &str,
        event: &str,
        payload: Value,
    ) -> BoxResult<Value> {
        self.run_harness_hook("antigravity", token, event, payload)
            .await
    }
}

/// SPEC-580 AC-1 (Case 1: quartio-v2 #338 PR #1498):
/// An Antigravity task arms `delivery_merge` on a green PR behind moved `dev`, starts
/// `yulius wait` in the background, and stops at its prompt (`Stop` with `fullyIdle: false`
/// through the real `antigravity` hook adapter). Yulius must settle the turn (`activity = waiting`),
/// show `yulius_wait = true` and `background_shells = Some(0)` (never `activity = working`),
/// pass `decidable_in`, and merge the PR through a merge train.
#[tokio::test]
async fn antigravity_armed_green_pr_with_yulius_wait_merges_and_is_not_working() -> TestResult {
    let f = fixture().await?;
    let app = f.h.app.clone();
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Working,
            &[("a.txt", "x\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;
    // Integration branch moves on while the PR is green and armed.
    f.advance_origin_dev("other.txt", "moved\n", true)?;

    // Background `yulius wait` is alive under the Antigravity agent (no non-wait shell).
    f.shells.store(0, Ordering::SeqCst);
    f.waits.store(1, Ordering::SeqCst);

    // Real Antigravity 1.5.12 Stop payload when `yulius wait` is running in background.
    f.run_antigravity_hook(
        "tok-t1",
        "Stop",
        json!({
            "conversationId": "conv-338",
            "cwd": worktree,
            "modelName": "gemini-4-neon",
            "terminationReason": "NO_TOOL_CALL",
            "continuationActive": false,
            "fullyIdle": false,
        }),
    )
    .await?;

    let id = TaskId::parse("t1")?;
    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    assert_eq!(
        task.activity,
        Some(Activity::Waiting),
        "Antigravity Stop with only yulius wait must end the turn (not stay Working)"
    );
    let summary = app.task_summary(&task).await?;
    assert_eq!(summary.activity.as_deref(), Some("waiting"));
    assert_eq!(summary.background_shells, Some(0));
    assert!(
        summary.yulius_wait,
        "must show waiting on Yulius: {summary:?}"
    );

    let sandbox = app.deps.store.sandbox(&f.sandbox).await?.ok_or("s1")?;
    assert!(
        app.decidable_in(&sandbox).await,
        "armed green PR with idle Antigravity agent parked on yulius wait must be decidable"
    );

    // Queue forms a merge train and merges PR #1 into `dev`.
    while !f.merged(&app, 1).await? {
        app.merge_armed(&f.sandbox).await;
        f.settle(&app).await?;
        if tokio::time::Instant::now() > f.deadline {
            let delivery = call(
                &f.h.router,
                Method::GET,
                "/api/tasks/t1/delivery",
                None,
                &f.alice,
            )
            .await?;
            return Err(format!("PR #1 did not merge: {}", delivery.body).into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// An Antigravity Stop with `fullyIdle: false` while a NON-wait background command/subagent runs
/// (no `yulius wait`) settles `activity = Waiting` (the agent is idle at its prompt) while keeping
/// `background_shells >= 1` (`shows = working`, preserving SPEC-528 so it never falsely shows
/// `needs_you` with open steps, and holding the merge queue until the background command ends).
#[tokio::test]
async fn antigravity_stop_with_non_wait_background_work_preserves_spec_528_and_waits_for_completion()
-> TestResult {
    let f = fixture().await?;
    let app = f.h.app.clone();
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Working,
            &[("a.txt", "x\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;
    f.advance_origin_dev("other.txt", "moved\n", true)?;

    // No `yulius wait` running — `fullyIdle: false` is due to real background work (e.g. subagent
    // or non-wait background command).
    f.shells.store(0, Ordering::SeqCst);
    f.waits.store(0, Ordering::SeqCst);

    f.run_antigravity_hook(
        "tok-t1",
        "Stop",
        json!({
            "conversationId": "conv-501",
            "cwd": worktree,
            "modelName": "gemini-4-neon",
            "terminationReason": "NO_TOOL_CALL",
            "continuationActive": false,
            "fullyIdle": false,
        }),
    )
    .await?;

    let id = TaskId::parse("t1")?;
    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    assert_eq!(
        task.activity,
        Some(Activity::Waiting),
        "turn ended even with non-wait background work"
    );
    let summary = app.task_summary(&task).await?;
    assert!(
        summary.background_shells.unwrap_or(0) >= 1,
        "non-wait background work must be tracked in background_shells: {summary:?}"
    );
    let sandbox = app.deps.store.sandbox(&f.sandbox).await?.ok_or("s1")?;
    assert!(
        !app.decidable_in(&sandbox).await,
        "merge queue must wait while a real non-wait background command runs"
    );

    // Once background work finishes and Antigravity sends fullyIdle: true, the PR merges.
    f.run_antigravity_hook(
        "tok-t1",
        "Stop",
        json!({
            "conversationId": "conv-501",
            "cwd": worktree,
            "modelName": "gemini-4-neon",
            "terminationReason": "NO_TOOL_CALL",
            "continuationActive": false,
            "fullyIdle": true,
        }),
    )
    .await?;
    assert!(app.decidable_in(&sandbox).await, "decidable once fullyIdle");
    Ok(())
}

/// SPEC-580 AC-3 (Case 2: yulius #563 PR #1568):
/// When `origin/dev` advances with a real conflict against an armed green PR while the local clone
/// is still stale (unfetched) and GitHub reports `mergeable = false`, `task_delivery` must report
/// `pr.conflicts = true` and `merge_armed` must drop the arm telling the agent to resolve the
/// conflict (rather than waiting with `"as soon as your turn ends"`). A union-driver collision on
/// `CHANGES.md` must still report `pr.conflicts = false` after refresh.
#[tokio::test]
async fn armed_green_pr_conflict_reports_conflicts_true_and_drops_arm() -> TestResult {
    let f = fixture().await?;
    let app = f.h.app.clone();
    // PR #1 edits `shared.txt`. Keep activity = Working to prove conflict drop doesn't wait for
    // the agent's turn to end.
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Working,
            &[("shared.txt", "task-1 version\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;

    // Another PR lands on `origin/dev` conflicting with `shared.txt`, WITHOUT fetching `f.repo`
    // locally yet; GitHub already reports `mergeable = false`.
    f.advance_origin_dev("shared.txt", "conflicting dev version\n", false)?;
    if let Ok(mut pulls) = f.h.github.pulls.lock()
        && let Some(pull) = pulls.iter_mut().find(|p| p.number == 1)
    {
        pull.mergeable = Some(false);
    }

    let delivery = call(
        &f.h.router,
        Method::GET,
        "/api/tasks/t1/delivery",
        None,
        &f.alice,
    )
    .await?;
    assert_eq!(delivery.status, StatusCode::OK, "{}", delivery.body);
    assert_eq!(
        delivery.body["pr"]["conflicts"], true,
        "task_delivery must report pr.conflicts=true when origin/dev conflicts: {}",
        delivery.body
    );

    // `merge_armed` must drop the arm with actionable conflict instructions rather than waiting.
    app.merge_armed(&f.sandbox).await;
    let wait = f.wait_state(1, &worktree).await?;
    assert_eq!(
        wait["merge_armed"], false,
        "conflicting armed green PR must drop its arm instead of waiting: {wait}"
    );
    let outcome = wait["merge_outcome"].as_str().unwrap_or_default();
    assert!(
        outcome.contains("conflicts with `dev`") && outcome.contains("`shared.txt`"),
        "conflict outcome must instruct agent and name conflicting file: {outcome}"
    );
    Ok(())
}

/// An armed green PR that makes no progress past the stated bound must send a check-in to the
/// agent, and if that does not move it, escalate to Needs You via SPEC-578 (`needs_you_notice`,
/// `tasks_list` / `task_get`, `wait_history`), and auto-clear when the PR later moves/merges.
#[tokio::test]
async fn stalled_armed_green_pr_checks_in_then_escalates_to_needs_you_and_auto_clears() -> TestResult
{
    let f = fixture().await?;
    let app = f.h.app.clone();
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Working,
            &[("a.txt", "x\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;
    f.advance_origin_dev("other.txt", "moved\n", true)?;

    // Dirty the worktree so the PR genuinely cannot enter a merge train or merge.
    std::fs::write(worktree.join("uncommitted.txt"), "wip\n")?;
    let id = TaskId::parse("t1")?;

    // Baseline pass starts the armed-green wait clock.
    let bounds = WatchBounds::default();
    let _ = app.watch_prs(&bounds).await;

    // Advance clock past check-in bound (10 min): check-in is triggered, not Needs You yet.
    f.h.clock.0.fetch_add(11 * 60 * 1000, Ordering::SeqCst);
    let _ = app.watch_prs(&bounds).await;
    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    let summary_before = app.task_summary(&task).await?;
    assert!(
        summary_before.needs_you.is_none(),
        "must check in before escalating to Needs You: {summary_before:?}"
    );

    // Advance clock past escalation bound (+10 min more, 21 min total): escalates to Needs You
    // using the SPEC-578 mechanism.
    f.h.clock.0.fetch_add(11 * 60 * 1000, Ordering::SeqCst);
    let _ = app.watch_prs(&bounds).await;

    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    let summary = app.task_summary(&task).await?;
    let notice = summary
        .needs_you_notice
        .as_ref()
        .ok_or("expected SPEC-578 needs_you_notice after armed-PR stall bound")?;
    assert!(
        notice.happened.contains("#1"),
        "notice must name the stalled PR: {notice:?}"
    );
    assert!(
        !notice.action.is_empty() && !notice.link.is_empty(),
        "notice must include concrete action and link: {notice:?}"
    );
    assert!(
        notice
            .problem
            .as_deref()
            .is_some_and(|p| p.contains("Yulius still sees the agent's turn as working")),
        "notice must say why the PR waits: {notice:?}"
    );

    // Verify tasks_list and task_get parity.
    let caller = yulius_app::coordination::ProjectCaller {
        sandbox: f.sandbox.clone(),
        user: task.owner.clone(),
        task: None,
        channel: yulius_app::coordination::Channel::Superagent,
        actor: "test viewer".into(),
        detail: json!({}),
    };
    let listed = app
        .tool_tasks_list(&caller, &json!({"scope": "needs_you"}))
        .await?;
    assert_eq!(
        listed["tasks"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );
    let got = app.tool_task_get(&caller, &json!({"number": 1})).await?;
    assert_eq!(got["shows"], "needs_you", "{got}");
    assert!(
        got["wait_history"]
            .as_array()
            .is_some_and(|h| !h.is_empty()),
        "wait_history must record the stalled-PR Needs You episode: {got}"
    );

    // Once the PR merges (or leaves armed-green waiting), the Yulius-opened Needs You auto-clears.
    std::fs::remove_file(worktree.join("uncommitted.txt"))?;
    f.h.store
        .transition_task(
            &id,
            None,
            TaskStatus::Running,
            Some(Activity::Waiting),
            app.now(),
        )
        .await?;
    while !f.merged(&app, 1).await? {
        app.merge_armed(&f.sandbox).await;
        f.settle(&app).await?;
        if tokio::time::Instant::now() > f.deadline {
            return Err("PR #1 did not merge after cleanup".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = app.watch_prs(&bounds).await;
    let task_after = app.deps.store.task(&id).await?.ok_or("t1")?;
    let summary_after = app.task_summary(&task_after).await?;
    assert!(
        summary_after.needs_you.is_none() && summary_after.needs_you_notice.is_none(),
        "auto-opened armed-stall Needs You must clear once PR merges: {summary_after:?}"
    );
    Ok(())
}

/// Cross-harness parity check: Claude Code and Codex tasks with a background `yulius wait` and an
/// armed green PR behind moved `dev` settle their turn (`activity = waiting`, `background_shells = 0`,
/// `yulius_wait = true`), close `turn_in_progress`, and merge through the merge train.
#[tokio::test]
async fn claude_and_codex_armed_green_pr_with_yulius_wait_parity() -> TestResult {
    for (n, harness, hook_name) in [
        (1_u32, Harness::ClaudeCode, "claude"),
        (2_u32, Harness::Codex, "codex"),
    ] {
        let f = fixture().await?;
        let app = f.h.app.clone();
        let worktree = f
            .task_with(n, harness, Activity::Working, &[("a.txt", "x\n")])
            .await?;
        let head = git(&worktree, &["rev-parse", "HEAD"])?;
        f.arm(n, &worktree).await?;
        f.record_passed(&app, 1, &head).await?;
        f.advance_origin_dev("other.txt", "moved\n", true)?;

        f.shells.store(0, Ordering::SeqCst);
        f.waits.store(1, Ordering::SeqCst);
        let id = TaskId::parse(&format!("t{n}"))?;

        f.run_harness_hook(
            hook_name,
            &format!("tok-t{n}"),
            "Stop",
            json!({
                "session_id": format!("sess-{n}"),
                "cwd": worktree,
            }),
        )
        .await?;

        let task = app.deps.store.task(&id).await?.ok_or("task")?;
        assert_eq!(
            task.activity,
            Some(Activity::Waiting),
            "{hook_name} Stop with yulius wait must settle to Waiting"
        );
        let summary = app.task_summary(&task).await?;
        assert_eq!(summary.activity.as_deref(), Some("waiting"));
        assert_eq!(summary.background_shells, Some(0));
        assert!(
            summary.yulius_wait,
            "{hook_name} must show yulius_wait: {summary:?}"
        );

        let sandbox = app.deps.store.sandbox(&f.sandbox).await?.ok_or("s1")?;
        assert!(
            app.decidable_in(&sandbox).await,
            "{hook_name} armed green PR parked on yulius wait must be decidable"
        );

        while !f.merged(&app, n).await? {
            app.merge_armed(&f.sandbox).await;
            f.settle(&app).await?;
            if tokio::time::Instant::now() > f.deadline {
                return Err(format!("{hook_name} PR did not merge").into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    Ok(())
}

/// SPEC-580 AC-1/AC-2 combined edge case:
/// When Antigravity stops (`fullyIdle: false`) while BOTH a non-wait background shell AND
/// `yulius wait` are running (`shells == 1 && waits == 1`), Yulius holds the merge queue and
/// records `background_shells >= 1` while settling `activity = Waiting` and closing
/// `turn_in_progress`. Once the real shell exits (`shells == 0 && waits == 1`), a subsequent
/// `Stop { fullyIdle: false }` (or UserPromptSubmit) releases the hold and makes the PR decidable.
#[tokio::test]
async fn antigravity_stop_with_both_shell_and_wait_holds_until_shell_exits() -> TestResult {
    let f = fixture().await?;
    let app = f.h.app.clone();
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Working,
            &[("a.txt", "x\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;
    f.advance_origin_dev("other.txt", "moved\n", true)?;

    let id = TaskId::parse("t1")?;

    // Both a real background shell AND `yulius wait` are running.
    f.shells.store(1, Ordering::SeqCst);
    f.waits.store(1, Ordering::SeqCst);
    f.run_antigravity_hook(
        "tok-t1",
        "Stop",
        json!({
            "conversationId": "conv-both",
            "cwd": worktree,
            "modelName": "gemini-4-neon",
            "terminationReason": "NO_TOOL_CALL",
            "continuationActive": false,
            "fullyIdle": false,
        }),
    )
    .await?;

    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    assert_eq!(task.activity, Some(Activity::Waiting));
    let summary = app.task_summary(&task).await?;
    assert!(
        summary.background_shells.unwrap_or(0) >= 1,
        "must not drop real background shell just because yulius wait also runs: {summary:?}"
    );
    let sandbox = app.deps.store.sandbox(&f.sandbox).await?.ok_or("s1")?;
    assert!(
        !app.decidable_in(&sandbox).await,
        "must hold merge queue while non-wait shell still runs alongside yulius wait"
    );

    // Real shell exits; only `yulius wait` remains. `probe_idle_shells` alone (without another
    // Stop hook) must clear `background_shells` to 0 and unblock `decidable_in`.
    f.shells.store(0, Ordering::SeqCst);
    f.waits.store(1, Ordering::SeqCst);
    app.probe_idle_shells(&id).await;

    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    let summary = app.task_summary(&task).await?;
    assert_eq!(summary.background_shells, Some(0), "{summary:?}");
    assert!(summary.yulius_wait, "{summary:?}");
    assert!(
        app.decidable_in(&sandbox).await,
        "decidable once probe_idle_shells observes only yulius wait remains"
    );
    Ok(())
}

/// SPEC-580 AC-3 / SPEC-491 M1 preservation (plus review F3):
/// 1. When `origin/dev` advances modifying `CHANGES.md` (`merge=union`) without fetching `f.repo`
///    locally and GitHub reports `mergeable = false`, `task_delivery` refreshes the clone and
///    reports `pr.conflicts = false`.
/// 2. Once local `origin/dev` already matches `pull.base_sha`, subsequent reads (and `merge_armed`)
///    skip `dlv_refresh_clone` and keep `pr.conflicts = false` and the arm intact even if the
///    remote is temporarily unreachable.
#[tokio::test]
async fn union_driver_collision_with_stale_clone_reports_conflicts_false() -> TestResult {
    let f = fixture().await?;
    let app = f.h.app.clone();
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Waiting,
            &[("a.txt", "x\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;

    // Advance `origin/dev` on `CHANGES.md` only, WITHOUT fetching `f.repo`, and mark GitHub's
    // `mergeable = false` (GitHub ignores `.gitattributes` `merge=union`).
    let new_dev =
        f.advance_origin_dev("CHANGES.md", "# Changes\n\n- other PR\n- first\n", false)?;
    if let Ok(mut pulls) = f.h.github.pulls.lock()
        && let Some(pull) = pulls.iter_mut().find(|p| p.number == 1)
    {
        pull.mergeable = Some(false);
        pull.base_sha = new_dev;
    }

    let delivery = call(
        &f.h.router,
        Method::GET,
        "/api/tasks/t1/delivery",
        None,
        &f.alice,
    )
    .await?;
    assert_eq!(delivery.status, StatusCode::OK, "{}", delivery.body);
    assert_eq!(
        delivery.body["pr"]["conflicts"], false,
        "SPEC-491 M1 union-driver collision must still report conflicts=false after clone refresh: {}",
        delivery.body
    );

    // Local `origin/dev` now matches `pull.base_sha`: even if `origin` becomes temporarily
    // unreachable (fetch fails), `pull_conflicts` must skip fetching, keep `conflicts = false`,
    // and never drop the armed merge on a transient fetch failure.
    git(
        &f.repo,
        &["remote", "set-url", "origin", "/nonexistent/origin.git"],
    )?;
    let delivery2 = call(
        &f.h.router,
        Method::GET,
        "/api/tasks/t1/delivery",
        None,
        &f.alice,
    )
    .await?;
    assert_eq!(delivery2.status, StatusCode::OK, "{}", delivery2.body);
    assert_eq!(
        delivery2.body["pr"]["conflicts"], false,
        "matching base_sha must not re-fetch or flip union-driver PR to conflicts=true: {}",
        delivery2.body
    );
    app.merge_armed(&f.sandbox).await;
    let wait = f.wait_state(1, &worktree).await?;
    assert_eq!(
        wait["merge_armed"], true,
        "transient fetch error must not drop an armed clean union-driver PR: {wait}"
    );
    Ok(())
}

/// SPEC-580 AC-4 live PTY delivery:
/// With a live `fake-agent` PTY session, an armed green PR that stays stuck past
/// `armed_check_in_after_ms` delivers the check-in message into the session's PTY first (visible on
/// screen), and if the PR still does not move past `armed_needs_you_after_ms`, escalates via
/// SPEC-578 `needs_you_notice` mentioning `"even after a check-in to the agent"`.
#[test]
fn stalled_armed_green_pr_delivers_live_pty_check_in_then_escalates() -> TestResult {
    use crate::support::eventually;
    use crate::support::live::pool::{new_task, runtime, screen, seed, stop, temp};
    use yulius_app::delivery::DeliveryRecord;
    use yulius_app::model::Secret;
    use yulius_app::ports::github::{GitHubPort, NewPull};
    use yulius_domain::delivery::DeliveryStage;
    use yulius_ptyhost::test_support::locate_fake_agent;

    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let github = Arc::new(crate::support::FakeGitHub::default());
    github.set_remote(Arc::new(BareRemote(data.join("origin.git"))));
    github.add_user("code-admin", 1, "admin");
    github.set_perm("admin", "acme/pool", perms("write"));
    let agent = crate::support::agents::FakeAgentOptions {
        transcript: true,
        answers_first_message: true,
        ..crate::support::agents::FakeAgentOptions::default()
    };
    let rt = runtime()?;
    rt.block_on(async {
        let live = Live {
            github: github.clone(),
            ..pool_live(&fake, agent)
        };
        let app = pool(live, &data, UNSERVED, |config| config.goal_ready_ms = 500)?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        app.deps
            .store
            .init_instance("https://yulius.test", "hash")
            .await?;
        let cfg = json!({"app_id": 1, "slug": "yulius-test", "client_id": "c",
            "client_secret": "s", "private_key_pem": "k", "webhook_secret": null});
        let sealed = app.deps.crypto.seal(cfg.to_string().as_bytes())?;
        app.deps
            .store
            .set_github_app(&sealed, "acme", "org")
            .await?;
        let seed_dir = data.join("seed");
        std::fs::write(seed_dir.join("yulius.toml"), YULIUS_TOML)?;
        git(&seed_dir, &["add", "yulius.toml"])?;
        git(&seed_dir, &["commit", "-q", "-m", "ci config"])?;
        git(&seed_dir, &["push", "-q", "origin", "HEAD:dev"])?;
        let repo = data.join("sandboxes").join(sandbox.as_str()).join("repo");
        git(&repo, &["fetch", "-q", "origin"])?;

        let id = new_task(&app, &sandbox, &user, "ArmedStall").await?;
        eventually("first answer", Duration::from_secs(30), || {
            let shown = screen(&app, &id);
            async move { shown.contains("ECHO: ArmedStall: answer with an echo") }
        })
        .await?;

        let task = app.deps.store.task(&id).await?.ok_or("task")?;
        let branch = task.branch.clone().ok_or("branch")?;
        let worktree = PathBuf::from(task.worktree_path.as_deref().ok_or("worktree")?);
        std::fs::write(worktree.join("README.md"), "# armed stall line\n")?;
        git(&worktree, &["commit", "-q", "-am", "task"])?;
        git(&worktree, &["push", "-q", "origin", &branch])?;
        let head = git(&worktree, &["rev-parse", "HEAD"])?;
        let pull = github
            .create_pull(
                &Secret::new("token-admin".into()),
                "acme",
                "pool",
                &NewPull {
                    title: "feat: armed stall".into(),
                    body: "test".into(),
                    head: branch,
                    base: "dev".into(),
                },
            )
            .await?;
        let pr = pull.number;
        // Dirty worktree so the armed green PR cannot merge.
        std::fs::write(worktree.join("wip.txt"), "uncommitted\n")?;

        let open = DeliveryRecord {
            task_id: id.clone(),
            stage: DeliveryStage::PrOpen,
            pr_number: Some(pr),
            updated_at: app.now(),
        };
        app.deps
            .store
            .transition_delivery(&DeliveryStage::None, &open)
            .await?;

        // Record green CI run at `head` and arm `delivery_merge`.
        let at = app.now();
        let run = CiRunRecord {
            id: "r-green".into(),
            sandbox_id: sandbox.clone(),
            reference: CiRef::PullRequest(pr),
            sha: head.clone(),
            source: GateSource::ProjectConfig,
            state: RunState::Passed,
            reason: None,
            requested_by: "test".into(),
            status_for: Some(RunState::Passed),
            status_note: None,
            status_attempts: 1,
            queued_at: at,
            started_at: Some(at),
            ended_at: Some(at),
        };
        let job = CiJobRecord {
            id: "r-green-check".into(),
            run_id: "r-green".into(),
            ordinal: 0,
            name: "check".into(),
            key: "check".into(),
            command: "echo ok".into(),
            matrix: None,
            state: RunState::Passed,
            reason: None,
            exit_code: Some(0),
            output: "ok\n".into(),
            failures: None,
            started_at: Some(at),
            ended_at: Some(at),
            need: Need::default(),
            timeout_minutes: None,
            exclusive: false,
            waited_ms: None,
        };
        app.deps.store.insert_ci_run(&run, &[job]).await?;
        let armed_path = app.config.data_dir.join("armed-merges.json");
        std::fs::write(
            &armed_path,
            serde_json::to_vec(&json!([{
                "task": id.as_str(),
                "head": head,
                "summary": "approve",
                "armed_at": at.0,
            }]))?,
        )?;
        app.restore_armed_merges().await;

        // Use a generous escalation bound during the check-in loop so heavy CI load cannot skip
        // past `CheckIn` straight to `Escalate` before the PTY quiet window opens.
        let check_in_bounds = WatchBounds {
            check_in_after_ms: 60 * 60 * 1000,
            stall_after_ms: 60 * 60 * 1000,
            stall_quiet_ms: 5 * 60 * 1000,
            armed_check_in_after_ms: 300,
            armed_needs_you_after_ms: 60_000,
        };

        // Pass 1 starts the armed-green clock (no message yet).
        let typed1 = app.watch_prs(&check_in_bounds).await;
        assert!(typed1.is_empty(), "first pass starts clock: {typed1:?}");

        // Wait past `armed_check_in_after_ms` and until the live PTY is quiet/ready for input:
        // check-in is typed into the live PTY session.
        let check_in_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let sent = loop {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let typed = app.watch_prs(&check_in_bounds).await;
            if let Some((_, text)) = typed.into_iter().find(|(t, _)| *t == id) {
                break text;
            }
            if tokio::time::Instant::now() > check_in_deadline {
                let notices = std::fs::read_to_string(app.config.data_dir.join("pr-notices.json"))
                    .unwrap_or_default();
                let t = app.deps.store.task(&id).await?;
                let s = match &t {
                    Some(t) => Some(app.task_summary(t).await?),
                    None => None,
                };
                return Err(format!(
                    "expected armed-PR check-in to be typed into live session within 15s (notices={notices}, summary={s:?})"
                )
                .into());
            }
        };
        assert!(
            sent.contains("has been green for") && sent.contains("Your armed merge"),
            "unexpected check-in text: {sent}"
        );
        eventually("check-in echoed on screen", Duration::from_secs(15), || {
            let shown = screen(&app, &id);
            async move { shown.contains("Your armed merge") }
        })
        .await?;
        let task_mid = app.deps.store.task(&id).await?.ok_or("task")?;
        let summary_mid = app.task_summary(&task_mid).await?;
        assert!(
            summary_mid.needs_you_notice.is_none(),
            "must not escalate on the check-in pass: {summary_mid:?}"
        );

        // Now tighten `armed_needs_you_after_ms` and wait past it without resolving: escalates
        // cleanly to Needs You.
        let escalate_bounds = WatchBounds {
            armed_needs_you_after_ms: 400,
            ..check_in_bounds
        };
        tokio::time::sleep(Duration::from_millis(500)).await;
        let typed3 = app.watch_prs(&escalate_bounds).await;
        assert!(
            typed3.is_empty(),
            "escalation pass must not send an extra generic check-in: {typed3:?}"
        );
        let task_end = app.deps.store.task(&id).await?.ok_or("task")?;
        let summary_end = app.task_summary(&task_end).await?;
        let notice = summary_end
            .needs_you_notice
            .as_ref()
            .ok_or("expected Needs You escalation after unanswered check-in")?;
        assert!(
            notice.happened.contains(&format!("#{pr}"))
                && notice
                    .happened
                    .contains("even after a check-in to the agent"),
            "notice must record the unanswered check-in: {notice:?}"
        );

        let _ = stop(&app, &id).await;
        Ok(())
    })
}

/// A live session (the fake agent in a real PTY) of a task on a merge-first project: its pull
/// request is open and its own run passed at `head`; `dev` is the integration head.
struct HeldSession {
    _dir: tempfile::TempDir,
    app: Arc<App>,
    clock: Arc<crate::support::live::first_message::ShiftedClock>,
    project: yulius_app::model::SandboxRecord,
    id: TaskId,
    pr: u64,
    head: String,
    dev: String,
}

const BROKEN: &str = "---- tests::broken stdout ----\nassertion failed\n";

impl HeldSession {
    async fn start(name: &str) -> BoxResult<Self> {
        use crate::support::eventually;
        use crate::support::live::pool::{new_task, screen, seed, temp};
        use yulius_app::delivery::DeliveryRecord;
        use yulius_app::model::Secret;
        use yulius_app::ports::github::{GitHubPort, NewPull};
        use yulius_domain::delivery::DeliveryStage;
        use yulius_ptyhost::test_support::locate_fake_agent;

        const MERGE_FIRST: &str = "\n[cd.dev]\nmerge_first = true\ndeploy = \"d\"\nverify = \"v\"\n\
            rollback = \"r\"\nmigrations = \"none\"\n[cd.prod]\n";
        let fake =
            locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
        let (dir, data) = temp()?;
        let github = Arc::new(crate::support::FakeGitHub::default());
        github.set_remote(Arc::new(BareRemote(data.join("origin.git"))));
        github.add_user("code-admin", 1, "admin");
        github.set_perm("admin", "acme/pool", perms("write"));
        let agent = crate::support::agents::FakeAgentOptions {
            transcript: true,
            answers_first_message: true,
            ..crate::support::agents::FakeAgentOptions::default()
        };
        let clock = Arc::new(crate::support::live::first_message::ShiftedClock::new(0));
        let live = Live {
            github: github.clone(),
            clock: clock.clone(),
            ..pool_live(&fake, agent)
        };
        let app = pool(live, &data, UNSERVED, |config| config.goal_ready_ms = 500)?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        app.deps
            .store
            .init_instance("https://yulius.test", "hash")
            .await?;
        let cfg = json!({"app_id": 1, "slug": "yulius-test", "client_id": "c",
            "client_secret": "s", "private_key_pem": "k", "webhook_secret": null});
        let sealed = app.deps.crypto.seal(cfg.to_string().as_bytes())?;
        app.deps
            .store
            .set_github_app(&sealed, "acme", "org")
            .await?;
        // A merge-first project: a red after-merge gate stops its merge queue (SPEC-676).
        let seed_dir = data.join("seed");
        std::fs::write(
            seed_dir.join("yulius.toml"),
            format!("{YULIUS_TOML}{MERGE_FIRST}"),
        )?;
        git(&seed_dir, &["add", "yulius.toml"])?;
        git(&seed_dir, &["commit", "-q", "-m", "ci config"])?;
        git(&seed_dir, &["push", "-q", "origin", "HEAD:dev"])?;
        let repo = data.join("sandboxes").join(sandbox.as_str()).join("repo");
        git(&repo, &["fetch", "-q", "origin"])?;
        let dev = git(&repo, &["rev-parse", "origin/dev"])?;

        let id = new_task(&app, &sandbox, &user, name).await?;
        eventually("first answer", Duration::from_secs(30), || {
            let shown = screen(&app, &id);
            async move { shown.contains("answer with an echo") }
        })
        .await?;
        let task = app.deps.store.task(&id).await?.ok_or("task")?;
        let branch = task.branch.clone().ok_or("branch")?;
        let worktree = PathBuf::from(task.worktree_path.as_deref().ok_or("worktree")?);
        std::fs::write(worktree.join("README.md"), "# gate hold line\n")?;
        git(&worktree, &["commit", "-q", "-am", "task"])?;
        git(&worktree, &["push", "-q", "origin", &branch])?;
        let head = git(&worktree, &["rev-parse", "HEAD"])?;
        let pr = github
            .create_pull(
                &Secret::new("token-admin".into()),
                "acme",
                "pool",
                &NewPull {
                    title: "feat: gate hold".into(),
                    body: "test".into(),
                    head: branch,
                    base: "dev".into(),
                },
            )
            .await?
            .number;
        let open = DeliveryRecord {
            task_id: id.clone(),
            stage: DeliveryStage::PrOpen,
            pr_number: Some(pr),
            updated_at: app.now(),
        };
        app.deps
            .store
            .transition_delivery(&DeliveryStage::None, &open)
            .await?;
        let at = app.now();
        let run = CiRunRecord {
            id: "r-green".into(),
            sandbox_id: sandbox.clone(),
            reference: CiRef::PullRequest(pr),
            sha: head.clone(),
            source: GateSource::ProjectConfig,
            state: RunState::Passed,
            reason: None,
            requested_by: "test".into(),
            status_for: Some(RunState::Passed),
            status_note: None,
            status_attempts: 1,
            queued_at: at,
            started_at: Some(at),
            ended_at: Some(at),
        };
        let job = CiJobRecord {
            id: "r-green-check".into(),
            run_id: "r-green".into(),
            ordinal: 0,
            name: "check".into(),
            key: "check".into(),
            command: "echo ok".into(),
            matrix: None,
            state: RunState::Passed,
            reason: None,
            exit_code: Some(0),
            output: "ok\n".into(),
            failures: None,
            started_at: Some(at),
            ended_at: Some(at),
            need: Need::default(),
            timeout_minutes: None,
            exclusive: false,
            waited_ms: None,
        };
        app.deps.store.insert_ci_run(&run, &[job]).await?;
        let project = app.deps.store.sandbox(&sandbox).await?.ok_or("project")?;
        Ok(Self {
            _dir: dir,
            app,
            clock,
            project,
            id,
            pr,
            head,
            dev,
        })
    }

    /// Its agent armed the merge of `head` (no repair mark).
    async fn arm(&self) -> TestResult {
        std::fs::write(
            self.app.config.data_dir.join("armed-merges.json"),
            serde_json::to_vec(&json!([{
                "task": self.id.as_str(),
                "head": self.head,
                "summary": "approve",
                "armed_at": self.app.now().0,
            }]))?,
        )?;
        self.app.restore_armed_merges().await;
        Ok(())
    }

    /// The integration head's after-merge gate ends `state` in run `run`; then past the 15 s
    /// for which the queue keeps what it read.
    async fn gate(&self, state: RunState, run: &str) -> TestResult {
        self.clock.advance(1_000);
        crate::support::staging::recorded_gate_as(
            &self.app,
            &self.project.id,
            &self.dev,
            state,
            (state == RunState::Failed).then_some(BROKEN),
            run.to_owned(),
        )
        .await?;
        self.clock.advance(16_000);
        let stopped = self.app.merge_stop(&self.project).await.is_some();
        assert_eq!(stopped, state == RunState::Failed, "the queue's stop");
        Ok(())
    }

    /// Watch passes until one types a message holding `said` into the session: that message.
    async fn typed(&self, bounds: &WatchBounds, said: &str) -> BoxResult<String> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let mut others = Vec::new();
        loop {
            for (task, text) in self.app.watch_prs(bounds).await {
                if task == self.id && text.contains(said) {
                    return Ok(text);
                }
                others.push(text);
            }
            if tokio::time::Instant::now() > deadline {
                let notices =
                    std::fs::read_to_string(self.app.config.data_dir.join("pr-notices.json"))
                        .unwrap_or_default();
                return Err(format!(
                    "{said:?} was not typed (typed: {others:?}; notices: {notices})"
                )
                .into());
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }

    async fn summary(&self) -> BoxResult<yulius_contracts::api::tasks::TaskSummary> {
        let task = self.app.deps.store.task(&self.id).await?.ok_or("task")?;
        Ok(self.app.task_summary(&task).await?)
    }
}

/// SPEC-688 GHW-002, GHW-003, GHW-006, live PTY: an armed green pull request the red after-merge
/// gate holds gets one notice typed into its session, with the hands-off words, and nothing
/// after it, although every bound of the watch passes: no armed-merge check-in, no "Needs you",
/// no check-in, no stall. It is assigned no repair (a waiting task is no repair worker), and
/// after the grace the project's people hear that nobody repairs. What was told is kept for a
/// restart. Once the gate is green nothing names the red gate any more, although the merge
/// pass's note still does; red again at the same armed head, it is told again.
#[test]
fn a_merge_the_red_gate_holds_is_told_once_in_its_live_session() -> TestResult {
    use crate::support::eventually;
    use crate::support::live::pool::{runtime, screen, stop};

    let rt = runtime()?;
    rt.block_on(async {
        let held = HeldSession::start("GateHold").await?;
        let (app, id) = (&held.app, &held.id);
        held.arm().await?;
        held.gate(RunState::Failed, "ci-red").await?;
        // Every bound passes within a second: without the hold each would fire.
        let bounds = WatchBounds {
            check_in_after_ms: 400,
            stall_after_ms: 500,
            stall_quiet_ms: 100,
            armed_check_in_after_ms: 300,
            armed_needs_you_after_ms: 400,
        };
        let notice = held.typed(&bounds, "Hands off meanwhile").await?;
        for said in [
            &format!(
                "Yulius, about your pull request #{}: The after-merge gate of `dev` is red",
                held.pr
            ),
            "`tests::broken`",
            "Your merge stays armed and keeps its place: it merges by itself then",
            "Hands off meanwhile: do not re-arm it, merge `dev` into it or push to its branch.",
        ] {
            assert!(notice.contains(said), "{said}: {notice}");
        }
        eventually("the notice on screen", Duration::from_secs(15), || {
            let shown = screen(app, id);
            async move { shown.contains("Hands off meanwhile") }
        })
        .await?;

        // The turn the notice started has ended (the fake agent sends no Stop for it): from here
        // an idle session's check-in and stall could be typed.
        app.deps
            .store
            .set_activity(id, Some(Activity::Waiting), app.now())
            .await?;
        // Past every bound, pass after pass: nothing more is typed, nobody is asked, nothing
        // stalls, and the task shows what it waits for.
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let typed = app.watch_prs(&bounds).await;
            assert!(typed.is_empty(), "told once: {typed:?}");
        }
        let summary = held.summary().await?;
        assert!(
            summary.needs_you.is_none() && summary.needs_you_notice.is_none(),
            "{summary:?}"
        );
        assert_eq!(summary.pr_stalled, None, "{summary:?}");
        assert_eq!(
            summary.gate_wait.as_ref().map(|wait| wait.tasks.clone()),
            Some(Vec::new()),
            "no task is named for this failure: {summary:?}"
        );
        // A waiting task is no repair worker (GHW-006): the project's only task with work left
        // is not assigned the repair, and after the grace the people hear that nobody repairs.
        let store = &app.deps.store;
        let people = || async {
            BoxResult::Ok(
                store
                    .notices_by_prefix(Some(&held.project.id), "gate:", app.now())
                    .await?
                    .into_iter()
                    .map(|notice| notice.title)
                    .collect::<Vec<_>>(),
            )
        };
        for _ in 1..yulius_app::notice_producers::GATE_GRACE_TICKS {
            assert_eq!(app.tell_gate_repairs(&held.project).await?, 0);
        }
        assert_eq!(store.gate_repair_owner(&held.project.id).await?, None);
        assert_eq!(people().await?, Vec::<String>::new(), "within the grace");
        assert_eq!(app.tell_gate_repairs(&held.project).await?, 0);
        assert_eq!(
            people().await?,
            ["Integration gate: tests::broken fails"],
            "after the grace"
        );
        let shown = screen(app, id);
        assert!(!shown.contains("own this repair"), "{shown}");
        // Kept for a restart of Yulius: the watch reads back what it told.
        let saved: Value =
            serde_json::from_slice(&std::fs::read(app.config.data_dir.join("pr-notices.json"))?)?;
        assert_eq!(
            saved[id.as_str()]["keys"]["gate"],
            held.head.as_str(),
            "{saved}"
        );

        // A merge pass under the red gate keeps the merge armed and leaves the gate's note.
        app.merge_armed(&held.project.id).await;
        let task = app.deps.store.task(id).await?.ok_or("task")?;
        let ctx = yulius_app::auth::AuthContext {
            user: app.deps.store.user(&task.owner).await?.ok_or("owner")?,
            csrf_token: None,
            session_hash: None,
            token: None,
        };
        let queue = app.merge_queue_for_person(&ctx, &held.project.id).await?;
        assert_eq!(queue["armed"][0]["held_by_gate"], true, "{queue}");
        let note = queue["armed"][0]["where"].as_str().unwrap_or_default();
        assert!(
            note.contains("the after-merge gate of `dev` is red"),
            "{note}"
        );

        // A rerun passes: the hold is over. The watch's first pass (before any merge pass
        // replaces that note) types nothing, and what it types next, for an armed merge that
        // nothing merges, no longer names the red gate.
        held.gate(RunState::Passed, "ci-rerun").await?;
        let typed = app.watch_prs(&bounds).await;
        assert!(typed.is_empty(), "the hold's end types nothing: {typed:?}");
        assert_eq!(held.summary().await?.gate_wait, None);
        let next = held.typed(&bounds, "").await?;
        assert!(
            !next.contains("is red") && next.contains("Your armed merge at"),
            "the stale note is not repeated: {next}"
        );

        // Red again while the same head is still armed: a new hold, told again.
        held.gate(RunState::Failed, "ci-rerun-2").await?;
        let again = held.typed(&bounds, "Hands off meanwhile").await?;
        assert!(
            again.contains("The after-merge gate of `dev` is red"),
            "{again}"
        );

        let _ = stop(app, id).await;
        Ok(())
    })
}

/// SPEC-688 GHW-006 (review round 1): the task that owns the repair stays its owner when it arms
/// the repair without marking it. Its merge waits like any other, but no second task is told it
/// owns the repair.
#[test]
fn the_repairs_owner_stays_its_owner_when_it_arms_unmarked() -> TestResult {
    use crate::support::eventually;
    use crate::support::live::pool::{runtime, screen, stop};

    let rt = runtime()?;
    rt.block_on(async {
        let held = HeldSession::start("RepairOwner").await?;
        let (app, id) = (&held.app, &held.id);
        held.gate(RunState::Failed, "ci-red").await?;
        // The project's only worker is assigned the repair.
        assert_eq!(app.tell_gate_repairs(&held.project).await?, 1);
        eventually("the assignment on screen", Duration::from_secs(15), || {
            let shown = screen(app, id);
            async move { shown.contains("You own this repair") }
        })
        .await?;
        let store = &app.deps.store;
        assert_eq!(
            store.gate_repair_owner(&held.project.id).await?.as_ref(),
            Some(id)
        );
        // It arms its repair without `repairs_gate`: held like any merge, still the owner.
        held.arm().await?;
        assert!(
            app.merge_stop(&held.project)
                .await
                .is_some_and(|stop| !stop.lets_through(1, false)),
            "the stop does not let it through"
        );
        assert_eq!(
            app.tell_gate_repairs(&held.project).await?,
            0,
            "told already"
        );
        assert_eq!(
            store.gate_repair_owner(&held.project.id).await?.as_ref(),
            Some(id),
            "no second owner"
        );
        let _ = stop(app, id).await;
        Ok(())
    })
}

/// An active `/internal/agent/wait` long-poll alone (even when `host.background_probe` reports
/// `waits = 0, shells = 0`, e.g. on platforms or wrapper trees without `/proc` visibility) lets
/// Antigravity `Stop { fullyIdle: false }` settle cleanly (`activity = Waiting`, `yulius_wait =
/// true`, `decidable_in = true`), and drops `yulius_wait` back to `false` once the long-poll
/// finishes.
#[tokio::test]
async fn antigravity_stop_with_active_agent_wait_rpc_settles_without_probe_waits() -> TestResult {
    let f = fixture().await?;
    let app = f.h.app.clone();
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Working,
            &[("a.txt", "x\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;
    f.advance_origin_dev("other.txt", "moved\n", true)?;

    // Process probe sees neither shells nor waits: only the live `/internal/agent/wait` RPC proves
    // `yulius wait` is active.
    f.shells.store(0, Ordering::SeqCst);
    f.waits.store(0, Ordering::SeqCst);

    let initial = f.wait_state(1, &worktree).await?;
    let internal = f.h.internal.clone();
    let head_poll = head.clone();
    let waiter = tokio::spawn(async move {
        call(
            &internal,
            Method::POST,
            "/internal/agent/wait",
            Some(json!({"head": head_poll, "since": initial, "timeout_secs": 3})),
            &Creds {
                bearer: Some("tok-t1".into()),
                ..Creds::default()
            },
        )
        .await
        .map_err(|e| e.to_string())
    });

    // Wait (bounded) until the long-poll enters `agent_wait` and registers `active_waits`.
    let id = TaskId::parse("t1")?;
    let entered_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if app.active_waits_of(&id) > 0 {
            break;
        }
        if tokio::time::Instant::now() > entered_deadline {
            return Err("agent_wait long-poll did not register active_waits within 5s".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    f.run_antigravity_hook(
        "tok-t1",
        "Stop",
        json!({
            "conversationId": "conv-rpc-wait",
            "cwd": worktree,
            "modelName": "gemini-4-neon",
            "terminationReason": "NO_TOOL_CALL",
            "continuationActive": false,
            "fullyIdle": false,
        }),
    )
    .await?;

    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    assert_eq!(task.activity, Some(Activity::Waiting));
    let summary = app.task_summary(&task).await?;
    assert_eq!(summary.background_shells, Some(0), "{summary:?}");
    assert!(summary.yulius_wait, "{summary:?}");
    let sandbox = app.deps.store.sandbox(&f.sandbox).await?.ok_or("s1")?;
    assert!(
        app.decidable_in(&sandbox).await,
        "decidable while active_waits is registered on Stop"
    );

    // Wait (bounded) for the 3s long-poll to return and verify `ActiveWaitGuard` drops cleanly
    // back to 0 (never underflowing).
    let res = tokio::time::timeout(Duration::from_secs(10), waiter)
        .await
        .map_err(|_| "agent_wait long-poll did not return within 10s")???;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert_eq!(
        app.active_waits_of(&id),
        0,
        "active_waits must return to 0 once the long-poll finishes"
    );
    Ok(())
}

/// When a dirty-worktree armed green PR is merged directly on GitHub while local delivery is still
/// `PrOpen`, `watch_prs` checks GitHub before escalating and must NOT falsely open a Needs You
/// notice for an already-merged PR.
#[tokio::test]
async fn stalled_armed_green_pr_already_merged_on_github_does_not_escalate() -> TestResult {
    let f = fixture().await?;
    let app = f.h.app.clone();
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Working,
            &[("a.txt", "x\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;
    f.advance_origin_dev("other.txt", "moved\n", true)?;

    // Dirty worktree prevents automatic local merge, so local delivery remains `PrOpen`.
    std::fs::write(worktree.join("wip.txt"), "uncommitted\n")?;
    let id = TaskId::parse("t1")?;
    let bounds = WatchBounds::default();
    let _ = app.watch_prs(&bounds).await;

    // A person merges the PR directly on GitHub.
    if let Ok(mut pulls) = f.h.github.pulls.lock()
        && let Some(pull) = pulls.iter_mut().find(|p| p.number == 1)
    {
        pull.state = "closed".into();
        pull.merged = true;
    }

    // Advance past both check-in (10m) and escalation (20m) bounds.
    f.h.clock.0.fetch_add(25 * 60 * 1000, Ordering::SeqCst);
    let _ = app.watch_prs(&bounds).await;

    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    let summary = app.task_summary(&task).await?;
    assert!(
        summary.needs_you.is_none() && summary.needs_you_notice.is_none(),
        "already-merged PR on GitHub must not trigger armed-stall Needs You: {summary:?}"
    );
    Ok(())
}

/// When a stalled armed green PR disarms and the unarmed `watch_prs` pass defers via
/// `observed_only()` (e.g. GitHub installation lookup unavailable while checking a dropped
/// singleton), all four armed-stall fields (`armed_green_key`, `armed_green_since_ms`,
/// `armed_check_in_ms`, `armed_needs_you_at`) must clear together so re-arming the same head
/// starts a fresh 10+10 min cycle rather than immediately re-escalating to Needs You.
#[tokio::test]
async fn disarmed_pr_on_deferred_pass_resets_stall_clock_before_rearm() -> TestResult {
    let f = fixture().await?;
    let app = f.h.app.clone();
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Working,
            &[("a.txt", "x\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;
    f.advance_origin_dev("other.txt", "moved\n", true)?;

    // Dirty worktree holds the PR outside a merge train; advance past 20m so it escalates.
    std::fs::write(worktree.join("wip.txt"), "uncommitted\n")?;
    let id = TaskId::parse("t1")?;
    let bounds = WatchBounds::default();
    let _ = app.watch_prs(&bounds).await;
    f.h.clock.0.fetch_add(25 * 60 * 1000, Ordering::SeqCst);
    let _ = app.watch_prs(&bounds).await;
    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    assert!(
        app.task_summary(&task).await?.needs_you_notice.is_some(),
        "precondition: stalled armed PR escalated to Needs You"
    );

    // Disarm the PR via a real `merge_armed` drop (wrong base branch), then restore `base = dev`.
    if let Ok(mut pulls) = f.h.github.pulls.lock()
        && let Some(pull) = pulls.iter_mut().find(|p| p.number == 1)
    {
        pull.base = "main".into();
    }
    app.merge_armed(&f.sandbox).await;
    if let Ok(mut pulls) = f.h.github.pulls.lock()
        && let Some(pull) = pulls.iter_mut().find(|p| p.number == 1)
    {
        pull.base = "dev".into();
    }
    let wait = f.wait_state(1, &worktree).await?;
    assert_eq!(wait["merge_armed"], false, "PR must be disarmed: {wait}");
    let outcome = wait["merge_outcome"]
        .as_str()
        .ok_or("expected merge_outcome after disarm")?
        .to_owned();

    // Record a valid dropped-singleton `("wait", "merge_armed")` span matching the dropped head
    // and outcome so `SingletonDecision::from_span` returns `Ok(Some(decision))` and the unarmed
    // pass enters `hosted_owner_pull` -> `return observed_only()` when GitHub is unavailable.
    f.h.clock.0.fetch_add(1_000, Ordering::SeqCst);
    let now = app.now();
    app.deps
        .store
        .insert_span(&yulius_app::stages::NewSpan {
            sandbox_id: f.sandbox.clone(),
            subject_kind: yulius_domain::stages::SubjectKind::Task,
            subject_id: id.as_str().to_owned(),
            key: format!("merge_armed:{}", now.0),
            parent_key: None,
            kind: "wait".into(),
            name: "merge_armed".into(),
            environment: None,
            job: None,
            started_at: now,
            ended_at: Some(now),
            outcome: Some("dropped".into()),
            detail: Some(
                json!({
                    "head": head,
                    "message": outcome,
                    "singleton": {
                        "pr": 1,
                        "base": "base-sha",
                        "tree": "tree-sha",
                        "run": "run-singleton-1"
                    }
                })
                .to_string(),
            ),
        })
        .await?;

    // Force `if !armed` to defer via `observed_only()` (GitHub unavailable during `hosted_owner_pull`).
    f.h.github.no_installation.store(true, Ordering::SeqCst);
    let deferred = app.watch_prs(&bounds).await;
    f.h.github.no_installation.store(false, Ordering::SeqCst);
    assert!(
        deferred.is_empty(),
        "deferred unarmed pass must not type a message: {deferred:?}"
    );

    let notices: Value = serde_json::from_str(&std::fs::read_to_string(
        app.config.data_dir.join("pr-notices.json"),
    )?)?;
    assert!(
        notices["t1"]["progress"]
            .as_str()
            .is_some_and(|p| p.ends_with("|armed")),
        "precondition: unarmed pass must have deferred via observed_only() (keeping prior `|armed` progress): {notices}"
    );
    assert!(
        notices["t1"]["keys"].get("outcome").is_none(),
        "precondition: unarmed pass must have deferred via observed_only() without recording outcome: {notices}"
    );
    assert_eq!(
        notices["t1"]["armed_green_key"], "",
        "deferred unarmed pass must clear armed_green_key: {notices}"
    );
    assert_eq!(
        notices["t1"]["armed_green_since_ms"], 0,
        "deferred unarmed pass must clear armed_green_since_ms: {notices}"
    );
    assert_eq!(
        notices["t1"]["armed_check_in_ms"], 0,
        "deferred unarmed pass must clear armed_check_in_ms: {notices}"
    );
    assert_eq!(
        notices["t1"]["armed_needs_you_at"], 0,
        "deferred unarmed pass must clear armed_needs_you_at: {notices}"
    );

    // Re-arm the exact same head and advance 1 minute: must start a fresh clock, NOT immediately
    // re-escalate to Needs You.
    f.arm(1, &worktree).await?;
    let _ = app.watch_prs(&bounds).await;
    f.h.clock.0.fetch_add(60 * 1000, Ordering::SeqCst);
    let _ = app.watch_prs(&bounds).await;
    let task_after = app.deps.store.task(&id).await?.ok_or("t1")?;
    let summary_after = app.task_summary(&task_after).await?;
    assert!(
        summary_after.needs_you.is_none() && summary_after.needs_you_notice.is_none(),
        "re-arming the same head after a deferred disarm must not immediately re-escalate: {summary_after:?}"
    );
    Ok(())
}

/// An armed green pull request whose worktree Git cannot read is waiting for the same reason as a
/// dirty one: the merge queue does not touch a branch it cannot read, and the Needs You notice
/// says so instead of a generic sentence (audit L2 F2: one default for a failed read, dirty).
#[tokio::test]
async fn stalled_armed_green_pr_with_an_unreadable_worktree_says_uncommitted() -> TestResult {
    let f = fixture().await?;
    let app = f.h.app.clone();
    let worktree = f
        .task_with(
            1,
            Harness::Antigravity,
            Activity::Waiting,
            &[("a.txt", "x\n")],
        )
        .await?;
    let head = git(&worktree, &["rev-parse", "HEAD"])?;
    f.arm(1, &worktree).await?;
    f.record_passed(&app, 1, &head).await?;
    f.advance_origin_dev("other.txt", "moved\n", true)?;
    // A corrupt index: `git status` fails, so whether anything is uncommitted cannot be read.
    let index = git(
        &worktree,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    )?;
    std::fs::write(&index, "not an index")?;
    assert!(git(&worktree, &["status", "--porcelain"]).is_err());
    let id = TaskId::parse("t1")?;

    let bounds = WatchBounds::default();
    let _ = app.watch_prs(&bounds).await;
    f.h.clock.0.fetch_add(11 * 60 * 1000, Ordering::SeqCst);
    let _ = app.watch_prs(&bounds).await;
    f.h.clock.0.fetch_add(11 * 60 * 1000, Ordering::SeqCst);
    let _ = app.watch_prs(&bounds).await;

    let task = app.deps.store.task(&id).await?.ok_or("t1")?;
    let summary = app.task_summary(&task).await?;
    let notice = summary
        .needs_you_notice
        .as_ref()
        .ok_or("expected a Needs You notice after the armed-PR stall bound")?;
    assert!(
        notice
            .problem
            .as_deref()
            .is_some_and(|p| p.contains("Uncommitted changes remain in the task worktree")),
        "a worktree Git cannot read counts as uncommitted: {notice:?}"
    );
    Ok(())
}
