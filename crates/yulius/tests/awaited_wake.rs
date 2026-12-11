//! A goal task that waits for one concrete change wakes once on it (SPEC-706 AWK-001..AWK-006),
//! on Claude Code, Codex and Antigravity alike: while its pull request's Yulius CI run is pending
//! nothing is typed into its session and no Stop continues, the run's verdict is typed exactly
//! once, and a restart of Yulius in between neither repeats nor loses it. Synthetic hook calls
//! over the internal API and a scripted session whose writer records every byte typed.

use crate::support::{self, Creds, TestResult, call, git};

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use axum::http::Method;
use serde_json::json;
use yulius_app::ci::{CiRunRecord, CiRunUpdate};
use yulius_app::context::App;
use yulius_app::delivery::DeliveryRecord;
use yulius_app::error::AppResult;
use yulius_app::model::{
    AttemptRecord, LaunchKind, SandboxRecord, TaskMode, TaskOrigin, TaskRecord, UserRecord,
};
use yulius_app::ports::session::{
    AttachedRun, RunEvent, RunExit, RunReader, RunSignal, RunWelcome, RunWriter,
};
use yulius_app::ports::store_ext::CiStore as _;
use yulius_app::pr_watch::WatchBounds;
use yulius_domain::ci::{CiRef, GateSource, RunState};
use yulius_domain::delivery::DeliveryStage;
use yulius_domain::harness::Harness as Agent;
use yulius_domain::ids::{AttemptId, SandboxId, TaskId, UserId};
use yulius_domain::task::{Activity, AttemptState, TaskStatus};
use yulius_domain::time::Timestamp;

const TOKEN: &str = "task-token-awaited-wake-0123456789ab";
const PR: u64 = 7;

/// Everything typed into the session, in order.
type Typed = Arc<Mutex<Vec<u8>>>;

struct Fixture {
    h: support::Harness,
    agent: Agent,
    task: TaskId,
    sandbox: SandboxId,
    worktree: std::path::PathBuf,
    typed: Typed,
    _repo: tempfile::TempDir,
}

/// A scripted host whose runs record what is typed into them and end only when told to.
fn recording_host(typed: Typed) -> Arc<support::ScriptedHost> {
    Arc::new(support::ScriptedHost {
        attach: Some(Box::new(move |_| {
            let (exit, events) = tokio::sync::oneshot::channel();
            Ok(AttachedRun {
                welcome: RunWelcome {
                    child_pid: 2,
                    seq: 0,
                    cols: 80,
                    rows: 24,
                    rendered: true,
                    snapshot: None,
                },
                reader: Box::new(Quiet(events)),
                writer: Box::new(Recorder {
                    typed: typed.clone(),
                    exit: Some(exit),
                }),
            })
        })),
        ..support::ScriptedHost::default()
    })
}

