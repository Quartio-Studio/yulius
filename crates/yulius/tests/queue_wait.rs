//! Why a queued task waits (SPEC-689): every queued task says what it waits for and what clears
//! the wait, in its summary, the project's list and the tools. The rule that makes a task wait
//! behind a supertask is as it was (SPEC-071); only what is said of it is new.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::support::host::ScriptedHost;
use crate::support::{
    Creds, Harness, HarnessOptions, TestResult, add_sandbox, call, harness_configured,
    harness_with, hold_point, perms, point_reached, seed_live_attempt, seed_task, user_with_token,
};
use yulius_app::model::TaskRecord;
use yulius_app::ports::session::BackgroundProbe;
use yulius_app::ports::store::{AttemptUpdate, TaskStore};
use yulius_app::queue_starts::{SlowStart, slow_start_reason};
use yulius_app::race::Point;
use yulius_app::supervisor::RunStart;
use yulius_domain::ids::{AttemptId, TaskId};
use yulius_domain::task::{Activity, AttemptState, StopReason, TaskStatus};

mod real;
mod tools;

type Error = Box<dyn std::error::Error>;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

/// Sandbox `s1` where alice and carol may write, with free sessions.
async fn world() -> Result<(Harness, Creds, Creds), Error> {
    people(harness_configured(|c| c.max_live_sessions = 24)?).await
}

async fn people(h: Harness) -> Result<(Harness, Creds, Creds), Error> {
    crate::support::exhausted_subscription(&h).await?;
    add_sandbox(&h, "s1", "studio", 20000).await?;
    let alice = user_with_token(&h, "u-alice", "alice", false).await?;
    let carol = user_with_token(&h, "u-carol", "carol", false).await?;
    for login in ["alice", "carol"] {
        h.github
            .set_perm(login, "Quartio-Studio/studio", perms("write"));
    }
    Ok((h, alice, carol))
}

/// [`world`] whose sessions answer Yulius's look at their background work with `probe`.
async fn world_probed(
    probe: &Arc<Mutex<BackgroundProbe>>,
) -> Result<(Harness, Creds, Creds), Error> {
    let answers = Arc::clone(probe);
    let host = ScriptedHost {
        background_probe: Some(Box::new(move |_| {
            Some(
                answers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
            )
        })),
        ..ScriptedHost::default()
    };
    people(harness_with(HarnessOptions {
        session_host: Some(Arc::new(host)),
        configure: Some(Box::new(|c| c.max_live_sessions = 24)),
        ..HarnessOptions::default()
    })?)
    .await
}

/// A task of carol whose turn ended, with an open plan and a live run whose process the probe
/// can be asked about.
async fn idle_probed(h: &Harness, id: &str) -> Result<TaskRecord, Error> {
    use yulius_app::model::{AttemptRecord, LaunchKind};
    let task = seed_task(h, id, "s1", "u-carol", TaskStatus::Running, None).await?;
    h.store
        .insert_attempt(&AttemptRecord {
            id: AttemptId::parse(&format!("a-{id}"))?,
            task_id: task.id.clone(),
            seq: 1,
            harness: yulius_domain::harness::Harness::ClaudeCode,
            account_id: None,
            provider_session_id: None,
            launch_kind: LaunchKind::New,
            model: None,
            state: AttemptState::Live,
            run_dir: "/nonexistent/run".into(),
            token_hash: h.app.deps.crypto.sha256_hex(id.as_bytes()),
            host_token: h.app.deps.crypto.seal(&[1u8; 32])?,
            ptyhost_pid: None,
            child_pid: Some(4242),
            started_at: h.app.now(),
            ended_at: None,
            exit_code: None,
            exit_reason: None,
        })
        .await?;
    h.store
        .set_activity(&task.id, Some(Activity::Waiting), h.app.now())
        .await?;
    crate::support::pr_watch::leave_verification_step(&h.app, &task.id).await?;
    Ok(h.store.task(&task.id).await?.ok_or("task")?)
}

