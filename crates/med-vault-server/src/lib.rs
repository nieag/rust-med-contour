//! Self-hosted single-binary HTTP server for `med-vault` provenance, lockdown, and sync.
//!
//! Layer 5: depends on `med-vault`, `med-vault-types`, and `med-cas`.

mod rooms;
mod ws_proto;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hyper_util::rt::TokioIo;
use med_core::ImageVolume;
use med_io::{read_nifti_bytes, read_rtstruct_bytes, write_nifti_gz_bytes, write_rtstruct_bytes};
use med_roi::RoiSet;
use med_vault::{
    AuthPrincipal, CommitInput, Vault, load_volume, load_voxel_mask, map_cas_err, to_cas_hash,
};
use med_vault_types::{
    CaseId, ClientWsMessage, CommitId, CreateLockRequest, CreateReleaseRequest, CreateTokenRequest,
    CreateTokenResponse, HubCaseEntry, HubCatalogResponse, HubRoomSnapshot, LockId, ObjectId,
    PeerPresence, ProvenanceEdgeKind, ReleaseId, Role, ServerWsMessage, SyncMissingBlobsRequest,
    SyncMissingBlobsResponse, SyncNegotiateRequest, SyncPushRequest, SyncPushStatus,
    UploadCommitRequest, VaultError,
};
use serde_json::json;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tower_http::cors::CorsLayer;

pub use rooms::RoomHub;
pub use ws_proto::{WsFrame, compute_accept_key, read_frame, write_frame};

const MAX_BODY_BYTES: usize = 128 * 1024 * 1024;

/// Shared server state wrapping an open `Vault` and live WebSocket collaboration rooms.
#[derive(Debug, Clone)]
pub struct ServerState {
    pub vault: Arc<Vault>,
    pub rooms: Arc<RoomHub>,
}