/// A running goal task of `agent` with a live run, an open step and an open pull request whose
/// worktree head is pushed.
async fn fixture(agent: Agent) -> Result<Fixture, Box<dyn std::error::Error>> {
    let typed: Typed = Arc::default();
    let h = support::harness_with(support::HarnessOptions {
        git: Some(Arc::new(support::confined_git())),
        session_host: Some(recording_host(typed.clone())),
        ..Default::default()
    })?;
    let repo = tempfile::tempdir()?;
    let origin = repo.path().join("origin.git");
    let worktree = repo.path().join("wt");
    std::fs::create_dir_all(&origin)?;
    std::fs::create_dir_all(&worktree)?;
    git(&origin, &["init", "--bare", "-q", "-b", "dev"])?;
    git(&worktree, &["init", "-q", "-b", "dev"])?;
    std::fs::write(worktree.join("README.md"), "# fixture\n")?;
    git(&worktree, &["add", "."])?;
    git(&worktree, &["commit", "-q", "-m", "init"])?;
    git(
        &worktree,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    )?;
    git(&worktree, &["push", "-q", "origin", "dev"])?;
    git(&worktree, &["checkout", "-q", "-b", "feat/1-wait"])?;
    std::fs::write(worktree.join("README.md"), "# fixture\n\nThe change.\n")?;
    git(&worktree, &["commit", "-q", "-am", "the change"])?;
    git(&worktree, &["push", "-q", "origin", "feat/1-wait"])?;

    let store = &h.app.deps.store;
    let user = UserRecord {
        id: UserId::parse("u1")?,
        github_login: Some("alice".into()),
        github_id: Some(1),
        display_name: "Alice".into(),
        avatar_url: None,
        is_superadmin: true,
        is_instance_admin: true,
        password_hash: None,
        created_at: Timestamp(1),
        disabled_at: None,
    };
    store.insert_user(&user).await?;
    let sandbox = SandboxRecord {
        id: SandboxId::parse("s1")?,
        slug: "fixture".into(),
        repo_owner: "acme".into(),
        repo_name: "fixture".into(),
        github_repo_id: Some(1),
        default_branch: "dev".into(),
        profile_json: "{}".into(),
        port_base: 42000,
        port_count: 10,
        onboarding_state: "not_needed".into(),
        onboarding_task_id: None,
        created_by: user.id.clone(),
        created_at: Timestamp(1),
        removed_at: None,
    };
    store.insert_sandbox(&sandbox).await?;
    let now = h.app.now();
    let task = TaskRecord {
        resume_attempt_id: None,
        id: TaskId::parse("t-wait")?,
        sandbox_id: sandbox.id.clone(),
        number: 1,
        title: "Wait for CI".into(),
        prompt: "Deliver the change".into(),
        harness: agent,
        model: None,
        effort: None,
        workflow_id: None,
        status: TaskStatus::Running,
        activity: Some(Activity::Working),
        branch: Some("feat/1-wait".into()),
        worktree_path: Some(worktree.to_string_lossy().into_owned()),
        spec_path: None,
        origin: TaskOrigin::Ui,
        automation_run: None,
        created_by: user.id.clone(),
        owner: user.id.clone(),
        created_at: now,
        updated_at: now,
        closed_at: None,
        archived_at: None,
        queued_at: None,
        gate_blocks: 0,
        wake_enabled: true,
        mode: TaskMode::Goal,
        supertask: false,
    };
    store.insert_task(&task).await?;
    let account = yulius_domain::ids::AccountId::parse("acc-1")?;
    store
        .insert_account(&yulius_app::model::AccountRecord {
            id: account.clone(),
            provider: agent.provider(),
            label: "Subscription #1".into(),
            credential: Some(
                h.app
                    .deps
                    .crypto
                    .seal(concat!("sk-ant-oat01-", "awaited-wake").as_bytes())?,
            ),
            status: yulius_app::model::AccountStatus::Ok,
            usage_json: None,
            last_error: None,
            created_at: now,
            updated_at: now,
            email: None,
            email_checked_at: None,
            email_typed: false,
        })
        .await?;
    let run_dir = repo.path().join("run");
    std::fs::create_dir_all(&run_dir)?;
    store
        .insert_attempt(&AttemptRecord {
            id: AttemptId::parse("at1")?,
            task_id: task.id.clone(),
            seq: 1,
            harness: agent,
            account_id: Some(account),
            provider_session_id: None,
            launch_kind: LaunchKind::New,
            model: None,
            state: AttemptState::Live,
            run_dir: run_dir.to_string_lossy().into_owned(),
            token_hash: h.app.deps.crypto.sha256_hex(TOKEN.as_bytes()),
            host_token: h.app.deps.crypto.seal(&[1u8; 32])?,
            ptyhost_pid: None,
            child_pid: None,
            started_at: now,
            ended_at: None,
            exit_code: None,
            exit_reason: None,
        })
        .await?;
    store
        .transition_delivery(
            &DeliveryStage::None,
            &DeliveryRecord {
                task_id: task.id.clone(),
                stage: DeliveryStage::PrOpen,
                pr_number: Some(PR),
                updated_at: now,
            },
        )
        .await?;
    let f = Fixture {
        h,
        agent,
        task: task.id,
        sandbox: sandbox.id,
        worktree,
        typed,
        _repo: repo,
    };
    let ctx = f.h.app.agent_context(TOKEN).await?;
    f.h.app
        .tool_steps_set(
            &ctx,
            &json!({"steps": [{"title": "Merge on green Yulius CI", "status": "in_progress"}]}),
        )
        .await?;
    Ok(f)
}

/// The worktree's head.
fn head(f: &Fixture) -> Result<String, Box<dyn std::error::Error>> {
    Ok(git(&f.worktree, &["rev-parse", "HEAD"])?.trim().to_owned())
}

/// A Yulius CI run of the pull request at `sha`, queued and running.
fn running_run(sandbox: &SandboxId, id: &str, sha: &str) -> CiRunRecord {
    CiRunRecord {
        id: id.to_owned(),
        sandbox_id: sandbox.clone(),
        reference: CiRef::PullRequest(PR),
        sha: sha.to_owned(),
        source: GateSource::ProjectConfig,
        state: RunState::Running,
        reason: None,
        requested_by: "yulius".into(),
        status_for: None,
        status_note: None,
        status_attempts: 0,
        queued_at: Timestamp(1),
        started_at: Some(Timestamp(2)),
        ended_at: None,
    }
}

