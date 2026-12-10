//! Managing the project through the Yulius MCP server: a task's agent creates tasks
//! with `task_create` on its creator's authority, within a per-project bound.

use crate::support;

use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use support::{
    TestResult, add_sandbox, harness_configured, mcp_tool, perms, seed_live_attempt, seed_task,
    tool_text, user_with_token,
};
use yulius_app::model::TaskOrigin;
use yulius_app::ports::store::TaskStore;
use yulius_app::ports::store_ext::AutomationStore;
use yulius_domain::ids::{SandboxId, TaskId, UserId};
use yulius_domain::task::TaskStatus;

type Error = Box<dyn std::error::Error>;

const HOUR: i64 = 60 * 60 * 1000;

/// Sandbox `s1` (studio) with alice (write) and bob (read); task `t-agent` of alice running with
/// the task token `tok-agent`. Created tasks stay queued (no live-session capacity).
async fn world() -> Result<support::Harness, Error> {
    let h = harness_configured(|c| c.max_live_sessions = 0)?;
    support::exhausted_subscription(&h).await?;
    add_sandbox(&h, "s1", "studio", 20000).await?;
    user_with_token(&h, "u-alice", "alice", false).await?;
    user_with_token(&h, "u-bob", "bob", false).await?;
    h.github
        .set_perm("alice", "Quartio-Studio/studio", perms("write"));
    h.github
        .set_perm("bob", "Quartio-Studio/studio", perms("read"));
    seed_task(&h, "t-agent", "s1", "u-alice", TaskStatus::Running, None).await?;
    seed_live_attempt(&h, "t-agent", "tok-agent").await?;
    Ok(h)
}

async fn task_create(
    h: &support::Harness,
    token: &str,
    args: Value,
) -> Result<(Value, bool), Error> {
    let result = mcp_tool(h, token, "task_create", args).await?;
    Ok((
        tool_text(&result),
        result["isError"].as_bool().unwrap_or(true),
    ))
}

/// An agent creates a task, also chained after its own; the task belongs to the
/// agent's creator, has origin `agent` and is queued like one from New task.
#[tokio::test]
async fn an_agent_creates_tasks_for_its_creator() -> TestResult {
    let h = world().await?;
    let (created, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Align docs/ with the latest changes", "title": "Align docs"}),
    )
    .await?;
    assert!(!is_error, "{created}");
    let id = TaskId::parse(created["task"]["task_id"].as_str().ok_or("task_id")?)?;
    let task = h.store.task(&id).await?.ok_or("task")?;
    assert_eq!(task.title, "Align docs");
    assert_eq!(
        task.prompt,
        "Align docs/ with the latest changes\n\nDone when: the change is merged"
    );
    assert_eq!(task.created_by, UserId::parse("u-alice")?);
    assert_eq!(task.origin, TaskOrigin::Agent);
    assert_eq!(task.status, TaskStatus::Queued);
    assert_eq!(created["task"]["number"], json!(task.number));
    assert!(
        created["task"]["branch"]
            .as_str()
            .is_some_and(|b| b.starts_with("feat/"))
    );

    // After the agent's own task: chained until it is done.
    let agent = h
        .store
        .task(&TaskId::parse("t-agent")?)
        .await?
        .ok_or("agent")?;
    let (chained, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Then release notes", "after_task": agent.number}),
    )
    .await?;
    assert!(!is_error, "{chained}");
    assert_eq!(chained["task"]["status"], "chained");

    // A start rule, as on New task.
    let (ruled, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "When both are done", "start_rule": format!("#{} done and #{} done", agent.number, task.number)}),
    )
    .await?;
    assert!(!is_error, "{ruled}");
    assert_eq!(ruled["task"]["status"], "chained");
    Ok(())
}

/// Invalid requests are refused and create nothing.
#[tokio::test]
async fn task_create_refuses_invalid_requests() -> TestResult {
    let h = world().await?;
    let before = h.store.tasks(&SandboxId::parse("s1")?, false).await?.len();
    for args in [
        json!({}),
        json!({"done_when": "the change is merged", "prompt": "   "}),
        json!({"done_when": "the change is merged", "prompt": "x", "after_task": 999}),
        json!({"done_when": "the change is merged", "prompt": "x", "mode": "sideways"}),
        json!({"done_when": "the change is merged", "prompt": "x", "after_task": 1, "start_rule": "#1 done"}),
    ] {
        let (text, is_error) = task_create(&h, "tok-agent", args.clone()).await?;
        assert!(is_error, "{args} was accepted: {text}");
        assert!(
            !text.to_string().contains("unknown tool"),
            "{args}: refused for the wrong reason: {text}"
        );
    }
    assert_eq!(
        h.store.tasks(&SandboxId::parse("s1")?, false).await?.len(),
        before
    );
    Ok(())
}