impl ServerState {
    pub fn new(vault: Arc<Vault>) -> Self {
        Self {
            vault,
            rooms: Arc::new(RoomHub::new()),
        }
    }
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
        .route("/v1/hub", get(get_hub_catalog))
        .route("/v1/cases", get(list_cases))
        .route("/v1/cases/{case_id}/branches", get(list_case_branches))
        .route("/v1/cases/{case_id}/commits", get(list_case_commits))
        .route(
            "/v1/cases/{case_id}/commits/upload",
            post(upload_case_commit),
        )
        .route("/v1/commits/{commit_id}", get(get_commit_detail))
        .route("/v1/commits/{commit_id}/nifti", get(get_commit_nifti))
        .route("/v1/commits/{commit_id}/rtstruct", get(get_commit_rtstruct))
        .route("/v1/locks", get(list_locks).post(create_lock))
        .route("/v1/locks/{lock_id}", get(get_lock))
        .route("/v1/locks/{lock_id}/image.nii.gz", get(get_lock_image))
        .route("/v1/locks/{lock_id}/labels.nii.gz", get(get_lock_labels))
        .route("/v1/releases", get(list_releases).post(create_release))
        .route("/v1/releases/{release_id}", get(get_release))
        .route("/v1/sync/negotiate", post(sync_negotiate))
        .route("/v1/sync/missing-blobs", post(sync_missing_blobs))
        .route("/v1/sync/push", post(sync_push))
        .route("/v1/blobs/{object_id}", get(get_blob).put(put_blob))
        .route("/v1/admin/tokens", post(create_token))
        .route("/v1/ws", get(ws_upgrade))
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

async fn get_hub_catalog(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let active_rooms = state.rooms.active_room_snapshots();
    let rooms_for_cases = active_rooms.clone();
    let vault = Arc::clone(&state.vault);
    let catalog = run_blocking(move || {
        let status = vault.status()?;
        let cases = vault.list_cases()?;
        let branches = vault.list_branches(None)?;
        let commits = vault.list_commits(None)?;
        let locks = vault.list_locks(None)?;
        let releases = vault.list_releases()?;

        let mut branches_by_case: HashMap<CaseId, Vec<_>> = HashMap::new();
        for branch in branches {
            branches_by_case
                .entry(branch.case_id.clone())
                .or_default()
                .push(branch);
        }

        let mut commits_by_case: HashMap<CaseId, Vec<_>> = HashMap::new();
        for commit in commits {
            commits_by_case
                .entry(commit.case_id.clone())
                .or_default()
                .push(commit);
        }

        let mut locks_by_case: HashMap<CaseId, Vec<_>> = HashMap::new();
        let mut case_by_lock: HashMap<LockId, CaseId> = HashMap::new();
        for lock in &locks {
            case_by_lock.insert(lock.lock_id.clone(), lock.case_id.clone());
            locks_by_case
                .entry(lock.case_id.clone())
                .or_default()
                .push(lock.clone());
        }

        let mut releases_by_case: HashMap<CaseId, BTreeSet<String>> = HashMap::new();
        for release in &releases {
            for lock_id in &release.lock_ids {
                if let Some(cid) = case_by_lock.get(lock_id) {
                    releases_by_case
                        .entry(cid.clone())
                        .or_default()
                        .insert(release.release_id.as_str().to_string());
                }
            }
        }

        let room_map: HashMap<CaseId, HubRoomSnapshot> = rooms_for_cases
            .into_iter()
            .map(|r| (r.case_id.clone(), r))
            .collect();

        let mut hub_cases: Vec<HubCaseEntry> = Vec::with_capacity(cases.len());
        for case in cases {
            let cid = &case.case_id;
            let case_branches = branches_by_case.remove(cid).unwrap_or_default();
            let case_commits = commits_by_case.remove(cid).unwrap_or_default();
            let case_locks = locks_by_case.remove(cid).unwrap_or_default();
            let release_set = releases_by_case.remove(cid).unwrap_or_default();
            let release_ids = release_set
                .into_iter()
                .map(ReleaseId::new)
                .collect::<Result<Vec<_>, _>>()?;

            let commit_count = case_commits.len();
            let latest_commit = case_commits.into_iter().max_by(|a, b| {
                (a.created_at, a.commit_id.as_str()).cmp(&(b.created_at, b.commit_id.as_str()))
            });

            let lock_count = case_locks.len();
            let latest_lock_id = case_locks
                .iter()
                .max_by(|a, b| {
                    (a.locked_at, a.lock_id.as_str()).cmp(&(b.locked_at, b.lock_id.as_str()))
                })
                .map(|l| l.lock_id.clone());

            let max_branch_ts = case_branches
                .iter()
                .map(|b| b.updated_at)
                .max()
                .unwrap_or(case.created_at);
            let max_commit_ts = latest_commit
                .as_ref()
                .map(|c| c.created_at)
                .unwrap_or(case.created_at);
            let max_lock_ts = case_locks
                .iter()
                .map(|l| l.locked_at)
                .max()
                .unwrap_or(case.created_at);
            let updated_at = case
                .created_at
                .max(max_branch_ts)
                .max(max_commit_ts)
                .max(max_lock_ts);

            let (active_peers, pending_commands) = room_map
                .get(cid)
                .map(|r| (r.peer_actors.clone(), r.pending_commands))
                .unwrap_or_default();

            hub_cases.push(HubCaseEntry {
                case,
                branches: case_branches,
                commit_count,
                latest_commit,
                lock_count,
                latest_lock_id,
                release_ids,
                active_peers,
                pending_commands,
                updated_at,
            });
        }

        hub_cases.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.case.case_id.as_str().cmp(b.case.case_id.as_str()))
        });

        Ok::<_, VaultError>(HubCatalogResponse {
            status,
            cases: hub_cases,
            locks,
            releases,
            active_rooms,
        })
    })
    .await?;
    Ok(Json(catalog))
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

