//! English task titles and briefs (SPEC-709, ADR-0491): a new task is named by the task namer in
//! the background, whatever language its request is in; the request stays word for word; the
//! branch follows the English title until a launch stops waiting for it; a given or edited
//! title stays. The namer is a fake: no real Claude call is made.

use crate::support;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use support::{
    Creds, Harness, HarnessOptions, Resp, TestResult, call, harness_with, perms, seed_github_user,
    seed_sandbox,
};
use yulius_app::intake::IntakeServices;
use yulius_app::model::{AccountRecord, AccountStatus, Secret, TaskRecord};
use yulius_app::ports::intake::{ProposerFailure, TaskNamer};
use yulius_app::ports::store::{AccountStore, TaskFieldUpdate, TaskStore, UserStore};
use yulius_domain::harness::Provider;
use yulius_domain::ids::{AccountId, TaskId, UserId};
use yulius_domain::task::TaskStatus;
use yulius_domain::time::Timestamp;

/// A Polish request (the person's own words) and what the namer answers for it.
pub(crate) const POLISH: &str = "Popraw literówkę w stopce strony głównej: zamiast \
    \"Wszelkie prawa zastrzezone\" ma być \"Wszelkie prawa zastrzeżone\".\n\
    Sprawdź też wersję mobilną.";
pub(crate) const ENGLISH_TITLE: &str = "Fix the typo in the home page footer";
pub(crate) const ENGLISH_BRIEF: &str = "Fix the misspelt \"Wszelkie prawa zastrzeżone\" in the \
    home page footer, on desktop and mobile.";

/// A fake namer: answers by the request's first word, keeps every request, and can be held
/// (each call says it `entered`, then answers once `release`d) or fail.
#[derive(Default)]
pub(crate) struct FakeNamer {
    pub answers: Mutex<HashMap<String, (String, String)>>,
    pub requests: Mutex<Vec<String>>,
    pub held: AtomicBool,
    pub failing: AtomicBool,
    pub entered: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
}

impl FakeNamer {
    pub(crate) fn answering(pairs: &[(&str, &str, &str)]) -> Arc<Self> {
        let namer = Self::default();
        if let Ok(mut answers) = namer.answers.lock() {
            for (first_word, title, brief) in pairs {
                answers.insert(
                    (*first_word).to_owned(),
                    ((*title).to_owned(), (*brief).to_owned()),
                );
            }
        }
        Arc::new(namer)
    }

    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.lock().map(|r| r.clone()).unwrap_or_default()
    }
}