/// SPEC-702 DEL-001, DEL-002: a task's agent hands work off with its acceptance criterion. Without
/// `done_when` nothing is created and no hourly slot is used; with it the new task's request ends
/// with the criterion.
#[tokio::test]
async fn an_agents_task_states_when_it_is_done() -> TestResult {
    let h = world().await?;
    let sid = SandboxId::parse("s1")?;
    let before = h.store.tasks(&sid, false).await?.len();
    // More refusals than the hourly bound: none of them takes a slot.
    for args in [
        json!({"prompt": "Fix the flaky login test"}),
        json!({"prompt": "Fix the flaky login test", "done_when": "  "}),
        json!({"prompt": "Fix the flaky login test", "done_when": "x".repeat(201)}),
    ]
    .into_iter()
    .cycle()
    .take(yulius_app::manage::MAX_TOOL_TASKS_PER_HOUR + 1)
    {
        let (text, is_error) = task_create(&h, "tok-agent", args.clone()).await?;
        assert!(is_error, "{args} was accepted: {text}");
        assert!(
            text.to_string().contains("give done_when")
                || text.to_string().contains("done_when is longer than 200"),
            "{args}: {text}"
        );
    }
    assert_eq!(h.store.tasks(&sid, false).await?.len(), before);
    // The bound itself: 200 characters are one line.
    let (edge, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"prompt": "Fix the flaky login test", "done_when": "x".repeat(200)}),
    )
    .await?;
    assert!(!is_error, "{edge}");

    let (created, is_error) = task_create(
        &h,
        "tok-agent",
        json!({
            "prompt": "Fix the flaky login test",
            "done_when": "  cargo nextest run -p web -E 'test(login)' passes 50 times in a row\n",
        }),
    )
    .await?;
    assert!(!is_error, "{created}");
    let id = TaskId::parse(created["task"]["task_id"].as_str().ok_or("task_id")?)?;
    let task = h.store.task(&id).await?.ok_or("task")?;
    assert_eq!(
        task.prompt,
        "Fix the flaky login test\n\nDone when: cargo nextest run -p web -E 'test(login)' passes 50 times in a row"
    );
    Ok(())
}

/// SPEC-702 DEL-001, DEL-003, DEL-004: a Superagent briefs a task as a task's agent does; a
/// person's own agent through the remote MCP keeps its contract (no `done_when`, no bound).
#[tokio::test]
async fn a_superagent_briefs_and_a_persons_own_agent_need_not() -> TestResult {
    use yulius_app::coordination::{Channel, ProjectCaller};
    let h = world().await?;
    let sid = SandboxId::parse("s1")?;
    let alice = UserId::parse("u-alice")?;
    let caller = |channel| ProjectCaller {
        sandbox: sid.clone(),
        user: alice.clone(),
        task: None,
        channel,
        actor: "alice".into(),
        detail: json!({}),
    };
    let before = h.store.tasks(&sid, false).await?.len();
    let long = "Copy of the whole investigation. ".repeat(13);
    assert!(long.trim().chars().count() > yulius_app::manage::MAX_BRIEF_CHARS);
    for (args, says) in [
        (json!({"prompt": "Tidy the README"}), "give done_when"),
        (
            json!({"prompt": long, "done_when": "the README has no broken links"}),
            "link the details",
        ),
    ] {
        let refused = h
            .app
            .tool_task_create(&caller(Channel::Superagent), &args)
            .await
            .err()
            .map(|err| err.public_message())
            .unwrap_or_default();
        assert!(refused.contains(says), "{args}: {refused}");
    }
    assert_eq!(h.store.tasks(&sid, false).await?.len(), before);
    let stated = h
        .app
        .tool_task_create(
            &caller(Channel::Superagent),
            &json!({"prompt": "Tidy the README ", "done_when": "the README has no broken links"}),
        )
        .await?;
    let id = TaskId::parse(stated["task"]["task_id"].as_str().ok_or("task_id")?)?;
    assert_eq!(
        h.store.task(&id).await?.ok_or("task")?.prompt,
        "Tidy the README\n\nDone when: the README has no broken links"
    );
    // The person's own words: as given, however long.
    let own = h
        .app
        .tool_task_create(&caller(Channel::Remote), &json!({"prompt": long}))
        .await?;
    let id = TaskId::parse(own["task"]["task_id"].as_str().ok_or("task_id")?)?;
    assert_eq!(h.store.task(&id).await?.ok_or("task")?.prompt, long.trim());
    Ok(())
}

/// SPEC-702 DEL-004: a task's agent links the details instead of copying them.
#[tokio::test]
async fn an_agents_brief_is_a_few_sentences() -> TestResult {
    let h = world().await?;
    let sid = SandboxId::parse("s1")?;
    let before = h.store.tasks(&sid, false).await?.len();
    let copied = format!(
        "Fix the login race. {}",
        "Log line copied here. ".repeat(20)
    );
    let (text, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"prompt": copied, "done_when": "login.e2e.ts passes 20 times"}),
    )
    .await?;
    assert!(is_error, "{text}");
    assert!(text.to_string().contains("link the details"), "{text}");
    assert_eq!(h.store.tasks(&sid, false).await?.len(), before);
    // The bound itself: 400 characters are a brief, 401 are not.
    let at = |n: usize| json!({"prompt": "y".repeat(n), "done_when": "it passes"});
    let (over, is_error) = task_create(&h, "tok-agent", at(401)).await?;
    assert!(
        is_error && over.to_string().contains("401 characters"),
        "{over}"
    );
    let (edge, is_error) = task_create(&h, "tok-agent", at(400)).await?;
    assert!(!is_error, "{edge}");
    let (created, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"prompt": "Fix the login race; the failing trace is in .ai/specs/SPEC-702-x.md.",
               "done_when": "login.e2e.ts passes 20 times"}),
    )
    .await?;
    assert!(!is_error, "{created}");
    Ok(())
}

/// An agent whose creator can no longer work in the project creates nothing.
#[tokio::test]
async fn an_agent_whose_creator_lost_access_creates_nothing() -> TestResult {
    let h = world().await?;
    let (text, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Do it"}),
    )
    .await?;
    assert!(!is_error, "{text}");
    let sid = SandboxId::parse("s1")?;
    let before = h.store.tasks(&sid, false).await?.len();
    h.github
        .set_perm("alice", "Quartio-Studio/studio", perms("read"));
    // Once the cached access is stale, GitHub is asked again.
    h.clock
        .0
        .fetch_add(h.app.config.permission_ttl_ms + 1, Ordering::SeqCst);
    let (text, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Do it again"}),
    )
    .await?;
    assert!(is_error, "{text}");
    assert_eq!(h.store.tasks(&sid, false).await?.len(), before);
    Ok(())
}

