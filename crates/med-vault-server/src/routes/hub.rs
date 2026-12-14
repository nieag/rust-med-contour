use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use med_vault_types::{
    CaseId, HubCaseEntry, HubCatalogResponse, HubRoomSnapshot, LockId, ReleaseId, Role, VaultError,
};
use serde_json::json;

use crate::ServerState;
use crate::auth::{ApiError, authenticate, run_blocking};

pub async fn healthz() -> impl IntoResponse {
    Json(json!({ "status": "ok" }))
}

pub async fn get_status(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let _ = authenticate(&state, &headers, Role::Viewer).await?;
    let vault = Arc::clone(&state.vault);
    let status = run_blocking(move || vault.status()).await?;
    Ok(Json(status))
}

pub async fn get_hub_catalog(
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
