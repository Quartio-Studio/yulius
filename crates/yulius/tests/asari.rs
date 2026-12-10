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

fn notices(watch: &mut tokio::sync::broadcast::Receiver<yulius_app::hub::HubFrame>) -> Vec<String> {
    let mut said = Vec::new();
    while let Ok(frame) = watch.try_recv() {
        if let yulius_app::hub::HubFrame::Notice(text) = frame {
            said.push(text);
        }
    }
    said
}

/// SPEC-704 ASR-005: Asari's limit (429), unpaid balance (402) or refusal of the key (401) is
/// Asari's, never a Claude subscription's. Each is the record Claude Code 2.1.337 writes for
/// Asari's route (no Claude limit structure). With a healthy Claude subscription beside it, the
/// run is not moved to it, the subscription is not marked, and the task asks a person, in
/// Asari's words, naming Asari AI and what to do.
fn asari_stop_stays_off_the_claude_pool(status: u16) -> TestResult {
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let agent = FakeAgentOptions {
            transcript: true,
            limit_after: Some(1),
            // Long enough for the request to be seen first (the condition waits poll often).
            limit_continues_ms: Some(5_000),
            api_error_status: Some(status),
            ..FakeAgentOptions::default()
        };
        let app = build_with(&data, &fake, Arc::new(ScriptedUsage::default()), agent)?;
        let (sandbox, user) = seed(&app, &data, &["a-claude"]).await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        let created = app
            .create_task(&ctx, sandbox.as_str(), &asari_task("Say hello"))
            .await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        eventually("the Asari run", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("FAKE-AGENT READY") }
        })
        .await?;
        let mut watch = app.runtime(&id).hub.watch();
        app.send_input(&id, b"hello\r").await?;
        // Kept as the poll saw it: the session goes on by itself a few seconds later.
        let seen = std::sync::Mutex::new(None);
        eventually("the request", Duration::from_secs(30), || async {
            let request = app.deps.store.task_needs_you(&id).await.ok().flatten();
            let found = request.is_some();
            if let (Some(request), Ok(mut kept)) = (request, seen.lock()) {
                *kept = Some(request);
            }
            found
        })
        .await?;
        let request = seen
            .into_inner()
            .map_err(|_| "poisoned")?
            .ok_or("request")?;
        let happened = request.happened.clone().unwrap_or_default();
        assert!(happened.contains("Asari AI"), "{request:?}");
        let (wanted, words) = match status {
            401 => ("ASARI_API_KEY", "The API key is not valid"),
            // One wording fits both: Asari's own words say which it is.
            402 => ("a usage limit or an unpaid balance", "Insufficient balance"),
            _ => (
                "a usage limit or an unpaid balance",
                "Rate limit exceeded for this key",
            ),
        };
        for part in [wanted, words] {
            assert!(
                request.action.contains(part) || happened.contains(part),
                "{request:?}"
            );
        }
        assert!(!happened.contains("Claude refused"), "{request:?}");
        let said = notices(&mut watch);
        assert!(
            said.iter()
                .any(|n| n.contains("Asari AI") && n.contains(wanted) && n.contains(words)),
            "{said:?}"
        );
        assert!(said.iter().all(|n| !n.contains("..")), "{said:?}");
        // Nothing moved or marked: one run, on no subscription; the Claude one untouched.
        let attempts = app.deps.store.attempts(&id).await?;
        assert_eq!(attempts.len(), 1, "{attempts:?}");
        assert!(attempts.iter().all(|a| a.account_id.is_none()));
        let claude = app
            .deps
            .store
            .account(&yulius_domain::ids::AccountId::parse("a-claude")?)
            .await?
            .ok_or("account")?;
        assert_eq!(claude.status, yulius_app::model::AccountStatus::Ok);
        assert_eq!(claude.last_error, None);
        assert!(app.deps.store.task_pin(&id).await?.is_none());
        let task = task(&app, &id).await?;
        assert_eq!(task.status, TaskStatus::Running);
        // The session goes on at Asari again (as Claude Code does at a limit's reset): the
        // agent's work ends the request.
        eventually("the request's end", Duration::from_secs(30), || async {
            app.deps
                .store
                .task_needs_you(&id)
                .await
                .is_ok_and(|n| n.is_none())
        })
        .await
        .map_err(|err| format!("{err}\n{}", screen(&app, &id)))?;
        assert_eq!(app.deps.store.attempts(&id).await?.len(), 1);
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