/// At most 20 tool-created tasks per project and rolling hour.
#[tokio::test]
async fn tool_created_tasks_are_bounded_per_hour() -> TestResult {
    let h = world().await?;
    for i in 0..yulius_app::manage::MAX_TOOL_TASKS_PER_HOUR {
        let (text, is_error) = task_create(
            &h,
            "tok-agent",
            json!({"done_when": "the change is merged", "prompt": format!("Task {i}")}),
        )
        .await?;
        assert!(!is_error, "task {i}: {text}");
    }
    let (text, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "One more"}),
    )
    .await?;
    assert!(is_error, "{text}");
    assert!(
        text.as_str().is_some_and(|t| t.contains("tasks an hour")),
        "{text}"
    );
    // Allowed again once the hour has passed.
    h.clock.0.fetch_add(HOUR + 1, Ordering::SeqCst);
    let (text, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Later"}),
    )
    .await?;
    assert!(!is_error, "{text}");
    Ok(())
}

/// An agent whose creator lost write access creates or changes no automation either.
#[tokio::test]
async fn an_agent_whose_creator_lost_access_changes_no_automation() -> TestResult {
    let h = world().await?;
    let daily = json!({"name": "Align docs", "cron": "0 4 * * *", "prompt": "Align the docs"});
    let created = mcp_tool(&h, "tok-agent", "automation_create", daily.clone()).await?;
    assert_eq!(created["isError"], false, "{created}");
    let id = tool_text(&created)["automation"]["id"]
        .as_str()
        .ok_or("id")?
        .to_owned();
    h.github
        .set_perm("alice", "Quartio-Studio/studio", perms("read"));
    h.clock
        .0
        .fetch_add(h.app.config.permission_ttl_ms + 1, Ordering::SeqCst);
    let refused = mcp_tool(&h, "tok-agent", "automation_create", daily).await?;
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        tool_text(&refused).to_string().contains("write access"),
        "refused for its access: {refused}"
    );
    let refused = mcp_tool(
        &h,
        "tok-agent",
        "automation_update",
        json!({"automation_id": id, "enabled": false}),
    )
    .await?;
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        tool_text(&refused).to_string().contains("write access"),
        "refused for its access: {refused}"
    );
    let stored = h.store.automation(&id).await?.ok_or("automation")?;
    assert!(stored.enabled, "the refused update changed nothing");
    assert_eq!(
        h.store.automations(&SandboxId::parse("s1")?).await?.len(),
        1,
        "the refused create added nothing"
    );
    Ok(())
}

/// A disabled creator's agent creates nothing.
#[tokio::test]
async fn an_agent_whose_creator_is_disabled_creates_nothing() -> TestResult {
    use yulius_app::ports::store::UserStore;
    let h = world().await?;
    h.store
        .update_user_flags(&UserId::parse("u-alice")?, Some(Some(h.app.now())), None)
        .await?;
    let (text, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Do it"}),
    )
    .await?;
    assert!(is_error, "{text}");
    assert!(text.to_string().contains("disabled"), "{text}");
    Ok(())
}

/// The audit entries about `target`, newest first, as `(action, actor)`.
async fn audits(h: &support::Harness, target: &str) -> Result<Vec<(String, String)>, Error> {
    Ok(h.store
        .automation_audit(target, 20)
        .await?
        .into_iter()
        .map(|e| (e.action, e.actor))
        .collect())
}

/// An agent stops, archives and deletes another task of its
/// project as the UI would, each audited with the agent as the actor.
#[tokio::test]
async fn an_agent_stops_archives_and_deletes_another_task() -> TestResult {
    let h = world().await?;
    let (created, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Side work"}),
    )
    .await?;
    assert!(!is_error, "{created}");
    let number = created["task"]["number"].as_u64().ok_or("number")?;
    let id = TaskId::parse(created["task"]["task_id"].as_str().ok_or("task_id")?)?;
    let agent = h
        .store
        .task(&TaskId::parse("t-agent")?)
        .await?
        .ok_or("agent")?;
    let actor = format!("task:{}", agent.number);

    let stopped = mcp_tool(&h, "tok-agent", "task_stop", json!({"number": number})).await?;
    assert_eq!(stopped["isError"], false, "{stopped}");
    let task = h.store.task(&id).await?.ok_or("task")?;
    assert!(task.status.is_resting(), "{:?}", task.status);
    assert_eq!(tool_text(&stopped)["task"]["number"], json!(number));

    let archived = mcp_tool(
        &h,
        "tok-agent",
        "task_archive",
        json!({"task_id": id.as_str()}),
    )
    .await?;
    assert_eq!(archived["isError"], false, "{archived}");
    assert!(
        h.store
            .task(&id)
            .await?
            .ok_or("task")?
            .archived_at
            .is_some()
    );
    let restored = mcp_tool(
        &h,
        "tok-agent",
        "task_archive",
        json!({"number": number, "archived": false}),
    )
    .await?;
    assert_eq!(restored["isError"], false, "{restored}");
    assert!(
        h.store
            .task(&id)
            .await?
            .ok_or("task")?
            .archived_at
            .is_none()
    );

    let deleted = mcp_tool(&h, "tok-agent", "task_delete", json!({"number": number})).await?;
    assert_eq!(deleted["isError"], false, "{deleted}");
    assert!(h.store.task(&id).await?.is_none(), "deleted");

    let entries = audits(&h, id.as_str()).await?;
    for action in [
        "task.stopped",
        "task.archived",
        "task.unarchived",
        "task.deleted",
    ] {
        assert!(
            entries.iter().any(|(a, by)| a == action && *by == actor),
            "{action} by {actor}: {entries:?}"
        );
    }
    Ok(())
}

