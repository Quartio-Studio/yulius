//! Asari AI's models (SPEC-704, ADR-0489): a task on one starts without a Claude subscription,
//! authenticated by the project's agent secret `ASARI_API_KEY` bound to `api.asari.ai`, and is
//! refused with what to set up when that secret is missing or bound elsewhere. Real processes:
//! the fake agent reports its environment (never a value).

use crate::support::eventually;
use crate::support::live::pool::{ScriptedUsage, build_with, runtime, screen, seed, temp};
use crate::support::live::task;

use std::sync::Arc;
use std::time::Duration;

use crate::support::TestResult;
use crate::support::agents::FakeAgentOptions;
use yulius_app::auth::AuthContext;
use yulius_app::context::App;
use yulius_app::lifecycle::NewTask;
use yulius_app::model::{TaskMode, TaskOrigin};
use yulius_contracts::api::secrets::AgentSecretInput;
use yulius_contracts::api::tasks::CreateTask;
use yulius_domain::harness::Harness;
use yulius_domain::ids::{SandboxId, UserId};
use yulius_domain::task::{FailReason, TaskStatus};
use yulius_ptyhost::test_support::locate_fake_agent;

const ASARI_MODEL: &str = "deepseek-v4.1-flash-1017";
/// A made-up key: only its placeholder may reach the agent.
const KEY: &str = "asari-test-key-not-a-real-one-0001";

async fn ctx(app: &App, user: &UserId) -> Result<AuthContext, Box<dyn std::error::Error>> {
    Ok(AuthContext {
        user: app.deps.store.user(user).await?.ok_or("user")?,
        csrf_token: None,
        session_hash: None,
        token: None,
    })
}

async fn add_key(
    app: &App,
    ctx: &AuthContext,
    sandbox: &SandboxId,
    name: &str,
    hosts: &[&str],
) -> TestResult {
    app.create_agent_secret(
        ctx,
        sandbox.as_str(),
        &AgentSecretInput {
            name: name.into(),
            hosts: hosts.iter().map(|h| (*h).to_owned()).collect(),
            value: KEY.into(),
            ..AgentSecretInput::default()
        },
    )
    .await?;
    Ok(())
}

fn asari_task(prompt: &str) -> CreateTask {
    CreateTask {
        prompt: prompt.into(),
        harness: String::new(),
        workflow_id: None,
        model: Some(ASARI_MODEL.into()),
        effort: None,
        title: Some("Asari".into()),
        mode: Some("prompt".into()),
        after_task_id: None,
        start_rule: None,
        supertask: false,
        prepared: false,
        start_at: None,
    }
}

