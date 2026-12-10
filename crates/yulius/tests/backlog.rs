//! A sandbox's Backlog (SPEC-703 BKL-001..006): things to do written down without starting a
//! task. Viewers list it, writers add and remove items, each change is announced to the sandbox's
//! viewers, and an item never starts a task.

use crate::support;

use axum::http::{Method, StatusCode};
use serde_json::json;
use support::{TestResult, call, harness, perms, seed_github_user, seed_sandbox};
use yulius_app::ports::store::SandboxStore as _;
use yulius_contracts::events::UiEvent;
use yulius_domain::ids::SandboxId;

#[tokio::test]
async fn writers_add_and_remove_items_viewers_list_them() -> TestResult {
    let h = harness()?;
    let alice = seed_github_user(&h, "u-alice", "alice").await?;
    let bob = seed_github_user(&h, "u-bob", "bob").await?;
    let carol = seed_github_user(&h, "u-carol", "carol").await?;
    seed_sandbox(&h, "s1", "fixture", "u-alice").await?;
    seed_sandbox(&h, "s2", "other", "u-alice").await?;
    h.github.set_perm("alice", "acme/fixture", perms("write"));
    h.github.set_perm("alice", "acme/other", perms("write"));
    h.github.set_perm("bob", "acme/fixture", perms("read"));
    let path = "/api/sandboxes/s1/backlog";

    let empty = call(&h.router, Method::GET, path, None, &alice).await?;
    assert_eq!(empty.status, StatusCode::OK, "{:?}", empty.body);
    assert_eq!(empty.body, json!([]));

    // Trimmed, stored, answered with who and when.
    let first = call(
        &h.router,
        Method::POST,
        path,
        Some(json!({"text": "  Rotate the deploy key \n"})),
        &alice,
    )
    .await?;
    assert_eq!(first.status, StatusCode::CREATED, "{:?}", first.body);
    assert_eq!(first.body["text"], "Rotate the deploy key");
    assert_eq!(first.body["created_by"], "alice");
    assert!(first.body["created_at"].as_str().is_some());
    let id = first.body["id"].as_str().ok_or("id")?.to_owned();
    assert!(id.starts_with("bl_") && id.len() == 19, "{id}");
    let second = call(
        &h.router,
        Method::POST,
        path,
        Some(json!({"text": "Try the new runner"})),
        &alice,
    )
    .await?;
    assert_eq!(second.status, StatusCode::CREATED);

    // A reader lists them, oldest first, but adds and removes nothing.
    let listed = call(&h.router, Method::GET, path, None, &bob).await?;
    assert_eq!(listed.status, StatusCode::OK);
    let texts: Vec<&str> = listed
        .body
        .as_array()
        .ok_or("list")?
        .iter()
        .filter_map(|i| i["text"].as_str())
        .collect();
    assert_eq!(texts, ["Rotate the deploy key", "Try the new runner"]);
    let refused = call(
        &h.router,
        Method::POST,
        path,
        Some(json!({"text": "mine"})),
        &bob,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);
    let refused = call(
        &h.router,
        Method::DELETE,
        &format!("{path}/{id}"),
        None,
        &bob,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);

    // Without access the backlog does not exist.
    for method in [Method::GET, Method::POST] {
        let hidden = call(&h.router, method, path, Some(json!({"text": "x"})), &carol).await?;
        assert_eq!(hidden.status, StatusCode::NOT_FOUND);
    }

    // An item is removed from its own sandbox only, once.
    let elsewhere = call(
        &h.router,
        Method::DELETE,
        &format!("/api/sandboxes/s2/backlog/{id}"),
        None,
        &alice,
    )
    .await?;
    assert_eq!(elsewhere.status, StatusCode::NOT_FOUND);
    let removed = call(
        &h.router,
        Method::DELETE,
        &format!("{path}/{id}"),
        None,
        &alice,
    )
    .await?;
    assert_eq!(removed.status, StatusCode::NO_CONTENT, "{:?}", removed.body);
    let again = call(
        &h.router,
        Method::DELETE,
        &format!("{path}/{id}"),
        None,
        &alice,
    )
    .await?;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    let listed = call(&h.router, Method::GET, path, None, &alice).await?;
    assert_eq!(listed.body.as_array().map(Vec::len), Some(1));

    // Saving an item starts nothing (BKL-006).
    let tasks = call(
        &h.router,
        Method::GET,
        "/api/sandboxes/s1/tasks",
        None,
        &alice,
    )
    .await?;
    assert_eq!(tasks.status, StatusCode::OK, "{:?}", tasks.body);
    assert_eq!(
        tasks.body.as_array().map(Vec::len),
        Some(0),
        "{:?}",
        tasks.body
    );

    // A removed sandbox's items go with it (BKL-004): its Backlog is no longer there to reach.
    h.store
        .remove_sandbox(&SandboxId::parse("s1")?, h.app.now())
        .await?;
    let gone = call(&h.router, Method::GET, path, None, &alice).await?;
    assert_eq!(gone.status, StatusCode::NOT_FOUND, "{:?}", gone.body);
    let add_gone = call(
        &h.router,
        Method::POST,
        path,
        Some(json!({"text": "late"})),
        &alice,
    )
    .await?;
    assert_eq!(
        add_gone.status,
        StatusCode::NOT_FOUND,
        "{:?}",
        add_gone.body
    );
    Ok(())
}