/// A task's agent cannot stop, archive or delete its own task.
#[tokio::test]
async fn an_agent_cannot_stop_archive_or_delete_its_own_task() -> TestResult {
    let h = world().await?;
    for tool in ["task_stop", "task_archive", "task_delete"] {
        let refused = mcp_tool(&h, "tok-agent", tool, json!({"task_id": "t-agent"})).await?;
        assert_eq!(refused["isError"], true, "{tool}: {refused}");
        assert!(
            tool_text(&refused).to_string().contains("itself"),
            "{tool} refused for the wrong reason: {refused}"
        );
    }
    let own = h
        .store
        .task(&TaskId::parse("t-agent")?)
        .await?
        .ok_or("agent")?;
    assert_eq!(own.status, TaskStatus::Running);
    assert!(own.archived_at.is_none());
    Ok(())
}

/// The UI's rules hold (a live task is neither archived nor deleted before it is
/// stopped), and a task of another project is not found.
#[tokio::test]
async fn task_tools_follow_the_uis_rules() -> TestResult {
    let h = world().await?;
    seed_task(&h, "t-live", "s1", "u-alice", TaskStatus::Running, None).await?;
    seed_live_attempt(&h, "t-live", "tok-live").await?;
    for tool in ["task_archive", "task_delete"] {
        let refused = mcp_tool(&h, "tok-agent", tool, json!({"task_id": "t-live"})).await?;
        assert_eq!(refused["isError"], true, "{tool}: {refused}");
        assert!(
            tool_text(&refused).to_string().contains("stop the task"),
            "{tool}: {refused}"
        );
    }
    assert!(h.store.task(&TaskId::parse("t-live")?).await?.is_some());

    add_sandbox(&h, "s2", "other", 20010).await?;
    h.github
        .set_perm("alice", "Quartio-Studio/other", perms("write"));
    seed_task(&h, "t-other", "s2", "u-alice", TaskStatus::Queued, None).await?;
    for tool in ["task_stop", "task_archive", "task_delete"] {
        let refused = mcp_tool(&h, "tok-agent", tool, json!({"task_id": "t-other"})).await?;
        assert_eq!(refused["isError"], true, "{tool}: {refused}");
        assert!(
            tool_text(&refused).to_string().contains("not found"),
            "{tool}: {refused}"
        );
    }
    let other = h
        .store
        .task(&TaskId::parse("t-other")?)
        .await?
        .ok_or("other")?;
    assert_eq!(other.status, TaskStatus::Queued);
    Ok(())
}

/// Once the creator lost write access, the agent stops, deletes
/// and runs nothing.
#[tokio::test]
async fn an_agent_whose_creator_lost_access_stops_and_deletes_nothing() -> TestResult {
    let h = world().await?;
    seed_task(&h, "t-side", "s1", "u-alice", TaskStatus::Queued, None).await?;
    let created = mcp_tool(
        &h,
        "tok-agent",
        "automation_create",
        json!({"name": "Nightly", "cron": "0 4 * * *", "prompt": "Check things"}),
    )
    .await?;
    assert_eq!(created["isError"], false, "{created}");
    let automation = tool_text(&created)["automation"]["id"]
        .as_str()
        .ok_or("id")?
        .to_owned();
    h.github
        .set_perm("alice", "Quartio-Studio/studio", perms("read"));
    h.clock
        .0
        .fetch_add(h.app.config.permission_ttl_ms + 1, Ordering::SeqCst);
    for (tool, args) in [
        ("task_stop", json!({"task_id": "t-side"})),
        ("task_archive", json!({"task_id": "t-side"})),
        ("task_delete", json!({"task_id": "t-side"})),
        ("automation_delete", json!({"automation_id": automation})),
        ("automation_run_now", json!({"automation_id": automation})),
        (
            "automation_template_enable",
            json!({"template": "open-issues"}),
        ),
    ] {
        let refused = mcp_tool(&h, "tok-agent", tool, args).await?;
        assert_eq!(refused["isError"], true, "{tool}: {refused}");
        assert!(
            tool_text(&refused).to_string().contains("write access"),
            "{tool} refused for the wrong reason: {refused}"
        );
    }
    let side = h
        .store
        .task(&TaskId::parse("t-side")?)
        .await?
        .ok_or("side")?;
    assert_eq!(side.status, TaskStatus::Queued);
    assert!(h.store.automation(&automation).await?.is_some());
    assert!(h.store.runs(&automation, 10).await?.is_empty(), "no run");
    assert_eq!(
        h.store.automations(&SandboxId::parse("s1")?).await?.len(),
        1,
        "no ready-made automation enabled"
    );
    Ok(())
}