/// A task of `user` with a live run, as the list shows it after `activity`.
async fn live(
    h: &Harness,
    id: &str,
    user: &str,
    status: TaskStatus,
    activity: Option<Activity>,
) -> Result<TaskRecord, Error> {
    let task = seed_task(h, id, "s1", user, status, None).await?;
    seed_live_attempt(h, id, &format!("tok-{id}")).await?;
    h.store
        .set_activity(&task.id, activity, h.app.now())
        .await?;
    Ok(h.store.task(&task.id).await?.ok_or("task")?)
}

async fn create(h: &Harness, creds: &Creds, body: Value) -> Result<TaskRecord, Error> {
    let r = call(
        &h.router,
        Method::POST,
        "/api/sandboxes/s1/tasks",
        Some(body),
        creds,
    )
    .await?;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let id = TaskId::parse(r.body["id"].as_str().ok_or("id")?)?;
    Ok(h.store.task(&id).await?.ok_or("task")?)
}

async fn supertask(h: &Harness, creds: &Creds) -> Result<TaskRecord, Error> {
    create(
        h,
        creds,
        json!({"prompt": "Harden the whole app", "supertask": true}),
    )
    .await
}

/// A supertask of `creds`'s person that runs, its agent in `activity`.
async fn running_supertask(
    h: &Harness,
    creds: &Creds,
    activity: Activity,
) -> Result<TaskRecord, Error> {
    let s = supertask(h, creds).await?;
    // Whatever its start in this instance came to (it cannot launch): it runs.
    assert!(
        h.store
            .transition_task(
                &s.id,
                None,
                TaskStatus::Running,
                Some(activity),
                h.app.now(),
            )
            .await?
    );
    seed_live_attempt(h, s.id.as_str(), &format!("tok-{}", s.id)).await?;
    Ok(h.store.task(&s.id).await?.ok_or("task")?)
}

/// Offers `task` a session as the queue does. The in-memory instance cannot launch, so a task
/// the hold lets through leaves `queued` (it fails to start); one it keeps stays.
async fn offered(h: &Harness, task: &TaskRecord) -> Result<TaskStatus, Error> {
    let _ = h
        .app
        .start_run(&task.id, RunStart::Fresh { prompt: None }, None)
        .await;
    Ok(h.store.task(&task.id).await?.ok_or("task")?.status)
}

async fn summary(h: &Harness, creds: &Creds, task: &TaskRecord) -> Result<Value, Error> {
    Ok(call(
        &h.router,
        Method::GET,
        &format!("/api/tasks/{}", task.id),
        None,
        creds,
    )
    .await?
    .body)
}

async fn held_by(h: &Harness, creds: &Creds, task: &TaskRecord) -> Result<Value, Error> {
    Ok(summary(h, creds, task).await?["held_by"].clone())
}

/// The task's `queue_reason`, as its summary says it.
async fn reason(h: &Harness, creds: &Creds, task: &TaskRecord) -> Result<Value, Error> {
    Ok(summary(h, creds, task).await?["queue_reason"].clone())
}

/// The row of `task` in its project's list, as `creds`'s person reads it.
async fn listed(h: &Harness, creds: &Creds, task: &TaskRecord) -> Result<Value, Error> {
    let list = call(
        &h.router,
        Method::GET,
        "/api/sandboxes/s1/tasks",
        None,
        creds,
    )
    .await?;
    Ok(list
        .body
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == task.id.as_str()))
        .cloned()
        .ok_or("listed")?)
}

fn later(h: &Harness, ms: i64) {
    h.clock.0.fetch_add(ms, Ordering::SeqCst);
}

