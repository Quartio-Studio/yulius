//! The reported state with real processes (supervisor → detached `yulius ptyhost` → fake agent):
//! a project's tasks queued behind a supertask that waits for a session nobody works in, across
//! a restart of the server (SPEC-689 AC-1).

use std::sync::Arc;
use std::time::Duration;

use yulius_app::context::App;
use yulius_app::lifecycle::NewTask;
use yulius_app::model::{TaskMode, TaskOrigin};
use yulius_app::ports::store::TaskStore;
use yulius_domain::harness::Harness;
use yulius_domain::ids::{SandboxId, TaskId, UserId};
use yulius_domain::task::{Activity, TaskStatus};

use crate::support::live::first_message::{ShiftedClock, data_dir, runtime, screen, stop};
use crate::support::live::pool::seed;
use crate::support::parking::{app_with_pulls_and_clock, status_of};
use crate::support::{TestResult, eventually};

type Error = Box<dyn std::error::Error>;

const HOUR: i64 = 3_600_000;
/// The default grace period: 30 minutes.
const GRACE_MS: u64 = 30 * 60 * 1000;
/// Free sessions, as on the instance that reported it (6 of 24 in use).
const SESSIONS: u32 = 24;

async fn create(
    app: &Arc<App>,
    sandbox: &SandboxId,
    user: &UserId,
    title: &str,
    supertask: bool,
) -> Result<TaskId, Error> {
    Ok(app
        .create_task_internal(NewTask {
            sandbox: sandbox.clone(),
            created_by: user.clone(),
            prompt: format!("{title}: answer with an echo"),
            harness: Harness::ClaudeCode,
            title: Some(title.into()),
            workflow_id: None,
            steps: Vec::new(),
            model: None,
            effort: None,
            origin: TaskOrigin::Ui,
            automation_run: None,
            start: true,
            mode: TaskMode::Prompt,
            supertask,
        })
        .await?
        .id)
}

async fn queue_reason(app: &Arc<App>, id: &TaskId) -> Result<Option<String>, Error> {
    let task = TaskStore::task(app.deps.store.as_ref(), id)
        .await?
        .ok_or("task")?;
    Ok(app.task_summary(&task).await?.queue_reason)
}

/// A session whose turn ended and that waits for its person, with a plan left open (so Yulius
/// never parks it); then a supertask and a task after it. Within the grace period both wait,
/// also across a restart, which reattaches the session and changes nothing. Eight hours later
/// nobody has written to the session: the supertask starts, and the task after it says that it
/// waits for the supertask, until the supertask ends.
#[test]
fn a_project_no_longer_stands_behind_a_session_that_waits_for_its_person() -> TestResult {
    let (_dir, data) = data_dir()?;
    // The server's clock starts nine hours behind and is moved forward: the real sessions keep
    // their pace.
    let clock = Arc::new(ShiftedClock::new(-9 * HOUR));
    let first = runtime()?;
    let (idle, sup, after) = first.block_on(async {
        let (app, _) =
            app_with_pulls_and_clock(&data, SESSIONS, GRACE_MS, clock.clone(), |_| {}).await?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let idle = create(&app, &sandbox, &user, "Idle", false).await?;
        eventually("the first answer", Duration::from_secs(30), || async {
            screen(&app, &idle).contains("ECHO: Idle: answer with an echo")
        })
        .await?;
        eventually("the turn's end", Duration::from_secs(30), || async {
            status_of(&app, &idle).await.1 == Some(Activity::Waiting)
        })
        .await?;
        crate::support::pr_watch::leave_verification_step(&app, &idle).await?;
        let sup = create(&app, &sandbox, &user, "Harden", true).await?;
        let after = create(&app, &sandbox, &user, "After", false).await?;
        app.drain_queue_now().await;
        for id in [&sup, &after] {
            assert_eq!(
                status_of(&app, id).await.0,
                Some(TaskStatus::Queued),
                "within the grace period the project waits"
            );
        }
        Ok::<_, Error>((idle, sup, after))
    })?;
    // The server stops: every task of its runtime is dropped, the session lives on.
    first.shutdown_timeout(Duration::from_secs(5));

    let second = runtime()?;
    second.block_on(async {
        let (app, _) =
            app_with_pulls_and_clock(&data, SESSIONS, GRACE_MS, clock.clone(), |_| {}).await?;
        app.reconcile().await?;
        app.drain_queue_now().await;
        assert_eq!(
            status_of(&app, &idle).await,
            (Some(TaskStatus::Running), Some(Activity::Waiting)),
            "the session is reattached"
        );
        for id in [&sup, &after] {
            assert_eq!(
                status_of(&app, id).await.0,
                Some(TaskStatus::Queued),
                "a restart changes nothing"
            );
        }
        // Eight hours later nobody has written to the idle session, and its open plan keeps
        // Yulius from parking it.
        clock.advance(8 * HOUR);
        assert_eq!(app.park_idle_sessions_now().await, 0);
        assert_eq!(
            status_of(&app, &idle).await.0,
            Some(TaskStatus::Running),
            "the session is kept"
        );
        app.drain_queue_now().await;
        eventually(
            "the supertask to start",
            Duration::from_secs(60),
            || async { screen(&app, &sup).contains("ECHO: Harden: answer with an echo") },
        )
        .await?;
        // The task after it waits for the supertask, and says so.
        app.drain_queue_now().await;
        assert_eq!(status_of(&app, &after).await.0, Some(TaskStatus::Queued));
        let number = |id: &TaskId| {
            let (app, id) = (Arc::clone(&app), id.clone());
            async move {
                TaskStore::task(app.deps.store.as_ref(), &id)
                    .await
                    .ok()
                    .flatten()
                    .map(|task| task.number)
            }
        };
        let supertask = number(&sup).await.ok_or("the supertask")?;
        let reason = queue_reason(&app, &after).await?.ok_or("a reason")?;
        assert!(
            reason.starts_with(&format!("Queued after supertask #{supertask},")),
            "{reason}"
        );
        // The supertask ends: the task after it starts.
        stop(&app, &sup).await?;
        eventually(
            "the task after it to start",
            Duration::from_secs(60),
            || async { screen(&app, &after).contains("ECHO: After: answer with an echo") },
        )
        .await?;
        for id in [&idle, &after] {
            stop(&app, id).await?;
        }
        Ok::<_, Error>(())
    })?;
    second.shutdown_timeout(Duration::from_secs(5));
    Ok(())
}