/// An agent runs an automation now and deletes it, as the UI does, audited with the
/// agent; another project's automation is not found.
#[tokio::test]
async fn an_agent_runs_an_automation_now_and_deletes_it() -> TestResult {
    let h = world().await?;
    let created = mcp_tool(
        &h,
        "tok-agent",
        "automation_create",
        json!({"name": "Nightly", "cron": "0 4 * * *", "prompt": "Check things", "enabled": false}),
    )
    .await?;
    let id = tool_text(&created)["automation"]["id"]
        .as_str()
        .ok_or("id")?
        .to_owned();
    let actor = format!(
        "task:{}",
        h.store
            .task(&TaskId::parse("t-agent")?)
            .await?
            .ok_or("agent")?
            .number
    );

    let ran = mcp_tool(
        &h,
        "tok-agent",
        "automation_run_now",
        json!({"automation_id": id}),
    )
    .await?;
    assert_eq!(ran["isError"], false, "{ran}");
    assert_eq!(tool_text(&ran)["run"]["state"], "task_created", "{ran}");
    let task_id = TaskId::parse(
        tool_text(&ran)["run"]["task_id"]
            .as_str()
            .ok_or("task_id")?,
    )?;
    let task = h.store.task(&task_id).await?.ok_or("run task")?;
    assert_eq!(task.created_by, UserId::parse("u-alice")?);

    let deleted = mcp_tool(
        &h,
        "tok-agent",
        "automation_delete",
        json!({"automation_id": id}),
    )
    .await?;
    assert_eq!(deleted["isError"], false, "{deleted}");
    assert!(h.store.automation(&id).await?.is_none());
    assert!(h.store.task(&task_id).await?.is_some(), "its tasks stay");

    let entries = audits(&h, &id).await?;
    for action in ["automation.run_now", "automation.deleted"] {
        assert!(
            entries.iter().any(|(a, by)| a == action && *by == actor),
            "{action} by {actor}: {entries:?}"
        );
    }
    let missing = mcp_tool(
        &h,
        "tok-agent",
        "automation_delete",
        json!({"automation_id": id}),
    )
    .await?;
    assert_eq!(missing["isError"], true, "{missing}");
    assert!(
        tool_text(&missing).to_string().contains("not found"),
        "{missing}"
    );
    Ok(())
}

/// An automation of another project is not found, even when the creator may work there
/// too; it is neither run nor deleted.
#[tokio::test]
async fn automation_tools_stay_in_the_callers_project() -> TestResult {
    let h = world().await?;
    add_sandbox(&h, "s2", "other", 20010).await?;
    h.github
        .set_perm("alice", "Quartio-Studio/other", perms("write"));
    seed_task(&h, "t-other", "s2", "u-alice", TaskStatus::Running, None).await?;
    seed_live_attempt(&h, "t-other", "tok-other").await?;
    let created = mcp_tool(
        &h,
        "tok-other",
        "automation_create",
        json!({"name": "Theirs", "cron": "0 4 * * *", "prompt": "Check things"}),
    )
    .await?;
    assert_eq!(created["isError"], false, "{created}");
    let theirs = tool_text(&created)["automation"]["id"]
        .as_str()
        .ok_or("id")?
        .to_owned();
    for tool in ["automation_run_now", "automation_delete"] {
        let refused = mcp_tool(&h, "tok-agent", tool, json!({"automation_id": theirs})).await?;
        assert_eq!(refused["isError"], true, "{tool}: {refused}");
        assert!(
            tool_text(&refused).to_string().contains("not found"),
            "{tool}: {refused}"
        );
    }
    assert!(h.store.automation(&theirs).await?.is_some());
    assert!(h.store.runs(&theirs, 10).await?.is_empty(), "no run");
    Ok(())
}

/// `task_archive`'s `archived` must be a boolean: a string "false" restores nothing by accident.
#[tokio::test]
async fn task_archive_refuses_a_non_boolean_archived() -> TestResult {
    let h = world().await?;
    seed_task(&h, "t-side", "s1", "u-alice", TaskStatus::Queued, None).await?;
    let stopped = mcp_tool(&h, "tok-agent", "task_stop", json!({"task_id": "t-side"})).await?;
    assert_eq!(stopped["isError"], false, "{stopped}");
    let refused = mcp_tool(
        &h,
        "tok-agent",
        "task_archive",
        json!({"task_id": "t-side", "archived": "false"}),
    )
    .await?;
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        tool_text(&refused).to_string().contains("archived"),
        "{refused}"
    );
    let side = h
        .store
        .task(&TaskId::parse("t-side")?)
        .await?
        .ok_or("side")?;
    assert!(side.archived_at.is_none());
    Ok(())
}

/// None of the tools that stop, delete or run something is pre-allowed in the
/// Cockpit: Claude Code asks the person first.
#[test]
fn the_cockpit_asks_before_every_changing_tool() {
    for tool in [
        "task_stop",
        "task_archive",
        "task_delete",
        "automation_delete",
        "automation_run_now",
        "automation_template_enable",
        "secret_create_from_file",
        "task_message",
        "sandbox_task_create",
        "sandbox_task_update",
        "sandbox_task_message",
        "sandbox_task_stop",
        "sandbox_request_amend",
        "sandbox_request_withdraw",
        "person_ask",
        // The changing ones of the person's project tools.
        "task_restart",
        "task_pause",
        "task_unpause",
        "task_start_now",
        "task_edit",
        "task_close",
        "tasks_reorder",
        "tasks_bulk",
        "task_question_dismiss",
        "notice_dismiss",
        "task_held_prompt",
        "task_merge",
        "task_switch",
        "task_model",
        "instance_update",
        "docker_restart",
        "ci_prioritize",
        "ci_rerun",
        "ci_cancel",
        "cd_deploy",
        "cd_rollback",
        "promote",
        "onboarding_start",
        "superagent_check_set",
        "superagent_check_delete",
        "secret_request_value",
        "ability_report",
        "variables_set",
        "variable_delete",
    ] {
        assert!(
            yulius_app::mcp::COCKPIT_TOOLS.contains(&tool),
            "`{tool}` is not served to the Cockpit"
        );
        assert!(
            !yulius_harness::launch::COCKPIT_READ_ONLY_TOOLS.contains(&tool),
            "`{tool}` runs without asking"
        );
    }
}

