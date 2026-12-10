//! English task titles and briefs (SPEC-709, ADR-0491): a new task is named by the task namer in
//! the background, whatever language its request is in; the request stays word for word; the
//! branch follows the English title unless its start stopped waiting for it; a given or edited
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

/// A fake namer: answers by the request's first word and keeps every request and credential.
/// `held`, each call says it `entered` and answers once its first word is `release`d; or it fails.
#[derive(Default)]
pub(crate) struct FakeNamer {
    pub answers: Mutex<HashMap<String, (String, String)>>,
    pub requests: Mutex<Vec<String>>,
    pub credentials: Mutex<Vec<String>>,
    pub held: AtomicBool,
    pub failing: AtomicBool,
    pub entered: Entered,
    gates: Mutex<HashMap<String, Arc<tokio::sync::Semaphore>>>,
}

/// One permit per held call that began.
pub(crate) struct Entered(tokio::sync::Semaphore);

impl Default for Entered {
    fn default() -> Self {
        Self(tokio::sync::Semaphore::new(0))
    }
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

    fn gate(&self, first_word: &str) -> Arc<tokio::sync::Semaphore> {
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            gates
                .entry(first_word.to_owned())
                .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(0))),
        )
    }

    /// Lets one held call for a request starting with `first_word` answer.
    pub(crate) fn release(&self, first_word: &str) {
        self.gate(first_word).add_permits(1);
    }
}