#[test]
fn an_asari_usage_limit_stays_off_the_claude_pool() -> TestResult {
    asari_stop_stays_off_the_claude_pool(429)
}

#[test]
fn an_asari_balance_stays_off_the_claude_pool() -> TestResult {
    asari_stop_stays_off_the_claude_pool(402)
}

#[test]
fn an_asari_refusal_stays_off_the_claude_pool() -> TestResult {
    asari_stop_stays_off_the_claude_pool(401)
}

/// SPEC-704 ASR-005: a task on Asari AI runs on no subscription, so a person cannot move it to
/// one, continue it on one or fork it onto one; a fork without a model runs the default Claude
/// model and needs a Claude subscription like any Claude task.
#[test]
fn an_asari_task_is_never_put_on_a_subscription_by_hand() -> TestResult {
    use yulius_contracts::api::tasks::{ContinueTask, ForkTask};
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let agent = FakeAgentOptions {
            transcript: true,
            answers_first_message: true,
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
        eventually("the Asari answer", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("ECHO: Say hello") }
        })
        .await?;
        let fork = |model: Option<&str>, account: Option<&str>| ForkTask {
            model: model.map(str::to_owned),
            account_id: account.map(str::to_owned),
            ..ForkTask::default()
        };
        let default_fork = app
            .fork_task(&ctx, id.as_str(), &fork(None, None))
            .await
            .map(|t| t.id)
            .map_err(|err| err.code());
        assert_eq!(default_fork, Err("claude_account_required"));
        crate::support::live::pool::add_account(&app, "a-claude").await?;
        let on_asari = |result: Result<String, yulius_app::error::AppError>| match result {
            Ok(id) => Err(format!("accepted: {id}")),
            Err(err) if err.code() == "conflict" && err.to_string().contains("Asari AI") => Ok(()),
            Err(err) => Err(format!("{}: {err}", err.code())),
        };
        let claude = || ContinueTask {
            account_id: Some("a-claude".into()),
            prompt: None,
        };
        on_asari(
            app.switch_task(&ctx, id.as_str(), &claude())
                .await
                .map(|t| t.id),
        )?;
        on_asari(
            app.switch_task(&ctx, id.as_str(), &ContinueTask::default())
                .await
                .map(|t| t.id),
        )?;
        on_asari(
            app.fork_task(
                &ctx,
                id.as_str(),
                &fork(Some(ASARI_MODEL), Some("a-claude")),
            )
            .await
            .map(|t| t.id),
        )?;
        app.stop_task_now(&id).await?;
        eventually("the stop", Duration::from_secs(30), || async {
            task(&app, &id).await.is_ok_and(|t| t.status.is_resting())
        })
        .await?;
        on_asari(
            app.continue_task(&ctx, id.as_str(), &claude())
                .await
                .map(|t| t.id),
        )?;
        assert_eq!(app.deps.store.attempts(&id).await?.len(), 1);
        assert!(app.deps.store.task_pin(&id).await?.is_none());
        Ok(())
    })
}