/// The session of `f`'s live run, attached by `app` as a start of Yulius attaches it.
async fn attach(f: &Fixture, app: &Arc<App>, internal: &axum::Router) -> TestResult {
    app.reconcile().await?;
    // The session started: what Yulius types is taken from now on.
    let started = call(
        internal,
        Method::POST,
        &format!("/hooks/{}/SessionStart", f.agent.as_str()),
        Some(json!({"source": "startup"})),
        &agent_creds(),
    )
    .await?;
    assert_eq!(started.status, 200, "{}", started.body);
    Ok(())
}

fn agent_creds() -> Creds {
    Creds {
        bearer: Some(TOKEN.into()),
        ..Creds::default()
    }
}

/// The agent ends a turn: the Stop hook's reply.
async fn stop(
    f: &Fixture,
    internal: &axum::Router,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    f.h.clock.0.fetch_add(1_000, Ordering::SeqCst);
    let reply = call(
        internal,
        Method::POST,
        &format!("/hooks/{}/Stop", f.agent.as_str()),
        Some(json!({"fully_idle": true})),
        &agent_creds(),
    )
    .await?;
    assert_eq!(reply.status, 200, "{}", reply.body);
    Ok(reply.body)
}

/// How many messages were typed into the session (each one bracketed paste).
fn messages_typed(f: &Fixture) -> usize {
    let typed = f
        .typed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    typed.windows(6).filter(|w| *w == b"\x1b[200~").count()
}

/// A Stop that continues nothing: no block, and on Claude Code an explicit end of the turn,
/// so its native goal judge's block starts no turn either (AWK-002).
fn assert_rests(f: &Fixture, reply: &serde_json::Value, awaited: &str) {
    assert!(reply["decision"].is_null(), "{:?}: {reply}", f.agent);
    if f.agent == Agent::ClaudeCode {
        assert_eq!(reply["continue"], false, "{reply}");
        let why = reply["stopReason"].as_str().unwrap_or_default();
        assert!(why.contains(awaited), "{why}");
    } else {
        assert!(reply["continue"].is_null(), "{:?}: {reply}", f.agent);
    }
}

#[tokio::test]
async fn a_task_waiting_on_its_ci_run_wakes_once_on_every_harness() -> TestResult {
    let bounds = WatchBounds {
        // Every time-based ping is due at once: none may be typed while the run is pending.
        check_in_after_ms: 0,
        stall_after_ms: 0,
        stall_quiet_ms: 0,
        ..WatchBounds::default()
    };
    for agent in Agent::ALL {
        let f = fixture(agent).await?;
        attach(&f, &f.h.app, &f.h.internal).await?;
        let sha = head(&f)?;
        f.h.app
            .deps
            .store
            .insert_ci_run(&running_run(&f.sandbox, "r1", &sha), &[])
            .await?;

        // The agent ends its turn again and again: no Stop continues, nothing is charged.
        for _ in 0..4 {
            let reply = stop(&f, &f.h.internal).await?;
            assert_rests(&f, &reply, "r1");
        }
        let task = f.h.app.deps.store.task(&f.task).await?.ok_or("task")?;
        assert_eq!(task.gate_blocks, 0, "{agent:?}");
        // The turn rests idle at once, so the merge queue may take the task (AWK-003).
        support::eventually(
            "the parked turn settles idle",
            std::time::Duration::from_secs(10),
            || async {
                f.h.app
                    .deps
                    .store
                    .task(&f.task)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|t| t.activity.is_some_and(Activity::is_idle))
            },
        )
        .await?;
        for _ in 0..3 {
            let said = f.h.app.watch_prs(&bounds).await;
            assert!(said.is_empty(), "{agent:?}: {said:?}");
        }
        assert_eq!(messages_typed(&f), 0, "{agent:?}");

        // Yulius restarts while the run is still pending: another app over the same store and
        // data directory, which attaches the same run.
        let again = support::harness_with(support::HarnessOptions {
            git: Some(Arc::new(support::confined_git())),
            session_host: Some(recording_host(f.typed.clone())),
            store: Some(f.h.store.clone()),
            configure: Some(Box::new({
                let data = f.h.app.config.data_dir.clone();
                move |config| config.data_dir = data
            })),
            ..Default::default()
        })?;
        again
            .clock
            .0
            .store(f.h.clock.0.load(Ordering::SeqCst), Ordering::SeqCst);
        attach(&f, &again.app, &again.internal).await?;
        let reply = stop(&f, &again.internal).await?;
        assert_rests(&f, &reply, "r1");
        for _ in 0..3 {
            let said = again.app.watch_prs(&bounds).await;
            assert!(said.is_empty(), "{agent:?} after the restart: {said:?}");
        }
        assert_eq!(messages_typed(&f), 0, "{agent:?} after the restart");

        // The verdict: one wake, and only one. From now on the agent has work: the time-based
        // pings run on their own clocks again, which have not come round in this test.
        let bounds = WatchBounds::default();
        again
            .store
            .transition_ci_run(
                "r1",
                &[RunState::Running],
                RunState::Passed,
                &CiRunUpdate {
                    ended_at: Some(again.app.now()),
                    ..CiRunUpdate::default()
                },
            )
            .await?;
        let mut said = Vec::new();
        for _ in 0..4 {
            said.extend(again.app.watch_prs(&bounds).await);
        }
        assert_eq!(said.len(), 1, "{agent:?}: {said:?}");
        assert!(
            said[0].1.contains("passed its own Yulius CI run"),
            "{agent:?}: {said:?}"
        );
        assert_eq!(messages_typed(&f), 1, "{agent:?}");

        // A second restart after the verdict types it again neither.
        let third = support::harness_with(support::HarnessOptions {
            git: Some(Arc::new(support::confined_git())),
            session_host: Some(recording_host(f.typed.clone())),
            store: Some(f.h.store.clone()),
            configure: Some(Box::new({
                let data = f.h.app.config.data_dir.clone();
                move |config| config.data_dir = data
            })),
            ..Default::default()
        })?;
        third
            .clock
            .0
            .store(again.clock.0.load(Ordering::SeqCst), Ordering::SeqCst);
        attach(&f, &third.app, &third.internal).await?;
        for _ in 0..3 {
            let said = third.app.watch_prs(&bounds).await;
            assert!(
                said.is_empty(),
                "{agent:?} after the second restart: {said:?}"
            );
        }
        assert_eq!(messages_typed(&f), 1, "{agent:?} after the second restart");
    }
    Ok(())
}

