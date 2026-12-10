//! Superagent chats (SPEC-708) end to end with the real detached ptyhost and the Cockpit tests'
//! fake `claude`: independent chats per person, each a Global Superagent session in its own
//! folder resuming its own conversation, at most three running, archived ones refused.

use crate::support;
use crate::support::cockpit::{
    Fixture, answer_record, attach, carry_chats, conversation, fixture, fixture_with,
    insert_account, limited_conversation, mcp, printed, project_of, prompt_record, read_until,
    second_sandbox,
};
use crate::support::eventually;
use std::future::ready;
use std::path::PathBuf;

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};
use support::{Creds, Resp, TestResult, call, seed_github_user, serve};
use yulius_app::ports::store_ext::SuperagentChatStore;
use yulius_app::superagent_chats::{ChatChange, MAX_OPEN_CHATS};
use yulius_domain::ids::UserId;
use yulius_domain::time::Timestamp;

async fn chats(
    f: &Fixture,
    creds: &Creds,
    query: &str,
) -> Result<Resp, Box<dyn std::error::Error>> {
    call(
        &f.h.router,
        Method::GET,
        &format!("/api/superagent/chats{query}"),
        None,
        creds,
    )
    .await
}

/// Starts a chat of the caller's, titled `title`; its id.
async fn new_chat(
    f: &Fixture,
    creds: &Creds,
    title: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let resp = call(
        &f.h.router,
        Method::POST,
        "/api/superagent/chats",
        Some(json!({"title": title})),
        creds,
    )
    .await?;
    assert_eq!(resp.status, StatusCode::CREATED, "{:?}", resp.body);
    assert_eq!(resp.body["title"], title);
    assert_eq!(resp.body["running"], false);
    Ok(resp.body["id"].as_str().ok_or("id")?.to_owned())
}

async fn open(f: &Fixture, creds: &Creds, chat: &str) -> Result<Resp, Box<dyn std::error::Error>> {
    call(
        &f.h.router,
        Method::POST,
        &format!("/api/superagent/chats/{chat}/open"),
        None,
        creds,
    )
    .await
}

/// Opens the chat and answers its session's id.
async fn opened(
    f: &Fixture,
    creds: &Creds,
    chat: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let resp = open(f, creds, chat).await?;
    assert_eq!(resp.status, StatusCode::OK, "{:?}", resp.body);
    Ok(resp.body["id"].as_str().ok_or("id")?.to_owned())
}

async fn patch(
    f: &Fixture,
    creds: &Creds,
    chat: &str,
    body: Value,
) -> Result<Resp, Box<dyn std::error::Error>> {
    call(
        &f.h.router,
        Method::PATCH,
        &format!("/api/superagent/chats/{chat}"),
        Some(body),
        creds,
    )
    .await
}

/// The Claude project directory of alice's chat `chat` (its conversations).
fn project(f: &Fixture, chat: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let own = f.data.join("users/u-alice/superagent");
    let work = std::fs::canonicalize(own.join("chats").join(chat))?;
    Ok(yulius_harness::paths::claude_project_dir(
        &own.join(".claude"),
        &work,
    ))
}

/// Moves the clock on a second, so the next open is later than the last.
fn tick(f: &Fixture) {
    f.h.clock
        .0
        .fetch_add(1_000, std::sync::atomic::Ordering::SeqCst);
}

fn ids(list: &Value) -> Vec<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|chat| chat["id"].as_str().map(str::to_owned))
        .collect()
}

/// CHT-001 to CHT-003: two chats run side by side, each in its own folder with its own bearer;
/// only their owner sees them; renames and pins order the list.
#[tokio::test]
async fn two_chats_run_side_by_side_each_in_its_own_folder() -> TestResult {
    let f = fixture().await?;
    let served = serve(f.h.router.clone()).await?;
    let first = new_chat(&f, &f.alice, "Sync clients").await?;
    let second = new_chat(&f, &f.alice, "Release notes").await?;

    let (a, b) = tokio::join!(opened(&f, &f.alice, &first), opened(&f, &f.alice, &second));
    let (a, b) = (a?, b?);
    assert_ne!(a, b, "a session each");
    tick(&f);
    assert_eq!(opened(&f, &f.alice, &first).await?, a, "the same one again");
    let mut screens = Vec::new();
    for id in [&a, &b] {
        let mut socket = attach(served.addr, id, &f.alice).await?;
        let mut screen = String::new();
        read_until(&mut socket, &mut screen, "ready").await?;
        screens.push(screen);
    }
    let own = std::fs::canonicalize(f.data.join("users/u-alice/superagent"))?;
    assert_eq!(
        PathBuf::from(printed(&screens[0], "cwd")?),
        own.join("chats").join(&first)
    );
    assert_eq!(
        PathBuf::from(printed(&screens[1], "cwd")?),
        own.join("chats").join(&second)
    );
    let bearers = [
        printed(&screens[0], "bearer")?,
        printed(&screens[1], "bearer")?,
    ];
    assert!(bearers.iter().all(|b| b.starts_with("gs_")), "{bearers:?}");
    assert_ne!(bearers[0], bearers[1]);
    let alice = UserId::parse("u-alice")?;
    assert_eq!(
        f.h.app.chat_mcp_token(&alice, &first).as_deref(),
        Some(bearers[0].as_str())
    );

    // Only alice's: carol cannot list, open, rename or archive them.
    for resp in [
        open(&f, &f.carol, &first).await?,
        patch(&f, &f.carol, &first, json!({"archived": true})).await?,
    ] {
        assert_eq!(resp.status, StatusCode::NOT_FOUND, "{:?}", resp.body);
    }
    assert_eq!(chats(&f, &f.carol, "").await?.body, json!([]));
    // bob only reads `s1`: no chats without a sandbox to work in (GSA-001).
    assert_eq!(chats(&f, &f.bob, "").await?.status, StatusCode::CONFLICT);

    // Opened last first; a pinned one before them; a rename kept.
    let list = chats(&f, &f.alice, "").await?;
    assert_eq!(
        ids(&list.body),
        [first.clone(), second.clone()],
        "{:?}",
        list.body
    );
    assert!(
        list.body
            .as_array()
            .ok_or("list")?
            .iter()
            .all(|c| c["running"] == true)
    );
    let pinned = patch(
        &f,
        &f.alice,
        &second,
        json!({"pinned": true, "title": "  Notes  "}),
    )
    .await?;
    assert_eq!(pinned.status, StatusCode::OK, "{:?}", pinned.body);
    assert_eq!(
        (pinned.body["pinned"].clone(), pinned.body["title"].clone()),
        (json!(true), json!("Notes"))
    );
    assert_eq!(
        ids(&chats(&f, &f.alice, "").await?.body),
        [second.clone(), first.clone()]
    );
    for bad in [
        json!({"title": " "}),
        json!({"title": "x".repeat(81)}),
        json!({"colour": "red"}),
    ] {
        let resp = patch(&f, &f.alice, &first, bad.clone()).await?;
        assert_eq!(
            resp.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{bad}: {:?}",
            resp.body
        );
    }

    // `POST /api/superagent` opens the chat opened last (CHT-008).
    tick(&f);
    assert_eq!(opened(&f, &f.alice, &second).await?, b);
    let compat = call(&f.h.router, Method::POST, "/api/superagent", None, &f.alice).await?;
    assert_eq!(compat.body["id"], b.as_str(), "{:?}", compat.body);
    f.h.app.end_all_shells().await;
    Ok(())
}