/// SPEC-704 ASR-005: the pool never holds a prompt of a run on Asari AI (the prompt hook's look,
/// with no Claude subscription to wait for) nor moves it at a turn's end (the Stop hook's, with a
/// healthy one beside it): the session goes on in its one process.
fn an_asari_run_stays_put(accounts: &[&str]) -> TestResult {
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        // Its hooks reach Yulius: each turn's Stop asks whether the run moves.
        let agent = FakeAgentOptions {
            transcript: true,
            hooks: true,
            answers_first_message: true,
            ..FakeAgentOptions::default()
        };
        let (app, _) = crate::support::live::pool::pool_live(&fake, agent)
            .start(&data, 0, |_| {})
            .await?;
        let (sandbox, user) = seed(&app, &data, accounts).await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        let created = app
            .create_task(&ctx, sandbox.as_str(), &asari_task("Say hello"))
            .await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        for (typed, echoed) in [
            (None, "ECHO: Say hello"),
            (Some("again"), "ECHO: again"),
            (Some("more"), "ECHO: more"),
        ] {
            if let Some(text) = typed {
                app.send_input(&id, format!("{text}\r").as_bytes()).await?;
            }
            let turn = eventually("the turn", Duration::from_secs(30), || {
                let (app, id) = (app.clone(), id.clone());
                async move { screen(&app, &id).contains(echoed) }
            })
            .await;
            if let Err(err) = turn {
                let record = task(&app, &id).await?;
                let attempts = app.deps.store.attempts(&id).await?;
                return Err(format!(
                    "{err}: {:?} {:?} {attempts:?}\n{}",
                    record.status,
                    record.activity,
                    screen(&app, &id)
                )
                .into());
            }
        }
        let attempts = app.deps.store.attempts(&id).await?;
        assert_eq!(attempts.len(), 1, "{attempts:?}");
        assert_eq!(attempts[0].account_id, None);
        assert_eq!(screen(&app, &id).matches("FAKE-AGENT READY").count(), 1);
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

#[test]
fn an_asari_run_is_never_moved_at_its_turns_ends() -> TestResult {
    an_asari_run_stays_put(&["a-claude"])
}

#[test]
fn an_asari_prompt_waits_for_no_subscription() -> TestResult {
    an_asari_run_stays_put(&[])
}

/// SPEC-704 ASR-005: a reviewer of a session on Asari AI runs on Asari's model, so a limit that
/// cuts it off is Asari's: the session is not moved at its turn's end to a Claude subscription
/// that could run the round's Fable, and the task asks a person, as at the session's own limit.
#[test]
fn a_cut_off_reviewer_on_asari_moves_nothing() -> TestResult {
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let agent = FakeAgentOptions {
            transcript: true,
            hooks: true,
            // The reviewer answers on Asari's model and gets Asari's 429 in its own transcript.
            api_error_status: Some(429),
            ..FakeAgentOptions::default()
        };
        let (app, _) = crate::support::live::pool::pool_live(&fake, agent)
            .start(&data, 0, |_| {})
            .await?;
        let (sandbox, user) = seed(&app, &data, &["a-claude"]).await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        let created = app
            .create_task(&ctx, sandbox.as_str(), &asari_task("Review it"))
            .await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        eventually("the Asari run", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("FAKE-AGENT READY") }
        })
        .await?;
        let mut watch = app.runtime(&id).hub.watch();
        for (typed, shown) in [
            ("hello", "ECHO: hello"),
            ("/reviewer-limit yulius-reviewer", "CUT OFF"),
            ("more", "ECHO: more"),
        ] {
            app.send_input(&id, format!("{typed}\r").as_bytes()).await?;
            let seen = eventually("the turn", Duration::from_secs(30), || {
                let (app, id) = (app.clone(), id.clone());
                async move { screen(&app, &id).contains(shown) }
            })
            .await;
            if let Err(err) = seen {
                let attempts = app.deps.store.attempts(&id).await?;
                return Err(format!("{err}: {attempts:?}\n{}", screen(&app, &id)).into());
            }
        }
        // The turn after the cut-off ended: a move would have been decided at its Stop.
        eventually("the turn's end", Duration::from_secs(30), || async {
            task(&app, &id)
                .await
                .is_ok_and(|t| t.activity != Some(yulius_domain::task::Activity::Working))
        })
        .await?;
        let attempts = app.deps.store.attempts(&id).await?;
        assert_eq!(attempts.len(), 1, "{attempts:?}");
        assert!(app.deps.store.switches(&id).await?.is_empty());
        let said = notices(&mut watch);
        assert!(
            said.iter().any(|n| n.contains("Asari AI")
                && n.contains("usage limit")
                && n.contains("Rate limit exceeded for this key")),
            "{said:?}"
        );
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

