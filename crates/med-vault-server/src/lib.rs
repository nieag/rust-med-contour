//! Self-hosted single-binary HTTP server for `med-vault` provenance, lockdown, sync, and Hub UI.
//!
//! Layer 5: depends on `med-vault`, `med-vault-types`, and `med-cas`.

mod auth;
mod rooms;
mod routes;
mod static_hub;
mod ws_proto;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use med_vault::Vault;
use med_vault_types::VaultError;
use thiserror::Error;
use tokio::net::TcpListener;
use tower_http::cors::CorsLayer;

pub use rooms::RoomHub;
pub use ws_proto::{WsFrame, compute_accept_key, read_frame, write_frame};

const MAX_BODY_BYTES: usize = 128 * 1024 * 1024;

/// Shared server state wrapping an open `Vault`, live WebSocket rooms, and optional static Hub UI root.
#[derive(Debug, Clone)]
pub struct ServerState {
    pub vault: Arc<Vault>,
    pub rooms: Arc<RoomHub>,
    pub hub_dir: Option<PathBuf>,
}

impl ServerState {
    pub fn new(vault: Arc<Vault>) -> Self {
        Self {
            vault,
            rooms: Arc::new(RoomHub::new()),
            hub_dir: None,
        }
    }

    pub fn with_hub_dir(mut self, hub_dir: Option<PathBuf>) -> Self {
        self.hub_dir = hub_dir;
        self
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

pub(crate) fn binary_attachment(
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

/// Constructs the Axum router with RBAC enforcement, immutable CAS headers, and optional Hub UI on `/`.
pub fn build_router(state: ServerState) -> Router {
    Router::new()
        .route("/healthz", get(routes::hub::healthz))
        .route("/v1/status", get(routes::hub::get_status))
        .route("/v1/hub", get(routes::hub::get_hub_catalog))
        .route("/v1/cases", get(routes::cases::list_cases))
        .route(
            "/v1/cases/{case_id}/branches",
            get(routes::cases::list_case_branches),
        )
        .route(
            "/v1/cases/{case_id}/commits",
            get(routes::cases::list_case_commits),
        )
        .route(
            "/v1/cases/{case_id}/commits/upload",
            post(routes::cases::upload_case_commit),
        )
        .route(
            "/v1/cases/{case_id}/phantom",
            post(routes::cases::create_phantom_case),
        )
        .route(
            "/v1/commits/{commit_id}",
            get(routes::cases::get_commit_detail),
        )
        .route(
            "/v1/commits/{commit_id}/nifti",
            get(routes::cases::get_commit_nifti),
        )
        .route(
            "/v1/commits/{commit_id}/rtstruct",
            get(routes::cases::get_commit_rtstruct),
        )
        .route(
            "/v1/locks",
            get(routes::locks::list_locks).post(routes::locks::create_lock),
        )
        .route("/v1/locks/{lock_id}", get(routes::locks::get_lock))
        .route(
            "/v1/locks/{lock_id}/image.nii.gz",
            get(routes::locks::get_lock_image),
        )
        .route(
            "/v1/locks/{lock_id}/labels.nii.gz",
            get(routes::locks::get_lock_labels),
        )
        .route(
            "/v1/releases",
            get(routes::locks::list_releases).post(routes::locks::create_release),
        )
        .route("/v1/releases/{release_id}", get(routes::locks::get_release))
        .route("/v1/sync/negotiate", post(routes::sync::sync_negotiate))
        .route(
            "/v1/sync/missing-blobs",
            post(routes::sync::sync_missing_blobs),
        )
        .route("/v1/sync/push", post(routes::sync::sync_push))
        .route(
            "/v1/blobs/{object_id}",
            get(routes::sync::get_blob).put(routes::sync::put_blob),
        )
        .route("/v1/admin/tokens", post(routes::sync::create_token))
        .route("/v1/ws", get(routes::ws::ws_upgrade))
        .fallback(static_hub::serve_hub_fallback)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

/// Serves the vault HTTP API and optional static Hub UI on `listener` until shutdown completes.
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
