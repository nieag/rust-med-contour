//! Self-hosted single-binary HTTP server for `med-vault` provenance, lockdown, and sync.
//!
//! Layer 5: depends on `med-vault`, `med-vault-types`, and `med-cas`.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use med_vault::{AuthPrincipal, Vault, map_cas_err, to_cas_hash};
use med_vault_types::{
    CaseId, CommitId, CreateLockRequest, CreateReleaseRequest, CreateTokenRequest,
    CreateTokenResponse, LockId, ObjectId, ReleaseId, Role, SyncMissingBlobsRequest,
    SyncMissingBlobsResponse, SyncNegotiateRequest, SyncPushRequest, VaultError,
};
use serde_json::json;
use thiserror::Error;
use tokio::net::TcpListener;
use tower_http::cors::CorsLayer;

const MAX_BODY_BYTES: usize = 128 * 1024 * 1024;

/// Shared server state wrapping an open `Vault`.
#[derive(Debug, Clone)]
pub struct ServerState {
    pub vault: Arc<Vault>,
}

/// Errors returned by HTTP server startup or runtime.
#[derive(Debug, Error)]
pub enum ServerError {
    #[error("vault error: {0}")]
    Vault(#[from] VaultError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug)]
struct ApiError(VaultError);

impl From<VaultError> for ApiError {
    fn from(err: VaultError) -> Self {
        Self(err)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = match &self.0 {
            VaultError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            VaultError::Forbidden(_) => StatusCode::FORBIDDEN,
            VaultError::NotFound(_) => StatusCode::NOT_FOUND,
            VaultError::Conflict { .. } | VaultError::Immutable(_) => StatusCode::CONFLICT,
            VaultError::InvalidId { .. } | VaultError::InvalidInput(_) | VaultError::Med(_) => {
                StatusCode::BAD_REQUEST
            }
            VaultError::Corrupted(_) => StatusCode::UNPROCESSABLE_ENTITY,
            VaultError::Database(_)
            | VaultError::Io(_)
            | VaultError::Transport(_)
            | VaultError::Serialization(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(json!({ "error": self.0.to_string() }))).into_response()
    }
}

/// Constructs the Axum router with RBAC enforcement and immutable CAS caching headers.
pub fn build_router(state: ServerState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/status", get(get_status))
        .route("/v1/cases", get(list_cases))
        .route("/v1/cases/{case_id}/commits", get(list_case_commits))
        .route("/v1/commits/{commit_id}", get(get_commit_detail))
        .route("/v1/locks", get(list_locks).post(create_lock))
        .route("/v1/locks/{lock_id}", get(get_lock))
        .route("/v1/releases", get(list_releases).post(create_release))
        .route("/v1/releases/{release_id}", get(get_release))
        .route("/v1/sync/negotiate", post(sync_negotiate))
        .route("/v1/sync/missing-blobs", post(sync_missing_blobs))
        .route("/v1/sync/push", post(sync_push))
        .route("/v1/blobs/{object_id}", get(get_blob).put(put_blob))
        .route("/v1/admin/tokens", post(create_token))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

/// Serves the vault HTTP API on `listener` until shutdown completes.
pub async fn serve_on_listener(
    listener: TcpListener,
    state: ServerState,
) -> Result<(), ServerError> {
    let app = build_router(state);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

async fn healthz() -> impl IntoResponse {
    Json(json!({ "status": "ok" }))
}

async fn get_status(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let status = run_blocking(move || vault.status()).await?;
    Ok(Json(status))
}

async fn list_cases(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let cases = run_blocking(move || vault.list_cases()).await?;
    Ok(Json(cases))
}

async fn list_case_commits(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let cid = CaseId::new(case_id)?;
    let vault = Arc::clone(&state.vault);
    let commits = run_blocking(move || vault.list_commits(Some(&cid))).await?;
    Ok(Json(commits))
}

async fn get_commit_detail(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(commit_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let cid = CommitId::parse(commit_id)?;
    let vault = Arc::clone(&state.vault);
    let detail = run_blocking(move || vault.commit_detail(&cid)).await?;
    Ok(Json(detail))
}

async fn list_locks(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let locks = run_blocking(move || vault.list_locks(None)).await?;
    Ok(Json(locks))
}

async fn get_lock(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(lock_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let lid = LockId::new(lock_id)?;
    let vault = Arc::clone(&state.vault);
    let lock = run_blocking(move || {
        vault
            .get_lock(&lid)?
            .ok_or_else(|| VaultError::NotFound(format!("lock '{lid}'")))
    })
    .await?;
    Ok(Json(lock))
}

async fn create_lock(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<CreateLockRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let principal = authenticate(&state, &headers, Role::Reviewer).await?;
    let vault = Arc::clone(&state.vault);
    let lock = run_blocking(move || {
        vault.lock_commit(&req.commit_id, &principal.actor, req.reason, req.lock_id)
    })
    .await?;
    Ok((StatusCode::CREATED, Json(lock)))
}

async fn list_releases(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let releases = run_blocking(move || vault.list_releases()).await?;
    Ok(Json(releases))
}

async fn get_release(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(release_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let rid = ReleaseId::new(release_id)?;
    let vault = Arc::clone(&state.vault);
    let release = run_blocking(move || {
        vault
            .get_release(&rid)?
            .ok_or_else(|| VaultError::NotFound(format!("release '{rid}'")))
    })
    .await?;
    Ok(Json(release))
}

async fn create_release(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<CreateReleaseRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let principal = authenticate(&state, &headers, Role::Reviewer).await?;
    let vault = Arc::clone(&state.vault);
    let release = run_blocking(move || {
        vault.create_release(
            req.release_id,
            req.description,
            req.lock_ids,
            &principal.actor,
        )
    })
    .await?;
    Ok((StatusCode::CREATED, Json(release)))
}

async fn sync_negotiate(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<SyncNegotiateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let resp = run_blocking(move || vault.sync_negotiate(&req)).await?;
    Ok(Json(resp))
}

async fn sync_missing_blobs(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<SyncMissingBlobsRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let missing = run_blocking(move || vault.sync_missing_blobs(&req.object_ids)).await?;
    Ok(Json(SyncMissingBlobsResponse { missing }))
}

async fn sync_push(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<SyncPushRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let principal = authenticate(&state, &headers, Role::Editor).await?;
    let vault = Arc::clone(&state.vault);
    let resp = run_blocking(move || vault.sync_apply_push(&req, &principal.actor)).await?;
    Ok(Json(resp))
}

async fn get_blob(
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

async fn put_blob(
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

async fn create_token(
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

async fn authenticate(
    state: &ServerState,
    headers: &HeaderMap,
    required: Role,
) -> Result<AuthPrincipal, ApiError> {
    let raw_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ApiError(VaultError::Unauthorized(
                "missing Authorization header".into(),
            ))
        })?;
    let token = raw_header
        .strip_prefix("Bearer ")
        .ok_or_else(|| ApiError(VaultError::Unauthorized("expected Bearer token".into())))?
        .to_string();

    let vault = Arc::clone(&state.vault);
    let principal = run_blocking(move || vault.authenticate_token(&token)).await?;
    if !principal.role.has_at_least(required) {
        return Err(ApiError(VaultError::Forbidden(format!(
            "role '{}' lacks required '{}'",
            principal.role.as_str(),
            required.as_str()
        ))));
    }
    Ok(principal)
}

async fn run_blocking<F, T>(f: F) -> Result<T, ApiError>
where
    F: FnOnce() -> med_vault_types::VaultResult<T> + Send + 'static,
    T: Send + 'static,
{
    let joined = tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError(VaultError::Transport(format!("worker join error: {e}"))))?;
    joined.map_err(ApiError)
}