/// AWK-004: a rerun at a head whose pass was already typed is awaited like any run, and its
/// verdict is typed once when it passes. A receipt an older Yulius wrote for that head without
/// the run still counts as told: an update retypes nothing.
#[tokio::test]
async fn a_rerun_at_a_told_head_is_typed_once_when_it_passes() -> TestResult {
    let f = fixture(Agent::Codex).await?;
    attach(&f, &f.h.app, &f.h.internal).await?;
    let sha = head(&f)?;
    let store = &f.h.app.deps.store;
    let mut first = running_run(&f.sandbox, "r1", &sha);
    first.state = RunState::Passed;
    first.ended_at = Some(Timestamp(3));
    store.insert_ci_run(&first, &[]).await?;
    let said = f.h.app.watch_prs(&WatchBounds::default()).await;
    assert_eq!(said.len(), 1, "{said:?}");
    let mut rerun = running_run(&f.sandbox, "r2", &sha);
    rerun.queued_at = Timestamp(4);
    rerun.started_at = Some(Timestamp(5));
    store.insert_ci_run(&rerun, &[]).await?;
    let reply = stop(&f, &f.h.internal).await?;
    assert_rests(&f, &reply, "r2");
    assert!(f.h.app.watch_prs(&WatchBounds::default()).await.is_empty());
    store
        .transition_ci_run(
            "r2",
            &[RunState::Running],
            RunState::Passed,
            &CiRunUpdate {
                ended_at: Some(f.h.app.now()),
                ..CiRunUpdate::default()
            },
        )
        .await?;
    let mut said = Vec::new();
    for _ in 0..3 {
        said.extend(f.h.app.watch_prs(&WatchBounds::default()).await);
    }
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(messages_typed(&f), 2);

    // An older Yulius's receipt for the head, its run not in the key.
    let f = fixture(Agent::Codex).await?;
    let sha = head(&f)?;
    let mut passed = running_run(&f.sandbox, "r1", &sha);
    passed.state = RunState::Passed;
    passed.ended_at = Some(Timestamp(3));
    f.h.app.deps.store.insert_ci_run(&passed, &[]).await?;
    std::fs::write(
        f.h.app
            .config
            .data_dir
            .join(yulius_app::pr_watch::PR_NOTICES_FILE),
        serde_json::to_vec(&json!({f.task.as_str(): {
            "pr": PR,
            "keys": {"green": format!("{sha}:unarmed")},
            "progress": "", "progress_ms": 0, "typed_ms": 0, "head": sha,
        }}))?,
    )?;
    let again = restarted(&f, f.h.clock.0.load(Ordering::SeqCst))?;
    attach(&f, &again.app, &again.internal).await?;
    for _ in 0..3 {
        let said = again.app.watch_prs(&WatchBounds::default()).await;
        assert!(said.is_empty(), "{said:?}");
    }
    // That receipt now names its run: a rerun at the same head is typed once when it passes.
    let mut rerun = running_run(&f.sandbox, "r2", &sha);
    rerun.state = RunState::Passed;
    rerun.queued_at = Timestamp(4);
    rerun.started_at = Some(Timestamp(5));
    rerun.ended_at = Some(Timestamp(6));
    again.app.deps.store.insert_ci_run(&rerun, &[]).await?;
    let mut said = Vec::new();
    for _ in 0..3 {
        said.extend(again.app.watch_prs(&WatchBounds::default()).await);
    }
    assert_eq!(said.len(), 1, "{said:?}");
    Ok(())
}