/// SPEC-689 QWT-001, QWT-002 (AC-1): every queued task's summary says why it waits and what
/// clears it, naming each holder by number with what it is doing, in the task's own summary and
/// in the project's list alike; no task's title or request is in it.
#[tokio::test]
async fn every_queued_task_says_why_it_waits() -> TestResult {
    let (h, alice, carol) = world().await?;
    let idle = live(
        &h,
        "t-idle",
        "u-carol",
        TaskStatus::Running,
        Some(Activity::Waiting),
    )
    .await?;
    crate::support::pr_watch::leave_verification_step(&h.app, &idle.id).await?;
    let s = supertask(&h, &carol).await?;
    let b = create(&h, &alice, json!({"prompt": "Small fix"})).await?;
    h.app.drain_queue_now().await;
    let waits = format!(
        "Supertask: it starts once #{idle} is done, parked, stopped or closed, then runs alone. \
         #{idle} waits for its person, @carol.",
        idle = idle.number
    );
    let after = format!(
        "Queued after supertask #{s}, which runs alone in this project. #{s} itself waits for \
         #{idle}. It starts when #{s} is done, parked, stopped or closed.",
        s = s.number,
        idle = idle.number
    );
    for (task, said, holder) in [(&s, &waits, idle.number), (&b, &after, s.number)] {
        let own = summary(&h, &alice, task).await?;
        assert_eq!(own["status"], "queued", "{own}");
        assert_eq!(own["queue_reason"], json!(said), "#{}", task.number);
        assert_eq!(own["held_by"], json!([holder]));
        let row = listed(&h, &alice, task).await?;
        assert_eq!(row["queue_reason"], own["queue_reason"]);
        assert_eq!(row["held_by"], own["held_by"]);
        for words in ["Harden", "Small fix", "task t-idle"] {
            assert!(!said.contains(words), "{said}");
        }
    }
    // The supertask runs: the task after it names it as working, and once its turn ended and it
    // waits for its person, as that.
    h.store
        .transition_task(
            &s.id,
            None,
            TaskStatus::Running,
            Some(Activity::Working),
            h.app.now(),
        )
        .await?;
    seed_live_attempt(&h, s.id.as_str(), "tok-super").await?;
    assert_eq!(
        reason(&h, &alice, &b).await?,
        json!(format!(
            "Queued after supertask #{s}, which runs alone in this project. #{s} is working. \
             It starts when #{s} is done, parked, stopped or closed.",
            s = s.number
        ))
    );
    h.store
        .set_activity(&s.id, Some(Activity::Waiting), h.app.now())
        .await?;
    crate::support::pr_watch::leave_verification_step(&h.app, &s.id).await?;
    later(&h, 8 * HOUR);
    assert_eq!(
        reason(&h, &alice, &b).await?,
        json!(format!(
            "Queued after supertask #{s}, which runs alone in this project. #{s} waits for its \
             person, @carol. It starts when #{s} is done, parked, stopped or closed.",
            s = s.number
        ))
    );
    Ok(())
}

/// QWT-005 (AC-2): the supertask's rule is as it was (SPEC-071). A supertask waits for a session
/// whose turn ended and that waits for its person, however long, and says so; a Done session
/// holds nothing; once the session's run ended the supertask is offered its session.
#[tokio::test]
async fn the_supertasks_rule_is_as_it_was() -> TestResult {
    let (h, _alice, carol) = world().await?;
    let idle = live(
        &h,
        "t-idle",
        "u-carol",
        TaskStatus::Running,
        Some(Activity::Waiting),
    )
    .await?;
    crate::support::pr_watch::leave_verification_step(&h.app, &idle.id).await?;
    // A session whose goal was achieved holds nothing.
    live(
        &h,
        "t-done",
        "u-carol",
        TaskStatus::Running,
        Some(Activity::Done),
    )
    .await?;
    let s = supertask(&h, &carol).await?;
    for wait in [0, 30 * MINUTE, 8 * HOUR] {
        later(&h, wait);
        assert_eq!(
            held_by(&h, &carol, &s).await?,
            json!([idle.number]),
            "after {wait} ms more"
        );
        assert_eq!(offered(&h, &s).await?, TaskStatus::Queued);
    }
    assert_eq!(
        reason(&h, &carol, &s).await?,
        json!(format!(
            "Supertask: it starts once #{idle} is done, parked, stopped or closed, then runs \
             alone. #{idle} waits for its person, @carol.",
            idle = idle.number
        ))
    );
    // The session is stopped and its run ends: nothing holds the supertask any more.
    h.store
        .transition_task(
            &idle.id,
            None,
            TaskStatus::Stopped(StopReason::Cancelled),
            None,
            h.app.now(),
        )
        .await?;
    assert_eq!(
        held_by(&h, &carol, &s).await?,
        json!([idle.number]),
        "until its run ended"
    );
    assert!(
        h.store
            .transition_attempt(
                &AttemptId::parse("a-t-idle")?,
                AttemptState::Exited,
                &AttemptUpdate {
                    ended_at: Some(h.app.now()),
                    ..AttemptUpdate::default()
                },
            )
            .await?
    );
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));
    assert_eq!(reason(&h, &carol, &s).await?, "Starting: a session is free");
    assert_ne!(offered(&h, &s).await?, TaskStatus::Queued);
    Ok(())
}

