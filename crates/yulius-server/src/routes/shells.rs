//! Sandbox shells: `GET`/`POST /api/sandboxes/{sid}/shells`, `PATCH`/`DELETE
//! /api/sandboxes/{sid}/shells/{id}`, the Cockpit `POST /api/sandboxes/{sid}/cockpit`, its link
//! and restart (`…/cockpit/link`, `…/cockpit/restart`, SPEC-355), its
//! requests `/api/sandboxes/{sid}/superagent/requests` (SPEC-335), the Superagent chats
//! `/api/superagent/chats` (SPEC-708) and
//! `WS /api/shells/{id}/terminal` (docs/api.md; SPEC-001 UI-015, UI-016, AC-UI-7; SPEC-021).
//! The WebSocket speaks the task terminal protocol.

use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use yulius_app::auth::{AuthContext, rfc3339};
use yulius_app::error::AppError;
use yulius_app::hub::HubFrame;
use yulius_app::shells::{ShellAttach, ShellInfo};
use yulius_app::superagent_chats::{ChatPatch, ChatView};
use yulius_contracts::api::shells::{CreateShell, RenameShell, Shell};
use yulius_contracts::terminal::{
    CLOSE_LAGGING, KIND_OUTPUT, KIND_SNAPSHOT, TerminalClientMsg, TerminalServerMsg, encode_binary,
};

use super::events::check_origin;
use super::terminal::InitialSize;
use crate::AppState;
use crate::auth::Auth;
use crate::error::ApiResult;

/// Close code: access revoked.
const CLOSE_REVOKED: u16 = 4003;

fn dto(info: ShellInfo) -> Shell {
    Shell {
        id: info.id,
        name: info.name,
        task_id: info.task_id,
        folder: info.folder,
        created_at: rfc3339(info.created_at),
    }
}

pub async fn list(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(sid): Path<String>,
) -> ApiResult<Json<Vec<Shell>>> {
    let shells = app.shell_list(&ctx, &sid).await?;
    Ok(Json(shells.into_iter().map(dto).collect()))
}

pub async fn create(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(sid): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Shell>)> {
    // An empty body means "the sandbox repository" with a default name.
    let request: CreateShell = if body.iter().all(u8::is_ascii_whitespace) {
        CreateShell::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|err| AppError::Invalid(format!("invalid request body: {err}")))?
    };
    let shell = app
        .shell_create(
            &ctx,
            &sid,
            request.task_id.as_deref(),
            request.name.as_deref(),
        )
        .await?;
    Ok((StatusCode::CREATED, Json(dto(shell))))
}

/// `POST /api/sandboxes/{sid}/cockpit`: the caller's Cockpit, started when it is not running
/// (SPEC-021). Its terminal is `WS /api/shells/{id}/terminal`.
pub async fn cockpit(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(sid): Path<String>,
) -> ApiResult<Json<Shell>> {
    Ok(Json(dto(app.cockpit_open(&ctx, &sid).await?)))
}

/// `POST /api/superagent`: the caller's chat opened last, started when it is not running
/// (SPEC-427 GSA-001, SPEC-708 CHT-008). Its terminal is `WS /api/shells/{id}/terminal`.
pub async fn global_superagent(
    State(app): State<AppState>,
    Auth(ctx): Auth,
) -> ApiResult<Json<Shell>> {
    Ok(Json(dto(app.global_superagent_open(&ctx).await?)))
}

/// `?archived=1` of `GET /api/superagent/chats`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct ChatsQuery {
    #[serde(default)]
    archived: Option<String>,
}

/// `POST /api/superagent/chats` and `PATCH /api/superagent/chats/{id}` bodies (SPEC-708 CHT-002).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatBody {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    pinned: Option<bool>,
    #[serde(default)]
    archived: Option<bool>,
}

fn chat_body(body: &Bytes) -> Result<ChatBody, AppError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(ChatBody::default());
    }
    serde_json::from_slice(body)
        .map_err(|err| AppError::Invalid(format!("invalid request body: {err}")))
}

/// `GET /api/superagent/chats[?archived=1]`: the caller's Superagent chats (SPEC-708 CHT-002).
pub async fn chats(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Query(q): Query<ChatsQuery>,
) -> ApiResult<Json<Vec<ChatView>>> {
    let archived = q
        .archived
        .as_deref()
        .is_some_and(|v| v == "1" || v == "true");
    Ok(Json(app.chats_list(&ctx, archived).await?))
}

