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

use crate::support::agents::FakeAgentOptions;
use crate::support::gated::GatedHost;
use crate::support::live::Live;
use crate::support::live::first_message::{ShiftedClock, data_dir, hooked, runtime, screen, stop};
use crate::support::live::pool::{ScriptedUsage, seed};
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
    create_as(app, sandbox, user, title, supertask, TaskMode::Prompt).await
}

async fn create_as(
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

/// QWT-001: an ended turn that left a background shell still works. The goal turn of a task
/// ends with its goal achieved and a shell running; with a grace period of 1 ms only the shell
/// keeps a supertask waiting, which says that the task works. Once the shell ended and the task
/// is Done, the supertask starts.
#[test]
fn a_supertask_waits_for_a_background_shell_an_ended_turn_left() -> TestResult {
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
        .start(&data, 0, |config| {
            config.max_live_sessions = SESSIONS;
            config.park_after_ms = 1;
        })
        .await?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let goal = create_as(&app, &sandbox, &user, "Server", false, TaskMode::Goal).await?;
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
        let sup = create(&app, &sandbox, &user, "Harden", true).await?;
        app.drain_queue_now().await;
        let waits = queue_reason(&app, &sup).await?.ok_or("a reason")?;
        assert_eq!(status_of(&app, &sup).await.0, Some(TaskStatus::Queued));
        assert!(
            !screen(&app, &goal).contains("BACKGROUND DONE"),
            "the shell still runs"
        );
        assert!(waits.contains(" is working."), "{waits}");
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

/// A hooked app on a host whose look at a session's background work the test can silence.
async fn gated(
    data: &std::path::Path,
    port: u16,
    agent: FakeAgentOptions,
    clock: Arc<dyn yulius_app::ports::Clock>,
    grace_ms: u64,
) -> Result<(Arc<App>, u16, Arc<GatedHost>), Error> {
    let fake = yulius_ptyhost::test_support::locate_fake_agent()
        .ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let host = Arc::new(GatedHost::new(std::path::PathBuf::from(env!(
        "CARGO_BIN_EXE_yulius"
    ))));
    let (app, port) = Live {
        usage: Arc::new(ScriptedUsage::default()),
        host: Some(host.clone()),
        clock,
        ..Live::new(Some(&fake), agent)
    }
    .start(data, port, |config| {
        config.max_live_sessions = SESSIONS;
        config.park_after_ms = grace_ms;
    })
    .await?;
    Ok((app, port, host))
}

/// The background shells the task's summary shows: `None` while they are not known.
async fn shells(app: &Arc<App>, id: &TaskId) -> Option<u32> {
    let task = TaskStore::task(app.deps.store.as_ref(), id)
        .await
        .ok()
        .flatten()?;
    app.task_summary(&task).await.ok()?.background_shells
}

fn answering() -> FakeAgentOptions {
    FakeAgentOptions {
        answers_first_message: true,
        ..hooked()
    }
}

/// A task whose agent answered its first message and waits for its person.
async fn answered(
    app: &Arc<App>,
    sandbox: &SandboxId,
    user: &UserId,
    title: &str,
) -> Result<TaskId, Error> {
    let id = create(app, sandbox, user, title, false).await?;
    eventually("the first answer", Duration::from_secs(30), || async {
        screen(app, &id).contains(&format!("ECHO: {title}: answer with an echo"))
    })
    .await?;
    eventually("the turn's end", Duration::from_secs(30), || async {
        status_of(app, &id).await.1 == Some(Activity::Waiting)
    })
    .await?;
    Ok(id)
}

/// QWT-001: background work that is not counted yet reads as work, a Done session's too. A
/// task's goal is achieved; the server restarts, and its look at the reattached session gives no
/// answer: its shells are not known. A supertask created now waits for it. Once a look answers
/// (nothing runs) the Done session holds nothing, and the supertask starts.
#[test]
fn a_restart_does_not_start_a_supertask_beside_work_it_has_not_counted() -> TestResult {
    let (_dir, data) = data_dir()?;
    let clock = || Arc::new(yulius::wiring::clock::SystemClock);
    let first = runtime()?;
    let (goal, sandbox, user, port) = first.block_on(async {
        let (app, port, _host) = gated(&data, 0, hooked(), clock(), 1).await?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let goal = create_as(&app, &sandbox, &user, "Server", false, TaskMode::Goal).await?;
        eventually("the achieved goal", Duration::from_secs(90), || async {
            status_of(&app, &goal).await.1 == Some(Activity::Done)
        })
        .await?;
        Ok::<_, Error>((goal, sandbox, user, port))
    })?;
    first.shutdown_timeout(Duration::from_secs(5));

    let second = runtime()?;
    second.block_on(async {
        // The same port: the session's hooks reach the new server.
        let (app, _, host) = gated(&data, port, hooked(), clock(), 1).await?;
        host.silence_work_probe(true);
        app.reconcile().await?;
        assert_eq!(
            status_of(&app, &goal).await,
            (Some(TaskStatus::Running), Some(Activity::Done)),
            "the session is reattached"
        );
        let sup = create(&app, &sandbox, &user, "Harden", true).await?;
        app.drain_queue_now().await;
        assert_eq!(shells(&app, &goal).await, None, "not counted");
        assert_eq!(
            status_of(&app, &sup).await.0,
            Some(TaskStatus::Queued),
            "what is not counted yet reads as work"
        );
        let waits = queue_reason(&app, &sup).await?.ok_or("a reason")?;
        assert!(waits.contains(" is working."), "{waits}");
        // A look answers: nothing runs in the Done session.
        host.silence_work_probe(false);
        eventually("the session counted", Duration::from_secs(20), || async {
            shells(&app, &goal).await == Some(0)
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
    second.shutdown_timeout(Duration::from_secs(5));
    Ok(())
}

/// QWT-001: lines that stay unread hold for a minute from the watch's start, however often the
/// look at the session answers. A session without a transcript waits for its person; the clock
/// moves eight hours and the server restarts. Its lines cannot be read, so for a minute it is
/// not known what it left going on, and the supertask waits; after that minute the session is
/// one that only waits for its person, and the supertask starts.
#[test]
fn lines_that_stay_unread_hold_for_a_minute_from_the_watchs_start() -> TestResult {
    let (_dir, data) = data_dir()?;
    let clock = Arc::new(ShiftedClock::new(-9 * HOUR));
    // Hooks, and no transcript.
    let agent = || FakeAgentOptions {
        answers_first_message: true,
        hooks: true,
        ..FakeAgentOptions::default()
    };
    let first = runtime()?;
    let (idle, sup, port) = first.block_on(async {
        let (app, port, _host) = gated(&data, 0, agent(), clock.clone(), GRACE_MS).await?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let idle = answered(&app, &sandbox, &user, "Idle").await?;
        let sup = create(&app, &sandbox, &user, "Harden", true).await?;
        app.drain_queue_now().await;
        assert_eq!(status_of(&app, &sup).await.0, Some(TaskStatus::Queued));
        Ok::<_, Error>((idle, sup, port))
    })?;
    first.shutdown_timeout(Duration::from_secs(5));
    clock.advance(8 * HOUR);

    let second = runtime()?;
    second.block_on(async {
        let (app, _, host) = gated(&data, port, agent(), clock.clone(), GRACE_MS).await?;
        app.reconcile().await?;
        let counted = |known: bool| {
            let (app, idle) = (Arc::clone(&app), idle.clone());
            async move { shells(&app, &idle).await.is_some() == known }
        };
        // Its shells are counted within seconds; its lines stay unread.
        eventually("the session counted", Duration::from_secs(20), || {
            counted(true)
        })
        .await?;
        app.drain_queue_now().await;
        assert_eq!(
            status_of(&app, &sup).await.0,
            Some(TaskStatus::Queued),
            "its lines were not read: not known for a minute"
        );
        clock.advance(61_000);
        // A look answers after that minute too: the bound is the watch's start, not the last
        // answer.
        host.silence_work_probe(true);
        eventually("a look without an answer", Duration::from_secs(20), || {
            counted(false)
        })
        .await?;
        host.silence_work_probe(false);
        eventually(
            "an answer after the minute",
            Duration::from_secs(20),
            || counted(true),
        )
        .await?;
        app.drain_queue_now().await;
        eventually(
            "the supertask to start",
            Duration::from_secs(60),
            || async { screen(&app, &sup).contains("ECHO: Harden: answer with an echo") },
        )
        .await?;
        for id in [&sup, &idle] {
            stop(&app, id).await?;
        }
        Ok::<_, Error>(())
    })?;
    second.shutdown_timeout(Duration::from_secs(5));
    Ok(())
}

/// QWT-001: a look that gives no answer reads as work for a minute from the last one that did.
/// The session's watch began two minutes ago and a look answered since; then the looks give no
/// answer. A supertask created now waits; a minute later the session is counted as the list
/// counts it, with nothing running, and the supertask starts.
#[test]
fn a_look_without_an_answer_holds_for_a_minute_from_the_last_answer() -> TestResult {
    let (_dir, data) = data_dir()?;
    let clock = Arc::new(ShiftedClock::new(-HOUR));
    let rt = runtime()?;
    rt.block_on(async {
        let (app, _, host) = gated(&data, 0, answering(), clock.clone(), 1).await?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let idle = answered(&app, &sandbox, &user, "Idle").await?;
        let counted = |known: bool| {
            let (app, idle) = (Arc::clone(&app), idle.clone());
            async move { shells(&app, &idle).await.is_some() == known }
        };
        eventually("a first answer", Duration::from_secs(20), || counted(true)).await?;
        // The watch's start is two minutes old; a look answers after that.
        clock.advance(120_000);
        host.silence_work_probe(true);
        eventually("a look without an answer", Duration::from_secs(20), || {
            counted(false)
        })
        .await?;
        host.silence_work_probe(false);
        eventually("an answer after it", Duration::from_secs(20), || {
            counted(true)
        })
        .await?;
        host.silence_work_probe(true);
        eventually("no answer again", Duration::from_secs(20), || {
            counted(false)
        })
        .await?;

        let sup = create(&app, &sandbox, &user, "Harden", true).await?;
        app.drain_queue_now().await;
        assert_eq!(
            status_of(&app, &sup).await.0,
            Some(TaskStatus::Queued),
            "no answer: not known for a minute from the last one"
        );
        clock.advance(61_000);
        app.drain_queue_now().await;
        eventually(
            "the supertask to start",
            Duration::from_secs(60),
            || async { screen(&app, &sup).contains("ECHO: Harden: answer with an echo") },
        )
        .await?;
        for id in [&sup, &idle] {
            stop(&app, id).await?;
        }
        Ok::<_, Error>(())
    })?;
    rt.shutdown_timeout(Duration::from_secs(5));
    Ok(())
}

/// QWT-001: an ended turn that left a dynamic workflow running still works. The session's agent
/// launches a workflow and ends its turn; with a grace period of 1 ms only the workflow keeps a
/// supertask waiting, which says that the task works. Once the task is stopped the supertask
/// starts.
#[test]
fn a_supertask_waits_for_a_workflow_an_ended_turn_left() -> TestResult {
    let (_dir, data) = data_dir()?;
    let rt = runtime()?;
    rt.block_on(async {
        let clock = Arc::new(yulius::wiring::clock::SystemClock);
        let (app, _, _host) = gated(&data, 0, answering(), clock, 1).await?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let flows = answered(&app, &sandbox, &user, "Audit").await?;
        app.send_input(&flows, b"/workflow\r").await?;
        eventually("the workflow, read", Duration::from_secs(30), || async {
            app.dynamic_workflows(&flows).len() == 1
        })
        .await?;
        eventually(
            "the launching turn's end",
            Duration::from_secs(30),
            || async { status_of(&app, &flows).await.1 == Some(Activity::Waiting) },
        )
        .await?;
        eventually("the session counted", Duration::from_secs(20), || async {
            shells(&app, &flows).await.is_some()
        })
        .await?;
        let sup = create(&app, &sandbox, &user, "Harden", true).await?;
        app.drain_queue_now().await;
        assert_eq!(app.dynamic_workflows(&flows).len(), 1, "it still runs");
        assert_eq!(status_of(&app, &sup).await.0, Some(TaskStatus::Queued));
        let waits = queue_reason(&app, &sup).await?.ok_or("a reason")?;
        assert!(waits.contains(" is working."), "{waits}");
        stop(&app, &flows).await?;
        eventually(
            "the supertask to start",
            Duration::from_secs(60),
            || async { screen(&app, &sup).contains("ECHO: Harden: answer with an echo") },
        )
        .await?;
        stop(&app, &sup).await?;
        Ok::<_, Error>(())
    })?;
    rt.shutdown_timeout(Duration::from_secs(5));
    Ok(())
}
