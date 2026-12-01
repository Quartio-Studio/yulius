//! Why a queued task waits (SPEC-689): a supertask waits for work, not for a session that waits
//! for a person, and every queued task says what it waits for.

use std::sync::atomic::Ordering;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::support::{
    Creds, Harness, TestResult, add_sandbox, call, harness_configured, perms, seed_live_attempt,
    seed_task, user_with_token,
};
use yulius_app::model::TaskRecord;
use yulius_app::ports::store::TaskStore;
use yulius_app::supervisor::RunStart;
use yulius_domain::ids::TaskId;
use yulius_domain::task::{Activity, TaskStatus};

mod real;
mod tools;

type Error = Box<dyn std::error::Error>;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;

/// Sandbox `s1` where alice and carol may write, with free sessions and the default grace
/// period (30 minutes).
async fn world() -> Result<(Harness, Creds, Creds), Error> {
    let h = harness_configured(|c| c.max_live_sessions = 24)?;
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

fn later(h: &Harness, ms: i64) {
    h.clock.0.fetch_add(ms, Ordering::SeqCst);
}

/// SPEC-689 QWT-001 (AC-2): a session whose turn ended, in which nothing goes on by itself, holds
/// a supertask for the grace period and no longer: whether Yulius could park it (here it could
/// not: its plan is open) does not matter.
#[tokio::test]
async fn a_supertask_stops_waiting_for_a_session_that_waits_for_its_person() -> TestResult {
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
    let s = supertask(&h, &carol).await?;
    // Its turn just ended: its person may answer in a minute.
    later(&h, 10 * MINUTE);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([idle.number]));
    assert_eq!(offered(&h, &s).await?, TaskStatus::Queued);
    // Eight hours later nobody has written to it.
    later(&h, 8 * HOUR);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));
    assert_ne!(
        offered(&h, &s).await?,
        TaskStatus::Queued,
        "the supertask is offered its session"
    );
    Ok(())
}

/// QWT-001 (AC-2): what works still holds a supertask, however long it lasts: a turn, a
/// question in the terminal, a start, a move, a stop and a pause for capacity. (An ended turn
/// that left something going on is the rule's unit test, `supertask.rs`.)
#[tokio::test]
async fn a_supertask_still_waits_for_everything_that_works() -> TestResult {
    for (status, activity) in [
        (TaskStatus::Running, Some(Activity::Working)),
        (TaskStatus::Running, Some(Activity::NeedsAttention)),
        (TaskStatus::Running, None),
        (TaskStatus::Starting, None),
        (TaskStatus::Switching, Some(Activity::Waiting)),
        (TaskStatus::Stopping, Some(Activity::Waiting)),
        (TaskStatus::WaitingCapacity, Some(Activity::Waiting)),
    ] {
        let (h, _alice, carol) = world().await?;
        let works = live(&h, "t-works", "u-carol", status, activity).await?;
        let s = supertask(&h, &carol).await?;
        later(&h, 8 * HOUR);
        assert_eq!(
            held_by(&h, &carol, &s).await?,
            json!([works.number]),
            "{status:?} {activity:?}"
        );
        assert_eq!(
            offered(&h, &s).await?,
            TaskStatus::Queued,
            "{status:?} {activity:?}"
        );
    }
    Ok(())
}

/// QWT-001: with parking off (a grace period of 0) the hold still ends, after the default 30
/// minutes; a Done session holds nothing from the start, as before.
#[tokio::test]
async fn the_hold_ends_after_thirty_minutes_when_parking_is_off() -> TestResult {
    let h = harness_configured(|c| {
        c.max_live_sessions = 24;
        c.park_after_ms = 0;
    })?;
    crate::support::exhausted_subscription(&h).await?;
    add_sandbox(&h, "s1", "studio", 20000).await?;
    let carol = user_with_token(&h, "u-carol", "carol", false).await?;
    h.github
        .set_perm("carol", "Quartio-Studio/studio", perms("write"));
    let idle = live(
        &h,
        "t-idle",
        "u-carol",
        TaskStatus::Running,
        Some(Activity::Waiting),
    )
    .await?;
    let done = live(
        &h,
        "t-done",
        "u-carol",
        TaskStatus::Running,
        Some(Activity::Done),
    )
    .await?;
    let s = supertask(&h, &carol).await?;
    assert_eq!(held_by(&h, &carol, &s).await?, json!([idle.number]));
    later(&h, 29 * MINUTE);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([idle.number]));
    later(&h, MINUTE);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));
    assert_ne!(offered(&h, &s).await?, TaskStatus::Queued);
    let _ = done;
    Ok(())
}

