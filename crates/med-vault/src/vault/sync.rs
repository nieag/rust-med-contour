use std::collections::HashSet;

use med_vault_types::{
    ActorId, CaseId, CommitId, CommitRecord, LockId, LockRecord, ObjectId, ReleaseId,
    ReleaseRecord, SyncNegotiateRequest, SyncNegotiateResponse, SyncPushRequest, SyncPushResponse,
    SyncPushStatus, VaultError, VaultResult,
};

use crate::codec::{collect_volume_objects, map_cas_err, to_cas_hash};

use super::{Vault, obj_to_hash, unix_now_secs};

impl Vault {
    pub fn sync_negotiate(&self, req: &SyncNegotiateRequest) -> VaultResult<SyncNegotiateResponse> {
        let known_commits: HashSet<CommitId> = req.known_commits.iter().cloned().collect();
        let known_locks: HashSet<LockId> = req.known_locks.iter().cloned().collect();
        let known_releases: HashSet<ReleaseId> = req.known_releases.iter().cloned().collect();

        let cases = match &req.case_id {
            Some(cid) => self.db.get_case(cid)?.into_iter().collect(),
            None => self.db.list_cases()?,
        };
        let branches = self.db.list_branches(req.case_id.as_ref())?;
        let missing_commits: Vec<CommitRecord> = self
            .db
            .list_commits(req.case_id.as_ref())?
            .into_iter()
            .filter(|c| !known_commits.contains(&c.commit_id))
            .collect();
        let missing_locks: Vec<LockRecord> = self
            .db
            .list_locks(req.case_id.as_ref())?
            .into_iter()
            .filter(|l| !known_locks.contains(&l.lock_id))
            .collect();
        let missing_releases: Vec<ReleaseRecord> = self
            .db
            .list_releases()?
            .into_iter()
            .filter(|r| !known_releases.contains(&r.release_id))
            .collect();
        let provenance_edges = self.db.list_all_provenance_edges()?;

        Ok(SyncNegotiateResponse {
            cases,
            branches,
            missing_commits,
            missing_locks,
            missing_releases,
            provenance_edges,
        })
    }

    pub fn sync_missing_blobs(&self, ids: &[ObjectId]) -> VaultResult<Vec<ObjectId>> {
        let mut missing = Vec::new();
        for id in ids {
            let hash = to_cas_hash(id)?;
            if !self.cas.contains(&hash) {
                missing.push(id.clone());
            }
        }
        Ok(missing)
    }

    pub fn sync_apply_push(
        &self,
        req: &SyncPushRequest,
        actor: &ActorId,
    ) -> VaultResult<SyncPushResponse> {
        for commit in &req.commits {
            self.verify_commit_blobs_present(commit)?;
        }
        let outcome = self.db.apply_sync_push(req, actor, unix_now_secs())?;
        match outcome {
            Ok(()) => Ok(SyncPushResponse {
                status: SyncPushStatus::Updated,
                branch: req.branch.clone(),
                server_head: Some(req.new_head.clone()),
                accepted_commits: req.commits.len(),
            }),
            Err(actual) => Ok(SyncPushResponse {
                status: SyncPushStatus::Conflict,
                branch: req.branch.clone(),
                server_head: actual,
                accepted_commits: 0,
            }),
        }
    }

    pub fn import_pulled_metadata(
        &self,
        resp: &SyncNegotiateResponse,
        target_case: Option<&CaseId>,
    ) -> VaultResult<()> {
        for c in &resp.cases {
            self.db.upsert_case(c)?;
        }
        for commit in &resp.missing_commits {
            self.verify_commit_blobs_present(commit)?;
            self.db.insert_commit_only(commit)?;
        }
        for lock in &resp.missing_locks {
            for pin in &lock.pinned_rois {
                let auth_hash = to_cas_hash(&pin.authoritative_blob)?;
                self.cas.promote_to_worm(&auth_hash).map_err(map_cas_err)?;
                let mask_hash = to_cas_hash(&pin.rasterized_mask_blob)?;
                self.cas.promote_to_worm(&mask_hash).map_err(map_cas_err)?;
            }
            if let Some(commit) = self.db.get_commit(&lock.commit_id)? {
                for obj in collect_volume_objects(&self.cas, &commit.volume_id)? {
                    self.cas
                        .promote_to_worm(&obj_to_hash(&obj)?)
                        .map_err(map_cas_err)?;
                }
                self.cas
                    .promote_to_worm(&to_cas_hash(&commit.roi_set_id)?)
                    .map_err(map_cas_err)?;
            }
            self.db.insert_lock_if_absent(lock)?;
        }
        for rel in &resp.missing_releases {
            self.db.insert_release_if_absent(rel)?;
        }
        for branch in &resp.branches {
            if target_case.is_none_or(|cid| cid == &branch.case_id) {
                self.db.upsert_branch_direct(branch)?;
            }
        }
        Ok(())
    }

    pub fn collect_commit_objects(&self, commit: &CommitRecord) -> VaultResult<Vec<ObjectId>> {
        let mut objs = Vec::new();
        for vid in collect_volume_objects(&self.cas, &commit.volume_id)? {
            objs.push(vid);
        }
        objs.push(commit.roi_set_id.clone());
        if let Some(ref eid) = commit.edit_log_id {
            objs.push(eid.clone());
        }
        for r in &commit.rois {
            objs.push(r.authoritative_blob.clone());
        }
        Ok(objs)
    }

    pub fn collect_lock_objects(&self, lock: &LockRecord) -> VaultResult<Vec<ObjectId>> {
        let mut objs = Vec::new();
        if let Some(commit) = self.db.get_commit(&lock.commit_id)? {
            objs.extend(self.collect_commit_objects(&commit)?);
        }
        for p in &lock.pinned_rois {
            objs.push(p.authoritative_blob.clone());
            objs.push(p.rasterized_mask_blob.clone());
        }
        Ok(objs)
    }

    fn verify_commit_blobs_present(&self, commit: &CommitRecord) -> VaultResult<()> {
        for obj in self.collect_commit_objects(commit)? {
            let hash = to_cas_hash(&obj)?;
            if !self.cas.contains(&hash) {
                return Err(VaultError::NotFound(format!(
                    "missing CAS blob {obj} required by commit {}",
                    commit.commit_id
                )));
            }
        }
        Ok(())
    }
}