/// CHT-003: each chat resumes the newest conversation in its own folder, never another chat's.
#[tokio::test]
async fn each_chat_resumes_its_own_conversation() -> TestResult {
    let f = fixture().await?;
    let served = serve(f.h.router.clone()).await?;
    let first = new_chat(&f, &f.alice, "First").await?;
    let second = new_chat(&f, &f.alice, "Second").await?;
    opened(&f, &f.alice, &first).await?;
    opened(&f, &f.alice, &second).await?;
    conversation(&project(&f, &first)?, "conv-first", 100)?;
    conversation(&project(&f, &second)?, "conv-second", 200)?;
    f.h.app.end_all_shells().await;

    for (chat, expected) in [(&first, "conv-first"), (&second, "conv-second")] {
        let id = opened(&f, &f.alice, chat).await?;
        let mut socket = attach(served.addr, &id, &f.alice).await?;
        let mut screen = String::new();
        read_until(&mut socket, &mut screen, "ready").await?;
        let args = printed(&screen, "cockpit-args")?;
        assert!(
            args.contains(&format!("--resume {expected}")),
            "{chat}: {args}"
        );
    }
    f.h.app.end_all_shells().await;
    Ok(())
}

/// CHT-004: with three chats running in a turn a fourth is refused; once turns end, it starts
/// and the one opened least recently ends, its conversation kept.
#[tokio::test]
async fn a_fourth_chat_ends_the_idle_one_opened_least_recently() -> TestResult {
    let f = fixture().await?;
    let mut chats_ = Vec::new();
    let mut shells = Vec::new();
    for title in ["One", "Two", "Three", "Four"] {
        chats_.push(new_chat(&f, &f.alice, title).await?);
    }
    for chat in &chats_[..3] {
        // One opened before Two before Three: their order does not hang on a tie.
        tick(&f);
        shells.push(opened(&f, &f.alice, chat).await?);
    }
    let turn = |shell: &str| f.h.app.cockpit_turn_open(shell);
    eventually("the three read as idle", support::cockpit::WAIT, || {
        ready(shells.iter().all(|s| turn(s) == Some(false)))
    })
    .await?;
    for chat in &chats_[..3] {
        let dir = project(&f, chat)?;
        std::fs::create_dir_all(&dir)?;
        // A turn each process opened after its start and has not closed.
        std::fs::write(dir.join("conv-1.jsonl"), prompt_record("u0", None, 5))?;
    }
    eventually("the three in a turn", support::cockpit::WAIT, || {
        ready(shells.iter().all(|s| turn(s) == Some(true)))
    })
    .await?;
    let refused = open(&f, &f.alice, &chats_[3]).await?;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert!(
        refused.body.to_string().contains("Three chats are working"),
        "{:?}",
        refused.body
    );

    // One and Two finish their turns: One, opened before Two, makes room.
    for chat in &chats_[..2] {
        let path = project(&f, chat)?.join("conv-1.jsonl");
        std::fs::write(
            &path,
            [prompt_record("u0", None, 5), answer_record("a0", "u0", 6)].concat(),
        )?;
    }
    eventually("One and Two idle", support::cockpit::WAIT, || {
        ready(shells[..2].iter().all(|s| turn(s) == Some(false)))
    })
    .await?;
    opened(&f, &f.alice, &chats_[3]).await?;
    let running: Vec<(String, Value)> = chats(&f, &f.alice, "")
        .await?
        .body
        .as_array()
        .ok_or("list")?
        .iter()
        .map(|c| {
            (
                c["title"].as_str().unwrap_or_default().to_owned(),
                c["running"].clone(),
            )
        })
        .collect();
    let running_of = |title: &str| {
        running
            .iter()
            .find(|(t, _)| t == title)
            .map(|(_, r)| r.clone())
    };
    assert_eq!(running_of("One"), Some(json!(false)), "{running:?}");
    for title in ["Two", "Three", "Four"] {
        assert_eq!(running_of(title), Some(json!(true)), "{title}: {running:?}");
    }
    assert!(
        project(&f, &chats_[0])?.join("conv-1.jsonl").is_file(),
        "its conversation stays"
    );
    f.h.app.end_all_shells().await;
    Ok(())
}

/// CHT-002, CHT-005: an archived chat's session ends and its bearer is refused; it is listed
/// apart and not opened; restored, it resumes its conversation.
#[tokio::test]
async fn an_archived_chat_is_closed_to_its_bearer_and_resumes_once_restored() -> TestResult {
    let f = fixture().await?;
    let served = serve(f.h.router.clone()).await?;
    let chat = new_chat(&f, &f.alice, "Old work").await?;
    opened(&f, &f.alice, &chat).await?;
    let alice = UserId::parse("u-alice")?;
    let token = f.h.app.chat_mcp_token(&alice, &chat).ok_or("bearer")?;
    let tools = mcp(&f, &token, "tools/list", json!({})).await?;
    assert!(
        tools["result"]["tools"]
            .to_string()
            .contains("projects_list"),
        "{tools}"
    );
    conversation(&project(&f, &chat)?, "conv-old", 100)?;

    let archived = patch(&f, &f.alice, &chat, json!({"archived": true})).await?;
    assert_eq!(archived.status, StatusCode::OK, "{:?}", archived.body);
    assert!(
        archived.body["archived_at"].is_string(),
        "{:?}",
        archived.body
    );
    assert_eq!(archived.body["running"], false);
    let refused = mcp(&f, &token, "tools/list", json!({})).await?;
    assert_eq!(refused["error"]["code"], -32001, "{refused}");
    let reopened = open(&f, &f.alice, &chat).await?;
    assert_eq!(reopened.status, StatusCode::CONFLICT, "{:?}", reopened.body);
    assert_eq!(
        ids(&chats(&f, &f.alice, "").await?.body),
        Vec::<String>::new()
    );
    assert_eq!(
        ids(&chats(&f, &f.alice, "?archived=1").await?.body),
        std::slice::from_ref(&chat)
    );

    let restored = patch(&f, &f.alice, &chat, json!({"archived": false})).await?;
    assert_eq!(
        restored.body["archived_at"],
        Value::Null,
        "{:?}",
        restored.body
    );
    let id = opened(&f, &f.alice, &chat).await?;
    let mut socket = attach(served.addr, &id, &f.alice).await?;
    let mut screen = String::new();
    read_until(&mut socket, &mut screen, "ready").await?;
    assert!(printed(&screen, "cockpit-args")?.contains("--resume conv-old"));
    f.h.app.end_all_shells().await;
    Ok(())
}