/// QWT-002: a holder whose turn ended reads as working while something of it still goes on (a
/// background shell, a `yulius wait`, a staging outcome or pull request news its agent is still
/// to be told), and as waiting for its person once nothing does. It holds either way (QWT-005).
#[tokio::test]
async fn a_holder_whose_ended_turn_left_something_going_on_reads_as_working() -> TestResult {
    use yulius_app::delivery::DeliveryRecord;
    use yulius_app::ports::store_ext::{DeliveryStore, StagingRequestRecord, StagingStore};
    use yulius_app::pr_watch::WatchBounds;
    use yulius_domain::delivery::DeliveryStage;
    use yulius_domain::staging::StagingState;

    let probe = Arc::new(Mutex::new(BackgroundProbe::default()));
    let (h, _alice, carol) = world_probed(&probe).await?;
    let idle = idle_probed(&h, "t-idle").await?;
    let s = supertask(&h, &carol).await?;
    let look = |shells: u32, waits: u32| {
        *probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = BackgroundProbe {
            shells,
            waits,
            ..BackgroundProbe::default()
        };
    };
    let says = |doing: &str| {
        json!(format!(
            "Supertask: it starts once #{idle} is done, parked, stopped or closed, then runs \
             alone. #{idle} {doing}.",
            idle = idle.number
        ))
    };
    let waits_for_person = says("waits for its person, @carol");
    let working = says("is working");

    h.app.probe_idle_shells(&idle.id).await;
    assert_eq!(reason(&h, &carol, &s).await?, waits_for_person);
    // A background shell, then a `yulius wait`.
    for (shells, waits) in [(1, 0), (0, 1)] {
        look(shells, waits);
        h.app.probe_idle_shells(&idle.id).await;
        assert_eq!(
            reason(&h, &carol, &s).await?,
            working,
            "{shells} shells, {waits} waits"
        );
        look(0, 0);
        h.app.probe_idle_shells(&idle.id).await;
        assert_eq!(reason(&h, &carol, &s).await?, waits_for_person);
    }
    // A staging outcome its agent is still to be told.
    let asked = StagingRequestRecord {
        id: "sr_1".into(),
        sandbox_id: idle.sandbox_id.clone(),
        environment: "staging".into(),
        task_id: Some(idle.id.clone()),
        revision: "0123456789abcdef0123456789abcdef01234567".into(),
        state: StagingState::GateFailed,
        ci_run_id: Some("ci-run-9".into()),
        cd_run_id: None,
        attempts: 0,
        note: None,
        requested_by: format!("task:{}", idle.number),
        told: false,
        created_at: h.app.now(),
        updated_at: h.app.now(),
    };
    assert!(h.store.insert_staging_request(&asked).await?);
    assert_eq!(reason(&h, &carol, &s).await?, working);
    assert!(h.store.mark_staging_told(&asked).await?);
    assert_eq!(reason(&h, &carol, &s).await?, waits_for_person);
    // Its pull request merged and its agent was not told yet: Yulius has news for it.
    let open = DeliveryRecord {
        task_id: idle.id.clone(),
        stage: DeliveryStage::PrOpen,
        pr_number: Some(7),
        updated_at: h.app.now(),
    };
    h.store
        .transition_delivery(&DeliveryStage::None, &open)
        .await?;
    assert!(h.app.watch_prs(&WatchBounds::default()).await.is_empty());
    assert_eq!(reason(&h, &carol, &s).await?, waits_for_person);
    let merged = DeliveryRecord {
        stage: DeliveryStage::MergedIntegration,
        ..open
    };
    h.store
        .transition_delivery(&DeliveryStage::PrOpen, &merged)
        .await?;
    assert_eq!(reason(&h, &carol, &s).await?, working);
    // It held the supertask all along: the words changed, not the hold.
    assert_eq!(held_by(&h, &carol, &s).await?, json!([idle.number]));
    assert_eq!(offered(&h, &s).await?, TaskStatus::Queued);
    Ok(())
}

