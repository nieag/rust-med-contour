use std::collections::{BTreeMap, HashSet};

use med_cas::CasStore;
use med_roi::RoiSet;
use med_vault_types::{
    ActorId, BranchName, BranchRef, CaseId, CommitDetailResponse, CommitHashInput, CommitId,
    CommitRecord, ObjectId, ProvenanceEdge, ProvenanceEdgeKind, RoiSetSnapshot, RoiSnapshotEntry,
    VaultError, VaultResult, compute_commit_id,
};

use crate::codec::{
    load_edit_log, load_json, load_roi_set, load_volume, store_edit_log, store_json, store_roi_set,
    store_volume,
};

use super::{CheckedOutCommit, CommitInput, MergeOutcome, TOOL_VERSION, Vault, unix_now_secs};

impl Vault {
    /// Stores volume + ROIs in CAS, computes Merkle `CommitId`, and advances `branch` via CAS.
    pub fn commit_state(&self, input: CommitInput<'_>) -> VaultResult<CommitRecord> {
        if self.db.get_case(input.case_id)?.is_none() {
            return Err(VaultError::NotFound(format!("case '{}'", input.case_id)));
        }
        let now = unix_now_secs();
        let volume_id = store_volume(&self.cas, input.volume)?;
        let (roi_set_id, rois) = store_roi_set(&self.cas, input.rois, &input.volume.geometry)?;
        let edit_log_id = if input.edit_commands.is_empty() {
            None
        } else {
            Some(store_edit_log(&self.cas, input.edit_commands)?)
        };

        let mut parents = Vec::new();
        for p in input.parents {
            if !parents.contains(&p) {
                parents.push(p);
            }
        }

        let commit_id = compute_commit_id(&CommitHashInput {
            case_id: input.case_id,
            parents: &parents,
            volume_id: &volume_id,
            roi_set_id: &roi_set_id,
            edit_log_id: edit_log_id.as_ref(),
            author: input.author,
            message: input.message,
            tool_version: TOOL_VERSION,
            created_at: now,
        });

        let commit = CommitRecord {
            commit_id: commit_id.clone(),
            case_id: input.case_id.clone(),
            parents: parents.clone(),
            volume_id,
            roi_set_id,
            edit_log_id,
            author: input.author.clone(),
            message: input.message.to_string(),
            tool_version: TOOL_VERSION.to_string(),
            created_at: now,
            rois,
        };

        let mut edges = Vec::new();
        for p in &parents {
            edges.push(ProvenanceEdge {
                edge_id: 0,
                src_id: p.to_string(),
                dst_id: commit_id.to_string(),
                edge_kind: ProvenanceEdgeKind::EditedFrom,
                metadata: serde_json::json!({ "branch": input.branch }),
                created_at: now,
            });
        }
        for (kind, src, meta) in input.initial_provenance {
            edges.push(ProvenanceEdge {
                edge_id: 0,
                src_id: src,
                dst_id: commit_id.to_string(),
                edge_kind: kind,
                metadata: meta,
                created_at: now,
            });
        }

        self.db.insert_commit_and_advance_branch(
            &commit,
            input.branch,
            input.expected_branch_head.as_ref(),
            &edges,
            input.author,
        )?;
        Ok(commit)
    }

    pub fn checkout_commit(&self, commit_id: &CommitId) -> VaultResult<CheckedOutCommit> {
        let commit = self
            .db
            .get_commit(commit_id)?
            .ok_or_else(|| VaultError::NotFound(format!("commit '{commit_id}'")))?;
        let volume = load_volume(&self.cas, &commit.volume_id)?;
        let rois = load_roi_set(&self.cas, &commit.roi_set_id)?;
        let edit_commands = match commit.edit_log_id {
            Some(ref eid) => load_edit_log(&self.cas, eid)?,
            None => Vec::new(),
        };
        Ok(CheckedOutCommit {
            commit,
            volume,
            rois,
            edit_commands,
        })
    }

    pub fn get_commit(&self, commit_id: &CommitId) -> VaultResult<Option<CommitRecord>> {
        self.db.get_commit(commit_id)
    }

    pub fn list_commits(&self, case_id: Option<&CaseId>) -> VaultResult<Vec<CommitRecord>> {
        self.db.list_commits(case_id)
    }

