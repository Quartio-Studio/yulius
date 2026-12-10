//! A sandbox's Backlog (SPEC-703): things to do written down without starting a task.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use yulius_contracts::api::backlog::{BacklogItem, NewBacklogItem};

use crate::AppState;
use crate::auth::Auth;
use crate::error::ApiResult;

pub async fn list(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(sid): Path<String>,
) -> ApiResult<Json<Vec<BacklogItem>>> {
    Ok(Json(app.backlog(&ctx, &sid).await?))
}

pub async fn add(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path(sid): Path<String>,
    Json(req): Json<NewBacklogItem>,
) -> ApiResult<(StatusCode, Json<BacklogItem>)> {
    Ok((
        StatusCode::CREATED,
        Json(app.backlog_add(&ctx, &sid, &req).await?),
    ))
}

pub async fn remove(
    State(app): State<AppState>,
    Auth(ctx): Auth,
    Path((sid, id)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    app.backlog_remove(&ctx, &sid, &id).await?;
    Ok(StatusCode::NO_CONTENT)
}