/// SPEC-704 ASR-005, review round 1: a Claude task its person sets to Asari AI's model while it
/// runs on a subscription is moved onto Asari by a Switch with no subscription named (as
/// `task_model` says); naming one stays refused. Setting the model needs the key, as creating a
/// task on it does.
#[test]
fn a_claude_task_set_to_asari_is_switched_onto_it() -> TestResult {
    use yulius_contracts::api::tasks::ContinueTask;
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let agent = FakeAgentOptions {
            transcript: true,
            answers_first_message: true,
            ..FakeAgentOptions::default()
        };
        let app = build_with(&data, &fake, Arc::new(ScriptedUsage::default()), agent)?;
        let (sandbox, user) = seed(&app, &data, &["a-claude"]).await?;
        let ctx = ctx(&app, &user).await?;
        let claude = CreateTask {
            model: None,
            ..asari_task("Say hello")
        };
        let created = app.create_task(&ctx, sandbox.as_str(), &claude).await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        eventually("the Claude answer", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("ECHO: Say hello") }
        })
        .await?;
        let first = app.deps.store.live_attempt(&id).await?.ok_or("run")?;
        assert_eq!(
            first.account_id.as_ref().map(|a| a.as_str()),
            Some("a-claude")
        );
        let keyless = app
            .set_task_model(&ctx, id.as_str(), Some(ASARI_MODEL), None)
            .await
            .map_err(|err| err.code())
            .err();
        assert_eq!(keyless, Some("asari_key_required"));
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        app.set_task_model(&ctx, id.as_str(), Some(ASARI_MODEL), None)
            .await?;
        let named = app
            .switch_task(
                &ctx,
                id.as_str(),
                &ContinueTask {
                    account_id: Some("a-claude".into()),
                    prompt: None,
                },
            )
            .await
            .map_err(|err| err.code())
            .err();
        assert_eq!(named, Some("conflict"));
        app.switch_task(&ctx, id.as_str(), &ContinueTask::default())
            .await?;
        eventually("the run on Asari", Duration::from_secs(30), || async {
            app.deps.store.live_attempt(&id).await.is_ok_and(|run| {
                run.is_some_and(|run| {
                    run.account_id.is_none() && run.model.as_deref() == Some(ASARI_MODEL)
                })
            })
        })
        .await?;
        assert_eq!(app.deps.store.attempts(&id).await?.len(), 2);
        // Task details names where the session went.
        let switches = app.deps.store.switches(&id).await?;
        let moved = switches.last().ok_or("switch")?;
        assert_eq!(moved.to_desc, "Asari AI", "{switches:?}");
        assert_ne!(moved.from_desc, "Asari AI", "{switches:?}");
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

/// SPEC-704 ASR-005, review round 1: a task waiting for Claude capacity that its person sets to
/// Asari AI's model starts on Asari at once, though no subscription has room: the model change
/// wakes the capacity loop, and the task no longer waits for a subscription.
#[test]
fn a_task_waiting_for_capacity_set_to_asari_starts_on_it() -> TestResult {
    use crate::support::live::pool::{HOUR, refresh, usage};
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let probe = Arc::new(ScriptedUsage::default());
        let agent = FakeAgentOptions {
            transcript: true,
            answers_first_message: true,
            ..FakeAgentOptions::default()
        };
        let app = build_with(&data, &fake, probe.clone(), agent)?;
        let (sandbox, user) = seed(&app, &data, &["a-full"]).await?;
        probe.set("a-full", usage(100.0, HOUR, 40.0, 100));
        refresh(&app, &user, "a-full").await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        let claude = CreateTask {
            model: None,
            ..asari_task("Say hello")
        };
        let created = app.create_task(&ctx, sandbox.as_str(), &claude).await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        eventually("the wait for capacity", Duration::from_secs(30), || async {
            task(&app, &id)
                .await
                .is_ok_and(|t| t.status == TaskStatus::WaitingCapacity)
        })
        .await?;
        assert!(app.deps.store.attempts(&id).await?.is_empty());
        // The capacity loop's first pass sees the task and leaves it waiting (no room on the
        // subscription), then sleeps for minutes. That pass may still read the task after the
        // model change, so the wake-up counter, not the start's timing, proves the wake.
        let observed = Arc::new(tokio::sync::Notify::new());
        {
            let observed = observed.clone();
            yulius_app::race::on(
                yulius_app::race::Point::CapacityPauseObserved,
                std::path::Path::new(id.as_str()),
                move || observed.notify_one(),
            );
        }
        app.start_capacity_loop();
        tokio::time::timeout(Duration::from_secs(30), observed.notified()).await?;
        let wakes = app.capacity_wakes();
        app.set_task_model(&ctx, id.as_str(), Some(ASARI_MODEL), None)
            .await?;
        assert!(app.capacity_wakes() > wakes, "the model change woke no one");
        eventually("the answer on Asari", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("ECHO: Say hello") }
        })
        .await
        .map_err(|err| format!("{err}\n{}", screen(&app, &id)))?;
        let run = app.deps.store.live_attempt(&id).await?.ok_or("run")?;
        assert_eq!(run.account_id, None);
        assert_eq!(run.model.as_deref(), Some(ASARI_MODEL));
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