/// Yulius started again over `f`'s store and data directory, its clock where `now` reads.
fn restarted(f: &Fixture, now: i64) -> Result<support::Harness, Box<dyn std::error::Error>> {
    let again = support::harness_with(support::HarnessOptions {
        git: Some(Arc::new(support::confined_git())),
        session_host: Some(recording_host(f.typed.clone())),
        store: Some(f.h.store.clone()),
        configure: Some(Box::new({
            let data = f.h.app.config.data_dir.clone();
            move |config| config.data_dir = data
        })),
        ..Default::default()
    })?;
    again.clock.0.store(now, Ordering::SeqCst);
    Ok(again)
}

/// AWK-001, AWK-002, AWK-006: each awaited event ends the Stop on every harness — a merge armed
/// before a restart and not put back yet, the same merge put back in its slot, a staging
/// request, news of the pull request the watch has not typed — and the gate's precedence holds:
/// an invalid spec still continues, a running `yulius wait` hands the turn over without ending
/// it, and a turn held for capacity is held (202).
#[tokio::test]
async fn each_awaited_event_ends_the_stop_and_the_gates_keep_their_order() -> TestResult {
    use yulius_app::ports::store_ext::StagingRequestRecord;
    use yulius_domain::staging::StagingState;
    for agent in Agent::ALL {
        // A merge armed before a restart, its file not read back into the slot yet.
        let f = fixture(agent).await?;
        let sha = head(&f)?;
        std::fs::write(
            f.h.app
                .config
                .data_dir
                .join(yulius_app::agent_wait::ARMED_MERGES_FILE),
            serde_json::to_vec(
                &json!([{"task": f.task.as_str(), "head": sha, "summary": "reviewed", "armed_at": 30}]),
            )?,
        )?;
        let again = restarted(&f, f.h.clock.0.load(Ordering::SeqCst))?;
        attach(&f, &again.app, &again.internal).await?;
        let reply = stop(&f, &again.internal).await?;
        assert_rests(&f, &reply, "armed merge");
        assert_eq!(messages_typed(&f), 0, "{agent:?}");

        // The same arm, put back in its slot: a live armed merge waits for its decision.
        again.app.restore_armed_merges().await;
        let reply = stop(&f, &again.internal).await?;
        assert_rests(&f, &reply, &format!("merge armed at {}", &sha[..9]));

        // A pause keeps its precedence: a turn held for capacity is held, not ended.
        let f = fixture(agent).await?;
        attach(&f, &f.h.app, &f.h.internal).await?;
        f.h.app
            .deps
            .store
            .insert_ci_run(&running_run(&f.sandbox, "r1", &head(&f)?), &[])
            .await?;
        f.h.app
            .pause_task(
                &f.task,
                yulius_app::model::PauseKind::Turn,
                Some(yulius_domain::ids::AccountId::parse("acc-1")?),
                None,
            )
            .await?;
        let held = call(
            &f.h.internal,
            Method::POST,
            &format!("/hooks/{}/Stop", f.agent.as_str()),
            Some(json!({"fully_idle": true})),
            &agent_creds(),
        )
        .await?;
        assert_eq!(held.status, 202, "{agent:?}: {}", held.body);

        // A staging request whose outcome has not reached the task.
        let f = fixture(agent).await?;
        attach(&f, &f.h.app, &f.h.internal).await?;
        let request = StagingRequestRecord {
            id: "sr_wait".into(),
            sandbox_id: f.sandbox.clone(),
            environment: "staging".into(),
            task_id: Some(f.task.clone()),
            revision: head(&f)?,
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
        assert!(f.h.app.deps.store.insert_staging_request(&request).await?);
        let reply = stop(&f, &f.h.internal).await?;
        assert_rests(&f, &reply, "staging request");

        // News the watch has not typed: a failed run of the pull request's head. It is typed
        // once, at the watch's next pass.
        let f = fixture(agent).await?;
        attach(&f, &f.h.app, &f.h.internal).await?;
        let sha = head(&f)?;
        let mut failed = running_run(&f.sandbox, "r-red", &sha);
        failed.state = RunState::Failed;
        failed.ended_at = Some(Timestamp(3));
        f.h.app.deps.store.insert_ci_run(&failed, &[]).await?;
        let reply = stop(&f, &f.h.internal).await?;
        assert_rests(&f, &reply, "news of this task's pull request");
        let mut said = Vec::new();
        for _ in 0..3 {
            said.extend(f.h.app.watch_prs(&WatchBounds::default()).await);
        }
        assert_eq!(said.len(), 1, "{agent:?}: {said:?}");
        assert_eq!(messages_typed(&f), 1, "{agent:?}");

        // With the run pending: an invalid spec of a change that needs one still continues…
        let f = fixture(agent).await?;
        attach(&f, &f.h.app, &f.h.internal).await?;
        std::fs::write(f.worktree.join("lib.rs"), "pub fn wait() {}\n")?;
        git(&f.worktree, &["add", "lib.rs"])?;
        git(&f.worktree, &["commit", "-q", "-m", "code"])?;
        f.h.app
            .deps
            .store
            .insert_ci_run(&running_run(&f.sandbox, "r1", &head(&f)?), &[])
            .await?;
        f.h.app
            .deps
            .store
            .update_task(
                &f.task,
                &yulius_app::ports::store::TaskFieldUpdate {
                    spec_path: Some("docs/specs/wait.md".into()),
                    ..Default::default()
                },
                f.h.app.now(),
            )
            .await?;
        std::fs::create_dir_all(f.worktree.join("docs/specs"))?;
        std::fs::write(
            f.worktree.join("docs/specs/wait.md"),
            "---\nyulius-task: t-wait\nstatus: in-progress\n---\n# Wait\n\n## Goal\n\nWait.\n",
        )?;
        let reply = stop(&f, &f.h.internal).await?;
        assert_eq!(reply["decision"], "block", "{agent:?}: {reply}");
        assert!(reply["continue"].is_null(), "{agent:?}: {reply}");
        // …and a `yulius wait` that runs hands the turn over: the wait wakes it, not Yulius.
        let f = fixture(agent).await?;
        attach(&f, &f.h.app, &f.h.internal).await?;
        f.h.app
            .deps
            .store
            .insert_ci_run(&running_run(&f.sandbox, "r1", &head(&f)?), &[])
            .await?;
        let known = serde_json::to_value(f.h.app.agent_wait_state(TOKEN, None).await?)?;
        let waiting = tokio::spawn({
            let app = f.h.app.clone();
            async move {
                app.agent_wait(
                    TOKEN,
                    None,
                    Some(&known),
                    std::time::Duration::from_secs(50),
                )
                .await
            }
        });
        support::eventually(
            "the wait is running",
            std::time::Duration::from_secs(10),
            || async { f.h.app.active_waits_of(&f.task) > 0 },
        )
        .await?;
        let reply = stop(&f, &f.h.internal).await?;
        waiting.abort();
        assert!(reply["decision"].is_null(), "{agent:?}: {reply}");
        assert!(reply["continue"].is_null(), "{agent:?}: {reply}");
    }
    Ok(())
}

/// How a wait saw the merge in [`a_merge_a_wait_reported_is_not_typed_again`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitSaw {
    /// No wait ran.
    Nothing,
    /// A wait's answer brought it.
    Merge,
    /// A wait that knew it already got the same answer again at its deadline.
    Unchanged,
    /// A wait's answer brought it with a CD run of the task that ended: the wait printed the run.
    OtherLine,
}