/// QWT-002: a supertask queued behind an earlier supertask names it, with what it is doing; a
/// task behind both names both, in the order in which they run.
#[tokio::test]
async fn a_supertask_behind_an_earlier_supertask_names_it() -> TestResult {
    let (h, alice, carol) = world().await?;
    let first = running_supertask(&h, &carol, Activity::NeedsAttention).await?;
    let second = supertask(&h, &alice).await?;
    let plain = create(&h, &alice, json!({"prompt": "Small fix"})).await?;
    assert_eq!(held_by(&h, &alice, &second).await?, json!([first.number]));
    assert_eq!(
        reason(&h, &alice, &second).await?,
        json!(format!(
            "Supertask: it starts once #{first} is done, parked, stopped or closed, then runs \
             alone. #{first} needs its person, @carol.",
            first = first.number
        ))
    );
    assert_eq!(
        reason(&h, &alice, &plain).await?,
        json!(format!(
            "Queued after supertasks #{first} and #{second}, which run alone in this project, \
             one after the other. #{first} needs its person, @carol; #{second} itself waits for \
             #{first}. It starts when they are done, parked, stopped or closed.",
            first = first.number,
            second = second.number
        ))
    );
    Ok(())
}

/// QWT-002: a queue pass publishes a held task when what its holder is doing changed, not only
/// when the holders did: its page follows without a reload.
#[tokio::test]
async fn a_held_task_is_published_when_its_holder_does_something_else() -> TestResult {
    use yulius_contracts::events::UiEvent;
    let (h, alice, carol) = world().await?;
    let s = running_supertask(&h, &carol, Activity::Working).await?;
    let b = create(&h, &alice, json!({"prompt": "Small fix"})).await?;
    h.app.drain_queue_now().await;
    let mut events = h.app.events.subscribe();
    h.store
        .set_activity(&s.id, Some(Activity::NeedsAttention), h.app.now())
        .await?;
    h.app.drain_queue_now().await;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let envelope = tokio::time::timeout_at(deadline, events.recv()).await??;
        // A publish built before the holder changed may come first: the one that says it.
        if let UiEvent::TaskUpdated { task } = envelope.event
            && task.id == b.id.as_str()
            && task
                .queue_reason
                .as_deref()
                .is_some_and(|said| said.contains("needs its person, @carol"))
        {
            return Ok(());
        }
    }
}

/// Waits until the page of each task was told its sentence (a task's `queue_reason`).
async fn pages_told(
    events: &mut tokio::sync::broadcast::Receiver<yulius_app::events::Envelope>,
    expected: &[(&TaskRecord, &str)],
) -> TestResult {
    use yulius_contracts::events::UiEvent;
    let mut waiting: Vec<(&str, &str)> = expected
        .iter()
        .map(|(task, said)| (task.id.as_str(), *said))
        .collect();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    while !waiting.is_empty() {
        let envelope = tokio::time::timeout_at(deadline, events.recv()).await??;
        if let UiEvent::TaskUpdated { task } = envelope.event {
            waiting.retain(|(id, said)| {
                !(task.id == *id && task.queue_reason.as_deref() == Some(*said))
            });
        }
    }
    Ok(())
}