/// SPEC-704 ASR-004, AC-4: on an instance without any Claude subscription, a task on DeepSeek
/// V4.1 Flash starts on the project's bound key: its run has no account, holds the key's
/// placeholder and Asari's environment, and no subscription token; the fake agent answers.
#[test]
fn an_asari_task_starts_without_a_claude_subscription_on_the_projects_key() -> TestResult {
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let agent = FakeAgentOptions {
            transcript: true,
            answers_first_message: true,
            report_env: vec![
                "ANTHROPIC_API_KEY".into(),
                "ANTHROPIC_BASE_URL".into(),
                "ANTHROPIC_MODEL".into(),
                "ASARI_API_KEY".into(),
                "CLAUDE_CODE_OAUTH_TOKEN".into(),
            ],
            ..FakeAgentOptions::default()
        };
        let app = build_with(&data, &fake, Arc::new(ScriptedUsage::default()), agent)?;
        let (sandbox, user) = seed(&app, &data, &[]).await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        let created = app
            .create_task(&ctx, sandbox.as_str(), &asari_task("Say hello"))
            .await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        let record = task(&app, &id).await?;
        assert_eq!(record.harness, Harness::ClaudeCode);
        assert_eq!(record.model.as_deref(), Some(ASARI_MODEL));
        let placeholder = "yulius-secret-ASARI_API_KEY";
        let base_url = "https://api.asari.ai/api/v1/serving/anthropic";
        let wanted = [
            format!("ENV ANTHROPIC_API_KEY=set len={}", placeholder.len()),
            format!("ENV ANTHROPIC_BASE_URL=set len={}", base_url.len()),
            format!("ENV ANTHROPIC_MODEL=set len={}", ASARI_MODEL.len()),
            format!("ENV ASARI_API_KEY=set len={}", placeholder.len()),
            "ENV CLAUDE_CODE_OAUTH_TOKEN=unset".to_owned(),
            // The fake agent's answer to the prompt: the run went on.
            "ECHO: Say hello".to_owned(),
        ];
        eventually(
            "the Asari run's environment and answer",
            Duration::from_secs(30),
            || {
                let (app, id, wanted) = (app.clone(), id.clone(), wanted.clone());
                async move {
                    let shown = screen(&app, &id);
                    wanted.iter().all(|line| shown.contains(line))
                }
            },
        )
        .await
        .map_err(|err| format!("{err}\n{}", screen(&app, &id)))?;
        assert!(!screen(&app, &id).contains(KEY), "the key's value");
        let attempt = app
            .deps
            .store
            .live_attempt(&id)
            .await?
            .ok_or("no attempt")?;
        assert_eq!(attempt.account_id, None);
        assert_eq!(attempt.model.as_deref(), Some(ASARI_MODEL));
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

/// SPEC-704 ASR-004, AC-4: without `ASARI_API_KEY`, with the key bound to another host, or with
/// another secret bound to Asari, an Asari task is refused before it exists, naming the secret,
/// the host and the Secrets page; a Claude task without a subscription keeps its own refusal.
#[test]
fn an_asari_task_is_refused_until_the_projects_key_is_bound_to_asari() -> TestResult {
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let app = build_with(
            &data,
            &fake,
            Arc::new(ScriptedUsage::default()),
            FakeAgentOptions::default(),
        )?;
        let (sandbox, user) = seed(&app, &data, &[]).await?;
        let ctx = ctx(&app, &user).await?;
        let refused = |app: Arc<App>, ctx: AuthContext, sandbox: SandboxId| async move {
            let before = app.deps.store.tasks(&sandbox, false).await?.len();
            let said = match app
                .create_task(&ctx, sandbox.as_str(), &asari_task("Say hello"))
                .await
            {
                Ok(task) => return Err(format!("created {task:?}").into()),
                Err(err) => (err.code(), err.to_string()),
            };
            assert_eq!(app.deps.store.tasks(&sandbox, false).await?.len(), before);
            Ok::<_, Box<dyn std::error::Error>>(said)
        };
        let (code, said) = refused(app.clone(), ctx.clone(), sandbox.clone()).await?;
        assert_eq!(code, "asari_key_required", "{said}");
        for part in ["ASARI_API_KEY", "api.asari.ai", "Secrets"] {
            assert!(said.contains(part), "{said}");
        }
        // A start nobody is asked about (an automation's, a chain's) is refused at its launch
        // instead, never placed on a subscription: the task fails as a precondition.
        let unasked = app
            .create_task_internal(NewTask {
                sandbox: sandbox.clone(),
                created_by: user.clone(),
                prompt: "Say hello".into(),
                harness: Harness::ClaudeCode,
                title: Some("Unasked".into()),
                workflow_id: None,
                steps: Vec::new(),
                model: Some(ASARI_MODEL.into()),
                effort: None,
                origin: TaskOrigin::Automation,
                automation_run: None,
                start: true,
                mode: TaskMode::Prompt,
                supertask: false,
            })
            .await?;
        eventually("the refused launch", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), unasked.id.clone());
            async move {
                task(&app, &id)
                    .await
                    .is_ok_and(|t| t.status == TaskStatus::Failed(FailReason::Precondition))
            }
        })
        .await?;
        assert!(
            app.deps.store.attempts(&unasked.id).await?.is_empty(),
            "nothing was placed or spawned"
        );
        add_key(&app, &ctx, &sandbox, "OTHER_KEY", &["api.asari.ai"]).await?;
        add_key(
            &app,
            &ctx,
            &sandbox,
            "ASARI_API_KEY",
            &["other.example.test"],
        )
        .await?;
        let (code, said) = refused(app.clone(), ctx.clone(), sandbox.clone()).await?;
        assert_eq!(code, "asari_key_required", "{said}");
        // A prepared Asari task waits for a person, as a prepared Claude task does.
        let prepared = app
            .create_task(
                &ctx,
                sandbox.as_str(),
                &CreateTask {
                    prepared: true,
                    ..asari_task("Later")
                },
            )
            .await?;
        assert_eq!(prepared.status, "prepared");
        let claude = app
            .create_task(
                &ctx,
                sandbox.as_str(),
                &CreateTask {
                    model: None,
                    ..asari_task("Claude")
                },
            )
            .await
            .map_err(|err| err.code())
            .err();
        assert_eq!(claude, Some("claude_account_required"));
        Ok(())
    })
}