/// SPEC-704 ASR-004, review round 1: on an instance with no Claude subscription, a prepared Asari
/// task's "Start now" is refused with `asari_key_required` until the project's key is bound,
/// then starts on Asari, and a stopped one is continued there too, each run on no subscription.
#[test]
fn an_asari_task_starts_now_and_continues_with_no_claude_subscription() -> TestResult {
    use yulius_contracts::api::tasks::{ChangeStart, ContinueTask};
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let agent = FakeAgentOptions {
            transcript: true,
            answers_first_message: true,
            ..FakeAgentOptions::default()
        };
        let app = build_with(&data, &fake, Arc::new(ScriptedUsage::default()), agent)?;
        let (sandbox, user) = seed(&app, &data, &[]).await?;
        let ctx = ctx(&app, &user).await?;
        let prepared = app
            .create_task(
                &ctx,
                sandbox.as_str(),
                &CreateTask {
                    prepared: true,
                    ..asari_task("Say hello")
                },
            )
            .await?;
        let id = yulius_domain::ids::TaskId::parse(&prepared.id)?;
        let refused = app
            .change_task_start(&ctx, id.as_str(), &ChangeStart::default())
            .await
            .map_err(|err| err.code())
            .err();
        assert_eq!(refused, Some("asari_key_required"));
        assert_eq!(task(&app, &id).await?.status, TaskStatus::Prepared);
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        app.change_task_start(&ctx, id.as_str(), &ChangeStart::default())
            .await?;
        eventually("the answer on Asari", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("ECHO: Say hello") }
        })
        .await
        .map_err(|err| format!("{err}\n{}", screen(&app, &id)))?;
        app.stop_task_now(&id).await?;
        eventually("the stop", Duration::from_secs(30), || async {
            app.deps
                .store
                .live_attempt(&id)
                .await
                .is_ok_and(|run| run.is_none())
        })
        .await?;
        app.continue_task(&ctx, id.as_str(), &ContinueTask::default())
            .await?;
        eventually("the continued run", Duration::from_secs(30), || async {
            app.deps
                .store
                .live_attempt(&id)
                .await
                .is_ok_and(|run| run.is_some())
        })
        .await?;
        let attempts = app.deps.store.attempts(&id).await?;
        assert_eq!(attempts.len(), 2, "{attempts:?}");
        assert!(
            attempts
                .iter()
                .all(|a| a.account_id.is_none() && a.model.as_deref() == Some(ASARI_MODEL)),
            "{attempts:?}"
        );
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

/// SPEC-704 ASR-005, review round 2: a task held at its turn's end for Claude capacity, its
/// session alive, that its person sets to Asari AI's model is not moved by the capacity loop
/// (which would take a prompt waiting in Claude Code's queue with the process) nor released onto
/// the full subscription: it stays held until its person's Switch moves it onto Asari.
#[test]
fn a_held_run_set_to_asari_moves_at_its_persons_switch() -> TestResult {
    use crate::support::live::pool::{HOUR, refresh, usage};
    use yulius_contracts::api::tasks::ContinueTask;
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let probe = Arc::new(ScriptedUsage::default());
        let agent = FakeAgentOptions {
            transcript: true,
            ..FakeAgentOptions::default()
        };
        let app = build_with(&data, &fake, probe.clone(), agent)?;
        let (sandbox, user) = seed(&app, &data, &["a-only"]).await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        let claude = CreateTask {
            model: None,
            ..asari_task("Hold")
        };
        let created = app.create_task(&ctx, sandbox.as_str(), &claude).await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        eventually("the run", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("FAKE-AGENT READY") }
        })
        .await?;
        probe.set("a-only", usage(98.5, HOUR, 40.0, 100));
        refresh(&app, &user, "a-only").await?;
        app.send_input(&id, b"first turn\r").await?;
        eventually(
            "the hold at the turn's end",
            Duration::from_secs(30),
            || async {
                task(&app, &id)
                    .await
                    .is_ok_and(|t| t.status == TaskStatus::WaitingCapacity)
            },
        )
        .await?;
        let held = app.deps.store.live_attempt(&id).await?.ok_or("held run")?;
        assert_eq!(held.account_id.as_ref().map(|a| a.as_str()), Some("a-only"));
        app.set_task_model(&ctx, id.as_str(), Some(ASARI_MODEL), None)
            .await?;
        let _ = app.resume_round().await;
        assert_eq!(task(&app, &id).await?.status, TaskStatus::WaitingCapacity);
        let attempts = app.deps.store.attempts(&id).await?;
        assert_eq!(attempts.len(), 1, "{attempts:?}");
        assert_eq!(
            app.deps.store.live_attempt(&id).await?.map(|a| a.id),
            Some(held.id)
        );
        app.switch_task(&ctx, id.as_str(), &ContinueTask::default())
            .await?;
        eventually("the run on Asari", Duration::from_secs(30), || async {
            app.deps.store.live_attempt(&id).await.is_ok_and(|run| {
                run.is_some_and(|run| {
                    run.account_id.is_none() && run.model.as_deref() == Some(ASARI_MODEL)
                })
            })
        })
        .await
        .map_err(|err| format!("{err}\n{}", screen(&app, &id)))?;
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

