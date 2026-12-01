//! Why a queued task waits (SPEC-689): a supertask waits for work, not for a session that waits
//! for a person, and every queued task says what it waits for.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::support::host::ScriptedHost;
use crate::support::{
    Creds, Harness, HarnessOptions, TestResult, add_sandbox, call, harness_configured,
    harness_with, perms, seed_live_attempt, seed_task, user_with_token,
};
use yulius_app::model::TaskRecord;
use yulius_app::ports::session::BackgroundProbe;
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
    use yulius_domain::ids::AttemptId;
    use yulius_domain::task::AttemptState;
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
         person, @carol. #{idle} stops holding it 30 min after its turn ended, or after the \
         last keystroke in it.",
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
        // A publish built before the holder changed may come first: the one that says it.
        if let UiEvent::TaskUpdated { task } = envelope.event
            && task.id == b.id.as_str()
            && task
                .queue_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("needs its person, @carol"))
        {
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

/// QWT-001 (AC-2): an ended turn that left something going on still works, however long ago it
/// ended: a `yulius wait`, a staging outcome its agent is still to be told, and pull request
/// news still due each keep the supertask waiting, and each lets it go once it is over.
#[tokio::test]
async fn an_ended_turn_that_left_something_going_on_still_holds() -> TestResult {
    use yulius_app::delivery::DeliveryRecord;
    use yulius_app::ports::store_ext::{DeliveryStore, StagingRequestRecord, StagingStore};
    use yulius_app::pr_watch::WatchBounds;
    use yulius_domain::delivery::DeliveryStage;
    use yulius_domain::staging::StagingState;

    let probe = Arc::new(Mutex::new(BackgroundProbe::default()));
    let (h, _alice, carol) = world_probed(&probe).await?;
    let idle = idle_probed(&h, "t-idle").await?;
    let s = supertask(&h, &carol).await?;
    later(&h, 8 * HOUR);
    let look = |waits: u32| {
        *probe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = BackgroundProbe {
            waits,
            ..BackgroundProbe::default()
        };
    };
    // Counted, and nothing goes on: it only waits for its person.
    h.app.probe_idle_shells(&idle.id).await;
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));

    // It waits in `yulius wait`.
    look(1);
    h.app.probe_idle_shells(&idle.id).await;
    assert_eq!(held_by(&h, &carol, &s).await?, json!([idle.number]));
    let waits = summary(&h, &carol, &s).await?["queue_reason"].to_string();
    assert!(
        waits.contains(&format!("#{} is working.", idle.number)),
        "{waits}"
    );
    assert_eq!(offered(&h, &s).await?, TaskStatus::Queued);
    look(0);
    h.app.probe_idle_shells(&idle.id).await;
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));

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
    assert_eq!(held_by(&h, &carol, &s).await?, json!([idle.number]));
    assert!(h.store.mark_staging_told(&asked).await?);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));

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
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));
    let merged = DeliveryRecord {
        stage: DeliveryStage::MergedIntegration,
        ..open
    };
    h.store
        .transition_delivery(&DeliveryStage::PrOpen, &merged)
        .await?;
    assert_eq!(held_by(&h, &carol, &s).await?, json!([idle.number]));
    assert_eq!(offered(&h, &s).await?, TaskStatus::Queued);
    Ok(())
}

/// QWT-002, QWT-003: a supertask queued behind an earlier supertask that waits for its person is
/// promised no end of that wait: the earlier one holds until it is Done or ended. Only a working
/// task that waits for its person stops holding after the grace period, and only that is said.
#[tokio::test]
async fn an_earlier_supertask_that_waits_for_its_person_promises_no_end() -> TestResult {
    let (h, alice, carol) = world().await?;
    let first = running_supertask(&h, &carol, Activity::Waiting).await?;
    crate::support::pr_watch::leave_verification_step(&h.app, &first.id).await?;
    let second = supertask(&h, &alice).await?;
    assert_eq!(held_by(&h, &alice, &second).await?, json!([first.number]));
    for wait in [0, 8 * HOUR] {
        later(&h, wait);
        assert_eq!(
            summary(&h, &alice, &second).await?["queue_reason"],
            json!(format!(
                "Supertask: it starts once #{first} finishes, then runs alone. #{first} waits \
                 for its person, @carol.",
                first = first.number
            )),
            "after {wait} ms"
        );
        assert_eq!(held_by(&h, &alice, &second).await?, json!([first.number]));
    }
    Ok(())
}