/// CHT-003, CHT-006: a running chat is adopted after a restart as the same chat; a Global
/// Superagent record from before chats is adopted as its person's "Global Superagent" chat,
/// which resumes its old conversation.
#[tokio::test]
async fn a_global_superagent_from_before_chats_becomes_its_persons_first_chat() -> TestResult {
    let f = fixture().await?;
    let own = f.data.join("users/u-alice/superagent");
    // Its folder from before chats, with its conversation.
    std::fs::create_dir_all(own.join("work"))?;
    let work = std::fs::canonicalize(own.join("work"))?;
    conversation(
        &yulius_harness::paths::claude_project_dir(&own.join(".claude"), &work),
        "conv-before",
        100,
    )?;
    let first = call(&f.h.router, Method::POST, "/api/superagent", None, &f.alice).await?;
    assert_eq!(first.status, StatusCode::OK, "{:?}", first.body);
    let id = first.body["id"].as_str().ok_or("id")?.to_owned();
    let list = chats(&f, &f.alice, "").await?;
    assert_eq!(
        list.body[0]["title"], "Global Superagent",
        "{:?}",
        list.body
    );
    // Brought over once.
    assert_eq!(
        chats(&f, &f.alice, "").await?.body.as_array().map(Vec::len),
        Some(1)
    );

    // Its record as a Yulius before chats wrote it.
    let path = f.data.join("shells").join(&id).join("shell.json");
    let mut record: Value = serde_json::from_str(&std::fs::read_to_string(&path)?)?;
    let fields = record.as_object_mut().ok_or("record")?;
    fields.remove("chat").ok_or("chat")?;
    fields.insert("version".into(), json!(2));
    std::fs::write(&path, serde_json::to_vec(&record)?)?;
    f.h.app.stop_workspace_services().await;

    // A restart whose database never had chats.
    let g = fixture_with(true, Some(f.data.clone())).await?;
    assert_eq!(g.h.app.adopt_shells().await, (1, 0));
    let list = chats(&g, &g.alice, "").await?;
    assert_eq!(
        list.body.as_array().map(Vec::len),
        Some(1),
        "{:?}",
        list.body
    );
    assert_eq!(list.body[0]["title"], "Global Superagent");
    assert_eq!(list.body[0]["running"], true);
    let chat = list.body[0]["id"].as_str().ok_or("id")?.to_owned();
    assert_eq!(
        opened(&g, &g.alice, &chat).await?,
        id,
        "the adopted session"
    );
    g.h.app.end_all_shells().await;
    Ok(())
}

/// CHT-003: a chat running across a restart is adopted as the same chat.
#[tokio::test]
async fn a_running_chat_is_adopted_as_itself_after_a_restart() -> TestResult {
    let f = fixture().await?;
    let chat = new_chat(&f, &f.alice, "Kept").await?;
    let id = opened(&f, &f.alice, &chat).await?;
    f.h.app.stop_workspace_services().await;

    let g = fixture_with(true, Some(f.data.clone())).await?;
    carry_chats(&f, &g).await?;
    assert_eq!(g.h.app.adopt_shells().await, (1, 0));
    assert_eq!(opened(&g, &g.alice, &chat).await?, id);
    g.h.app.end_all_shells().await;
    Ok(())
}

/// A chat whose record names a chat its database does not have is not adopted.
#[tokio::test]
async fn a_chat_its_database_lost_is_not_adopted() -> TestResult {
    let f = fixture().await?;
    let chat = new_chat(&f, &f.alice, "Gone").await?;
    opened(&f, &f.alice, &chat).await?;
    f.h.app.stop_workspace_services().await;

    let g = fixture_with(true, Some(f.data.clone())).await?;
    assert_eq!(g.h.app.adopt_shells().await, (0, 1));
    g.h.app.end_all_shells().await;
    Ok(())
}