/// SPEC-704 ASR-004, review round 2: on an instance with no Claude subscription, a parked Asari
/// task resumes on Asari when its person continues it and when they type into its terminal.
#[test]
fn a_parked_asari_task_resumes_with_no_claude_subscription() -> TestResult {
    use crate::support::parking::{app as parking_app, parked, status_of};
    use yulius_contracts::api::tasks::ContinueTask;
    use yulius_domain::task::Activity;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let app = parking_app(&data, 8, 1).await?;
        let (sandbox, user) = seed(&app, &data, &[]).await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        let created = app
            .create_task(
                &ctx,
                sandbox.as_str(),
                &asari_task("Park: answer with an echo"),
            )
            .await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        let runs = |n: usize| {
            let (app, id) = (app.clone(), id.clone());
            async move {
                let attempts = app.deps.store.attempts(&id).await?;
                assert_eq!(attempts.len(), n, "{attempts:?}");
                assert!(
                    attempts
                        .iter()
                        .all(|a| a.account_id.is_none() && a.model.as_deref() == Some(ASARI_MODEL)),
                    "{attempts:?}"
                );
                Ok::<_, Box<dyn std::error::Error>>(())
            }
        };
        let answered = |shown: &'static str| {
            let (app, id) = (app.clone(), id.clone());
            async move {
                eventually("the answer", Duration::from_secs(30), || async {
                    screen(&app, &id).contains(shown)
                })
                .await?;
                eventually("the turn's end", Duration::from_secs(30), || async {
                    status_of(&app, &id).await.1 == Some(Activity::Waiting)
                })
                .await
            }
        };
        answered("ECHO: Park: answer with an echo").await?;
        parked(&app, &id).await?;
        app.continue_task(
            &ctx,
            id.as_str(),
            &ContinueTask {
                account_id: None,
                prompt: Some("Again: answer with an echo".into()),
            },
        )
        .await?;
        answered("ECHO: Again: answer with an echo").await?;
        runs(2).await?;
        parked(&app, &id).await?;
        let terminal = app.terminal_open(&ctx, id.as_str(), None).await?;
        Box::pin(app.terminal_input(&ctx, &terminal, b"Typed: answer with an echo\r", false))
            .await?;
        answered("ECHO: Typed: answer with an echo").await?;
        runs(3).await?;
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

/// SPEC-704 ASR-004, review round 2: on an instance with no Claude subscription, an Asari task
/// waiting in a chain starts on Asari when its person starts it now.
#[test]
fn a_chained_asari_task_starts_now_with_no_claude_subscription() -> TestResult {
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let agent = FakeAgentOptions {
            transcript: true,
            answers_first_message: true,
            ..FakeAgentOptions::default()
        };
        let app = build_with(&data, &fake, Arc::new(ScriptedUsage::default()), agent)?;
        let (sandbox, user) = seed(&app, &data, &[]).await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        let first = app
            .create_task(&ctx, sandbox.as_str(), &asari_task("First"))
            .await?;
        let chained = app
            .create_task(
                &ctx,
                sandbox.as_str(),
                &CreateTask {
                    after_task_id: Some(first.id.clone()),
                    ..asari_task("Say hello")
                },
            )
            .await?;
        assert_eq!(chained.status, "chained");
        let id = yulius_domain::ids::TaskId::parse(&chained.id)?;
        app.start_chained_now(&ctx, id.as_str()).await?;
        eventually("the answer on Asari", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("ECHO: Say hello") }
        })
        .await
        .map_err(|err| format!("{err}\n{}", screen(&app, &id)))?;
        let run = app.deps.store.live_attempt(&id).await?.ok_or("run")?;
        assert_eq!(run.account_id, None);
        assert_eq!(run.model.as_deref(), Some(ASARI_MODEL));
        app.stop_task_now(&id).await?;
        app.stop_task_now(&yulius_domain::ids::TaskId::parse(&first.id)?)
            .await?;
        Ok(())
    })
}