async fn list_case_branches(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let cid = CaseId::new(case_id)?;
    let vault = Arc::clone(&state.vault);
    let branches = run_blocking(move || vault.list_branches(Some(&cid))).await?;
    Ok(Json(branches))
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

async fn upload_case_commit(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Json(req): Json<UploadCommitRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let principal = authenticate(&state, &headers, Role::Editor).await?;
    let cid = CaseId::new(case_id)?;
    let branch_for_notify = req.branch.clone();
    let vault = Arc::clone(&state.vault);
    let commit = run_blocking(move || {
        let volume = if let Some(ref b64) = req.nifti_gz_b64 {
            let bytes = STANDARD
                .decode(b64)
                .map_err(|e| VaultError::InvalidInput(format!("invalid nifti base64: {e}")))?;
            read_nifti_bytes(&bytes)?
        } else if let Some(ref prev_cid) = req.reuse_volume_from_commit {
            vault.checkout_commit(prev_cid)?.volume
        } else {
            return Err(VaultError::InvalidInput(
                "upload requires either nifti_gz_b64 or reuse_volume_from_commit".into(),
            ));
        };

        let mut rois = if let Some(ref b64) = req.rtstruct_b64
            && !b64.is_empty()
        {
            let bytes = STANDARD
                .decode(b64)
                .map_err(|e| VaultError::InvalidInput(format!("invalid rtstruct base64: {e}")))?;
            read_rtstruct_bytes(&bytes, &volume.geometry)?
        } else {
            RoiSet::new()
        };

        if vault.get_case(&cid)?.is_none() {
            let modality = req
                .modality
                .clone()
                .unwrap_or_else(|| volume.modality.clone());
            let description = req
                .description
                .clone()
                .unwrap_or_else(|| volume.series_description.clone());
            vault.create_case(cid.clone(), None, modality, description)?;
        }

        let initial_provenance = if req.parents.is_empty() {
            vec![(
                ProvenanceEdgeKind::ImportedFrom,
                format!("editor:{}", principal.actor),
                serde_json::json!({ "source": "web_upload" }),
            )]
        } else {
            vec![]
        };

        vault.commit_state(CommitInput {
            case_id: &cid,
            branch: &req.branch,
            expected_branch_head: req.expected_branch_head,
            parents: req.parents,
            volume: &volume,
            rois: &mut rois,
            edit_commands: &req.edit_commands,
            author: &principal.actor,
            message: &req.message,
            initial_provenance,
        })
    })
    .await?;
    state.rooms.notify_branch_updated(
        &commit.case_id,
        &branch_for_notify,
        &commit.commit_id,
        &commit.author,
    );
    Ok((StatusCode::CREATED, Json(commit)))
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

async fn get_commit_nifti(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(commit_id): Path<String>,
) -> Result<Response, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let cid = CommitId::parse(commit_id)?;
    let vault = Arc::clone(&state.vault);
    let bytes = run_blocking(move || {
        let checked = vault.checkout_commit(&cid)?;
        Ok(write_nifti_gz_bytes(&checked.volume)?)
    })
    .await?;
    Ok(binary_attachment(
        bytes,
        "application/gzip",
        "attachment; filename=\"image.nii.gz\"",
    ))
}

async fn get_commit_rtstruct(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(commit_id): Path<String>,
) -> Result<Response, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let cid = CommitId::parse(commit_id)?;
    let vault = Arc::clone(&state.vault);
    let bytes = run_blocking(move || {
        let mut checked = vault.checkout_commit(&cid)?;
        Ok(write_rtstruct_bytes(&checked.volume, &mut checked.rois)?)
    })
    .await?;
    Ok(binary_attachment(
        bytes,
        "application/dicom",
        "attachment; filename=\"structures.rtstruct.dcm\"",
    ))
}

async fn get_lock_image(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(lock_id): Path<String>,
) -> Result<Response, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let lid = LockId::new(lock_id)?;
    let vault = Arc::clone(&state.vault);
    let bytes = run_blocking(move || {
        let lock = vault.verify_lock(&lid)?;
        let commit = vault
            .get_commit(&lock.commit_id)?
            .ok_or_else(|| VaultError::NotFound(format!("commit '{}'", lock.commit_id)))?;
        let volume = load_volume(vault.cas(), &commit.volume_id)?;
        Ok(write_nifti_gz_bytes(&volume)?)
    })
    .await?;
    Ok(binary_attachment(
        bytes,
        "application/gzip",
        "attachment; filename=\"image.nii.gz\"",
    ))
}

