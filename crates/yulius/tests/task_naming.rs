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
    h.app.set_intake(
        IntakeServices::new(None, None).with_namer(namer.clone() as Arc<dyn TaskNamer>),
    );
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