/// The tools a Cockpit runs without asking are among those it is served, so a rename cannot
/// silently drop one from the allowlist.
#[test]
fn the_cockpits_read_only_tools_are_served_to_it() {
    for tool in yulius_harness::launch::COCKPIT_READ_ONLY_TOOLS {
        assert!(
            yulius_app::mcp::COCKPIT_TOOLS.contains(&tool),
            "`{tool}` is allowed but not served"
        );
    }
}

/// `task_message` is the Superagent's only: a task's agent is not served it
/// and cannot call it.
#[tokio::test]
async fn a_task_agent_cannot_message_other_tasks() -> TestResult {
    let h = world().await?;
    assert!(
        !yulius_app::mcp::tool_descriptors()
            .iter()
            .any(|tool| tool.name == "task_message")
    );
    seed_task(&h, "t-side", "s1", "u-alice", TaskStatus::Queued, None).await?;
    let result = mcp_tool(
        &h,
        "tok-agent",
        "task_message",
        json!({"task_id": "t-side", "text": "Stop what you do"}),
    )
    .await?;
    assert_eq!(result["isError"], json!(true), "{result}");
    assert!(
        tool_text(&result).to_string().contains("unknown tool"),
        "{result}"
    );
    let side = h
        .store
        .task(&TaskId::parse("t-side")?)
        .await?
        .ok_or("side")?;
    assert_eq!(side.prompt, "do things");
    Ok(())
}

/// What an agent reads of a tool result.
fn said(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// SPEC-487 CHN-004 (AC-CHN-3; the rule of a task naming several tasks read "after" the first
/// one only): a waiting task's start reads back as it is stored, in the record and in the text.
#[tokio::test]
async fn a_start_rule_reads_back_whole() -> TestResult {
    let h = world().await?;
    let sid = SandboxId::parse("s1")?;
    let a = h.store.task(&TaskId::parse("t-agent")?).await?.ok_or("a")?;
    let b = seed_task(&h, "t-b", "s1", "u-alice", TaskStatus::Running, None).await?;
    let c = seed_task(&h, "t-c", "s1", "u-alice", TaskStatus::Running, None).await?;
    let stored = format!(
        "#{} done and #{} done and #{} merged",
        a.number, b.number, c.number
    );
    let (ruled, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "When all three are in", "start_rule": format!("#{} finished && #{} && #{} merged", a.number, b.number, c.number)}),
    )
    .await?;
    assert!(!is_error, "{ruled}");
    assert_eq!(ruled["task"]["start_rule"], stored, "{ruled}");
    assert!(ruled["task"]["runs_after"].is_null(), "{ruled}");
    let number = ruled["task"]["number"].clone();

    let got = mcp_tool(&h, "tok-agent", "task_get", json!({"number": number})).await?;
    assert_eq!(tool_text(&got)["start_rule"], stored);
    let text = said(&got);
    assert!(text.contains(&format!("start rule `{stored}`")), "{text}");
    assert!(!text.contains("after #"), "{text}");
    let listed = said(&mcp_tool(&h, "tok-agent", "tasks_list", json!({})).await?);
    assert!(
        listed.contains(&format!("start rule `{stored}`")),
        "{listed}"
    );

    // A task chained after one task still reads "after #N", and has no rule.
    let (chained, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "After b", "after_task": b.number}),
    )
    .await?;
    assert!(!is_error, "{chained}");
    assert_eq!(chained["task"]["runs_after"], json!(b.number));
    assert!(chained["task"]["start_rule"].is_null(), "{chained}");

    // A rule that can no longer be true says so where the rule is read.
    h.store
        .transition_task(
            &b.id,
            None,
            TaskStatus::Stopped(yulius_domain::task::StopReason::Cancelled),
            None,
            h.app.now(),
        )
        .await?;
    h.app.advance_rule_chains(&sid).await;
    let got = mcp_tool(&h, "tok-agent", "task_get", json!({"number": number})).await?;
    let blocked = tool_text(&got)["start_blocked"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(blocked.contains("can no longer become true"), "{got}");
    assert!(
        said(&got).contains(&format!("will not start by itself: {blocked}")),
        "{}",
        said(&got)
    );
    Ok(())
}