async fn get_lock_labels(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(lock_id): Path<String>,
) -> Result<Response, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let lid = LockId::new(lock_id)?;
    let vault = Arc::clone(&state.vault);
    let bytes = run_blocking(move || {
        let lock = vault.verify_lock(&lid)?;
        let commit = vault
            .get_commit(&lock.commit_id)?
            .ok_or_else(|| VaultError::NotFound(format!("commit '{}'", lock.commit_id)))?;
        let volume = load_volume(vault.cas(), &commit.volume_id)?;
        let [nx, ny, nz] = volume.geometry.dims;
        let mut label_voxels = vec![0.0f32; volume.geometry.voxel_count()];
        let mut sorted_pins = lock.pinned_rois.clone();
        sorted_pins.sort_by_key(|p| p.roi_id);

        for (idx, pin) in sorted_pins.iter().enumerate() {
            let label_val = (idx + 1) as f32;
            let mask = load_voxel_mask(vault.cas(), &pin.rasterized_mask_blob)?;
            for k in 0..nz {
                for j in 0..ny {
                    for i in 0..nx {
                        if mask.get(i, j, k) {
                            let lin = volume.geometry.linear_index(i, j, k);
                            label_voxels[lin] = label_val;
                        }
                    }
                }
            }
        }
        let labels_vol =
            ImageVolume::new(volume.geometry, label_voxels, "SEG", "Combined ROI Labels")?;
        Ok(write_nifti_gz_bytes(&labels_vol)?)
    })
    .await?;
    Ok(binary_attachment(
        bytes,
        "application/gzip",
        "attachment; filename=\"labels.nii.gz\"",
    ))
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
    state.rooms.notify_version_locked(
        &lock.case_id,
        &lock.lock_id,
        &lock.commit_id,
        &lock.locked_by,
    );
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
    state.rooms.notify_release_created(
        &release.release_id,
        &release.created_by,
        release.lock_ids.len(),
    );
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

fn binary_attachment(
    bytes: Vec<u8>,
    content_type: &'static str,
    disposition: &'static str,
) -> Response {
    let mut resp = bytes.into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static(disposition),
    );
    resp
}