/// A person with no chat yet gets one "New chat" from `POST /api/superagent`, also when two
/// opens race (CHT-008); a person in no sandbox they can work in gets none (GSA-001).
#[tokio::test]
async fn the_superagent_link_starts_one_new_chat() -> TestResult {
    let f = fixture().await?;
    let (a, b) = tokio::join!(
        call(&f.h.router, Method::POST, "/api/superagent", None, &f.alice),
        call(&f.h.router, Method::POST, "/api/superagent", None, &f.alice)
    );
    let (a, b) = (a?, b?);
    assert_eq!(a.body["id"], b.body["id"], "{:?} {:?}", a.body, b.body);
    let list = chats(&f, &f.alice, "").await?;
    assert_eq!(
        list.body.as_array().map(Vec::len),
        Some(1),
        "{:?}",
        list.body
    );
    assert_eq!(list.body[0]["title"], "New chat");

    let dave = seed_github_user(&f.h, "u-dave", "dave").await?;
    for resp in [
        chats(&f, &dave, "").await?,
        call(
            &f.h.router,
            Method::POST,
            "/api/superagent/chats",
            None,
            &dave,
        )
        .await?,
    ] {
        assert_eq!(resp.status, StatusCode::CONFLICT, "{:?}", resp.body);
    }
    f.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 1 (CHT-005): an archive its session outlives (it could not be ended yet) still
/// closes that session's bearer at once; restored, the bearer is served again.
#[tokio::test]
async fn an_archive_closes_the_bearer_of_a_session_still_running() -> TestResult {
    let f = fixture().await?;
    let chat = new_chat(&f, &f.alice, "Outlived").await?;
    opened(&f, &f.alice, &chat).await?;
    let alice = UserId::parse("u-alice")?;
    let token = f.h.app.chat_mcp_token(&alice, &chat).ok_or("bearer")?;
    let served = |reply: &Value| {
        reply["result"]["tools"]
            .to_string()
            .contains("projects_list")
    };
    assert!(served(&mcp(&f, &token, "tools/list", json!({})).await?));

    // Archived in the store only: its session runs on.
    let archive = |at: Option<Timestamp>| ChatChange {
        archived_at: Some(at),
        ..ChatChange::default()
    };
    f.h.store
        .update_superagent_chat(&alice, &chat, &archive(Some(Timestamp(1))), MAX_OPEN_CHATS)
        .await?;
    assert!(
        f.h.app.chat_mcp_token(&alice, &chat).is_some(),
        "still running"
    );
    let refused = mcp(&f, &token, "tools/list", json!({})).await?;
    assert_eq!(refused["error"]["code"], -32001, "{refused}");

    f.h.store
        .update_superagent_chat(&alice, &chat, &archive(None), MAX_OPEN_CHATS)
        .await?;
    assert!(served(&mcp(&f, &token, "tools/list", json!({})).await?));
    f.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 1 (CHT-005): a chat archived while its session starts does not keep that
/// session running once the start registers it.
#[tokio::test]
async fn a_chat_archived_while_it_starts_does_not_keep_running() -> TestResult {
    let f = fixture().await?;
    let chat = new_chat(&f, &f.alice, "Racing").await?;
    let alice = UserId::parse("u-alice")?;
    f.gate.arm_spawn();
    let (started, archived) = tokio::join!(open(&f, &f.alice, &chat), async {
        f.gate.spawn_reached().await;
        let stored = async {
            eventually("the archive stored", support::cockpit::WAIT, || async {
                f.h.store
                    .superagent_chat(&alice, &chat)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|c| c.archived_at.is_some())
            })
            .await?;
            f.gate.release_spawn();
            TestResult::Ok(())
        };
        let (archived, stored) = tokio::join!(
            patch(&f, &f.alice, &chat, json!({"archived": true})),
            stored
        );
        stored.map(|()| archived)
    });
    let _ = started?;
    let archived = archived??;
    assert_eq!(archived.status, StatusCode::OK, "{:?}", archived.body);
    assert_eq!(archived.body["running"], false, "{:?}", archived.body);
    assert!(
        f.h.app.chat_mcp_token(&alice, &chat).is_none(),
        "no session of the archived chat"
    );
    f.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 1 (CHT-004): a chat restarting past a usage limit holds its person's room, so
/// a chat opened meanwhile makes room after it and no more than three run.
#[tokio::test]
async fn a_chat_moving_past_a_limit_keeps_three_running_for_an_open_meanwhile() -> TestResult {
    let f = fixture_with(false, None).await?;
    insert_account(&f.h, "acc-a", "token-a", 5.0).await?;
    insert_account(&f.h, "acc-b", "token-b", 60.0).await?;
    let served = serve(f.h.router.clone()).await?;
    let alice = UserId::parse("u-alice")?;
    let mut chats_ = Vec::new();
    for title in ["One", "Two", "Three", "Four"] {
        chats_.push(new_chat(&f, &f.alice, title).await?);
    }
    let mut shells = Vec::new();
    for chat in &chats_[..3] {
        tick(&f);
        shells.push(opened(&f, &f.alice, chat).await?);
    }
    let turn = |shell: &str| f.h.app.cockpit_turn_open(shell);
    eventually("the three read as idle", support::cockpit::WAIT, || {
        ready(shells.iter().all(|s| turn(s) == Some(false)))
    })
    .await?;
    let mut socket = attach(served.addr, &shells[2], &f.alice).await?;
    let mut screen = String::new();
    read_until(&mut socket, &mut screen, "ready").await?;
    let dir = project_of(&screen)?;
    std::fs::create_dir_all(&dir)?;

    // Three's move to another subscription is held at its new process's spawn.
    f.gate.arm_spawn();
    std::fs::write(
        dir.join("conv-1.jsonl"),
        limited_conversation(1_791_400_000),
    )?;
    f.gate.spawn_reached().await;
    tick(&f);
    let (four, ()) = tokio::join!(opened(&f, &f.alice, &chats_[3]), async {
        // Four's open waits for the room the move holds, or (without it) has started.
        let _ = eventually("Four waiting or started", support::cockpit::WAIT, || {
            ready(
                f.h.app.chat_room_holders(&alice) >= 2
                    || f.h.app.chat_mcp_token(&alice, &chats_[3]).is_some(),
            )
        })
        .await;
        f.gate.release_spawn();
    });
    four?;
    let running: Vec<String> = chats_
        .iter()
        .filter(|chat| f.h.app.chat_mcp_token(&alice, chat).is_some())
        .cloned()
        .collect();
    assert_eq!(running, chats_[1..].to_vec(), "One made room");
    f.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 2 (CHT-005): an open that read its chat before an archive, and waits for a
/// start of it under way, reads it again and does not answer with a session of the archived
/// chat.
#[tokio::test]
async fn an_open_waiting_for_a_start_rereads_its_archived_chat() -> TestResult {
    let f = fixture().await?;
    let chat = new_chat(&f, &f.alice, "Stale").await?;
    let alice = UserId::parse("u-alice")?;
    f.gate.arm_spawn();
    let (first, second) = tokio::join!(open(&f, &f.alice, &chat), async {
        tokio::time::timeout(support::cockpit::WAIT, f.gate.spawn_reached()).await?;
        tick(&f);
        let later = async {
            // The second open has read the chat (and marked it opened) before the archive.
            let opened_now =
                f.h.store
                    .superagent_chat(&alice, &chat)
                    .await?
                    .ok_or("chat")?
                    .opened_at;
            eventually(
                "the second open read its chat",
                support::cockpit::WAIT,
                || async {
                    f.h.store
                        .superagent_chat(&alice, &chat)
                        .await
                        .ok()
                        .flatten()
                        .is_some_and(|c| c.opened_at.0 > opened_now.0)
                },
            )
            .await?;
            f.h.store
                .update_superagent_chat(
                    &alice,
                    &chat,
                    &ChatChange {
                        archived_at: Some(Some(Timestamp(1))),
                        ..ChatChange::default()
                    },
                    MAX_OPEN_CHATS,
                )
                .await?;
            f.gate.release_spawn();
            TestResult::Ok(())
        };
        let (second, later) = tokio::join!(open(&f, &f.alice, &chat), later);
        later.map(|()| second)
    });
    assert_eq!(first?.status, StatusCode::OK);
    let second = second??;
    assert_eq!(second.status, StatusCode::CONFLICT, "{:?}", second.body);
    assert!(
        second.body.to_string().contains("Restore this chat first"),
        "{:?}",
        second.body
    );
    f.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 2 (CHT-004): a chat restarting after an update holds its person's room, so a
/// chat opened meanwhile makes room after it and no more than three run.
#[tokio::test]
async fn a_chat_restarting_after_an_update_keeps_three_running_for_an_open_meanwhile() -> TestResult
{
    let f = fixture().await?;
    let mut chats_ = Vec::new();
    for title in ["One", "Two", "Three", "Four"] {
        chats_.push(new_chat(&f, &f.alice, title).await?);
    }
    let mut shells = Vec::new();
    for chat in &chats_[..3] {
        tick(&f);
        shells.push(opened(&f, &f.alice, chat).await?);
    }
    // Three, idle with a conversation, was started by a Yulius that served something else.
    let dir = project(&f, &chats_[2])?;
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("conv-1.jsonl"),
        [
            prompt_record("u0", None, -60),
            answer_record("a0", "u0", -59),
        ]
        .concat(),
    )?;
    support::cockpit::predate_launch_digest(&f, &shells[2])?;
    f.h.app.stop_workspace_services().await;

    let g = fixture_with(true, Some(f.data.clone())).await?;
    carry_chats(&f, &g).await?;
    let alice = UserId::parse("u-alice")?;
    // Three's restart is held at its new process's spawn.
    g.gate.arm_spawn();
    assert_eq!(g.h.app.adopt_shells().await, (3, 0));
    tokio::time::timeout(support::cockpit::WAIT, g.gate.spawn_reached()).await?;
    let turn = |shell: &str| g.h.app.cockpit_turn_open(shell);
    eventually("One and Two read as idle", support::cockpit::WAIT, || {
        ready(shells[..2].iter().all(|s| turn(s) == Some(false)))
    })
    .await?;
    let (four, ()) = tokio::join!(opened(&g, &g.alice, &chats_[3]), async {
        // Four's open waits for the room the restart holds, or (without it) has started.
        let _ = eventually("Four waiting or started", support::cockpit::WAIT, || {
            ready(
                g.h.app.chat_room_holders(&alice) >= 2
                    || g.h.app.chat_mcp_token(&alice, &chats_[3]).is_some(),
            )
        })
        .await;
        g.gate.release_spawn();
    });
    four?;
    eventually("Three back", support::cockpit::WAIT, || {
        ready(g.h.app.chat_mcp_token(&alice, &chats_[2]).is_some())
    })
    .await?;
    let running: Vec<String> = chats_
        .iter()
        .filter(|chat| g.h.app.chat_mcp_token(&alice, chat).is_some())
        .cloned()
        .collect();
    assert_eq!(running, chats_[1..].to_vec(), "One made room");
    g.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 3 (CHT-004): with no subscription to start a fourth chat on, none of the three
/// running ends to make room for it.
#[tokio::test]
async fn a_fourth_chat_that_cannot_start_ends_no_other() -> TestResult {
    use yulius_app::model::AccountStatus;
    use yulius_app::ports::store::AccountStore as _;
    let f = fixture().await?;
    let alice = UserId::parse("u-alice")?;
    let mut chats_ = Vec::new();
    for title in ["One", "Two", "Three", "Four"] {
        chats_.push(new_chat(&f, &f.alice, title).await?);
    }
    let mut shells = Vec::new();
    for chat in &chats_[..3] {
        tick(&f);
        shells.push(opened(&f, &f.alice, chat).await?);
    }
    let turn = |shell: &str| f.h.app.cockpit_turn_open(shell);
    eventually("the three read as idle", support::cockpit::WAIT, || {
        ready(shells.iter().all(|s| turn(s) == Some(false)))
    })
    .await?;
    // Every subscription used up.
    let resets = f.h.app.now().plus_millis(6 * 24 * 3_600_000).0;
    let usage = json!({
        "primary": {"used_percent": 100.0, "window_minutes": 300, "resets_at": resets},
        "secondary": {"used_percent": 100.0, "window_minutes": 10080, "resets_at": resets},
    })
    .to_string();
    for account in f.h.store.accounts().await? {
        f.h.store
            .set_account_state(
                &account.id,
                AccountStatus::Limited,
                Some(&usage),
                None,
                Timestamp(2),
            )
            .await?;
    }
    tick(&f);
    let refused = open(&f, &f.alice, &chats_[3]).await?;
    assert!(refused.status.is_client_error(), "{:?}", refused.body);
    for chat in &chats_[..3] {
        assert!(
            f.h.app.chat_mcp_token(&alice, chat).is_some(),
            "{chat} still runs"
        );
    }
    f.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 3 (CHT-004): a chat whose turn a usage limit cut, waiting for the room another
/// start holds to move, is in that turn: an open queued before it makes room with another
/// chat, and the cut one moves.
#[tokio::test]
async fn a_chat_cut_by_a_limit_while_it_waits_for_the_room_is_moved_not_ended() -> TestResult {
    let f = fixture_with(false, None).await?;
    insert_account(&f.h, "acc-a", "token-a", 5.0).await?;
    let mut chats_ = Vec::new();
    for title in ["One", "Two", "Three", "Four"] {
        chats_.push(new_chat(&f, &f.alice, title).await?);
    }
    let mut shells = Vec::new();
    for chat in &chats_[..3] {
        tick(&f);
        shells.push(opened(&f, &f.alice, chat).await?);
    }
    // Two, idle with a conversation, was started by a Yulius that served something else.
    let dir = project(&f, &chats_[1])?;
    std::fs::create_dir_all(&dir)?;
    std::fs::write(
        dir.join("conv-1.jsonl"),
        [
            prompt_record("u0", None, -60),
            answer_record("a0", "u0", -59),
        ]
        .concat(),
    )?;
    support::cockpit::predate_launch_digest(&f, &shells[1])?;
    f.h.app.stop_workspace_services().await;

    let g = fixture_with(false, Some(f.data.clone())).await?;
    insert_account(&g.h, "acc-a", "token-a", 5.0).await?;
    insert_account(&g.h, "acc-b", "token-b", 60.0).await?;
    carry_chats(&f, &g).await?;
    let alice = UserId::parse("u-alice")?;
    let one = g.h.app.chat_mcp_token(&alice, &chats_[0]);
    // Two's restart holds the room, held at its new process's spawn.
    g.gate.arm_spawn();
    assert_eq!(g.h.app.adopt_shells().await, (3, 0));
    tokio::time::timeout(support::cockpit::WAIT, g.gate.spawn_reached()).await?;
    let turn = |shell: &str| g.h.app.cockpit_turn_open(shell);
    eventually("One and Three read as idle", support::cockpit::WAIT, || {
        ready(
            [&shells[0], &shells[2]]
                .iter()
                .all(|s| turn(s) == Some(false)),
        )
    })
    .await?;
    let (four, waited) = tokio::join!(opened(&g, &g.alice, &chats_[3]), async {
        eventually("Four waits for the room", support::cockpit::WAIT, || {
            ready(g.h.app.chat_room_holders(&alice) >= 2)
        })
        .await?;
        // One's turn is cut by a limit, and closed after it as Claude Code closes a turn its
        // own limit ended (review round 4); its move queues for the room after Four.
        let dir = project(&g, &chats_[0])?;
        std::fs::create_dir_all(&dir)?;
        let closed = support::cockpit::transcript_record(
            "system",
            "closed",
            Some("new-limit"),
            6,
            &json!({"subtype": "turn_duration", "durationMs": 1000, "isMeta": false}),
        );
        std::fs::write(
            dir.join("conv-1.jsonl"),
            [limited_conversation(1_791_400_000), closed].concat(),
        )?;
        eventually(
            "One's move waits for the room",
            support::cockpit::WAIT,
            || ready(g.h.app.chat_room_holders(&alice) >= 3),
        )
        .await?;
        let open_turn = turn(&shells[0]);
        g.gate.release_spawn();
        Ok::<_, Box<dyn std::error::Error>>(open_turn)
    });
    four?;
    assert_eq!(waited?, Some(true), "One is in its cut turn");
    eventually("One moved", support::cockpit::WAIT, || {
        ready(
            g.h.app
                .chat_mcp_token(&alice, &chats_[0])
                .is_some_and(|t| Some(&t) != one.as_ref()),
        )
    })
    .await?;
    let running: Vec<String> = chats_
        .iter()
        .filter(|chat| g.h.app.chat_mcp_token(&alice, chat).is_some())
        .cloned()
        .collect();
    // One moved and Four started; one of Two and Three made room (which one depends on whether
    // Two's restarted session has read its history yet: unread, it counts as in a turn).
    assert_eq!(running.len(), 3, "{running:?}");
    assert!(
        running.contains(&chats_[0]) && running.contains(&chats_[3]),
        "{running:?}"
    );
    g.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 1: a running chat archived meanwhile is not adopted after a restart.
#[tokio::test]
async fn an_archived_chat_is_not_adopted_after_a_restart() -> TestResult {
    let f = fixture().await?;
    let chat = new_chat(&f, &f.alice, "Archived").await?;
    opened(&f, &f.alice, &chat).await?;
    let alice = UserId::parse("u-alice")?;
    f.h.store
        .update_superagent_chat(
            &alice,
            &chat,
            &ChatChange {
                archived_at: Some(Some(Timestamp(1))),
                ..ChatChange::default()
            },
            MAX_OPEN_CHATS,
        )
        .await?;
    f.h.app.stop_workspace_services().await;

    let g = fixture_with(true, Some(f.data.clone())).await?;
    carry_chats(&f, &g).await?;
    assert_eq!(g.h.app.adopt_shells().await, (0, 1));
    g.h.app.end_all_shells().await;
    Ok(())
}

/// alice's sandbox Superagent conversations in sandbox `sid` (its repository's folder).
fn sandbox_project(f: &Fixture, sid: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let repo = std::fs::canonicalize(f.data.join("sandboxes").join(sid).join("repo"))?;
    Ok(yulius_harness::paths::claude_project_dir(
        &f.data.join("users/u-alice/home/.claude"),
        &repo,
    ))
}

/// The chat of `list` titled `title`.
fn titled<'a>(list: &'a Value, title: &str) -> Option<&'a Value> {
    list.as_array()?.iter().find(|chat| chat["title"] == title)
}

fn no_access() -> yulius_domain::permission::GitHubPermissions {
    yulius_domain::permission::GitHubPermissions {
        admin: false,
        maintain: false,
        push: false,
        triage: false,
        pull: false,
    }
}

/// CHT-007, AC-CHT-4: alice's sandbox Superagent conversation in s1 becomes the chat "fixture
/// Superagent", whose open resumes it; listed again nothing is brought over twice, nor after it
/// is archived; once alice cannot see s1, its open is 403 and its listing says so.
#[tokio::test]
async fn a_sandbox_superagent_conversation_becomes_a_chat_once() -> TestResult {
    let f = fixture().await?;
    second_sandbox(&f).await?;
    let served = serve(f.h.router.clone()).await?;
    conversation(&sandbox_project(&f, "s1")?, "conv-s1", 100)?;

    let list = chats(&f, &f.alice, "").await?;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    let chat = titled(&list.body, "fixture Superagent")
        .ok_or("brought over")?
        .clone();
    assert_eq!(chat["origin_sandbox"], "s1", "{chat}");
    assert_eq!(chat["origin_access"], true, "{chat}");
    assert!(
        titled(&list.body, "website Superagent").is_none(),
        "s2 has no conversation"
    );
    let id = chat["id"].as_str().ok_or("id")?.to_owned();
    // A copy of its own; the sandbox's conversation stays.
    assert!(project(&f, &id)?.join("conv-s1.jsonl").is_file());
    assert!(sandbox_project(&f, "s1")?.join("conv-s1.jsonl").is_file());
    assert_eq!(
        chats(&f, &f.alice, "").await?.body.as_array().map(Vec::len),
        Some(1)
    );

    let shell = opened(&f, &f.alice, &id).await?;
    let mut socket = attach(served.addr, &shell, &f.alice).await?;
    let mut screen = String::new();
    read_until(&mut socket, &mut screen, "ready").await?;
    assert!(printed(&screen, "cockpit-args")?.contains("--resume conv-s1"));

    // Archived, it is not brought back.
    patch(&f, &f.alice, &id, json!({"archived": true})).await?;
    assert_eq!(
        chats(&f, &f.alice, "").await?.body.as_array().map(Vec::len),
        Some(0)
    );
    patch(&f, &f.alice, &id, json!({"archived": false})).await?;

    // alice can no longer see s1 (she still works in s2).
    f.h.github.set_perm("alice", "acme/fixture", no_access());
    f.h.clock.0.fetch_add(
        f.h.app.config.permission_ttl_ms + 1,
        std::sync::atomic::Ordering::SeqCst,
    );
    let list = chats(&f, &f.alice, "").await?;
    assert_eq!(
        titled(&list.body, "fixture Superagent").ok_or("listed")?["origin_access"],
        false
    );
    let refused = open(&f, &f.alice, &id).await?;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);
    assert!(
        refused
            .body
            .to_string()
            .contains("You no longer have access to the sandbox this conversation began in"),
        "{:?}",
        refused.body
    );
    // `POST /api/superagent` does not pick it either.
    let link = call(&f.h.router, Method::POST, "/api/superagent", None, &f.alice).await?;
    assert_eq!(link.status, StatusCode::OK, "{:?}", link.body);
    assert_ne!(
        f.h.app.chat_mcp_token(&UserId::parse("u-alice")?, &id),
        f.h.app
            .global_superagent_mcp_token(&UserId::parse("u-alice")?),
    );
    f.h.app.end_all_shells().await;
    Ok(())
}

/// CHT-007: a sandbox its person can only read is not brought over until they can work there;
/// a newest transcript that is a link or larger than 16 MiB is never copied.
#[tokio::test]
async fn only_a_sandbox_one_works_in_and_a_bounded_regular_transcript_are_brought_over()
-> TestResult {
    let f = fixture().await?;
    second_sandbox(&f).await?;
    conversation(&sandbox_project(&f, "s1")?, "conv-s1", 100)?;
    f.h.github
        .set_perm("alice", "acme/fixture", support::perms("read"));
    // s2's newest transcript is a link to a file elsewhere.
    let s2 = sandbox_project(&f, "s2")?;
    std::fs::create_dir_all(&s2)?;
    let outside = f.data.join("outside.jsonl");
    std::fs::write(&outside, prompt_record("u0", None, 1))?;
    std::os::unix::fs::symlink(&outside, s2.join("conv-link.jsonl"))?;
    let list = chats(&f, &f.alice, "").await?;
    assert_eq!(
        list.body.as_array().map(Vec::len),
        Some(0),
        "{:?}",
        list.body
    );

    // Write access to s1 again; s2's only regular transcript is too large.
    f.h.github
        .set_perm("alice", "acme/fixture", support::perms("write"));
    f.h.clock.0.fetch_add(
        f.h.app.config.permission_ttl_ms + 1,
        std::sync::atomic::Ordering::SeqCst,
    );
    let big = std::fs::File::create(s2.join("conv-big.jsonl"))?;
    big.set_len(16 * 1024 * 1024 + 1)?;
    let list = chats(&f, &f.alice, "").await?;
    let titles: Vec<&str> = list
        .body
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["title"].as_str())
        .collect();
    assert_eq!(titles, ["fixture Superagent"], "{:?}", list.body);
    Ok(())
}

/// The entries of alice's chat folders (`superagent/chats`), none when it is missing.
fn chat_folders(f: &Fixture) -> Result<usize, Box<dyn std::error::Error>> {
    match std::fs::read_dir(f.data.join("users/u-alice/superagent/chats")) {
        Ok(entries) => Ok(entries.count()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(err) => Err(err.into()),
    }
}

/// Review round 1 of the second pull request (CHT-007): a source that cannot be read, a link
/// on the way to someone else's conversations, or no conversation at all leaves nothing behind
/// however often the chats are listed, and brings nothing over.
#[tokio::test]
async fn a_listing_that_brings_nothing_over_leaves_nothing_behind() -> TestResult {
    let f = fixture().await?;
    second_sandbox(&f).await?;
    let claude = f.data.join("users/u-alice/home/.claude");
    std::fs::create_dir_all(&claude)?;
    // s1: `projects` is a file.
    std::fs::write(claude.join("projects"), "")?;
    for _ in 0..3 {
        let list = chats(&f, &f.alice, "").await?;
        assert_eq!(
            list.body.as_array().map(Vec::len),
            Some(0),
            "{:?}",
            list.body
        );
    }
    assert_eq!(chat_folders(&f)?, 0);
    // s1's conversations folder a link to bob's Superagent conversations.
    std::fs::remove_file(claude.join("projects"))?;
    let bobs = f
        .data
        .join("users/u-bob/superagent/.claude/projects/theirs");
    conversation(&bobs, "conv-bob", 100)?;
    let s1 = sandbox_project(&f, "s1")?;
    std::fs::create_dir_all(s1.parent().ok_or("projects")?)?;
    std::os::unix::fs::symlink(&bobs, &s1)?;
    let list = chats(&f, &f.alice, "").await?;
    assert_eq!(
        list.body.as_array().map(Vec::len),
        Some(0),
        "{:?}",
        list.body
    );
    assert_eq!(chat_folders(&f)?, 0);
    Ok(())
}

/// Review round 1 of the second pull request (CHT-005): a brought-over chat running in
/// another sandbox when its person loses sight of its origin stops answering its bearer and
/// its terminal, and the next listing ends it.
#[tokio::test]
async fn a_running_chat_whose_origin_is_lost_ends() -> TestResult {
    let f = fixture().await?;
    second_sandbox(&f).await?;
    let served = serve(f.h.router.clone()).await?;
    conversation(&sandbox_project(&f, "s2")?, "conv-s2", 100)?;
    let list = chats(&f, &f.alice, "").await?;
    let id = titled(&list.body, "website Superagent")
        .and_then(|chat| chat["id"].as_str())
        .ok_or("brought over")?
        .to_owned();
    let shell = opened(&f, &f.alice, &id).await?;
    let alice = UserId::parse("u-alice")?;
    let token = f.h.app.chat_mcp_token(&alice, &id).ok_or("bearer")?;
    let tools = mcp(&f, &token, "tools/list", json!({})).await?;
    assert!(tools["result"]["tools"].is_array(), "{tools}");

    // alice can no longer see s2; she still works in s1, where the chat runs.
    f.h.github.set_perm("alice", "acme/website", no_access());
    f.h.clock.0.fetch_add(
        f.h.app.config.permission_ttl_ms + 1,
        std::sync::atomic::Ordering::SeqCst,
    );
    let refused = mcp(&f, &token, "tools/list", json!({})).await?;
    assert_eq!(refused["error"]["code"], -32001, "{refused}");
    assert!(
        attach(served.addr, &shell, &f.alice).await.is_err(),
        "terminal refused"
    );
    let list = chats(&f, &f.alice, "").await?;
    assert_eq!(
        titled(&list.body, "website Superagent").ok_or("listed")?["origin_access"],
        false
    );
    eventually("its session ended", support::cockpit::WAIT, || {
        ready(f.h.app.chat_mcp_token(&alice, &id).is_none())
    })
    .await?;
    f.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 1 of the second pull request (CHT-007): a brought-over chat is listed by when
/// its conversation was written last, not above the chats its person used since, and the
/// Superagent link keeps opening the chat they used last.
#[tokio::test]
async fn a_brought_over_chat_is_listed_by_when_it_was_used() -> TestResult {
    let f = fixture().await?;
    let mine = new_chat(&f, &f.alice, "Mine").await?;
    tick(&f);
    open(&f, &f.alice, &mine).await?;
    f.h.app.end_all_shells().await;
    tick(&f);
    let project = sandbox_project(&f, "s1")?;
    std::fs::create_dir_all(&project)?;
    std::fs::File::create(project.join("conv-old.jsonl"))?
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000))?;
    let list = chats(&f, &f.alice, "").await?;
    let titles: Vec<&str> = list
        .body
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["title"].as_str())
        .collect();
    assert_eq!(titles, ["Mine", "fixture Superagent"], "{:?}", list.body);
    let link = call(&f.h.router, Method::POST, "/api/superagent", None, &f.alice).await?;
    assert_eq!(link.status, StatusCode::OK, "{:?}", link.body);
    let alice = UserId::parse("u-alice")?;
    assert!(
        f.h.app.chat_mcp_token(&alice, &mine).is_some(),
        "Mine opened"
    );
    f.h.app.end_all_shells().await;
    Ok(())
}

/// alice's chat brought over from s2 ("website Superagent"), opened: it runs in s1.
async fn running_website_chat(f: &Fixture) -> Result<(String, String), Box<dyn std::error::Error>> {
    second_sandbox(f).await?;
    conversation(&sandbox_project(f, "s2")?, "conv-s2", 100)?;
    let list = chats(f, &f.alice, "").await?;
    let id = titled(&list.body, "website Superagent")
        .and_then(|chat| chat["id"].as_str())
        .ok_or("brought over")?
        .to_owned();
    let shell = opened(f, &f.alice, &id).await?;
    Ok((id, shell))
}

/// alice no longer sees s2, past the permission cache.
fn lose_website(f: &Fixture) {
    f.h.github.set_perm("alice", "acme/website", no_access());
    f.h.clock.0.fetch_add(
        f.h.app.config.permission_ttl_ms + 1,
        std::sync::atomic::Ordering::SeqCst,
    );
}

/// Review round 2 of the second pull request (CHT-007): listings at once bring one
/// conversation over once and leave nothing of the others' copies behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn listings_at_once_bring_one_chat_and_leave_nothing_else() -> TestResult {
    let f = fixture().await?;
    conversation(&sandbox_project(&f, "s1")?, "conv-s1", 100)?;
    let (a, b, c, d) = tokio::join!(
        chats(&f, &f.alice, ""),
        chats(&f, &f.alice, ""),
        chats(&f, &f.alice, ""),
        chats(&f, &f.alice, "")
    );
    for list in [a?, b?, c?, d?] {
        assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
        assert_eq!(
            list.body.as_array().map(Vec::len),
            Some(1),
            "{:?}",
            list.body
        );
    }
    assert_eq!(chat_folders(&f)?, 1, "chat folders");
    let projects = f.data.join("users/u-alice/superagent/.claude/projects");
    assert_eq!(
        std::fs::read_dir(&projects)?.count(),
        1,
        "conversation folders"
    );
    Ok(())
}