#[async_trait]
impl TaskNamer for FakeNamer {
    async fn name(
        &self,
        credential: &Secret,
        request: &str,
    ) -> Result<(String, String), ProposerFailure> {
        assert_eq!(
            credential.expose(),
            "oauth-token",
            "the pool's own subscription"
        );
        if let Ok(mut requests) = self.requests.lock() {
            requests.push(request.to_owned());
        }
        if self.held.load(Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        if self.failing.load(Ordering::SeqCst) {
            return Err(ProposerFailure(
                "Claude Code exited with exit status: 1".into(),
            ));
        }
        let first = request.split_whitespace().next().unwrap_or_default();
        self.answers
            .lock()
            .ok()
            .and_then(|answers| answers.get(first).cloned())
            .ok_or_else(|| ProposerFailure("no answer".into()))
    }
}

pub(crate) struct Naming {
    pub h: Harness,
    pub alice: Creds,
    pub namer: Arc<FakeNamer>,
}

/// alice in sandbox `s1` with a Claude subscription and no session slots (started tasks wait
/// queued, so no agent runs), and `namer` naming new tasks.
pub(crate) async fn naming_with(
    namer: Arc<FakeNamer>,
) -> Result<Naming, Box<dyn std::error::Error>> {
    naming_with_intake(namer, IntakeServices::new(None, None)).await
}

/// [`naming_with`] on these intake services (Jev, a split proposer).
pub(crate) async fn naming_with_intake(
    namer: Arc<FakeNamer>,
    services: IntakeServices,
) -> Result<Naming, Box<dyn std::error::Error>> {
    let h = harness_with(HarnessOptions {
        configure: Some(Box::new(|c| c.max_live_sessions = 0)),
        ..HarnessOptions::default()
    })?;
    let alice = seed_github_user(&h, "u-alice", "alice").await?;
    seed_sandbox(&h, "s1", "fixture", "u-alice").await?;
    h.github.set_perm("alice", "acme/fixture", perms("write"));
    h.store
        .insert_account(&AccountRecord {
            id: AccountId::parse("acc-1")?,
            provider: Provider::Anthropic,
            label: "acc-1".into(),
            credential: Some(h.app.deps.crypto.seal(b"oauth-token")?),
            status: AccountStatus::Ok,
            usage_json: None,
            last_error: None,
            created_at: Timestamp(1),
            updated_at: Timestamp(1),
            email: None,
            email_checked_at: None,
            email_typed: false,
        })
        .await?;
    h.app
        .set_intake(services.with_namer(namer.clone() as Arc<dyn TaskNamer>));
    Ok(Naming { h, alice, namer })
}

pub(crate) async fn create(n: &Naming, body: Value) -> Result<Resp, Box<dyn std::error::Error>> {
    call(
        &n.h.router,
        Method::POST,
        "/api/sandboxes/s1/tasks",
        Some(body),
        &n.alice,
    )
    .await
}

pub(crate) async fn record(n: &Naming, id: &str) -> Result<TaskRecord, Box<dyn std::error::Error>> {
    Ok(n.h.store.task(&TaskId::parse(id)?).await?.ok_or("task")?)
}

/// The task once its naming ended (as a launch waits for it, but without a bound that matters).
pub(crate) async fn named(n: &Naming, id: &str) -> Result<TaskRecord, Box<dyn std::error::Error>> {
    let task = record(n, id).await?;
    Ok(n.h.app.after_naming(&task, Duration::from_secs(30)).await?)
}

/// Waits (bounded) until the held namer was called.
pub(crate) async fn entered(namer: &FakeNamer) -> Result<(), Box<dyn std::error::Error>> {
    tokio::time::timeout(Duration::from_secs(10), namer.entered.notified())
        .await
        .map_err(|_| "the namer was never called")?;
    Ok(())
}

/// SPEC-709 AC-1 (ENG-002, ENG-003, ENG-004): a task created from a Polish request is titled
/// and briefed in English, its branch follows the English title, and its request stays the
/// person's Polish words; the namer reads the request without its attached files.
#[tokio::test]
async fn a_polish_request_gets_an_english_title_brief_and_branch() -> TestResult {
    let n = naming_with(FakeNamer::answering(&[(
        "Popraw",
        ENGLISH_TITLE,
        ENGLISH_BRIEF,
    )]))
    .await?;
    let r = create(&n, json!({"prompt": POLISH})).await?;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let id = r.body["id"].as_str().ok_or("id")?.to_owned();
    let number = r.body["number"].as_u64().ok_or("number")?;
    let task = named(&n, &id).await?;
    assert_eq!(task.title, ENGLISH_TITLE);
    assert_eq!(task.prompt, POLISH, "the request is kept word for word");
    assert_eq!(
        task.branch.as_deref(),
        Some(format!("feat/{number}-fix-the-typo-in-the-home-page-footer").as_str())
    );
    assert_eq!(
        n.h.store.task_brief(&task.id).await?.as_deref(),
        Some(ENGLISH_BRIEF)
    );
    assert_eq!(n.namer.requests(), vec![POLISH.to_owned()]);
    Ok(())
}

/// SPEC-709 AC-2: a failing namer, an unusable answer or no Claude subscription leave the title
/// derived from the request and no brief; creation answers at once either way.
#[tokio::test]
async fn without_a_name_the_task_keeps_the_title_its_request_gives() -> TestResult {
    let namer = FakeNamer::answering(&[("Dodaj", "", "an empty title is no answer")]);
    let n = naming_with(namer.clone()).await?;
    namer.failing.store(true, Ordering::SeqCst);
    let r = create(&n, json!({"prompt": POLISH})).await?;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    let id = r.body["id"].as_str().ok_or("id")?.to_owned();
    let task = named(&n, &id).await?;
    assert!(
        task.title.starts_with("Popraw literówkę w stopce"),
        "{}",
        task.title
    );
    assert_eq!(n.h.store.task_brief(&task.id).await?, None);

    namer.failing.store(false, Ordering::SeqCst);
    let r = create(&n, json!({"prompt": "Dodaj tryb ciemny"})).await?;
    let id = r.body["id"].as_str().ok_or("id")?.to_owned();
    let task = named(&n, &id).await?;
    assert_eq!(
        task.title, "Dodaj tryb ciemny",
        "an unusable answer is no name"
    );
    assert_eq!(n.h.store.task_brief(&task.id).await?, None);
    Ok(())
}

/// SPEC-709 ENG-002: a title given at creation is kept; only the brief is added.
#[tokio::test]
async fn a_given_title_is_kept_and_only_briefed() -> TestResult {
    let n = naming_with(FakeNamer::answering(&[(
        "Popraw",
        ENGLISH_TITLE,
        ENGLISH_BRIEF,
    )]))
    .await?;
    let r = create(&n, json!({"prompt": POLISH, "title": "Stopka: literówka"})).await?;
    let id = r.body["id"].as_str().ok_or("id")?.to_owned();
    let task = named(&n, &id).await?;
    assert_eq!(task.title, "Stopka: literówka");
    assert_eq!(
        n.h.store.task_brief(&task.id).await?.as_deref(),
        Some(ENGLISH_BRIEF)
    );
    Ok(())
}

/// SPEC-709 AC-3 (ENG-003): a launch waits for the naming before it names the branch; one that
/// stopped waiting keeps the branch it read, though the late English title and brief still land;
/// a title a person set while the namer ran is never overwritten.
#[tokio::test]
async fn a_launch_waits_for_the_name_and_a_late_one_leaves_the_branch() -> TestResult {
    let namer = FakeNamer::answering(&[
        ("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF),
        ("Dodaj", "Add a dark mode", "Add a dark colour scheme."),
    ]);
    namer.held.store(true, Ordering::SeqCst);
    let n = naming_with(namer.clone()).await?;

    // A launch that waits long enough gets the English branch.
    let r = create(&n, json!({"prompt": POLISH})).await?;
    let id = r.body["id"].as_str().ok_or("id")?.to_owned();
    entered(&namer).await?;
    let before = record(&n, &id).await?;
    assert!(before.title.starts_with("Popraw"), "not named yet");
    let app = n.h.app.clone();
    let waiting =
        tokio::spawn(async move { app.after_naming(&before, Duration::from_secs(30)).await });
    namer.release.notify_one();
    let task = waiting.await??;
    assert_eq!(task.title, ENGLISH_TITLE);
    assert!(
        task.branch
            .as_deref()
            .is_some_and(|b| b.ends_with("-fix-the-typo-in-the-home-page-footer"))
    );

    // A launch that stopped waiting keeps its branch; the title and brief still come.
    let r = create(&n, json!({"prompt": "Dodaj tryb ciemny do ustawień"})).await?;
    let id = r.body["id"].as_str().ok_or("id")?.to_owned();
    entered(&namer).await?;
    let before = record(&n, &id).await?;
    let read =
        n.h.app
            .after_naming(&before, Duration::from_millis(50))
            .await?;
    assert_eq!(read.branch, before.branch);
    namer.release.notify_one();
    let task = named(&n, &id).await?;
    assert_eq!(task.title, "Add a dark mode");
    assert_eq!(
        task.branch, before.branch,
        "the branch the launch read stays"
    );
    assert!(n.h.store.task_brief(&task.id).await?.is_some());

    // A person renames the task while the namer runs: their title stays.
    let r = create(&n, json!({"prompt": "Popraw stopkę"})).await?;
    let id = r.body["id"].as_str().ok_or("id")?.to_owned();
    entered(&namer).await?;
    n.h.store
        .update_task(
            &TaskId::parse(&id)?,
            &TaskFieldUpdate {
                title: Some("Footer, by alice".into()),
                ..TaskFieldUpdate::default()
            },
            Timestamp(2),
        )
        .await?;
    namer.release.notify_one();
    let task = named(&n, &id).await?;
    assert_eq!(task.title, "Footer, by alice");
    assert_eq!(
        n.h.store.task_brief(&task.id).await?.as_deref(),
        Some(ENGLISH_BRIEF)
    );
    Ok(())
}

/// SPEC-709 AC-6 (ENG-004) and ENG-007: the task's detail carries the English brief beside the
/// request as the person wrote it; a person's new request gets a new brief, and the title the
/// namer gave stays.
#[tokio::test]
async fn the_detail_shows_the_brief_and_a_new_request_is_briefed_again() -> TestResult {
    let n = naming_with(FakeNamer::answering(&[
        ("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF),
        (
            "Zmień",
            "Change the footer colour",
            "Make the home page footer dark blue.",
        ),
    ]))
    .await?;
    let r = create(&n, json!({"prompt": POLISH})).await?;
    let id = r.body["id"].as_str().ok_or("id")?.to_owned();
    named(&n, &id).await?;
    let detail = call(
        &n.h.router,
        Method::GET,
        &format!("/api/tasks/{id}"),
        None,
        &n.alice,
    )
    .await?;
    assert_eq!(detail.status, StatusCode::OK, "{:?}", detail.body);
    assert_eq!(detail.body["title"], ENGLISH_TITLE);
    assert_eq!(detail.body["brief"], ENGLISH_BRIEF);
    assert_eq!(detail.body["request"], POLISH);

    let ctx = yulius_app::auth::AuthContext {
        user: n
            .h
            .store
            .user(&UserId::parse("u-alice")?)
            .await?
            .ok_or("alice")?,
        csrf_token: None,
        session_hash: None,
        token: None,
    };
    let edit = yulius_app::task_edit::EditTask {
        title: None,
        prompt: Some("Zmień kolor stopki na ciemnoniebieski.".into()),
    };
    n.h.app.edit_task(&ctx, &id, &edit).await?;
    let task = named(&n, &id).await?;
    assert_eq!(task.title, ENGLISH_TITLE, "the title stays");
    assert_eq!(task.prompt, "Zmień kolor stopki na ciemnoniebieski.");
    assert_eq!(
        n.h.store.task_brief(&task.id).await?.as_deref(),
        Some("Make the home page footer dark blue.")
    );
    Ok(())
}

/// A Polish request mixing interface and backend work, as a person types it.
const POLISH_ITEMS: &str = "Zrób to wszystko do piątku.\n\
    1. Pasek uwagi ma być nieprzezroczysty nad terminalem.\n\
    2. Panel wiadomości pokazuje złą liczbę nieprzeczytanych.\n\
    3. Pula subskrypcji: omijaj wyczerpane konta.\n\
    4. Odświeżanie użycia ma respektować Retry-After.";

/// Jev is not asked here: a split proposal needs Jev configured, nothing more.
struct NoJev;

#[async_trait]
impl yulius_app::ports::intake::ChoiceEvaluator for NoJev {
    async fn evaluate(
        &self,
        _state: &str,
        _question: &yulius_domain::intake::ChoiceQuestion<'_>,
        _deadline: Duration,
    ) -> Result<yulius_domain::intake::ChoiceAnswer, yulius_app::ports::intake::JevFailure> {
        Err(yulius_app::ports::intake::JevFailure::Unavailable)
    }
}

/// The proposer splits the Polish request with English titles and the items word for word.
struct PolishSplit;

#[async_trait]
impl yulius_app::ports::intake::SplitProposer for PolishSplit {
    async fn propose(
        &self,
        _credential: &Secret,
        request: &str,
    ) -> Result<Vec<yulius_domain::intake::ProposedTask>, ProposerFailure> {
        let items: Vec<&str> = request.lines().skip(1).map(str::trim).collect();
        Ok(vec![
            yulius_domain::intake::ProposedTask {
                title: "UX: attention bar and unread count fixes".into(),
                prompt: items[..2].join("\n"),
                after_previous: false,
            },
            yulius_domain::intake::ProposedTask {
                title: "Backend: subscription pool and usage refresh".into(),
                prompt: items[2..].join("\n"),
                after_previous: false,
            },
        ])
    }
}

/// SPEC-709 AC-5 (ENG-005): a Polish request is split into tasks with English titles whose
/// prompts carry every Polish item word for word; started as the composer starts them (with
/// their titles), each keeps its English title and request and gets a brief.
#[tokio::test]
async fn a_polish_request_splits_into_english_titled_tasks_that_keep_its_words() -> TestResult {
    let namer = FakeNamer::answering(&[
        (
            "1.",
            "unused: a given title stays",
            "Make the attention bar opaque and fix the unread count.",
        ),
        (
            "3.",
            "unused: a given title stays",
            "Skip exhausted subscriptions and honour Retry-After.",
        ),
    ]);
    let services = IntakeServices::new(
        Some(Arc::new(NoJev) as Arc<dyn yulius_app::ports::intake::ChoiceEvaluator>),
        Some(Arc::new(PolishSplit) as Arc<dyn yulius_app::ports::intake::SplitProposer>),
    );
    let n = naming_with_intake(namer, services).await?;
    let r = call(
        &n.h.router,
        Method::POST,
        "/api/sandboxes/s1/intake/proposal",
        Some(json!({"prompt": POLISH_ITEMS})),
        &n.alice,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let tasks = r.body["tasks"].as_array().ok_or("tasks")?.clone();
    assert_eq!(tasks.len(), 2, "{tasks:?}");
    assert_eq!(
        tasks[0]["title"],
        "UX: attention bar and unread count fixes"
    );
    assert!(
        tasks[1]["prompt"]
            .as_str()
            .is_some_and(|p| p.contains("4. Odświeżanie użycia ma respektować Retry-After."))
    );
    for proposed in &tasks {
        let r = create(
            &n,
            json!({"prompt": proposed["prompt"], "title": proposed["title"]}),
        )
        .await?;
        assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
        let task = named(&n, r.body["id"].as_str().ok_or("id")?).await?;
        assert_eq!(json!(task.title), proposed["title"]);
        assert_eq!(
            json!(task.prompt),
            proposed["prompt"],
            "the Polish items stay"
        );
        assert!(
            n.h.store
                .task_brief(&task.id)
                .await?
                .is_some_and(|b| b.is_ascii())
        );
    }
    Ok(())
}

/// SPEC-709 AC-4 (ENG-006): an agent's task_create from a Polish request without a title is
/// named in English like a person's; one with a title keeps it and gets a brief; task_get shows
/// the brief beside the request as written.
#[tokio::test]
async fn an_agent_created_task_is_named_in_english_too() -> TestResult {
    let n = naming_with(FakeNamer::answering(&[
        ("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF),
        (
            "Align",
            "Align the docs",
            "Bring docs/ in line with the latest changes.",
        ),
    ]))
    .await?;
    support::seed_task(&n.h, "t-agent", "s1", "u-alice", TaskStatus::Running, None).await?;
    support::seed_live_attempt(&n.h, "t-agent", "tok-agent").await?;

    let result =
        support::mcp_tool(&n.h, "tok-agent", "task_create", json!({"prompt": POLISH})).await?;
    assert_ne!(result["isError"], true, "{result}");
    let created = support::tool_text(&result);
    let id = created["task"]["task_id"]
        .as_str()
        .ok_or("task_id")?
        .to_owned();
    let task = named(&n, &id).await?;
    assert_eq!(task.title, ENGLISH_TITLE);
    assert_eq!(task.prompt, POLISH);
    assert!(
        task.branch
            .as_deref()
            .is_some_and(|b| b.ends_with("-fix-the-typo-in-the-home-page-footer"))
    );

    let result = support::mcp_tool(
        &n.h,
        "tok-agent",
        "task_create",
        json!({"prompt": "Align docs/ with the latest changes", "title": "Align docs"}),
    )
    .await?;
    let created = support::tool_text(&result);
    let other = created["task"]["task_id"]
        .as_str()
        .ok_or("task_id")?
        .to_owned();
    let titled = named(&n, &other).await?;
    assert_eq!(titled.title, "Align docs");
    assert_eq!(
        n.h.store.task_brief(&titled.id).await?.as_deref(),
        Some("Bring docs/ in line with the latest changes.")
    );

    let got = support::mcp_tool(&n.h, "tok-agent", "task_get", json!({"task_id": id})).await?;
    let got = support::tool_text(&got);
    assert_eq!(got["brief"], ENGLISH_BRIEF, "{got}");
    assert_eq!(got["prompt"], POLISH, "{got}");
    Ok(())
}
