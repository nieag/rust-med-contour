use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use med_vault::{map_cas_err, to_cas_hash};
use med_vault_types::{
    CreateTokenRequest, CreateTokenResponse, ObjectId, Role, SyncMissingBlobsRequest,
    SyncMissingBlobsResponse, SyncNegotiateRequest, SyncPushRequest, SyncPushStatus,
};

use crate::ServerState;
use crate::auth::{ApiError, authenticate, run_blocking};

pub async fn sync_negotiate(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<SyncNegotiateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let resp = run_blocking(move || vault.sync_negotiate(&req)).await?;
    Ok(Json(resp))
}

pub async fn sync_missing_blobs(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<SyncMissingBlobsRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let missing = run_blocking(move || vault.sync_missing_blobs(&req.object_ids)).await?;
    Ok(Json(SyncMissingBlobsResponse { missing }))
}

pub async fn sync_push(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<SyncPushRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let principal = authenticate(&state, &headers, Role::Editor).await?;
    let case_id_notify = req.case.case_id.clone();
    let branch_notify = req.branch.clone();
    let new_head_notify = req.new_head.clone();
    let actor_notify = principal.actor.clone();
    let vault = Arc::clone(&state.vault);
    let resp = run_blocking(move || vault.sync_apply_push(&req, &principal.actor)).await?;
    if resp.status == SyncPushStatus::Updated {
        state.rooms.notify_branch_updated(
            &case_id_notify,
            &branch_notify,
            &new_head_notify,
            &actor_notify,
        );
    }
    Ok(Json(resp))
}

pub async fn get_blob(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(object_id): Path<String>,
) -> Result<Response, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let oid = ObjectId::parse(object_id)?;
    let vault = Arc::clone(&state.vault);
    let frame = run_blocking(move || {
        let hash = to_cas_hash(&oid)?;
        vault.cas().get_raw_frame(&hash).map_err(map_cas_err)
    })
    .await?;
    let mut resp = frame.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    Ok(resp)
}

pub async fn put_blob(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(object_id): Path<String>,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Editor).await?;
    let oid = ObjectId::parse(object_id)?;
    let vault = Arc::clone(&state.vault);
    run_blocking(move || {
        let hash = to_cas_hash(&oid)?;
        vault.cas().put_raw_frame(&hash, &body).map_err(map_cas_err)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn create_token(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<CreateTokenRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Admin).await?;
    let vault = Arc::clone(&state.vault);
    let actor = req.actor.clone();
    let role = req.role;
    let token =
        run_blocking(move || vault.create_api_token(&req.actor, req.role, req.label)).await?;
    Ok((
        StatusCode::CREATED,
        Json(CreateTokenResponse { actor, role, token }),
    ))
}