/// Review round 2 of the second pull request (CHT-005): a brought-over chat whose origin is
/// lost is not adopted after a restart; with its origin in sight it is.
#[tokio::test]
async fn adoption_after_a_restart_follows_the_origin() -> TestResult {
    for lost in [false, true] {
        let f = fixture().await?;
        running_website_chat(&f).await?;
        f.h.app.stop_workspace_services().await;
        let g = fixture_with(true, Some(f.data.clone())).await?;
        second_sandbox(&g).await?;
        carry_chats(&f, &g).await?;
        if lost {
            g.h.github.set_perm("alice", "acme/website", no_access());
        }
        let adopted = g.h.app.adopt_shells().await;
        assert_eq!(adopted, if lost { (0, 1) } else { (1, 0) }, "lost={lost}");
        g.h.app.end_all_shells().await;
    }
    Ok(())
}

/// Review round 2 of the second pull request (CHT-005): opening a running chat whose origin
/// is lost is refused and ends its session.
#[tokio::test]
async fn opening_a_running_chat_whose_origin_is_lost_ends_it() -> TestResult {
    let f = fixture().await?;
    let (id, _) = running_website_chat(&f).await?;
    let alice = UserId::parse("u-alice")?;
    assert!(f.h.app.chat_mcp_token(&alice, &id).is_some());
    lose_website(&f);
    let refused = open(&f, &f.alice, &id).await?;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);
    eventually("its session ended", support::cockpit::WAIT, || {
        ready(f.h.app.chat_mcp_token(&alice, &id).is_none())
    })
    .await?;
    f.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 2 of the second pull request (CHT-005): a viewer attached to a chat's terminal