/// AWK-004: a merge its agent heard from its own `yulius wait` is not typed again by the pull
/// request watch; with no wait that brought it, the watch types it once.
#[tokio::test]
async fn a_merge_a_wait_reported_is_not_typed_again() -> TestResult {
    for saw in [
        WaitSaw::Nothing,
        WaitSaw::Merge,
        WaitSaw::Unchanged,
        WaitSaw::OtherLine,
    ] {
        let heard = saw == WaitSaw::Merge;
        let f = fixture(Agent::ClaudeCode).await?;
        attach(&f, &f.h.app, &f.h.internal).await?;
        // The watch sees the pull request open.
        let said = f.h.app.watch_prs(&WatchBounds::default()).await;
        assert!(said.is_empty(), "{said:?}");
        // What a wait knew while the pull request was open.
        let open = serde_json::to_value(f.h.app.agent_wait_state(TOKEN, None).await?)?;
        if saw == WaitSaw::OtherLine {
            f.h.app
                .deps
                .store
                .insert_cd_run(&yulius_app::ci::cd::CdRunRecord {
                    id: "cd-task".into(),
                    sandbox_id: f.sandbox.clone(),
                    environment: "dev".into(),
                    stage: yulius_domain::cd::CdStage::Dev,
                    branch: "dev".into(),
                    sha: head(&f)?,
                    state: RunState::Passed,
                    reason: None,
                    requested_by: "task:1".into(),
                    task_id: Some(f.task.clone()),
                    deploy: None,
                    verify: None,
                    note: None,
                    output: String::new(),
                    exit_code: Some(0),
                    started_at: Timestamp(1),
                    ended_at: Some(Timestamp(2)),
                    kind: yulius_domain::rollback::CdRunKind::Deploy,
                    source: None,
                    steps: Vec::new(),
                })
                .await?;
        }
        f.h.app
            .deps
            .store
            .transition_delivery(
                &DeliveryStage::PrOpen,
                &DeliveryRecord {
                    task_id: f.task.clone(),
                    stage: DeliveryStage::MergedIntegration,
                    pr_number: Some(PR),
                    updated_at: f.h.app.now(),
                },
            )
            .await?;
        if matches!(saw, WaitSaw::Merge | WaitSaw::OtherLine) {
            let state =
                f.h.app
                    .agent_wait(TOKEN, None, Some(&open), std::time::Duration::ZERO)
                    .await?;
            assert_eq!(state.stage, "merged_integration");
        }
        if saw == WaitSaw::Unchanged {
            let known = serde_json::to_value(f.h.app.agent_wait_state(TOKEN, None).await?)?;
            let state =
                f.h.app
                    .agent_wait(TOKEN, None, Some(&known), std::time::Duration::ZERO)
                    .await?;
            assert_eq!(state.stage, "merged_integration");
        }
        let mut said = Vec::new();
        for _ in 0..3 {
            said.extend(f.h.app.watch_prs(&WatchBounds::default()).await);
        }
        assert_eq!(said.len(), usize::from(!heard), "{saw:?}: {said:?}");
        assert_eq!(messages_typed(&f), usize::from(!heard), "{saw:?}");
    }
    Ok(())
}