/// QWT-006 (AC-4): the queue starts its tasks one after the other. Here the start of the first
/// queued task does not return (it is held before its launch): for five minutes every queued
/// task says "Starting", then the first says that its own start has not returned, a task of its
/// project behind it names it by number, and a task of another project learns no number. Their
/// pages are told once, by the next call for a pass, and again when the start returned.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_start_that_does_not_return_is_what_the_queued_tasks_wait_for() -> TestResult {
    let (h, alice, _carol) = world().await?;
    add_sandbox(&h, "s2", "shop", 20100).await?;
    h.github
        .set_perm("alice", "Quartio-Studio/shop", perms("write"));
    // Queued as the store keeps a task that waited for a session.
    let first = seed_task(&h, "t-first", "s1", "u-alice", TaskStatus::Queued, None).await?;
    let (reached, go_on) = hold_point(Point::StartPreflightFinished, first.id.as_str());
    // The queue's pass, as every caller asks for it: it begins the first task's start.
    h.app.drain_queue().await;
    point_reached(reached).await?;
    // Two tasks are queued behind it: the pass does not come to them.
    let behind = seed_task(&h, "t-behind", "s1", "u-alice", TaskStatus::Queued, None).await?;
    let elsewhere = seed_task(&h, "t-elsewhere", "s2", "u-alice", TaskStatus::Queued, None).await?;
    let own = slow_start_reason(SlowStart::Own);
    let after_first = slow_start_reason(SlowStart::Of(first.number));
    let after_another = slow_start_reason(SlowStart::Elsewhere);
    for wait in [0, 5 * MINUTE - 1] {
        later(&h, wait);
        for task in [&first, &behind, &elsewhere] {
            assert_eq!(
                reason(&h, &alice, task).await?,
                "Starting: a session is free",
                "{} after {wait} ms more",
                task.id
            );
        }
    }
    later(&h, 1);
    let said = [
        (&first, own.as_str()),
        (&behind, after_first.as_str()),
        (&elsewhere, after_another.as_str()),
    ];
    for (task, said) in said {
        assert_eq!(reason(&h, &alice, task).await?, said, "{}", task.id);
    }
    assert_eq!(
        listed(&h, &alice, &behind).await?["queue_reason"],
        after_first.as_str()
    );

    // The tick asks for a pass again: one still runs, so the queued tasks' pages are told.
    let mut events = h.app.events.subscribe();
    h.app.drain_queue().await;
    pages_told(&mut events, &said).await?;
    // Once: the next call tells nobody.
    h.app.drain_queue().await;
    assert!(
        matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ),
        "told once per slow start"
    );

    // The start returns: the pages of the tasks still queued say what is next.
    go_on.send(())?;
    let starting = "Starting: a session is free";
    pages_told(&mut events, &[(&behind, starting), (&elsewhere, starting)]).await?;
    Ok(())
}

/// QWT-006 (review round 4): a page may draw the slow start's line with any publish, before a
/// call for a pass tells the pages. When the start then returns, the pages are told what is next.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_slow_start_that_nobody_told_of_is_told_when_it_returns() -> TestResult {
    let (h, alice, _carol) = world().await?;
    let first = seed_task(&h, "t-first", "s1", "u-alice", TaskStatus::Queued, None).await?;
    let (reached, go_on) = hold_point(Point::StartPreflightFinished, first.id.as_str());
    h.app.drain_queue().await;
    point_reached(reached).await?;
    let behind = seed_task(&h, "t-behind", "s1", "u-alice", TaskStatus::Queued, None).await?;
    later(&h, 5 * MINUTE);
    // A read of the task says the line, as a page drawn by some other publish would; no call
    // for a pass came since the five minutes passed.
    assert_eq!(
        reason(&h, &alice, &behind).await?,
        slow_start_reason(SlowStart::Of(first.number)).as_str()
    );
    let mut events = h.app.events.subscribe();
    go_on.send(())?;
    pages_told(&mut events, &[(&behind, "Starting: a session is free")]).await?;
    Ok(())
}