    pub fn get_branch(
        &self,
        case_id: &CaseId,
        branch: &BranchName,
    ) -> VaultResult<Option<BranchRef>> {
        self.db.get_branch(case_id, branch)
    }

    pub fn list_branches(&self, case_id: Option<&CaseId>) -> VaultResult<Vec<BranchRef>> {
        self.db.list_branches(case_id)
    }

    /// Returns `true` when `ancestor` is reachable from `descendant` in the commit DAG.
    pub fn is_ancestor(&self, ancestor: &CommitId, descendant: &CommitId) -> VaultResult<bool> {
        let ancestors = self.db.ancestors_of(descendant)?;
        Ok(ancestors.contains(ancestor))
    }

    pub fn commit_detail(&self, commit_id: &CommitId) -> VaultResult<CommitDetailResponse> {
        let commit = self
            .db
            .get_commit(commit_id)?
            .ok_or_else(|| VaultError::NotFound(format!("commit '{commit_id}'")))?;
        let locks = self.db.locks_for_commit(commit_id)?;
        let provenance = self.db.list_provenance_for(commit_id.as_str())?;
        Ok(CommitDetailResponse {
            commit,
            locks,
            provenance,
        })
    }

    /// Merges two diverged branch heads when they modified disjoint `RoiId`s, or creates a conflict branch.
    pub fn merge_commits(
        &self,
        case_id: &CaseId,
        branch: &BranchName,
        local_commit_id: &CommitId,
        remote_commit_id: &CommitId,
        actor: &ActorId,
    ) -> VaultResult<MergeOutcome> {
        if local_commit_id == remote_commit_id {
            return Ok(MergeOutcome::CleanMerge {
                merge_commit_id: local_commit_id.clone(),
                branch: branch.clone(),
            });
        }
        let remote_ancestors: HashSet<CommitId> = self
            .db
            .ancestors_of(remote_commit_id)?
            .into_iter()
            .collect();
        if remote_ancestors.contains(local_commit_id) {
            let now = unix_now_secs();
            self.db.upsert_branch_direct(&BranchRef {
                case_id: case_id.clone(),
                name: branch.clone(),
                head_commit_id: remote_commit_id.clone(),
                updated_at: now,
            })?;
            return Ok(MergeOutcome::CleanMerge {
                merge_commit_id: remote_commit_id.clone(),
                branch: branch.clone(),
            });
        }
        let local_ancestors = self.db.ancestors_of(local_commit_id)?;
        if local_ancestors.contains(remote_commit_id) {
            return Ok(MergeOutcome::CleanMerge {
                merge_commit_id: local_commit_id.clone(),
                branch: branch.clone(),
            });
        }

        let lca = local_ancestors
            .into_iter()
            .find(|cid| remote_ancestors.contains(cid));

        let local_commit = self
            .db
            .get_commit(local_commit_id)?
            .ok_or_else(|| VaultError::NotFound(format!("commit '{local_commit_id}'")))?;
        let remote_commit = self
            .db
            .get_commit(remote_commit_id)?
            .ok_or_else(|| VaultError::NotFound(format!("commit '{remote_commit_id}'")))?;

        if let Some(lca_id) = lca
            && local_commit.volume_id == remote_commit.volume_id
        {
            let lca_commit = self
                .db
                .get_commit(&lca_id)?
                .ok_or_else(|| VaultError::NotFound(format!("commit '{lca_id}'")))?;
            if let Some(merged_rois) = try_three_way_roi_merge(
                &self.cas,
                &lca_commit.roi_set_id,
                &local_commit.roi_set_id,
                &remote_commit.roi_set_id,
            )? {
                let mut rois = merged_rois;
                let vol = load_volume(&self.cas, &remote_commit.volume_id)?;
                let current_head = self
                    .db
                    .get_branch(case_id, branch)?
                    .map(|b| b.head_commit_id);
                let merge_commit = self.commit_state(CommitInput {
                    case_id,
                    branch,
                    expected_branch_head: current_head,
                    parents: vec![remote_commit_id.clone(), local_commit_id.clone()],
                    volume: &vol,
                    rois: &mut rois,
                    edit_commands: &[],
                    author: actor,
                    message: "auto-merge disjoint ROI edits",
                    initial_provenance: vec![(
                        ProvenanceEdgeKind::MergedFrom,
                        local_commit_id.to_string(),
                        serde_json::json!({ "base": lca_id, "remote": remote_commit_id }),
                    )],
                })?;
                return Ok(MergeOutcome::CleanMerge {
                    merge_commit_id: merge_commit.commit_id,
                    branch: branch.clone(),
                });
            }
        }

        let now = unix_now_secs();
        let conflict_branch = BranchName::new(format!(
            "conflict/{}/{}",
            actor.as_str(),
            &local_commit_id.as_str()[..12]
        ))?;
        self.db.upsert_branch_direct(&BranchRef {
            case_id: case_id.clone(),
            name: conflict_branch.clone(),
            head_commit_id: local_commit_id.clone(),
            updated_at: now,
        })?;
        self.db.upsert_branch_direct(&BranchRef {
            case_id: case_id.clone(),
            name: branch.clone(),
            head_commit_id: remote_commit_id.clone(),
            updated_at: now,
        })?;
        Ok(MergeOutcome::ConflictBranch {
            conflict_branch,
            local_commit_id: local_commit_id.clone(),
            remote_commit_id: remote_commit_id.clone(),
        })
    }
}

