//! SPEC-702 ZC-003, AC-6: tasks of one sandbox asking for the same access change are one
//! request, answered together: a person's answer to one ends the others, which are told so in
//! the audit; a request for another change stays. Real processes: a fake agent echoes prompts.

use std::time::Duration;

use crate::support::eventually;
use crate::support::live::UNSERVED;
use crate::support::live::pool::{new_task, pool, pool_live, runtime, screen, seed, stop, temp};
use yulius_domain::ids::TaskId;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn a_persons_answer_to_one_access_request_answers_all() -> TestResult {
    use yulius_ptyhost::test_support::locate_fake_agent;
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let agent = crate::support::agents::FakeAgentOptions {
        transcript: true,
        answers_first_message: true,
        ..crate::support::agents::FakeAgentOptions::default()
    };
    let rt = runtime()?;
    rt.block_on(async {
        let app = pool(pool_live(&fake, agent), &data, UNSERVED, |config| {
            config.goal_ready_ms = 2_000
        })?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let mut tasks = Vec::new();
        for title in ["First", "Second", "Third", "Other"] {
            let id = new_task(&app, &sandbox, &user, title).await?;
            eventually("the first answer", Duration::from_secs(30), || {
                let shown = screen(&app, &id);
                let expected = format!("ECHO: {title}: answer with an echo");
                async move { shown.contains(&expected) }
            })
            .await?;
            tasks.push(id);
        }
        // As `needs_you {kind: "access"}` records them (the tool's mapping is tested in
        // telegram.rs): the same change, case and spacing aside, shares one cause.
        let wanted = "Give the deploy bot write access to acme/infra";
        let ask = |id: &TaskId, action: &str, at: i64| {
            let record = yulius_app::needs_you::NeedsYouRecord {
                action: action.into(),
                happened: None,
                problem: None,
                decision: false,
                link: None,
                at,
                cause: Some(app.access_cause(action)),
                named: Default::default(),
            };
            let (app, id) = (std::sync::Arc::clone(&app), id.clone());
            async move {
                app.deps
                    .store
                    .set_task_needs_you(&id, Some(&record), yulius_domain::time::Timestamp(at))
                    .await
            }
        };
        let now = app.now().0;
        ask(&tasks[0], wanted, now - 3_000).await?;
        ask(&tasks[1], &wanted.to_uppercase(), now - 2_000).await?;
        ask(&tasks[2], &format!(" {wanted} "), now - 1_000).await?;
        ask(
            &tasks[3],
            "Give the deploy bot read access to acme/docs",
            now - 1_000,
        )
        .await?;
        let open = |id: &TaskId| {
            let (app, id) = (std::sync::Arc::clone(&app), id.clone());
            async move {
                app.deps
                    .store
                    .task_needs_you(&id)
                    .await
                    .map(|r| r.is_some())
            }
        };

        // The owner answers the second one through their Superagent.
        let caller = yulius_app::coordination::ProjectCaller {
            sandbox: sandbox.clone(),
            user: user.clone(),
            task: None,
            channel: yulius_app::coordination::Channel::Superagent,
            actor: "cockpit:admin".into(),
            detail: serde_json::json!({"via": "cockpit"}),
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let sent = loop {
            match app
                .tool_task_message(
                    &caller,
                    &serde_json::json!({"task_id": tasks[1].as_str(), "text": "Granted"}),
                )
                .await
            {
                Ok(sent) => break sent,
                Err(yulius_app::error::AppError::Conflict(_))
                    if std::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                Err(err) => return Err(err.into()),
            }
        };
        assert_eq!(sent["delivered"], "sent", "{sent}");
        for id in &tasks[..3] {
            assert!(!open(id).await?, "answered together");
        }
        assert!(open(&tasks[3]).await?, "another change stays");
        for id in [&tasks[0], &tasks[2]] {
            let rows = app
                .deps
                .store
                .audit_details(id.as_str(), "task.needs_you.answered_shared", 10)
                .await?;
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert!(rows[0].starts_with("access:"), "{rows:?}");
            assert!(!rows[0].contains("deploy bot"), "{rows:?}");
        }
        for id in &tasks {
            stop(&app, id).await?;
        }
        Ok(())
    })
}
