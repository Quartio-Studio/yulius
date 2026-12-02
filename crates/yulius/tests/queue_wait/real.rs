//! The reported state with real processes (supervisor → detached `yulius ptyhost` → fake agent):
//! a project's tasks queued behind a supertask that waits for a session nobody works in, across
//! a restart of the server. The queue is as it was; each task now says why it waits and what
//! clears it (SPEC-689 AC-1, AC-2).

use std::sync::Arc;
use std::time::Duration;

use yulius_app::context::App;
use yulius_app::lifecycle::NewTask;
use yulius_app::model::{TaskMode, TaskOrigin};
use yulius_app::ports::store::TaskStore;
use yulius_domain::harness::Harness;
use yulius_domain::ids::{SandboxId, TaskId, UserId};
use yulius_domain::task::{Activity, TaskStatus};

use crate::support::agents::FakeAgentOptions;
use crate::support::live::Live;
use crate::support::live::first_message::{ShiftedClock, data_dir, hooked, runtime, screen, stop};
use crate::support::live::pool::{ScriptedUsage, seed};
use crate::support::parking::{app_with_pulls_and_clock, status_of};
use crate::support::{TestResult, eventually};

type Error = Box<dyn std::error::Error>;

const HOUR: i64 = 3_600_000;
/// The default grace period before an idle session is parked: 30 minutes.
const GRACE_MS: u64 = 30 * 60 * 1000;
/// Free sessions, as on the instance that reported it (6 of 24 in use).
const SESSIONS: u32 = 24;

async fn create(
    app: &Arc<App>,
    sandbox: &SandboxId,
    user: &UserId,
    title: &str,
    supertask: bool,
    mode: TaskMode,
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
            mode,
            supertask,
        })
        .await?
        .id)
}

async fn number(app: &Arc<App>, id: &TaskId) -> Result<u32, Error> {
    Ok(TaskStore::task(app.deps.store.as_ref(), id)
        .await?
        .ok_or("task")?
        .number)
}

async fn queue_reason(app: &Arc<App>, id: &TaskId) -> Result<Option<String>, Error> {
    let task = TaskStore::task(app.deps.store.as_ref(), id)
        .await?
        .ok_or("task")?;
    Ok(app.task_summary(&task).await?.queue_reason)
}

/// A session whose turn ended and that waits for its person, with a plan left open (so Yulius
/// never parks it); then a supertask and a task after it. Both wait, as they did before
/// (SPEC-071), across a restart of the server and eight hours later, and each says why and what
/// clears it. The session is stopped: the supertask starts, and the task after it says that it
/// waits for the supertask, until the supertask ends.
#[test]
fn a_project_behind_a_session_that_waits_for_its_person_says_why() -> TestResult {
    let (_dir, data) = data_dir()?;
    // The server's clock starts nine hours behind and is moved forward: the real sessions keep
    // their pace.
    let clock = Arc::new(ShiftedClock::new(-9 * HOUR));
    let first = runtime()?;
    let (idle, sup, after, waits, queued_after) = first.block_on(async {
        let (app, _) =
            app_with_pulls_and_clock(&data, SESSIONS, GRACE_MS, clock.clone(), |_| {}).await?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let idle = create(&app, &sandbox, &user, "Idle", false, TaskMode::Prompt).await?;
        eventually("the first answer", Duration::from_secs(30), || async {
            screen(&app, &idle).contains("ECHO: Idle: answer with an echo")
        })
        .await?;
        eventually("the turn's end", Duration::from_secs(30), || async {
            status_of(&app, &idle).await.1 == Some(Activity::Waiting)
        })
        .await?;
        crate::support::pr_watch::leave_verification_step(&app, &idle).await?;
        let sup = create(&app, &sandbox, &user, "Harden", true, TaskMode::Prompt).await?;
        let after = create(&app, &sandbox, &user, "After", false, TaskMode::Prompt).await?;
        app.drain_queue_now().await;
        let (i, s) = (number(&app, &idle).await?, number(&app, &sup).await?);
        let waits = format!(
            "Supertask: it starts once #{i} is done, parked, stopped or closed, then runs \
             alone. #{i} waits for its person, @admin."
        );
        let queued_after = format!(
            "Queued after supertask #{s}, which runs alone in this project. #{s} itself waits \
             for #{i}. It starts when #{s} is done, parked, stopped or closed."
        );
        for (id, said) in [(&sup, &waits), (&after, &queued_after)] {
            assert_eq!(status_of(&app, id).await.0, Some(TaskStatus::Queued));
            assert_eq!(queue_reason(&app, id).await?.as_ref(), Some(said));
        }
        Ok::<_, Error>((idle, sup, after, waits, queued_after))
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
        // Eight hours later nobody has written to the idle session, and its open plan keeps
        // Yulius from parking it: the project still waits, and still says why.
        for wait in [0, 8 * HOUR] {
            clock.advance(wait);
            assert_eq!(app.park_idle_sessions_now().await, 0);
            app.drain_queue_now().await;
            for (id, said) in [(&sup, &waits), (&after, &queued_after)] {
                assert_eq!(
                    status_of(&app, id).await.0,
                    Some(TaskStatus::Queued),
                    "after a restart and {wait} ms more"
                );
                assert_eq!(queue_reason(&app, id).await?.as_ref(), Some(said));
            }
        }
        // What the reason names clears it: the session is stopped, and the supertask starts.
        stop(&app, &idle).await?;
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
        let s = number(&app, &sup).await?;
        let said = queue_reason(&app, &after).await?.ok_or("a reason")?;
        assert!(
            said.starts_with(&format!(
                "Queued after supertask #{s}, which runs alone in this project. #{s} "
            )) && said.ends_with(&format!(
                " It starts when #{s} is done, parked, stopped or closed."
            )),
            "{said}"
        );
        // The supertask ends: the task after it starts.
        stop(&app, &sup).await?;
        eventually(
            "the task after it to start",
            Duration::from_secs(60),
            || async { screen(&app, &after).contains("ECHO: After: answer with an echo") },
        )
        .await?;
        stop(&app, &after).await?;
        Ok::<_, Error>(())
    })?;
    second.shutdown_timeout(Duration::from_secs(5));
    Ok(())
}