fn try_three_way_roi_merge(
    cas: &CasStore,
    base_snapshot_id: &ObjectId,
    local_snapshot_id: &ObjectId,
    remote_snapshot_id: &ObjectId,
) -> VaultResult<Option<RoiSet>> {
    let base: RoiSetSnapshot = load_json(
        cas,
        med_vault_types::BlobKind::RoiSetSnapshot,
        base_snapshot_id,
    )?;
    let local: RoiSetSnapshot = load_json(
        cas,
        med_vault_types::BlobKind::RoiSetSnapshot,
        local_snapshot_id,
    )?;
    let remote: RoiSetSnapshot = load_json(
        cas,
        med_vault_types::BlobKind::RoiSetSnapshot,
        remote_snapshot_id,
    )?;

    let base_map: BTreeMap<u32, &RoiSnapshotEntry> =
        base.entries.iter().map(|e| (e.roi_id.0, e)).collect();
    let local_map: BTreeMap<u32, &RoiSnapshotEntry> =
        local.entries.iter().map(|e| (e.roi_id.0, e)).collect();
    let remote_map: BTreeMap<u32, &RoiSnapshotEntry> =
        remote.entries.iter().map(|e| (e.roi_id.0, e)).collect();

    let mut all_ids = HashSet::new();
    for id in base_map
        .keys()
        .chain(local_map.keys())
        .chain(remote_map.keys())
    {
        all_ids.insert(*id);
    }

    let mut merged_entries = Vec::new();
    let mut sorted_ids: Vec<u32> = all_ids.into_iter().collect();
    sorted_ids.sort();

    for id in sorted_ids {
        let b = base_map.get(&id).copied();
        let l = local_map.get(&id).copied();
        let r = remote_map.get(&id).copied();

        let local_changed = roi_entry_key(b) != roi_entry_key(l);
        let remote_changed = roi_entry_key(b) != roi_entry_key(r);

        let chosen = match (local_changed, remote_changed) {
            (false, false) => b,
            (true, false) => l,
            (false, true) => r,
            (true, true) => {
                if roi_entry_key(l) == roi_entry_key(r) {
                    l
                } else {
                    return Ok(None);
                }
            }
        };
        if let Some(entry) = chosen {
            merged_entries.push(entry.clone());
        }
    }

    let merged_snapshot = RoiSetSnapshot {
        entries: merged_entries,
        next_id: local.next_id.max(remote.next_id),
    };
    let merged_id = store_json(
        cas,
        med_vault_types::BlobKind::RoiSetSnapshot,
        &merged_snapshot,
    )?;
    let roi_set = load_roi_set(cas, &merged_id)?;
    Ok(Some(roi_set))
}

fn roi_entry_key(entry: Option<&RoiSnapshotEntry>) -> Option<(u8, String, String, bool)> {
    entry.map(|e| {
        let kind = match e.authoritative {
            med_roi::RepresentationKind::Voxel => 1,
            med_roi::RepresentationKind::Contour => 2,
            med_roi::RepresentationKind::Mesh => 3,
        };
        (
            kind,
            e.authoritative_blob.as_str().to_string(),
            e.metadata.name.clone(),
            e.metadata.visible,
        )
    })
}