/// QWT-001: while the server reattaches the runs the one before it left, a run it has not
/// reached yet has no session here: nothing of it is known, so it is not taken for a session
/// that only waits for its person. Here the look at the first run is held; the second, whose
/// turn ended eight hours ago, holds the supertask until the reattaching is over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_run_not_reattached_yet_is_not_taken_for_idle() -> TestResult {
    use crate::support::{hold_point, point_reached};
    use yulius_app::race::Point;
    let (h, _alice, carol) = world().await?;
    let mut runs = Vec::new();
    for id in ["t-one", "t-two"] {
        runs.push(
            live(
                &h,
                id,
                "u-carol",
                TaskStatus::Running,
                Some(Activity::Waiting),
            )
            .await?,
        );
    }
    let s = supertask(&h, &carol).await?;
    later(&h, 8 * HOUR);
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));
    // The order in which the server looks at the runs it finds.
    let looked_at = h.store.live_attempts().await?;
    let of = |position: usize| {
        let task = looked_at.get(position).map(|run| &run.task_id);
        runs.iter()
            .find(|run| Some(&run.id) == task)
            .cloned()
            .ok_or("a run")
    };
    let (first, second) = (of(0)?, of(1)?);

    // The server starts again. This instance has no session host, so each run is found lost;
    // the first one's loss is held as it is recorded.
    let (reached, go_on) = hold_point(Point::LossRecorded, first.id.as_str());
    let app = Arc::clone(&h.app);
    let reattach = tokio::spawn(async move { app.reconcile().await });
    point_reached(reached).await?;
    assert_eq!(
        held_by(&h, &carol, &s).await?,
        json!([second.number]),
        "not looked at yet: not known, so it holds"
    );
    go_on.send(())?;
    reattach.await??;
    assert_eq!(held_by(&h, &carol, &s).await?, json!([]));
    Ok(())
}

/// QWT-002 with QWT-001: while the runs a server before this one left are being reattached, a
/// supertask whose goal was achieved is not taken for Done before it was looked at: its
/// background work is not known, so it still holds its project. After the reattaching it holds
/// nothing, as a Done supertask does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_done_supertask_not_reattached_yet_still_holds() -> TestResult {
    use crate::support::{hold_point, point_reached};
    use yulius_app::race::Point;
    let (h, alice, carol) = world().await?;
    // Two supertasks whose goals were achieved: whichever the server looks at second is the
    // one that is not known yet while the first is looked at.
    let mut done = Vec::new();
    for _ in 0..2 {
        done.push(running_supertask(&h, &carol, Activity::Done).await?);
    }
    let looked_at = h.store.live_attempts().await?;
    let of = |position: usize| {
        let task = looked_at.get(position).map(|run| &run.task_id);
        done.iter()
            .find(|run| Some(&run.id) == task)
            .cloned()
            .ok_or("a run")
    };
    let (first, second) = (of(0)?, of(1)?);
    let (reached, go_on) = hold_point(Point::LossRecorded, first.id.as_str());
    let app = Arc::clone(&h.app);
    let reattach = tokio::spawn(async move { app.reconcile().await });
    point_reached(reached).await?;
    // A task created now waits for the supertask that was not looked at yet.
    let after = create(&h, &alice, json!({"prompt": "Small fix"})).await?;
    assert_eq!(
        offered(&h, &after).await?,
        TaskStatus::Queued,
        "not looked at yet: not taken for Done"
    );
    let held = held_by(&h, &alice, &after).await?;
    assert!(
        held.as_array()
            .is_some_and(|numbers| numbers.contains(&json!(second.number))),
        "{held}"
    );
    go_on.send(())?;
    reattach.await??;
    assert_eq!(held_by(&h, &alice, &after).await?, json!([]));
    Ok(())
}