/// A queued supertask of carol that nothing holds, and a task of alice queued after it, both as
/// the store keeps them (no pass of the queue has offered them a session).
async fn supertask_and_held(h: &Harness) -> Result<(TaskRecord, TaskRecord), Error> {
    seed_task(h, "t-sup", "s1", "u-carol", TaskStatus::Queued, None).await?;
    h.store
        .execute_for_tests("UPDATE tasks SET supertask = 1 WHERE id = 't-sup'")
        .await?;
    let s = h
        .store
        .task(&TaskId::parse("t-sup")?)
        .await?
        .ok_or("task")?;
    let held = seed_task(h, "t-held", "s1", "u-alice", TaskStatus::Queued, None).await?;
    Ok((s, held))
}

/// The sentence of a task held by supertask `n`, which is `doing` this.
fn held_after(n: u32, doing: &str) -> Value {
    json!(format!(
        "Queued after supertask #{n}, which runs alone in this project. #{n} {doing}. It starts \
         when #{n} is done, parked, stopped or closed."
    ))
}

/// QWT-002 (review round 4): a queued supertask that nothing holds is said to wait for what its
/// own reason names. With a session free it is next to start; while its start does not return,
/// the task it holds says that, and not that it waits for a session it could have.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_held_task_says_what_its_queued_supertask_waits_for() -> TestResult {
    let (h, alice, _carol) = world().await?;
    let (s, held) = supertask_and_held(&h).await?;
    assert_eq!(reason(&h, &alice, &s).await?, "Starting: a session is free");
    assert_eq!(
        reason(&h, &alice, &held).await?,
        held_after(s.number, "is next to start")
    );
    // The queue's pass begins the supertask's start, which does not return.
    let (reached, go_on) = hold_point(Point::StartPreflightFinished, s.id.as_str());
    h.app.drain_queue().await;
    point_reached(reached).await?;
    later(&h, 5 * MINUTE);
    assert_eq!(
        reason(&h, &alice, &s).await?,
        slow_start_reason(SlowStart::Own).as_str()
    );
    assert_eq!(
        reason(&h, &alice, &held).await?,
        held_after(
            s.number,
            "waits for a start of the queue that has not returned for over 5 min"
        )
    );
    go_on.send(())?;
    Ok(())
}

/// QWT-002 (review round 4): at the session limit that supertask waits for a free session, and
/// while an update holds every start for the update, which comes first as in its own reason.
#[tokio::test]
async fn a_held_task_names_the_session_or_the_update_its_supertask_waits_for() -> TestResult {
    use yulius_app::ports::store_ext::UpdateStore;
    use yulius_app::updates::UpdateRunRecord;
    use yulius_domain::time::Timestamp;
    use yulius_domain::update::RunState;

    let (h, alice, _carol) = people(harness_configured(|c| c.max_live_sessions = 1)?).await?;
    add_sandbox(&h, "s2", "shop", 20100).await?;
    // The one session is taken by a task of another project, which holds no supertask here.
    let busy = seed_task(&h, "t-busy", "s2", "u-alice", TaskStatus::Running, None).await?;
    seed_live_attempt(&h, "t-busy", "tok-t-busy").await?;
    h.store
        .set_activity(&busy.id, Some(Activity::Working), h.app.now())
        .await?;
    let (s, held) = supertask_and_held(&h).await?;
    assert_eq!(
        reason(&h, &alice, &s).await?,
        "Waiting for a free session: 1 of 1 in use"
    );
    assert_eq!(
        reason(&h, &alice, &held).await?,
        held_after(s.number, "waits for a free session")
    );
    let now = Timestamp(1);
    h.store
        .insert_update_run(&UpdateRunRecord {
            id: "update-1".into(),
            target_commit: "b".repeat(40),
            from_commit: None,
            summary: "next".into(),
            state: RunState::Draining,
            outcome: None,
            error: None,
            requested_by: "admin".into(),
            created_at: now,
            state_since: now,
            finished_at: None,
        })
        .await?;
    h.app.restore_update_hold().await;
    assert_eq!(
        reason(&h, &alice, &s).await?,
        "Waiting for the Yulius update to finish"
    );
    assert_eq!(
        reason(&h, &alice, &held).await?,
        held_after(s.number, "waits for the Yulius update to finish")
    );
    Ok(())
}