/// QWT-002 (AC-3): the supertask's own hold is as it was: one that runs and waits for its person
/// still holds the project's other tasks, however long.
#[tokio::test]
async fn a_supertask_that_waits_for_its_person_still_holds_its_project() -> TestResult {
    let (h, alice, carol) = world().await?;
    let s = running_supertask(&h, &carol, Activity::Waiting).await?;
    crate::support::pr_watch::leave_verification_step(&h.app, &s.id).await?;
    let b = create(&h, &alice, json!({"prompt": "Small fix"})).await?;
    later(&h, 8 * HOUR);
    assert_eq!(held_by(&h, &alice, &b).await?, json!([s.number]));
    assert_eq!(offered(&h, &b).await?, TaskStatus::Queued);
    Ok(())
}

/// SPEC-689 QWT-003 (AC-1, AC-4): every queued task's summary says why it waits and what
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
        "Supertask: it starts once #{idle} finishes, then runs alone. #{idle} waits for its \
         person, @carol. A task that only waits for its person stops holding it 30 min after \
         its turn ended.",
        idle = idle.number
    );
    let after = format!(
        "Queued after supertask #{s}, which runs alone in this project. #{s} itself waits for \
         #{idle}. It starts when #{s} is done, stopped or closed.",
        s = s.number,
        idle = idle.number
    );
    let listed = call(
        &h.router,
        Method::GET,
        "/api/sandboxes/s1/tasks",
        None,
        &alice,
    )
    .await?;
    let listed = listed.body.as_array().ok_or("a list")?.clone();
    for (task, reason, holder) in [(&s, &waits, idle.number), (&b, &after, s.number)] {
        let own = summary(&h, &alice, task).await?;
        assert_eq!(own["status"], "queued", "{own}");
        assert_eq!(own["queue_reason"], json!(reason), "#{}", task.number);
        assert_eq!(own["held_by"], json!([holder]));
        let row = listed
            .iter()
            .find(|row| row["id"] == task.id.as_str())
            .ok_or("listed")?;
        assert_eq!(row["queue_reason"], own["queue_reason"]);
        assert_eq!(row["held_by"], own["held_by"]);
        for words in ["Harden", "Small fix", "task t-idle"] {
            assert!(!reason.contains(words), "{reason}");
        }
    }
    // The supertask runs: the task after it names it as working, and once its turn ended and it
    // waits for its person, as that (QWT-002: it still holds).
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
    let reason = summary(&h, &alice, &b).await?["queue_reason"].clone();
    assert_eq!(
        reason,
        json!(format!(
            "Queued after supertask #{s}, which runs alone in this project. #{s} is working. \
             It starts when #{s} is done, stopped or closed.",
            s = s.number
        ))
    );
    h.store
        .set_activity(&s.id, Some(Activity::Waiting), h.app.now())
        .await?;
    crate::support::pr_watch::leave_verification_step(&h.app, &s.id).await?;
    later(&h, 8 * HOUR);
    let reason = summary(&h, &alice, &b).await?["queue_reason"].clone();
    assert_eq!(
        reason,
        json!(format!(
            "Queued after supertask #{s}, which runs alone in this project. #{s} waits for its \
             person, @carol. It starts when #{s} is done, stopped or closed.",
            s = s.number
        ))
    );
    Ok(())
}

/// QWT-003: a queue pass publishes a held task when what its holder is doing changed, not only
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
        if let UiEvent::TaskUpdated { task } = envelope.event
            && task.id == b.id.as_str()
        {
            assert!(
                task.queue_reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains("waits for its person, @carol")),
                "{:?}",
                task.queue_reason
            );
            return Ok(());
        }
    }
}

/// QWT-001: a keystroke in the idle session says its person is there: it holds the supertask
/// again for the grace period.
#[tokio::test]
async fn a_keystroke_in_the_idle_session_holds_the_supertask_again() -> TestResult {
    let (h, _alice, carol) = world().await?;
    let idle = live(
        &h,
        "t-idle",
        "u-carol",
        TaskStatus::Running,
        Some(Activity::Waiting),
    )
    .await?;
    let s = supertask(&h, &carol).await?;
    later(&h, 8 * HOUR);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));
    h.app
        .record_typing(&idle.id, &yulius_domain::ids::UserId::parse("u-carol")?);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([idle.number]));
    later(&h, 29 * MINUTE);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([idle.number]));
    later(&h, MINUTE);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));
    Ok(())
}
