use std::sync::Arc;

use axum::Json;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use med_vault::AuthPrincipal;
use med_vault_types::{Role, VaultError};
use serde_json::json;

use crate::ServerState;

#[derive(Debug)]
pub struct ApiError(pub VaultError);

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

pub fn parse_bearer(headers: &HeaderMap) -> Result<String, ApiError> {
    let raw_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ApiError(VaultError::Unauthorized(
                "missing Authorization header".into(),
            ))
        })?;
    raw_header
        .strip_prefix("Bearer ")
        .map(str::to_string)
        .ok_or_else(|| ApiError(VaultError::Unauthorized("expected Bearer token".into())))
}

pub async fn authenticate(
    state: &ServerState,
    headers: &HeaderMap,
    required: Role,
) -> Result<AuthPrincipal, ApiError> {
    let token = parse_bearer(headers)?;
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

pub async fn run_blocking<F, T>(f: F) -> Result<T, ApiError>
where
    F: FnOnce() -> med_vault_types::VaultResult<T> + Send + 'static,
    T: Send + 'static,
{
    let joined = tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ApiError(VaultError::Transport(format!("worker join error: {e}"))))?;
    joined.map_err(ApiError)
}
