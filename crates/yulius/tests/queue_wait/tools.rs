//! What the tools say of a queued task (SPEC-689 QWT-003): the Superagent's and a task's
//! `tasks_list` and `task_get`, as records and as the text an agent reads.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

use crate::support::cockpit::{Fixture, cockpit_id, cockpit_tool, fixture, mcp};
use crate::support::{Creds, TestResult, call, seed_live_attempt, seed_task};
use yulius_app::model::TaskRecord;
use yulius_app::ports::store::TaskStore;
use yulius_domain::ids::{SandboxId, TaskId, UserId};
use yulius_domain::task::{Activity, TaskStatus};

type Error = Box<dyn std::error::Error>;

async fn create(f: &Fixture, creds: &Creds, body: Value) -> Result<TaskRecord, Error> {
    let r = call(
        &f.h.router,
        Method::POST,
        "/api/sandboxes/s1/tasks",
        Some(body),
        creds,
    )
    .await?;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let id = TaskId::parse(r.body["id"].as_str().ok_or("id")?)?;
    Ok(f.h.store.task(&id).await?.ok_or("task")?)
}

/// The text an agent reads of a tool's answer (no structured record asked for).
async fn said(f: &Fixture, token: &str, name: &str, args: Value) -> Result<String, Error> {
    let body = mcp(
        f,
        token,
        "tools/call",
        json!({"name": name, "arguments": args}),
    )
    .await?;
    Ok(body["result"]["content"][0]["text"]
        .as_str()
        .ok_or_else(|| format!("no text: {body}"))?
        .to_owned())
}

/// The reported state, read as the person's Superagent read it: a session of another person
/// that waits for them, a supertask of theirs after it, a task of theirs and one of the
/// Superagent's person after that. Each queued task says in `task_get` and `tasks_list` why it
/// waits, which numbers hold it and which task is the supertask; a task's agent reads the same.
#[tokio::test]
async fn the_tools_say_why_a_queued_task_waits() -> TestResult {
    let f = fixture().await?;
    cockpit_id(&f, &f.alice).await?;
    let token =
        f.h.app
            .cockpit_mcp_token(&UserId::parse("u-alice")?, &SandboxId::parse("s1")?)
            .ok_or("alice's cockpit token")?;
    let idle = seed_task(&f.h, "t-idle", "s1", "u-carol", TaskStatus::Running, None).await?;
    seed_live_attempt(&f.h, "t-idle", "tok-idle").await?;
    f.h.store
        .set_activity(&idle.id, Some(Activity::Waiting), f.h.app.now())
        .await?;
    crate::support::pr_watch::leave_verification_step(&f.h.app, &idle.id).await?;
    let s = create(
        &f,
        &f.carol,
        json!({"prompt": "Harden the whole app", "supertask": true}),
    )
    .await?;
    let theirs = create(&f, &f.carol, json!({"prompt": "Small fix"})).await?;
    let mine = create(&f, &f.alice, json!({"prompt": "Monitoring run"})).await?;
    f.h.app.drain_queue_now().await;
    let after = format!(
        "Queued after supertask #{s}, which runs alone in this project. #{s} itself waits for \
         #{idle}. It starts when #{s} is done, parked, stopped or closed.",
        s = s.number,
        idle = idle.number
    );

    // task_get, as a record.
    for task in [&theirs, &mine] {
        let (brief, is_error) =
            cockpit_tool(&f, &token, "task_get", json!({"number": task.number})).await?;
        assert!(!is_error, "{brief}");
        assert_eq!(brief["status"], "queued", "{brief}");
        assert_eq!(brief["queue_reason"], json!(after), "{brief}");
        assert_eq!(brief["held_by"], json!([s.number]), "{brief}");
        assert_eq!(brief["waits_for"], json!([after]), "{brief}");
        assert!(brief.get("supertask").is_none(), "{brief}");
    }
    let (brief, _) = cockpit_tool(&f, &token, "task_get", json!({"number": s.number})).await?;
    assert_eq!(brief["supertask"], json!(true), "{brief}");
    assert_eq!(brief["held_by"], json!([idle.number]), "{brief}");
    let waits = format!(
        "Supertask: it starts once #{idle} is done, parked, stopped or closed, then runs alone. \
         #{idle} waits for its person, @carol.",
        idle = idle.number
    );
    assert_eq!(brief["queue_reason"], json!(waits), "{brief}");
    assert_eq!(brief["waits_for"], json!([waits]), "{brief}");

    // tasks_list, as records.
    let (list, is_error) = cockpit_tool(&f, &token, "tasks_list", json!({})).await?;
    assert!(!is_error, "{list}");
    let rows = list["tasks"].as_array().ok_or("tasks")?;
    let row = |task: &TaskRecord| {
        rows.iter()
            .find(|row| row["number"] == task.number)
            .cloned()
            .ok_or("listed")
    };
    assert_eq!(row(&mine)?["queue_reason"], json!(after));
    assert_eq!(row(&mine)?["held_by"], json!([s.number]));
    assert_eq!(row(&s)?["supertask"], json!(true));
    assert_eq!(row(&s)?["queue_reason"], json!(waits));
    assert!(row(&idle)?.get("queue_reason").is_none(), "{}", row(&idle)?);

    // The text an agent reads: the list's line and the task's "Waits for".
    let listed = said(&f, &token, "tasks_list", json!({})).await?;
    let line = |number: u32| {
        listed
            .lines()
            .find(|line| line.starts_with(&format!("- #{number} ")))
            .map(str::to_owned)
            .ok_or("a line")
    };
    assert!(
        line(mine.number)?.contains(&format!(" · queued · waits: {after} · ")),
        "{listed}"
    );
    assert!(
        line(s.number)?.contains(&format!(" · queued · supertask · waits: {waits} · ")),
        "{listed}"
    );
    let one = said(&f, &token, "task_get", json!({"number": mine.number})).await?;
    assert!(one.contains(&format!("Waits for: {after}")), "{one}");
    assert_eq!(one.matches("Queued after supertask").count(), 1, "{one}");

    // A task's agent reads the same of its neighbours.
    let result =
        crate::support::mcp_tool(&f.h, "tok-idle", "task_get", json!({"number": mine.number}))
            .await?;
    let brief = crate::support::tool_text(&result);
    assert_eq!(brief["queue_reason"], json!(after), "{result}");
    assert_eq!(brief["held_by"], json!([s.number]), "{result}");
    Ok(())
}