/// SPEC-704 ASR-006: a sandbox says whether Asari AI's models can run there (the composer lists
/// them only then): once the project's `ASARI_API_KEY` is bound to `api.asari.ai`, in the list
/// and in the one sandbox's view, and not for another secret bound to that host nor for a
/// person's own key.
#[test]
fn a_sandbox_says_when_asari_models_can_run_there() -> TestResult {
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
        let shown = |app: Arc<App>, ctx: AuthContext, sandbox: SandboxId| async move {
            let listed = app.list_sandboxes(&ctx).await?;
            let listed = listed
                .iter()
                .find(|s| s.id == sandbox.as_str())
                .ok_or("listed")?
                .asari;
            let one = app.get_sandbox(&ctx, sandbox.as_str()).await?.asari;
            assert_eq!(listed, one);
            Ok::<_, Box<dyn std::error::Error>>(one)
        };
        assert!(!shown(app.clone(), ctx.clone(), sandbox.clone()).await?);
        // A person's own key, switched on here as it starts, is not read: every member sees the
        // same list.
        app.create_agent_secret(
            &ctx,
            sandbox.as_str(),
            &AgentSecretInput {
                scope: Some("personal".into()),
                name: "ASARI_API_KEY".into(),
                hosts: vec!["api.asari.ai".into()],
                value: KEY.into(),
                ..AgentSecretInput::default()
            },
        )
        .await?;
        assert!(!shown(app.clone(), ctx.clone(), sandbox.clone()).await?);
        add_key(&app, &ctx, &sandbox, "OTHER_KEY", &["api.asari.ai"]).await?;
        assert!(!shown(app.clone(), ctx.clone(), sandbox.clone()).await?);
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        assert!(shown(app.clone(), ctx.clone(), sandbox.clone()).await?);
        Ok(())
    })
}