#[tokio::test]
async fn an_item_must_say_something_short_and_a_full_backlog_refuses_more() -> TestResult {
    let h = harness()?;
    let alice = seed_github_user(&h, "u-alice", "alice").await?;
    seed_sandbox(&h, "s1", "fixture", "u-alice").await?;
    h.github.set_perm("alice", "acme/fixture", perms("write"));
    let path = "/api/sandboxes/s1/backlog";

    for text in [String::new(), " \n\t ".into(), "é".repeat(2_001)] {
        let bad = call(
            &h.router,
            Method::POST,
            path,
            Some(json!({ "text": text })),
            &alice,
        )
        .await?;
        assert_eq!(
            bad.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{:?}",
            bad.body
        );
    }
    // 2,000 characters fit, counted as characters, not bytes.
    let longest = call(
        &h.router,
        Method::POST,
        path,
        Some(json!({ "text": "é".repeat(2_000) })),
        &alice,
    )
    .await?;
    assert_eq!(longest.status, StatusCode::CREATED, "{:?}", longest.body);
    let odd = call(
        &h.router,
        Method::POST,
        path,
        Some(json!({"text": "x", "done": true})),
        &alice,
    )
    .await?;
    assert_eq!(
        odd.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{:?}",
        odd.body
    );

    for n in 1..200 {
        let added = call(
            &h.router,
            Method::POST,
            path,
            Some(json!({ "text": format!("item {n}") })),
            &alice,
        )
        .await?;
        assert_eq!(added.status, StatusCode::CREATED, "{n}: {:?}", added.body);
    }
    let full = call(
        &h.router,
        Method::POST,
        path,
        Some(json!({"text": "one more"})),
        &alice,
    )
    .await?;
    assert_eq!(full.status, StatusCode::CONFLICT, "{:?}", full.body);
    assert!(
        full.body.to_string().contains("200 items"),
        "{:?}",
        full.body
    );
    Ok(())
}

#[tokio::test]
async fn each_change_is_announced_to_the_sandbox_viewers() -> TestResult {
    let h = harness()?;
    let alice = seed_github_user(&h, "u-alice", "alice").await?;
    seed_sandbox(&h, "s1", "fixture", "u-alice").await?;
    h.github.set_perm("alice", "acme/fixture", perms("write"));
    let mut events = h.app.events.subscribe();

    let added = call(
        &h.router,
        Method::POST,
        "/api/sandboxes/s1/backlog",
        Some(json!({"text": "a"})),
        &alice,
    )
    .await?;
    let changed = UiEvent::BacklogChanged {
        sandbox_id: "s1".into(),
    };
    let envelope = events.try_recv()?;
    assert_eq!(
        envelope
            .sandbox
            .as_ref()
            .map(ToString::to_string)
            .as_deref(),
        Some("s1")
    );
    assert!(!envelope.admin_only);
    assert_eq!(envelope.event, changed);

    let id = added.body["id"].as_str().ok_or("id")?;
    call(
        &h.router,
        Method::DELETE,
        &format!("/api/sandboxes/s1/backlog/{id}"),
        None,
        &alice,
    )
    .await?;
    assert_eq!(events.try_recv()?.event, changed);

    // Refused changes announce nothing.
    call(
        &h.router,
        Method::POST,
        "/api/sandboxes/s1/backlog",
        Some(json!({"text": ""})),
        &alice,
    )
    .await?;
    call(
        &h.router,
        Method::DELETE,
        &format!("/api/sandboxes/s1/backlog/{id}"),
        None,
        &alice,
    )
    .await?;
    assert!(events.try_recv().is_err());
    Ok(())
}