/// is cut at its next re-check once its chat is archived or its origin lost.
#[tokio::test]
async fn an_attached_viewer_is_cut_once_its_chat_is_archived_or_its_origin_lost() -> TestResult {
    let f = fixture().await?;
    let (id, shell) = running_website_chat(&f).await?;
    let alice = UserId::parse("u-alice")?;
    let ctx = yulius_app::auth::AuthContext {
        user: f.h.app.deps.store.user(&alice).await?.ok_or("alice")?,
        csrf_token: None,
        session_hash: None,
        token: None,
    };
    let attach = f.h.app.shell_open(&ctx, &shell, None).await?;
    assert_eq!(f.h.app.shell_recheck(&ctx, &attach).await, None);

    let archive = |at: Option<Timestamp>| ChatChange {
        archived_at: Some(at),
        ..ChatChange::default()
    };
    f.h.store
        .update_superagent_chat(&alice, &id, &archive(Some(Timestamp(1))), MAX_OPEN_CHATS)
        .await?;
    assert_eq!(
        f.h.app.shell_recheck(&ctx, &attach).await,
        Some("access revoked")
    );
    f.h.store
        .update_superagent_chat(&alice, &id, &archive(None), MAX_OPEN_CHATS)
        .await?;
    assert_eq!(f.h.app.shell_recheck(&ctx, &attach).await, None);

    lose_website(&f);
    assert_eq!(
        f.h.app.shell_recheck(&ctx, &attach).await,
        Some("access revoked")
    );
    f.h.app.end_all_shells().await;
    Ok(())
}