/// AWK-004 with AWK-002: a merge the agent heard from its `yulius wait` is no news it awaits, also
/// before the watch's next pass recorded it: its Stop is not parked (Claude Code gets no
/// `continue: false`), and its open step goes on as before (ADR-0428) on Codex and Antigravity.
#[tokio::test]
async fn a_merge_a_wait_reported_parks_no_stop() -> TestResult {
    for agent in Agent::ALL {
        let f = fixture(agent).await?;
        attach(&f, &f.h.app, &f.h.internal).await?;
        let said = f.h.app.watch_prs(&WatchBounds::default()).await;
        assert!(said.is_empty(), "{said:?}");
        // What its wait knew while the pull request was open.
        let open = serde_json::to_value(f.h.app.agent_wait_state(TOKEN, None).await?)?;
        f.h.app
            .deps
            .store
            .transition_delivery(
                &DeliveryStage::PrOpen,
                &DeliveryRecord {
                    task_id: f.task.clone(),
                    stage: DeliveryStage::MergedIntegration,
                    pr_number: Some(PR),
                    updated_at: f.h.app.now(),
                },
            )
            .await?;
        f.h.app
            .agent_wait(TOKEN, None, Some(&open), std::time::Duration::ZERO)
            .await?;
        let reply = stop(&f, &f.h.internal).await?;
        assert!(reply["continue"].is_null(), "{agent:?}: {reply}");
        if agent != Agent::ClaudeCode {
            assert_eq!(reply["decision"], "block", "{agent:?}: {reply}");
        }
        assert_eq!(messages_typed(&f), 0, "{agent:?}");
    }
    Ok(())
}

/// An empty Claude Code transcript for `f`'s run, which the next attach replays and watches.
async fn claude_transcript(f: &Fixture) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let session = "awaited-wake-session";
    f.h.app
        .deps
        .store
        .set_attempt_session(&AttemptId::parse("at1")?, session)
        .await?;
    let home =
        f.h.app
            .config
            .data_dir
            .join("sandboxes")
            .join(f.sandbox.as_str())
            .join("home");
    let path =
        f.h.app
            .deps
            .harness
            .claude_transcript(&home, &f.worktree, session);
    std::fs::create_dir_all(path.parent().ok_or("transcript directory")?)?;
    // The goal its person set, as Claude Code records it.
    let set = json!({"type": "attachment",
        "timestamp": yulius_domain::time::format_rfc3339(f.h.app.now()),
        "attachment": {"type": "goal_status", "condition": "merged on green", "met": false,
            "sentinel": true}});
    std::fs::write(&path, format!("{set}\n"))?;
    Ok(path)
}