/// QWT-002: a holder whose ended turn left a background shell reads as working. The goal turn
/// of a task ends with its goal achieved and a shell running: a supertask waits for it, as
/// before, and says that the task works. Once the shell ended and the task is Done, the
/// supertask starts.
#[test]
fn a_supertask_behind_a_background_shell_says_that_the_task_works() -> TestResult {
    let fake = yulius_ptyhost::test_support::locate_fake_agent()
        .ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = data_dir()?;
    let rt = runtime()?;
    rt.block_on(async {
        // Long enough for every check below to be made while the shell runs.
        let agent = FakeAgentOptions {
            goal_background: Some(12),
            ..hooked()
        };
        let (app, _) = Live {
            usage: Arc::new(ScriptedUsage::default()),
            ..Live::new(Some(&fake), agent)
        }
        .start(&data, 0, |config| config.max_live_sessions = SESSIONS)
        .await?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let goal = create(&app, &sandbox, &user, "Server", false, TaskMode::Goal).await?;
        eventually("the achieved goal", Duration::from_secs(90), || async {
            screen(&app, &goal).contains("Goal achieved")
        })
        .await?;
        let shells = || {
            let (app, goal) = (Arc::clone(&app), goal.clone());
            async move {
                let task = TaskStore::task(app.deps.store.as_ref(), &goal)
                    .await
                    .ok()
                    .flatten()?;
                app.task_summary(&task).await.ok()?.background_shells
            }
        };
        eventually("one background shell", Duration::from_secs(20), || async {
            shells().await == Some(1)
        })
        .await?;
        let sup = create(&app, &sandbox, &user, "Harden", true, TaskMode::Prompt).await?;
        app.drain_queue_now().await;
        let said = queue_reason(&app, &sup).await?;
        assert_eq!(status_of(&app, &sup).await.0, Some(TaskStatus::Queued));
        assert!(
            !screen(&app, &goal).contains("BACKGROUND DONE"),
            "the shell still runs"
        );
        let g = number(&app, &goal).await?;
        assert_eq!(
            said,
            Some(format!(
                "Supertask: it starts once #{g} is done, parked, stopped or closed, then runs \
                 alone. #{g} is working."
            ))
        );
        eventually("the shell's end", Duration::from_secs(30), || async {
            screen(&app, &goal).contains("BACKGROUND DONE")
        })
        .await?;
        eventually("Done without shells", Duration::from_secs(20), || async {
            shells().await == Some(0) && status_of(&app, &goal).await.1 == Some(Activity::Done)
        })
        .await?;
        app.drain_queue_now().await;
        eventually(
            "the supertask to start",
            Duration::from_secs(60),
            || async { status_of(&app, &sup).await.0 == Some(TaskStatus::Running) },
        )
        .await?;
        for id in [&sup, &goal] {
            stop(&app, id).await?;
        }
        Ok::<_, Error>(())
    })?;
    rt.shutdown_timeout(Duration::from_secs(5));
    Ok(())
}