/// `POST /api/superagent/chats {title?}`: a new chat (SPEC-708 CHT-002).
pub async fn chat_create(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<ChatView>)> {
    let body = chat_body(&body)?;
    if body.pinned.is_some() || body.archived.is_some() {
        return Err(AppError::Invalid("a new chat takes only a title".into()).into());
    }
    let chat = app.chat_create(&ctx, body.title.as_deref()).await?;
    Ok((StatusCode::CREATED, Json(chat)))
}

/// `PATCH /api/superagent/chats/{id} {title?, pinned?, archived?}` (SPEC-708 CHT-002).
pub async fn chat_update(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<ChatView>> {
    let body = chat_body(&body)?;
    let patch = ChatPatch {
        title: body.title,
        pinned: body.pinned,
        archived: body.archived,
    };
    Ok(Json(app.chat_update(&ctx, &id, &patch).await?))
}

/// `POST /api/superagent/chats/{id}/open`: the chat's session, started when it is not running,
/// resuming its conversation (SPEC-708 CHT-002). Its terminal is `WS /api/shells/{id}/terminal`.
pub async fn chat_open(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(id): Path<String>,
) -> ApiResult<Json<Shell>> {
    Ok(Json(dto(app.chat_open(&ctx, &id).await?)))
}

/// `GET /api/sandboxes/{sid}/cockpit/link`: `{"state": "ok"|"lost"|"recovered"|"unknown",
/// "lost_at": ms | null}`, the caller's Superagent's link to Yulius (SPEC-355 SLR-006).
pub async fn cockpit_link(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(sid): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let link = app.cockpit_link(&ctx, &sid).await?;
    Ok(Json(serde_json::json!({
        "state": link.state,
        "lost_at": link.lost_at.map(|at| at.0),
    })))
}

/// `POST /api/sandboxes/{sid}/cockpit/restart`: the caller's Superagent, ended and started again
/// in place, resuming its conversation (SPEC-355 SLR-006).
pub async fn cockpit_restart(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(sid): Path<String>,
) -> ApiResult<Json<Shell>> {
    Ok(Json(dto(app.cockpit_restart(&ctx, &sid).await?)))
}

/// `GET /api/sandboxes/{sid}/superagent/requests`: the caller's own requests of their
/// Superagent in `sid` that wait for their answer (SPEC-335 XSR-005).
pub async fn superagent_requests(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(sid): Path<String>,
) -> ApiResult<Json<Vec<serde_json::Value>>> {
    Ok(Json(app.superagent_requests(&ctx, &sid).await?))
}

/// `POST /api/sandboxes/{sid}/superagent/requests/{id}` `{"approve": bool}`: the person approves
/// or declines one request, from a browser session only (SPEC-335 XSR-006).
pub async fn superagent_request_answer(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path((sid, id)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let answer: yulius_app::cross_sandbox::RequestAnswer = serde_json::from_slice(&body)
        .map_err(|err| AppError::Invalid(format!("invalid request body: {err}")))?;
    Ok(Json(
        app.superagent_request_answer(&ctx, &sid, &id, &answer)
            .await?,
    ))
}

pub async fn rename(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path((sid, id)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult<Json<Shell>> {
    let request: RenameShell = serde_json::from_slice(&body)
        .map_err(|err| AppError::Invalid(format!("invalid request body: {err}")))?;
    Ok(Json(dto(app
        .shell_rename(&ctx, &sid, &id, &request.name)
        .await?)))
}

pub async fn remove(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path((sid, id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    app.shell_close(&ctx, &sid, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn terminal(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(id): Path<String>,
    Query(size): Query<InitialSize>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    check_origin(&app, &headers)?;
    // The viewer's size is applied before its snapshot is taken, so the first state and the
    // snapshot already have it: nothing is redrawn at another size after the viewer appears.
    let attach = app.shell_open(&ctx, &id, size.get()).await?;
    Ok(ws.on_upgrade(move |socket| pump(app, ctx, attach, socket)))
}

async fn send_json(socket: &mut WebSocket, msg: &TerminalServerMsg) -> bool {
    match serde_json::to_string(msg) {
        Ok(text) => socket.send(Message::Text(text.into())).await.is_ok(),
        Err(_) => false,
    }
}

async fn send_state(socket: &mut WebSocket, attach: &ShellAttach) -> bool {
    let (cols, rows) = attach.size();
    let status = if attach.has_ended() {
        "closed"
    } else {
        "running"
    };
    send_json(
        socket,
        &TerminalServerMsg::State {
            parked_screen: false,
            attempt_seq: None,
            harness: None,
            cols,
            rows,
            can_write: true,
            controller: true,
            status: status.into(),
        },
    )
    .await
}

async fn close(socket: &mut WebSocket, code: u16, reason: &str) {
    let frame = CloseFrame {
        code,
        reason: reason.to_owned().into(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
}

async fn pump(app: AppState, ctx: AuthContext, mut attach: ShellAttach, mut socket: WebSocket) {
    if !send_state(&mut socket, &attach).await {
        return;
    }
    let snapshot = encode_binary(
        KIND_SNAPSHOT,
        attach.subscription.seq,
        &attach.subscription.snapshot,
    );
    if socket.send(Message::Binary(snapshot.into())).await.is_err() {
        return;
    }
    let mut last_seq = attach.subscription.seq;
    let mut last_input_seq: Option<u64> = None;
    let mut recheck =
        tokio::time::interval(Duration::from_millis(app.config.viewer_recheck_ms.max(100)));
    // A re-check that took longer than the interval delays the next one; no burst follows it.
    recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    recheck.tick().await;
    let mut pending: Option<JoinHandle<Option<&'static str>>> = None;
    loop {
        tokio::select! {
            frame = attach.subscription.rx.recv() => {
                let ok = match frame {
                    Ok(HubFrame::Output { seq, bytes }) => {
                        if seq < last_seq { true } else {
                            last_seq = seq;
                            socket.send(Message::Binary(encode_binary(KIND_OUTPUT, seq, &bytes).into())).await.is_ok()
                        }
                    }
                    Ok(HubFrame::Snapshot { seq, bytes }) => {
                        last_seq = seq;
                        socket.send(Message::Binary(encode_binary(KIND_SNAPSHOT, seq, &bytes).into())).await.is_ok()
                    }
                    Ok(HubFrame::Notice(text)) => send_json(&mut socket, &TerminalServerMsg::Notice { text }).await,
                    Ok(HubFrame::State) => send_state(&mut socket, &attach).await,
                    Ok(HubFrame::Exit { status, code, cause }) => {
                        // The shell is gone for good: report and close (clients do not reconnect
                        // after an exit frame).
                        if send_json(&mut socket, &TerminalServerMsg::Exit { status, code, cause }).await {
                            close(&mut socket, 1000, "shell ended").await;
                        }
                        false
                    }
                    Err(RecvError::Lagged(_)) => {
                        close(&mut socket, CLOSE_LAGGING, "lagging; reconnect").await;
                        false
                    }
                    Err(RecvError::Closed) => false,
                };
                if !ok { break; }
            }
            incoming = socket.recv() => {
                let Some(Ok(message)) = incoming else { break };
                let text = match message {
                    Message::Text(t) => t,
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(msg) = serde_json::from_str::<TerminalClientMsg>(&text) else {
                    if !send_json(&mut socket, &TerminalServerMsg::Error { code: "invalid".into(), message: "unknown frame".into() }).await { break; }
                    continue;
                };
                let result = match msg {
                    TerminalClientMsg::Hello { cols, rows, .. } | TerminalClientMsg::Resize { cols, rows } => {
                        app.shell_resize(&ctx, &attach, cols, rows).await
                    }
                    // One user's own terminal: its size follows the last resize.
                    TerminalClientMsg::TakeControl | TerminalClientMsg::Active | TerminalClientMsg::Idle => Ok(()),
                    TerminalClientMsg::Input { data, seq, .. } => {
                        if seq.is_some() && seq <= last_input_seq { Ok(()) } else {
                            if seq.is_some() { last_input_seq = seq; }
                            app.shell_input(&ctx, &attach, data.as_bytes()).await
                        }
                    }
                };
                if let Err(err) = result
                    && !send_json(&mut socket, &TerminalServerMsg::Error { code: err.code().into(), message: err.public_message() }).await
                {
                    break;
                }
            }
            // The re-check runs beside this loop, at most one at a time: output and input keep
            // flowing while it waits for the database or GitHub (SPEC-118 KEY-005).
            _ = recheck.tick(), if pending.is_none() => {
                pending = Some(tokio::spawn(app.shell_recheck(&ctx, &attach)));
            }
            found = verdict(&mut pending), if pending.is_some() => {
                pending = None;
                if let Some(reason) = found {
                    close(&mut socket, CLOSE_REVOKED, reason).await;
                    break;
                }
            }
        }
    }
    if let Some(handle) = pending {
        handle.abort();
    }
}

/// The pending re-check's verdict (`Some(reason)` to close); never ready without one.
async fn verdict(pending: &mut Option<JoinHandle<Option<&'static str>>>) -> Option<&'static str> {
    match pending.as_mut() {
        // A re-check that failed proves nothing: the viewer is closed, as without access.
        Some(handle) => handle.await.unwrap_or(Some("access re-check failed")),
        None => std::future::pending().await,
    }
}