/// AWK-003: Claude Code's goal judge still answers the turn that ended to wait, with "not met":
/// that verdict starts no turn, so it leaves the task idle for the merge queue.
#[tokio::test]
async fn a_not_met_verdict_of_a_waiting_turn_leaves_the_task_idle() -> TestResult {
    use std::io::Write as _;
    let f = fixture(Agent::ClaudeCode).await?;
    let transcript = claude_transcript(&f).await?;
    let runtime = f.h.app.runtime(&f.task);
    let replayed = runtime.transcript_rounds();
    attach(&f, &f.h.app, &f.h.internal).await?;
    support::eventually(
        "the transcript replayed",
        std::time::Duration::from_secs(15),
        || async { runtime.transcript_rounds() >= replayed + 2 },
    )
    .await?;
    let sha = head(&f)?;
    f.h.app
        .deps
        .store
        .insert_ci_run(&running_run(&f.sandbox, "r1", &sha), &[])
        .await?;
    let reply = stop(&f, &f.h.internal).await?;
    assert_rests(&f, &reply, "r1");
    let idle = || async {
        f.h.app
            .deps
            .store
            .task(&f.task)
            .await
            .ok()
            .flatten()
            .and_then(|t| t.activity)
    };
    support::eventually(
        "the parked turn settles idle",
        std::time::Duration::from_secs(10),
        || async { idle().await.is_some_and(Activity::is_idle) },
    )
    .await?;
    let before = runtime.transcript_rounds();
    let mut file = std::fs::OpenOptions::new().append(true).open(&transcript)?;
    writeln!(
        file,
        "{}",
        json!({"type": "attachment",
            "timestamp": yulius_domain::time::format_rfc3339(f.h.app.now()),
            "attachment": {"type": "goal_status", "condition": "merged on green", "met": false}})
    )?;
    support::eventually(
        "the verdict read",
        std::time::Duration::from_secs(15),
        || async { runtime.transcript_rounds() >= before + 2 },
    )
    .await?;
    assert!(
        idle().await.is_some_and(Activity::is_idle),
        "{:?}",
        idle().await
    );
    assert_eq!(messages_typed(&f), 0);

    // A turn that begins after the park is followed as before: its "not met" while the task
    // reads idle makes it Working again (STA-004).
    f.h.clock.0.fetch_add(1_000, Ordering::SeqCst);
    let prompt = call(
        &f.h.internal,
        Method::POST,
        &format!("/hooks/{}/UserPromptSubmit", f.agent.as_str()),
        Some(json!({"prompt": "Look at the run again"})),
        &agent_creds(),
    )
    .await?;
    assert_eq!(prompt.status, 200, "{}", prompt.body);
    support::eventually(
        "the prompt's turn is working",
        std::time::Duration::from_secs(10),
        || async { idle().await == Some(Activity::Working) },
    )
    .await?;
    // That turn's end settled it idle without a verdict to wait for.
    f.h.app
        .deps
        .store
        .transition_task(
            &f.task,
            None,
            TaskStatus::Running,
            Some(Activity::Waiting),
            f.h.app.now(),
        )
        .await?;
    f.h.clock.0.fetch_add(1_000, Ordering::SeqCst);
    let before = runtime.transcript_rounds();
    writeln!(
        file,
        "{}",
        json!({"type": "attachment",
            "timestamp": yulius_domain::time::format_rfc3339(f.h.app.now()),
            "attachment": {"type": "goal_status", "condition": "merged on green", "met": false}})
    )?;
    support::eventually(
        "the later turn's verdict makes the task working",
        std::time::Duration::from_secs(15),
        || async {
            runtime.transcript_rounds() >= before + 2 && idle().await == Some(Activity::Working)
        },
    )
    .await?;
    Ok(())
}

struct Quiet(tokio::sync::oneshot::Receiver<RunEvent>);

#[async_trait::async_trait]
impl RunReader for Quiet {
    async fn next(&mut self) -> AppResult<Option<RunEvent>> {
        Ok((&mut self.0).await.ok())
    }
}

struct Recorder {
    typed: Typed,
    exit: Option<tokio::sync::oneshot::Sender<RunEvent>>,
}

#[async_trait::async_trait]
impl RunWriter for Recorder {
    async fn input(&mut self, bytes: &[u8]) -> AppResult<()> {
        self.typed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(bytes);
        Ok(())
    }

    async fn resize(&mut self, _: u16, _: u16) -> AppResult<()> {
        Ok(())
    }

    async fn signal(&mut self, _: RunSignal) -> AppResult<()> {
        self.shutdown(0).await
    }

    async fn shutdown(&mut self, _: u32) -> AppResult<()> {
        if let Some(exit) = self.exit.take() {
            let _ = exit.send(RunEvent::Exit(RunExit {
                code: Some(0),
                signal: None,
                spawn_failed: false,
                usage: None,
            }));
        }
        Ok(())
    }
}