/// SPEC-704 ASR-005, review round 3 of slice 2: a held run set to Asari AI's model that the pool
/// moves by itself (another subscription has room again) goes onto Asari, and the session and
/// Task details say so: no "another Claude subscription", no subscription in the move's inputs.
#[test]
fn a_pool_move_of_a_held_run_set_to_asari_says_asari() -> TestResult {
    use crate::support::live::pool::{HOUR, refresh, usage};
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let probe = Arc::new(ScriptedUsage::default());
        let agent = FakeAgentOptions {
            transcript: true,
            ..FakeAgentOptions::default()
        };
        let app = build_with(&data, &fake, probe.clone(), agent)?;
        let (sandbox, user) = seed(&app, &data, &["a-one", "a-two"]).await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        let claude = CreateTask {
            model: None,
            ..asari_task("Hold")
        };
        let created = app.create_task(&ctx, sandbox.as_str(), &claude).await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        eventually("the run", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("FAKE-AGENT READY") }
        })
        .await?;
        for account in ["a-one", "a-two"] {
            probe.set(account, usage(98.5, HOUR, 40.0, 100));
            refresh(&app, &user, account).await?;
        }
        app.send_input(&id, b"first turn\r").await?;
        eventually(
            "the hold at the turn's end",
            Duration::from_secs(30),
            || async {
                task(&app, &id)
                    .await
                    .is_ok_and(|t| t.status == TaskStatus::WaitingCapacity)
            },
        )
        .await?;
        app.set_task_model(&ctx, id.as_str(), Some(ASARI_MODEL), None)
            .await?;
        let mut watch = app.runtime(&id).hub.watch();
        probe.set("a-two", usage(10.0, HOUR, 10.0, 100));
        refresh(&app, &user, "a-two").await?;
        let _ = app.resume_round().await;
        eventually("the run on Asari", Duration::from_secs(30), || async {
            app.deps.store.live_attempt(&id).await.is_ok_and(|run| {
                run.is_some_and(|run| {
                    run.account_id.is_none() && run.model.as_deref() == Some(ASARI_MODEL)
                })
            })
        })
        .await
        .map_err(|err| format!("{err}\n{}", screen(&app, &id)))?;
        let said = notices(&mut watch);
        assert!(
            said.iter().all(|n| !n.contains("subscription…")),
            "{said:?}"
        );
        assert!(said.iter().any(|n| n.contains("on Asari AI")), "{said:?}");
        let switches = app.deps.store.switches(&id).await?;
        let moved = switches.last().ok_or("switch")?;
        assert_eq!(moved.to_desc, "Asari AI", "{switches:?}");
        assert_eq!(moved.inputs, r#"{"account":null}"#, "{switches:?}");
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

/// SPEC-704 ASR-005: the pool's idle move of a run on a subscription whose task its person set
/// to Asari AI lands on Asari, which has no subscription: the pass counts it a move, not a
/// failed move to the subscription it aimed at, and says "Asari AI".
#[test]
fn an_idle_move_of_a_task_set_to_asari_lands_on_asari() -> TestResult {
    use crate::support::live::pool::{HOUR, refresh, usage};
    use yulius_domain::task::Activity;
    let fake = locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
    let (_dir, data) = temp()?;
    let rt = runtime()?;
    rt.block_on(async {
        let probe = Arc::new(ScriptedUsage::default());
        let agent = FakeAgentOptions {
            transcript: true,
            ..FakeAgentOptions::default()
        };
        let app = build_with(&data, &fake, probe.clone(), agent)?;
        let (sandbox, user) = seed(&app, &data, &["a-first", "b-second"]).await?;
        let ctx = ctx(&app, &user).await?;
        add_key(&app, &ctx, &sandbox, "ASARI_API_KEY", &["api.asari.ai"]).await?;
        probe.set("b-second", usage(99.0, 4 * HOUR, 30.0, 100));
        refresh(&app, &user, "b-second").await?;
        let claude = CreateTask {
            model: None,
            ..asari_task("Idle")
        };
        let created = app.create_task(&ctx, sandbox.as_str(), &claude).await?;
        let id = yulius_domain::ids::TaskId::parse(&created.id)?;
        eventually("the run", Duration::from_secs(30), || {
            let (app, id) = (app.clone(), id.clone());
            async move { screen(&app, &id).contains("FAKE-AGENT READY") }
        })
        .await?;
        let first = app.deps.store.live_attempt(&id).await?.ok_or("run")?;
        assert_eq!(
            first.account_id.as_ref().map(|a| a.as_str()),
            Some("a-first")
        );
        probe.set("b-second", usage(30.0, 5 * HOUR, 30.0, 100));
        refresh(&app, &user, "b-second").await?;
        probe.set("a-first", usage(96.0, 4 * HOUR, 30.0, 100));
        refresh(&app, &user, "a-first").await?;
        app.deps
            .store
            .set_activity(&id, Some(Activity::Waiting), app.now())
            .await?;
        app.set_task_model(&ctx, id.as_str(), Some(ASARI_MODEL), None)
            .await?;
        let mut watch = app.runtime(&id).hub.watch();
        let pass = app.rebalance_now().await;
        assert_eq!((pass.moved, pass.kept), (1, 0), "{pass:?}");
        let run = app.deps.store.live_attempt(&id).await?.ok_or("run")?;
        assert_eq!(
            (run.account_id, run.model.as_deref()),
            (None, Some(ASARI_MODEL))
        );
        let said = notices(&mut watch);
        assert!(
            said.iter()
                .any(|n| n.contains("this idle session continues on Asari AI.")),
            "{said:?}"
        );
        app.stop_task_now(&id).await?;
        Ok(())
    })
}

/// SPEC-704 ASR-006: a person's create, change and delete of an agent secret are announced to
/// the open pages (scoped like the secret), which read the sandboxes again: every browser's
/// `asari` flag follows the key, not only the page that changed it.
#[test]
fn a_persons_change_of_an_agent_secret_is_announced() -> TestResult {
    use crate::support::SecretAnnouncements;
    use yulius_contracts::api::secrets::AgentSecretPatch;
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
        let mut told = SecretAnnouncements::new(&app);
        let here = Some(sandbox.as_str().to_owned());
        let created = app
            .create_agent_secret(
                &ctx,
                sandbox.as_str(),
                &AgentSecretInput {
                    name: "ASARI_API_KEY".into(),
                    hosts: vec!["api.asari.ai".into()],
                    value: KEY.into(),
                    ..AgentSecretInput::default()
                },
            )
            .await?;
        assert_eq!(told.take(), std::slice::from_ref(&here));
        app.update_agent_secret(
            &ctx,
            &created.id,
            &AgentSecretPatch {
                description: Some("Asari AI".into()),
                ..AgentSecretPatch::default()
            },
        )
        .await?;
        assert_eq!(told.take(), std::slice::from_ref(&here));
        app.delete_agent_secret(&ctx, &created.id).await?;
        assert_eq!(told.take(), [here]);
        Ok(())
    })
}