/// SPEC-487 CHN-005 (AC-CHN-4; "after all current tasks are done" could not be said):
/// `after_all_tasks` waits for every task of the project that has not ended, stored as the rule
/// that names them; ended and prepared tasks, the task itself and tasks waiting on it are left
/// out; with none left it starts now; it stands alone among the start choices.
#[tokio::test]
async fn after_all_tasks_names_every_task_that_has_not_ended() -> TestResult {
    let h = world().await?;
    let a = h.store.task(&TaskId::parse("t-agent")?).await?.ok_or("a")?;
    let b = seed_task(&h, "t-b", "s1", "u-alice", TaskStatus::Queued, None).await?;
    seed_task(&h, "t-ended", "s1", "u-alice", TaskStatus::Closed, None).await?;
    seed_task(
        &h,
        "t-prepared",
        "s1",
        "u-alice",
        TaskStatus::Prepared,
        None,
    )
    .await?;
    // Tasks that will not become done by themselves are not waited for (review round 1):
    // one that is stopping, and a session that answered and has nothing open (the list reads
    // "Answered" under Done; it never becomes `done` and would hold the rule for ever).
    seed_task(
        &h,
        "t-stopping",
        "s1",
        "u-alice",
        TaskStatus::Stopping,
        None,
    )
    .await?;
    let answered = seed_task(&h, "t-answered", "s1", "u-alice", TaskStatus::Running, None).await?;
    h.store
        .set_activity(
            &answered.id,
            Some(yulius_domain::task::Activity::Waiting),
            h.app.now(),
        )
        .await?;
    let (last, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Once the board is clear", "after_all_tasks": true}),
    )
    .await?;
    assert!(!is_error, "{last}");
    assert_eq!(last["task"]["status"], "chained", "{last}");
    assert_eq!(
        last["task"]["start_rule"],
        format!("#{} done and #{} done", a.number, b.number),
        "{last}"
    );

    // Changed in place: the task itself and a task waiting on it are not waited for.
    let (first, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Prepared for later", "prepared": true}),
    )
    .await?;
    assert!(!is_error, "{first}");
    let first_number = first["task"]["number"].as_u64().ok_or("number")?;
    let (follower, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "After the prepared one", "after_task": first_number}),
    )
    .await?;
    assert!(!is_error, "{follower}");
    // And one that waits on that follower by a rule: it waits on the first through it.
    let (second, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "After the follower", "start_rule": format!("#{} done or #{} merged", follower["task"]["number"], b.number)}),
    )
    .await?;
    assert!(!is_error, "{second}");
    let updated = mcp_tool(
        &h,
        "tok-agent",
        "task_update",
        json!({"number": first_number, "after_all_tasks": true}),
    )
    .await?;
    assert_eq!(updated["isError"], false, "{updated}");
    assert_eq!(
        tool_text(&updated)["task"]["start_rule"],
        format!(
            "#{} done and #{} done and #{} done",
            a.number,
            b.number,
            last["task"]["number"].as_u64().ok_or("number")?
        ),
        "{updated}"
    );

    // It stands alone.
    for other in [
        json!({"after_task": a.number}),
        json!({"start_rule": format!("#{} done", a.number)}),
        json!({"supertask": true}),
        json!({"prepared": true}),
        json!({"start_at": "2099-01-01T00:00:00Z"}),
    ] {
        let mut args =
            json!({"done_when": "the change is merged", "prompt": "x", "after_all_tasks": true});
        for (key, value) in other.as_object().ok_or("object")? {
            args[key] = value.clone();
        }
        let (text, is_error) = task_create(&h, "tok-agent", args.clone()).await?;
        assert!(is_error, "{args} was accepted: {text}");
        assert!(text.to_string().contains("after_all_tasks"), "{text}");
    }
    let (text, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "x", "after_all_tasks": "yes"}),
    )
    .await?;
    assert!(is_error, "{text}");
    // A blank text is no start choice, as for every other tool argument.
    let (blank, is_error) = task_create(
        &h,
        "tok-agent",
        json!({"done_when": "the change is merged", "prompt": "Blank texts are no choice", "after_all_tasks": true, "start_rule": " ", "start_at": ""}),
    )
    .await?;
    assert!(!is_error, "{blank}");
    assert_eq!(blank["task"]["status"], "chained", "{blank}");
    Ok(())
}

/// With no task left that has not ended, `after_all_tasks` starts the task
/// now and says so; with more than a rule can name, it is refused with what to do.
#[tokio::test]
async fn after_all_tasks_with_nothing_left_starts_now() -> TestResult {
    use yulius_app::coordination::{Channel, ProjectCaller};
    let h = world().await?;
    let sid = SandboxId::parse("s1")?;
    // A Superagent has no task of its own, and the project's only task has ended.
    h.store
        .transition_task(
            &TaskId::parse("t-agent")?,
            None,
            TaskStatus::Closed,
            None,
            h.app.now(),
        )
        .await?;
    let caller = ProjectCaller {
        sandbox: sid.clone(),
        user: UserId::parse("u-alice")?,
        task: None,
        channel: Channel::Superagent,
        actor: "cockpit:alice".into(),
        detail: json!({}),
    };
    let args = json!({"done_when": "the change is merged", "prompt": "Nothing to wait for", "harness": "claude", "after_all_tasks": true});
    let created = h.app.tool_task_create(&caller, &args).await?;
    assert_eq!(created["task"]["status"], "queued", "{created}");
    assert!(created["task"]["start_rule"].is_null(), "{created}");
    assert!(
        created["note"]
            .as_str()
            .is_some_and(|note| note.contains("No task of this project is left to wait for")),
        "{created}"
    );

    for n in 0..yulius_domain::rule::MAX_ATOMS {
        seed_task(
            &h,
            &format!("t-many-{n}"),
            "s1",
            "u-alice",
            TaskStatus::Queued,
            None,
        )
        .await?;
    }
    let before = h.store.tasks(&sid, false).await?.len();
    let refused = h
        .app
        .tool_task_create(&caller, &args)
        .await
        .err()
        .map(|err| err.public_message())
        .unwrap_or_default();
    assert!(
        refused.contains("65 tasks of this project have not ended")
            && refused.contains("start_rule"),
        "{refused}"
    );
    assert_eq!(h.store.tasks(&sid, false).await?.len(), before);
    Ok(())
}