#[async_trait]
impl TaskNamer for FakeNamer {
    async fn name(
        &self,
        credential: &Secret,
        request: &str,
    ) -> Result<(String, String), ProposerFailure> {
        if let Ok(mut credentials) = self.credentials.lock() {
            credentials.push(credential.expose().to_owned());
        }
        if let Ok(mut requests) = self.requests.lock() {
            requests.push(request.to_owned());
        }
        let first = request
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        if self.held.load(Ordering::SeqCst) {
            self.entered.0.add_permits(1);
            if let Ok(permit) = self.gate(&first).acquire_owned().await {
                permit.forget();
            }
        }
        if self.failing.load(Ordering::SeqCst) {
            return Err(ProposerFailure(
                "Claude Code exited with exit status: 1".into(),
            ));
        }
        self.answers
            .lock()
            .ok()
            .and_then(|answers| answers.get(&first).cloned())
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
    naming_on(namer, services, 15_000).await
}

/// [`naming_with_intake`] with a naming waiting at most `queue_ms` for a namer run.
async fn naming_on(
    namer: Arc<FakeNamer>,
    services: IntakeServices,
    queue_ms: u64,
) -> Result<Naming, Box<dyn std::error::Error>> {
    let h = harness_with(HarnessOptions {
        configure: Some(Box::new(move |c| {
            c.max_live_sessions = 0;
            c.naming_queue_ms = queue_ms;
        })),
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

/// The task once its naming ended (a bound that never matters here).
pub(crate) async fn named(n: &Naming, id: &str) -> Result<TaskRecord, Box<dyn std::error::Error>> {
    let task = TaskId::parse(id)?;
    n.h.app
        .wait_for_any_naming(&task, Duration::from_secs(30))
        .await;
    record(n, id).await
}

/// Waits (bounded) until the held namer was called once more.
pub(crate) async fn entered(namer: &FakeNamer) -> Result<(), Box<dyn std::error::Error>> {
    tokio::time::timeout(Duration::from_secs(10), namer.entered.0.acquire())
        .await
        .map_err(|_| "the namer was never called")??
        .forget();
    Ok(())
}

/// Counts the next `count` namings of `id` that end (a hook fires once); [`ended`] waits for one.
fn namings_ended(id: &str, count: usize) -> std::sync::mpsc::Receiver<()> {
    let (ended, at) = std::sync::mpsc::channel();
    for _ in 0..count {
        let ended = ended.clone();
        yulius_app::race::on(
            yulius_app::race::Point::NamingEnded,
            std::path::Path::new(id),
            move || {
                let _ = ended.send(());
            },
        );
    }
    at
}

async fn ended(at: &std::sync::mpsc::Receiver<()>) -> TestResult {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        match at.try_recv() {
            Ok(()) => return Ok(()),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return Err("no hook".into()),
            Err(std::sync::mpsc::TryRecvError::Empty) if std::time::Instant::now() < deadline => {
                tokio::task::yield_now().await;
            }
            Err(_) => return Err("the naming never ended".into()),
        }
    }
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
    assert_eq!(
        n.namer
            .credentials
            .lock()
            .map(|c| c.clone())
            .unwrap_or_default(),
        vec!["oauth-token".to_owned()],
        "the pool's own subscription"
    );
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

/// SPEC-709 ENG-002: a title a person set while the namer ran is never overwritten; the brief
/// still lands.
#[tokio::test]
async fn a_title_set_while_the_namer_runs_stays() -> TestResult {
    let namer = FakeNamer::answering(&[("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF)]);
    namer.held.store(true, Ordering::SeqCst);
    let n = naming_with(namer.clone()).await?;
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
    namer.release("Popraw");
    let task = named(&n, &id).await?;
    assert_eq!(task.title, "Footer, by alice");
    assert_eq!(
        n.h.store.task_brief(&task.id).await?.as_deref(),
        Some(ENGLISH_BRIEF)
    );
    Ok(())
}

/// SPEC-709 ENG-007 (review round 1): a request replaced while its first naming runs is named
/// once more; whichever namer answers last, the newest request's title and brief are the task's,
/// and the older naming's end does not let a start stop waiting for the newer one.
#[tokio::test]
async fn a_replaced_request_is_named_after_the_newest_request_in_either_order() -> TestResult {
    for older_first in [true, false] {
        let namer = FakeNamer::answering(&[
            ("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF),
            (
                "Zmień",
                "Change the footer colour",
                "Make the home page footer dark blue.",
            ),
        ]);
        namer.held.store(true, Ordering::SeqCst);
        let n = naming_with(namer.clone()).await?;
        let r = create(&n, json!({"prompt": "Popraw stopkę"})).await?;
        let id = r.body["id"].as_str().ok_or("id")?.to_owned();
        let at = namings_ended(&id, 2);
        entered(&namer).await?;
        let edit = yulius_app::task_edit::EditTask {
            title: None,
            prompt: Some("Zmień kolor stopki na ciemnoniebieski.".into()),
        };
        n.h.app.edit_task(&alice_ctx(&n).await?, &id, &edit).await?;
        entered(&namer).await?;
        let before = record(&n, &id).await?;
        let (first, second) = if older_first {
            ("Popraw", "Zmień")
        } else {
            ("Zmień", "Popraw")
        };
        namer.release(first);
        ended(&at).await?;
        // A start reads the branch now: with the newer naming still running, it is abandoned
        // and the branch stays, so the newer naming must still be registered.
        let read = n.h.app.after_naming(&TaskId::parse(&id)?).await?;
        namer.release(second);
        ended(&at).await?;
        let task = record(&n, &id).await?;
        assert_eq!(
            task.title, "Change the footer colour",
            "older first: {older_first}"
        );
        assert_eq!(
            n.h.store.task_brief(&task.id).await?.as_deref(),
            Some("Make the home page footer dark blue."),
            "older first: {older_first}"
        );
        if older_first {
            assert_eq!(read.branch, before.branch);
            assert_eq!(
                task.branch, before.branch,
                "the branch the start read stays"
            );
        } else {
            assert!(
                read.branch
                    .as_deref()
                    .is_some_and(|b| b.ends_with("-change-the-footer-colour")),
                "{:?}",
                read.branch
            );
        }
    }
    Ok(())
}

async fn alice_ctx(
    n: &Naming,
) -> Result<yulius_app::auth::AuthContext, Box<dyn std::error::Error>> {
    Ok(yulius_app::auth::AuthContext {
        user: n
            .h
            .store
            .user(&UserId::parse("u-alice")?)
            .await?
            .ok_or("alice")?,
        csrf_token: None,
        session_hash: None,
        token: None,
    })
}

/// The id of a task created from `prompt` without a title.
async fn untitled(n: &Naming, prompt: &str) -> Result<String, Box<dyn std::error::Error>> {
    let r = create(n, json!({"prompt": prompt})).await?;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    Ok(r.body["id"].as_str().ok_or("id")?.to_owned())
}

/// SPEC-709 (review round 2): at most two namer runs go at once; later namings wait for a run in
/// creation order, and one whose request was replaced while it waited never reaches the namer:
/// only the newest request does.
#[tokio::test]
async fn namings_wait_for_a_run_in_order_and_a_replaced_one_never_runs() -> TestResult {
    let namer = FakeNamer::answering(&[
        ("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF),
        ("Dodaj", "Add a dark mode", "Add a dark colour scheme."),
        (
            "Zmień",
            "Change the footer colour",
            "Make the home page footer dark blue.",
        ),
        ("Usuń", "Remove the old code", "Delete the unused modules."),
    ]);
    namer.held.store(true, Ordering::SeqCst);
    let n = naming_with(namer.clone()).await?;
    let a = untitled(&n, "Popraw stopkę").await?;
    entered(&namer).await?;
    let b = untitled(&n, "Dodaj tryb ciemny").await?;
    entered(&namer).await?;
    let c = untitled(&n, "Napraw logowanie").await?;
    let edit = yulius_app::task_edit::EditTask {
        title: None,
        prompt: Some("Zmień kolor stopki.".into()),
    };
    n.h.app.edit_task(&alice_ctx(&n).await?, &c, &edit).await?;
    let d = untitled(&n, "Usuń stary kod").await?;
    assert_eq!(
        namer.requests(),
        ["Popraw stopkę", "Dodaj tryb ciemny"],
        "two runs at once"
    );

    namer.release("Popraw");
    entered(&namer).await?;
    namer.release("Dodaj");
    entered(&namer).await?;
    assert_eq!(
        namer.requests(),
        [
            "Popraw stopkę",
            "Dodaj tryb ciemny",
            "Zmień kolor stopki.",
            "Usuń stary kod"
        ],
        "in creation order, the replaced request never asked"
    );
    namer.release("Zmień");
    namer.release("Usuń");
    for id in [&a, &b, &d] {
        named(&n, id).await?;
    }
    assert_eq!(named(&n, &c).await?.title, "Change the footer colour");
    Ok(())
}

/// SPEC-709 (review round 2): past the waiting namings' cap, or past its wait for a run, a task
/// is not named: it keeps the title its request gives and has no brief (AC-2).
#[tokio::test]
async fn past_the_line_or_its_bound_a_task_keeps_its_title() -> TestResult {
    let namer = FakeNamer::answering(&[("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF)]);
    namer.held.store(true, Ordering::SeqCst);
    let n = naming_with(namer.clone()).await?;
    for _ in 0..2 {
        untitled(&n, "Popraw stopkę").await?;
        entered(&namer).await?;
    }
    let mut waiting = Vec::new();
    for i in 0..yulius_app::naming::MAX_WAITING_NAMINGS {
        waiting.push(untitled(&n, &format!("Czekaj {i}")).await?);
    }
    let refused = untitled(&n, "Ostatni w kolejce").await?;
    namer.held.store(false, Ordering::SeqCst);
    namer.release("Popraw");
    namer.release("Popraw");
    for id in &waiting {
        named(&n, id).await?;
    }
    let task = named(&n, &refused).await?;
    assert_eq!(task.title, "Ostatni w kolejce");
    assert_eq!(n.h.store.task_brief(&task.id).await?, None);
    assert!(
        !namer.requests().iter().any(|r| r.starts_with("Ostatni")),
        "{:?}",
        namer.requests()
    );

    // A naming that waited past its bound for a run is no name either.
    let namer = FakeNamer::answering(&[("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF)]);
    namer.held.store(true, Ordering::SeqCst);
    let n = naming_on(namer.clone(), IntakeServices::new(None, None), 200).await?;
    for _ in 0..2 {
        untitled(&n, "Popraw stopkę").await?;
        entered(&namer).await?;
    }
    let late = untitled(&n, "Popraw nagłówek").await?;
    let at = namings_ended(&late, 1);
    ended(&at).await?;
    let task = record(&n, &late).await?;
    assert_eq!(task.title, "Popraw nagłówek");
    assert_eq!(n.h.store.task_brief(&task.id).await?, None);
    assert_eq!(namer.requests().len(), 2, "{:?}", namer.requests());
    namer.release("Popraw");
    namer.release("Popraw");
    Ok(())
}

/// SPEC-709 ENG-003 (review round 2): a start that waits for a name follows the newer naming of a
/// request replaced meanwhile, so the branch follows the newest English title; and its wait counts
/// from the task's first naming, so a later start does not wait again.
#[tokio::test]
async fn a_start_follows_the_naming_of_a_replaced_request() -> TestResult {
    let namer = FakeNamer::answering(&[
        ("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF),
        (
            "Zmień",
            "Change the footer colour",
            "Make the home page footer dark blue.",
        ),
    ]);
    namer.held.store(true, Ordering::SeqCst);
    let n = naming_with(namer.clone()).await?;
    let id = untitled(&n, "Popraw stopkę").await?;
    let at = namings_ended(&id, 2);
    entered(&namer).await?;
    let task = TaskId::parse(&id)?;
    let app = n.h.app.clone();
    let start = task.clone();
    let waiting =
        tokio::spawn(async move { app.wait_for_naming(&start, Duration::from_secs(30)).await });
    let edit = yulius_app::task_edit::EditTask {
        title: None,
        prompt: Some("Zmień kolor stopki.".into()),
    };
    n.h.app.edit_task(&alice_ctx(&n).await?, &id, &edit).await?;
    entered(&namer).await?;
    namer.release("Popraw");
    ended(&at).await?;
    assert!(
        !waiting.is_finished(),
        "the start still waits for the newer naming"
    );
    namer.release("Zmień");
    ended(&at).await?;
    waiting.await?;
    let read = n.h.app.after_naming(&task).await?;
    assert_eq!(read.title, "Change the footer colour");
    assert!(
        read.branch
            .as_deref()
            .is_some_and(|b| b.ends_with("-change-the-footer-colour")),
        "{:?}",
        read.branch
    );

    // The wait counts from the first naming: once it ran out, a start goes on at once, also
    // when the request was replaced since.
    let other_id = untitled(&n, "Popraw nagłówek").await?;
    let other = TaskId::parse(&other_id)?;
    entered(&namer).await?;
    n.h.app
        .wait_for_naming(&other, Duration::from_millis(300))
        .await;
    n.h.app
        .edit_task(
            &alice_ctx(&n).await?,
            &other_id,
            &yulius_app::task_edit::EditTask {
                title: None,
                prompt: Some("Zmień nagłówek.".into()),
            },
        )
        .await?;
    entered(&namer).await?;
    let again = std::time::Instant::now();
    n.h.app
        .wait_for_naming(&other, Duration::from_millis(300))
        .await;
    assert!(
        again.elapsed() < Duration::from_millis(250),
        "{:?}",
        again.elapsed()
    );
    namer.release("Popraw");
    namer.release("Zmień");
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

    let ctx = alice_ctx(&n).await?;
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

    // A message queued before the start joins the request, which is briefed again.
    let queued = call(
        &n.h.router,
        Method::POST,
        &format!("/api/tasks/{id}/queued-messages"),
        Some(json!({"text": "I ramkę też."})),
        &n.alice,
    )
    .await?;
    assert_eq!(queued.status, StatusCode::OK, "{:?}", queued.body);
    let task = named(&n, &id).await?;
    assert_eq!(task.title, ENGLISH_TITLE, "the title stays");
    let asked = n.namer.requests();
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert!(
        asked.last().is_some_and(|r| r.contains("I ramkę też.")),
        "{asked:?}"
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

    // The agent writes the person's Polish words as they are; the line on how the result is
    // accepted is added to the request (SPEC-702's `done_when`).
    let done_when = "Stopka pokazuje \"Wszelkie prawa zastrzeżone\".";
    let request = format!("{POLISH}\n\nDone when: {done_when}");
    let result = support::mcp_tool(
        &n.h,
        "tok-agent",
        "task_create",
        json!({"prompt": POLISH, "done_when": done_when}),
    )
    .await?;
    assert_ne!(result["isError"], true, "{result}");
    let created = support::tool_text(&result);
    let id = created["task"]["task_id"]
        .as_str()
        .ok_or("task_id")?
        .to_owned();
    let task = named(&n, &id).await?;
    assert_eq!(task.title, ENGLISH_TITLE);
    assert_eq!(task.prompt, request);
    assert!(
        task.branch
            .as_deref()
            .is_some_and(|b| b.ends_with("-fix-the-typo-in-the-home-page-footer"))
    );

    let result = support::mcp_tool(
        &n.h,
        "tok-agent",
        "task_create",
        json!({"prompt": "Align docs/ with the latest changes", "title": "Align docs",
            "done_when": "scripts/dev quick passes"}),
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
    assert_eq!(got["prompt"], request.as_str(), "{got}");
    Ok(())
}

mod at_a_real_start {
    //! The start of a new task, launched for real (the fake agent, a real worktree): it waits for
    //! the task's English name before it creates the worktree, without holding other starts.

    use super::{ENGLISH_BRIEF, ENGLISH_TITLE, FakeNamer, POLISH, entered};
    use crate::support::agents::FakeAgentOptions;
    use crate::support::live::first_message::{data_dir, new_task, runtime, start_with, stop};
    use crate::support::live::pool::{ScriptedUsage, seed};
    use crate::support::{TestResult, eventually};
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    use yulius_app::context::App;
    use yulius_app::intake::IntakeServices;
    use yulius_app::lifecycle::NewTask;
    use yulius_app::model::{TaskMode, TaskOrigin, TaskRecord};
    use yulius_app::ports::intake::TaskNamer;
    use yulius_domain::harness::Harness;
    use yulius_domain::ids::{SandboxId, TaskId, UserId};
    use yulius_ptyhost::test_support::locate_fake_agent;

    type Error = Box<dyn std::error::Error>;

    /// A server whose starts wait `wait_ms` for a name, the fake namer held, and its user.
    async fn server(
        data: &std::path::Path,
        wait_ms: u64,
    ) -> Result<(Arc<App>, Arc<FakeNamer>, SandboxId, UserId), Error> {
        let fake =
            locate_fake_agent().ok_or("fake-agent is not built (cargo build -p fake-agent)")?;
        let (app, _) = start_with(
            data,
            &fake,
            FakeAgentOptions::default(),
            0,
            Arc::new(ScriptedUsage::default()),
            |config| config.naming_wait_ms = wait_ms,
        )
        .await?;
        let (sandbox, user) = seed(&app, data, &["a-only"]).await?;
        let namer = FakeNamer::answering(&[
            ("Popraw", ENGLISH_TITLE, ENGLISH_BRIEF),
            (
                "Budget:",
                "Unused: a given title stays",
                "Answer with an echo.",
            ),
        ]);
        namer.held.store(true, Ordering::SeqCst);
        app.set_intake(
            IntakeServices::new(None, None).with_namer(namer.clone() as Arc<dyn TaskNamer>),
        );
        Ok((app, namer, sandbox, user))
    }

    /// A started task from the Polish request, its title left to Yulius.
    async fn polish_task(
        app: &Arc<App>,
        sandbox: &SandboxId,
        user: &UserId,
    ) -> Result<TaskId, Error> {
        Ok(app
            .create_task_internal(NewTask {
                sandbox: sandbox.clone(),
                created_by: user.clone(),
                prompt: POLISH.into(),
                harness: Harness::ClaudeCode,
                title: None,
                workflow_id: None,
                steps: Vec::new(),
                model: None,
                effort: None,
                origin: TaskOrigin::Ui,
                automation_run: None,
                start: true,
                mode: TaskMode::Prompt,
                supertask: false,
            })
            .await?
            .id)
    }

    async fn task(app: &App, id: &TaskId) -> Result<TaskRecord, Error> {
        Ok(app.deps.store.task(id).await?.ok_or("task")?)
    }

    async fn worktree_made(app: &App, id: &TaskId) -> Result<TaskRecord, Error> {
        eventually("the task's worktree", Duration::from_secs(30), || async {
            app.deps
                .store
                .task(id)
                .await
                .ok()
                .flatten()
                .is_some_and(|t| t.worktree_path.is_some())
        })
        .await?;
        task(app, id).await
    }

    /// The branch checked out in the task's worktree.
    fn checked_out(task: &TaskRecord) -> Result<String, Error> {
        let path = task.worktree_path.as_deref().ok_or("worktree")?;
        let out = std::process::Command::new("git")
            .args(["-C", path, "branch", "--show-current"])
            .output()?;
        Ok(String::from_utf8(out.stdout)?.trim().to_owned())
    }

    /// SPEC-709 AC-3 (ENG-003, review round 1): the start of a Polish task waits for its English
    /// name, and its worktree is on the English branch; meanwhile another task (its title given,
    /// so only briefed) starts and gets its worktree: the wait holds no launch lock.
    #[test]
    fn a_start_waits_for_the_name_and_other_starts_go_on() -> TestResult {
        let (_dir, data) = data_dir()?;
        let rt = runtime()?;
        rt.block_on(async {
            let (app, namer, sandbox, user) = server(&data, 45_000).await?;
            let polish = polish_task(&app, &sandbox, &user).await?;
            entered(&namer).await?;
            let other = new_task(
                &app,
                &sandbox,
                &user,
                "Budget: answer with an echo",
                TaskMode::Prompt,
            )
            .await?;
            entered(&namer).await?;
            let started = worktree_made(&app, &other).await?;
            assert_eq!(started.title, "First message", "a given title stays");
            let waiting = task(&app, &polish).await?;
            assert!(
                waiting.worktree_path.is_none(),
                "still waiting for its name"
            );
            assert!(waiting.title.starts_with("Popraw"), "{}", waiting.title);

            namer.release("Popraw");
            let named = worktree_made(&app, &polish).await?;
            assert_eq!(named.title, ENGLISH_TITLE);
            let branch = named.branch.clone().ok_or("branch")?;
            assert!(
                branch.ends_with("-fix-the-typo-in-the-home-page-footer"),
                "{branch}"
            );
            assert_eq!(checked_out(&named)?, branch);
            assert_eq!(named.prompt, POLISH);
            namer.release("Budget:");
            stop(&app, &polish).await?;
            stop(&app, &other).await
        })
    }

    /// SPEC-709 AC-3 (ENG-003, review round 1): a start whose wait ran out creates the worktree on
    /// the branch it read; the late English title and brief still land, the branch stays.
    #[test]
    fn a_start_that_stopped_waiting_keeps_its_branch() -> TestResult {
        let (_dir, data) = data_dir()?;
        let rt = runtime()?;
        rt.block_on(async {
            let (app, namer, sandbox, user) = server(&data, 200).await?;
            let polish = polish_task(&app, &sandbox, &user).await?;
            entered(&namer).await?;
            let made = worktree_made(&app, &polish).await?;
            let branch = made.branch.clone().ok_or("branch")?;
            assert!(branch.contains("-popraw-"), "{branch}");

            namer.release("Popraw");
            app.wait_for_any_naming(&polish, Duration::from_secs(30))
                .await;
            let named = task(&app, &polish).await?;
            assert_eq!(named.title, ENGLISH_TITLE);
            assert_eq!(
                named.branch.as_deref(),
                Some(branch.as_str()),
                "the branch stays"
            );
            assert_eq!(checked_out(&named)?, branch);
            assert_eq!(
                app.deps.store.task_brief(&polish).await?.as_deref(),
                Some(ENGLISH_BRIEF)
            );
            stop(&app, &polish).await
        })
    }
}
