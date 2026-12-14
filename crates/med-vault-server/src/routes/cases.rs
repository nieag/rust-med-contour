use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use med_io::{
    PhantomKind, generate_phantom, read_nifti_bytes, read_rtstruct_bytes, write_nifti_gz_bytes,
    write_rtstruct_bytes,
};
use med_roi::RoiSet;
use med_vault::CommitInput;
use med_vault_types::{
    CaseId, CommitId, CreatePhantomCaseRequest, PhantomPreset, ProvenanceEdgeKind, Role,
    UploadCommitRequest, VaultError,
};

use crate::auth::{ApiError, authenticate, run_blocking};
use crate::{ServerState, binary_attachment};

pub async fn list_cases(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let cases = run_blocking(move || vault.list_cases()).await?;
    Ok(Json(cases))
}

pub async fn list_case_branches(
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

pub async fn list_case_commits(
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

pub async fn upload_case_commit(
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

fn map_phantom_preset(preset: PhantomPreset) -> PhantomKind {
    match preset {
        PhantomPreset::Pelvis => PhantomKind::Pelvis,
        PhantomPreset::Thorax => PhantomKind::Thorax,
        PhantomPreset::Calibration => PhantomKind::Calibration,
    }
}

pub async fn create_phantom_case(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Json(req): Json<CreatePhantomCaseRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let principal = authenticate(&state, &headers, Role::Editor).await?;
    let cid = CaseId::new(case_id)?;
    let branch_for_notify = req.branch.clone();
    let kind = map_phantom_preset(req.kind);
    let vault = Arc::clone(&state.vault);
    let commit = run_blocking(move || {
        let (volume, mut rois) = generate_phantom(kind)?;
        if vault.get_case(&cid)?.is_none() {
            let description = req
                .description
                .clone()
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| volume.series_description.clone());
            vault.create_case(cid.clone(), None, volume.modality.clone(), description)?;
        }
        let message = req
            .message
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("Generated {} phantom", kind.label()));
        let expected_branch_head = vault
            .list_branches(Some(&cid))?
            .into_iter()
            .find(|b| b.name == req.branch)
            .map(|b| b.head_commit_id);
        let parents = expected_branch_head.iter().cloned().collect();
        let initial_provenance = vec![(
            ProvenanceEdgeKind::ImportedFrom,
            format!("phantom:{}", kind.label()),
            serde_json::json!({ "source": "server_phantom", "kind": kind.label() }),
        )];
        let edit_commands = vec![serde_json::json!({
            "type": "load_phantom",
            "kind": kind.label(),
        })];
        vault.commit_state(CommitInput {
            case_id: &cid,
            branch: &req.branch,
            expected_branch_head,
            parents,
            volume: &volume,
            rois: &mut rois,
            edit_commands: &edit_commands,
            author: &principal.actor,
            message: &message,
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

pub async fn get_commit_detail(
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

pub async fn get_commit_nifti(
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

pub async fn get_commit_rtstruct(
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