async fn ws_upgrade(State(state): State<ServerState>, req: Request) -> Result<Response, ApiError> {
    let is_ws = req
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let Some(ws_key) = req
        .headers()
        .get("sec-websocket-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
    else {
        return Err(ApiError(VaultError::InvalidInput(
            "missing Sec-WebSocket-Key header".into(),
        )));
    };
    if !is_ws {
        return Err(ApiError(VaultError::InvalidInput(
            "expected Upgrade: websocket".into(),
        )));
    }
    let accept = compute_accept_key(&ws_key);
    let on_upgrade = hyper::upgrade::on(req);
    tokio::spawn(async move {
        if let Ok(upgraded) = on_upgrade.await {
            handle_ws_connection(TokioIo::new(upgraded), state).await;
        }
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header("sec-websocket-accept", accept)
        .body(Body::empty())
        .map_err(|e| ApiError(VaultError::Transport(e.to_string())))
}

async fn handle_ws_connection<S>(stream: S, state: ServerState)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(stream);

    let principal = loop {
        match read_frame(&mut reader).await {
            Ok(Some(WsFrame::Ping(data))) => {
                if write_frame(&mut writer, &WsFrame::Pong(data), false)
                    .await
                    .is_err()
                {
                    return;
                }
            }
            Ok(Some(WsFrame::Text(txt))) => match serde_json::from_str::<ClientWsMessage>(&txt) {
                Ok(ClientWsMessage::Auth { token }) => {
                    let vault = Arc::clone(&state.vault);
                    match run_blocking(move || vault.authenticate_token(&token)).await {
                        Ok(p) => break p,
                        Err(err) => {
                            let _ = send_ws_json(
                                &mut writer,
                                &ServerWsMessage::Error {
                                    message: err.0.to_string(),
                                },
                            )
                            .await;
                            let _ = write_frame(&mut writer, &WsFrame::Close, false).await;
                            return;
                        }
                    }
                }
                _ => {
                    let _ = send_ws_json(
                        &mut writer,
                        &ServerWsMessage::Error {
                            message: "first WebSocket message must be auth".into(),
                        },
                    )
                    .await;
                    let _ = write_frame(&mut writer, &WsFrame::Close, false).await;
                    return;
                }
            },
            _ => return,
        }
    };

    let (client_id, color) = state.rooms.next_identity();
    let auth_msg = ServerWsMessage::AuthOk {
        client_id: client_id.clone(),
        actor: principal.actor.clone(),
        role: principal.role,
        color: color.clone(),
    };
    if send_ws_json(&mut writer, &auth_msg).await.is_err() {
        return;
    }

    let mut current_room: Option<(CaseId, broadcast::Receiver<ServerWsMessage>)> = None;

    loop {
        tokio::select! {
            room_res = recv_room(&mut current_room) => {
                match room_res {
                    Ok(msg) => {
                        if send_ws_json(&mut writer, &msg).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => {
                        current_room = None;
                    }
                }
            }
            frame_res = read_frame(&mut reader) => {
                match frame_res {
                    Ok(Some(WsFrame::Close)) | Ok(None) | Err(_) => break,
                    Ok(Some(WsFrame::Ping(data))) => {
                        if write_frame(&mut writer, &WsFrame::Pong(data), false).await.is_err() {
                            break;
                        }
                    }
                    Ok(Some(WsFrame::Pong(_))) | Ok(Some(WsFrame::Binary(_))) => {}
                    Ok(Some(WsFrame::Text(txt))) => {
                        let parsed = match serde_json::from_str::<ClientWsMessage>(&txt) {
                            Ok(m) => m,
                            Err(err) => {
                                let _ = send_ws_json(
                                    &mut writer,
                                    &ServerWsMessage::Error {
                                        message: format!("invalid message: {err}"),
                                    },
                                ).await;
                                continue;
                            }
                        };
                        match parsed {
                            ClientWsMessage::Auth { .. } => {}
                            ClientWsMessage::Ping => {
                                if send_ws_json(&mut writer, &ServerWsMessage::Pong).await.is_err() {
                                    break;
                                }
                            }
                            ClientWsMessage::LeaveRoom => {
                                if let Some((ref old_cid, _)) = current_room {
                                    state.rooms.leave_room(old_cid, &client_id);
                                }
                                current_room = None;
                            }
                            ClientWsMessage::JoinRoom { case_id, base_commit_id } => {
                                if let Some((ref old_cid, _)) = current_room {
                                    state.rooms.leave_room(old_cid, &client_id);
                                }
                                let peer = PeerPresence {
                                    client_id: client_id.clone(),
                                    actor: principal.actor.clone(),
                                    color: color.clone(),
                                    active_roi_id: None,
                                    cursor: None,
                                    spatial: None,
                                };
                                let (snapshot, rx) =
                                    state.rooms.join_room(&case_id, base_commit_id, peer);
                                current_room = Some((case_id, rx));
                                if send_ws_json(&mut writer, &snapshot).await.is_err() {
                                    break;
                                }
                            }
                            ClientWsMessage::ApplyCommand { command } => {
                                if !principal.role.has_at_least(Role::Editor) {
                                    let _ = send_ws_json(
                                        &mut writer,
                                        &ServerWsMessage::Error {
                                            message: "forbidden: editor role required".into(),
                                        },
                                    ).await;
                                    continue;
                                }
                                if let Some((ref cid, _)) = current_room {
                                    state.rooms.apply_command(
                                        cid,
                                        &client_id,
                                        &principal.actor,
                                        command,
                                    );
                                } else {
                                    let _ = send_ws_json(
                                        &mut writer,
                                        &ServerWsMessage::Error {
                                            message: "must join a room before applying commands".into(),
                                        },
                                    ).await;
                                }
                            }
                            ClientWsMessage::Presence {
                                active_roi_id,
                                cursor,
                                spatial,
                            } => {
                                if let Some((ref cid, _)) = current_room {
                                    state.rooms.update_presence(
                                        cid,
                                        &client_id,
                                        active_roi_id,
                                        cursor,
                                        spatial,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some((ref cid, _)) = current_room {
        state.rooms.leave_room(cid, &client_id);
    }
}

async fn recv_room(
    room: &mut Option<(CaseId, broadcast::Receiver<ServerWsMessage>)>,
) -> Result<ServerWsMessage, broadcast::error::RecvError> {
    match room {
        Some((_, rx)) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn send_ws_json<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &ServerWsMessage,
) -> std::io::Result<()> {
    let text = serde_json::to_string(msg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_frame(writer, &WsFrame::Text(text), false).await
}