/// QWT-006: a wait with a cause keeps its own reason while a start of the queue does not
/// return: a supertask's hold and the session limit each say what they said before.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_wait_with_a_cause_keeps_its_own_reason() -> TestResult {
    let (h, alice, carol) = people(harness_configured(|c| c.max_live_sessions = 2)?).await?;
    add_sandbox(&h, "s2", "shop", 20100).await?;
    h.github
        .set_perm("alice", "Quartio-Studio/shop", perms("write"));
    // In `s1` a supertask works and holds a task; in `s2` a queued task's start does not return.
    let s = running_supertask(&h, &carol, Activity::Working).await?;
    let held = create(&h, &alice, json!({"prompt": "Small fix"})).await?;
    let slow = seed_task(&h, "t-slow", "s2", "u-alice", TaskStatus::Queued, None).await?;
    let (reached, go_on) = hold_point(Point::StartPreflightFinished, slow.id.as_str());
    h.app.drain_queue().await;
    point_reached(reached).await?;
    later(&h, 15 * MINUTE);
    assert_eq!(
        reason(&h, &alice, &slow).await?,
        slow_start_reason(SlowStart::Own).as_str(),
        "nothing else holds it"
    );
    // Held by a supertask.
    assert_eq!(
        reason(&h, &alice, &held).await?,
        json!(format!(
            "Queued after supertask #{s}, which runs alone in this project. #{s} is working. \
             It starts when #{s} is done, parked, stopped or closed.",
            s = s.number
        ))
    );
    // At the session limit: the supertask's session and one more.
    live(
        &h,
        "t-works",
        "u-alice",
        TaskStatus::Running,
        Some(Activity::Working),
    )
    .await?;
    assert_eq!(
        reason(&h, &alice, &slow).await?,
        "Waiting for a free session: 2 of 2 in use"
    );
    go_on.send(())?;
    Ok(())
}

/// QWT-006: so does an update. With sessions free and nothing else to wait for, a queued task
/// whose start has not returned says that the update holds it, once one began.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn an_update_keeps_its_reason_while_a_start_does_not_return() -> TestResult {
    use yulius_app::ports::store_ext::UpdateStore;
    use yulius_app::updates::UpdateRunRecord;
    use yulius_domain::time::Timestamp;
    use yulius_domain::update::RunState;

    let (h, alice, _carol) = world().await?;
    let slow = seed_task(&h, "t-slow", "s1", "u-alice", TaskStatus::Queued, None).await?;
    let (reached, go_on) = hold_point(Point::StartPreflightFinished, slow.id.as_str());
    h.app.drain_queue().await;
    point_reached(reached).await?;
    later(&h, 15 * MINUTE);
    assert_eq!(
        reason(&h, &alice, &slow).await?,
        slow_start_reason(SlowStart::Own).as_str(),
        "nothing else holds it"
    );
    let now = Timestamp(1);
    h.store
        .insert_update_run(&UpdateRunRecord {
            id: "update-1".into(),
            target_commit: "b".repeat(40),
            from_commit: None,
            summary: "next".into(),
            state: RunState::Draining,
            outcome: None,
            error: None,
            requested_by: "admin".into(),
            created_at: now,
            state_since: now,
            finished_at: None,
        })
        .await?;
    h.app.restore_update_hold().await;
    assert_eq!(
        reason(&h, &alice, &slow).await?,
        "Waiting for the Yulius update to finish"
    );
    go_on.send(())?;
    Ok(())
}