/// Review round 2 of the second pull request (CHT-005): a failed lookup of the origin sandbox
/// alone is not a lost sight: the listing keeps `origin_access`, the open answers the failure,
/// not 403, and the session runs on.
#[tokio::test]
async fn a_failed_lookup_of_the_origin_is_not_a_lost_sight() -> TestResult {
    let f = fixture().await?;
    let (id, _) = running_website_chat(&f).await?;
    let alice = UserId::parse("u-alice")?;
    if let Ok(mut repo) = f.h.github.fail_repo.lock() {
        *repo = Some("acme/website".to_owned());
    }
    f.h.clock.0.fetch_add(
        f.h.app.config.permission_stale_ms + 1,
        std::sync::atomic::Ordering::SeqCst,
    );
    let list = chats(&f, &f.alice, "").await?;
    assert_eq!(list.status, StatusCode::OK, "{:?}", list.body);
    let chat = titled(&list.body, "website Superagent").ok_or("listed")?;
    assert_eq!(chat["origin_access"], true, "{chat}");
    let failed = open(&f, &f.alice, &id).await?;
    assert_ne!(failed.status, StatusCode::FORBIDDEN, "{:?}", failed.body);
    assert_ne!(failed.status, StatusCode::OK, "{:?}", failed.body);
    assert!(
        f.h.app.chat_mcp_token(&alice, &id).is_some(),
        "still running"
    );
    f.h.app.end_all_shells().await;
    Ok(())
}
