use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use med_core::ImageVolume;
use med_io::write_nifti_gz_bytes;
use med_vault::{load_volume, load_voxel_mask};
use med_vault_types::{
    CreateLockRequest, CreateReleaseRequest, LockId, ReleaseId, Role, VaultError,
};

use crate::auth::{ApiError, authenticate, run_blocking};
use crate::{ServerState, binary_attachment};

pub async fn get_lock_image(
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

pub async fn get_lock_labels(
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

pub async fn list_locks(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let locks = run_blocking(move || vault.list_locks(None)).await?;
    Ok(Json(locks))
}

pub async fn get_lock(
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

pub async fn create_lock(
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

pub async fn list_releases(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let releases = run_blocking(move || vault.list_releases()).await?;
    Ok(Json(releases))
}

pub async fn get_release(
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

pub async fn create_release(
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