/// `task_update` with `after_all_tasks` and
/// nothing left starts the task now and says so, and a task that has started no longer answers
/// how it waited.
#[tokio::test]
async fn task_update_after_all_tasks_with_nothing_left_starts_now() -> TestResult {
    use yulius_app::coordination::{Channel, ProjectCaller};
    let h = world().await?;
    let sid = SandboxId::parse("s1")?;
    let agent = TaskId::parse("t-agent")?;
    let caller = ProjectCaller {
        sandbox: sid.clone(),
        user: UserId::parse("u-alice")?,
        task: None,
        channel: Channel::Superagent,
        actor: "cockpit:alice".into(),
        detail: json!({}),
    };
    let waiting = h
        .app
        .tool_task_create(
            &caller,
            &json!({"done_when": "the change is merged", "prompt": "After the agent's task", "harness": "claude", "after_task": 1}),
        )
        .await?;
    assert_eq!(waiting["task"]["runs_after"], 1, "{waiting}");
    let number = waiting["task"]["number"].clone();
    h.store
        .transition_task(&agent, None, TaskStatus::Closed, None, h.app.now())
        .await?;
    h.app.advance_chains(&agent).await;
    let blocked = h
        .app
        .tool_task_get(&caller, &json!({"number": number}))
        .await?;
    assert!(
        blocked["start_blocked"]
            .as_str()
            .is_some_and(|why| why.contains("was closed before it was done")),
        "{blocked}"
    );

    let updated = h
        .app
        .tool_task_update(&caller, &json!({"number": number, "after_all_tasks": true}))
        .await?;
    assert_eq!(updated["task"]["status"], "queued", "{updated}");
    assert!(
        updated["note"]
            .as_str()
            .is_some_and(|note| note.contains("No task of this project is left to wait for")),
        "{updated}"
    );
    for key in ["start_rule", "start_blocked"] {
        assert!(updated["task"][key].is_null(), "{key}: {updated}");
    }
    Ok(())
}

/// A caller whose person may not work in the project learns nothing of
/// its tasks from `after_all_tasks`' bound.
#[tokio::test]
async fn after_all_tasks_counts_nothing_for_a_person_without_access() -> TestResult {
    use yulius_app::coordination::{Channel, ProjectCaller};
    let h = world().await?;
    for n in 0..=yulius_domain::rule::MAX_ATOMS {
        seed_task(
            &h,
            &format!("t-many-{n}"),
            "s1",
            "u-alice",
            TaskStatus::Queued,
            None,
        )
        .await?;
    }
    let reader = ProjectCaller {
        sandbox: SandboxId::parse("s1")?,
        user: UserId::parse("u-bob")?,
        task: None,
        channel: Channel::Superagent,
        actor: "cockpit:bob".into(),
        detail: json!({}),
    };
    let refused = h
        .app
        .tool_task_create(
            &reader,
            &json!({"done_when": "the change is merged", "prompt": "x", "after_all_tasks": true}),
        )
        .await
        .err()
        .map(|err| err.public_message())
        .unwrap_or_default();
    assert!(!refused.is_empty(), "accepted");
    assert!(!refused.contains("tasks of this project"), "{refused}");
    Ok(())
}

/// `task_fork` forks a task of the project for the agent's creator;
/// a task without a conversation is refused, said in words, and nothing is created.
#[tokio::test]
async fn task_fork_refuses_a_task_without_a_conversation() -> TestResult {
    let h = world().await?;
    seed_task(&h, "t-new", "s1", "u-alice", TaskStatus::Closed, None).await?;
    let before = h.store.tasks(&SandboxId::parse("s1")?, true).await?.len();
    let result = mcp_tool(
        &h,
        "tok-agent",
        "task_fork",
        json!({"task_id": "t-new", "message": "Try the other way"}),
    )
    .await?;
    assert_eq!(result["isError"], json!(true), "{result}");
    let text = tool_text(&result);
    assert!(
        text.as_str()
            .is_some_and(|t| t.contains("no conversation to fork yet")),
        "{text}"
    );
    assert_eq!(
        h.store.tasks(&SandboxId::parse("s1")?, true).await?.len(),
        before
    );
    // An unknown task is refused too.
    let listed = mcp_tool(&h, "tok-agent", "task_fork", json!({"number": 999})).await?;
    assert_eq!(listed["isError"], json!(true));
    Ok(())
}

/// Forking changes nothing of the source, so anyone who may work in the project forks
/// another person's task (view of the task, work in the project); a reader may not.
#[tokio::test]
async fn a_writer_may_fork_another_persons_task_and_a_reader_may_not() -> TestResult {
    use axum::http::{Method, StatusCode};
    let h = harness_configured(|c| c.max_live_sessions = 0)?;
    support::exhausted_subscription(&h).await?;
    add_sandbox(&h, "s1", "studio", 20000).await?;
    let alice = user_with_token(&h, "u-alice", "alice", false).await?;
    let bob = user_with_token(&h, "u-bob", "bob", false).await?;
    h.github
        .set_perm("alice", "Quartio-Studio/studio", perms("write"));
    h.github
        .set_perm("bob", "Quartio-Studio/studio", perms("read"));
    seed_task(&h, "t-carol", "s1", "u-bob", TaskStatus::Closed, None).await?;
    let fork = |creds| {
        support::call(
            &h.router,
            Method::POST,
            "/api/tasks/t-carol/fork",
            Some(json!({"message": "Try the other way"})),
            creds,
        )
    };
    // Past the access checks: refused only because the task has no conversation yet.
    let written = fork(&alice).await?;
    assert_eq!(
        written.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        written.body
    );
    assert!(
        written
            .body
            .to_string()
            .contains("no conversation to fork yet"),
        "{}",
        written.body
    );
    let read = fork(&bob).await?;
    assert_eq!(read.status, StatusCode::FORBIDDEN, "{}", read.body);
    Ok(())
}
