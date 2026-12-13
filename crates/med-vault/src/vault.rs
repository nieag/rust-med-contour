use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use med_cas::{CasStore, GcReport, ScrubReport};
use med_core::ImageVolume;
use med_roi::RoiSet;
use med_vault_types::{
    ActorId, AuditEntry, BranchName, BranchRef, CaseId, CaseRecord, CommitDetailResponse,
    CommitHashInput, CommitId, CommitRecord, LockId, LockRecord, LockRoiPin, ObjectId,
    ProvenanceEdge, ProvenanceEdgeKind, ReleaseId, ReleaseRecord, RoiSetSnapshot, RoiSnapshotEntry,
    Role, SyncNegotiateRequest, SyncNegotiateResponse, SyncPushRequest, SyncPushResponse,
    SyncPushStatus, VaultError, VaultResult, VaultStatus, compute_commit_id,
    compute_lock_merkle_root, compute_release_merkle_root,
};
use rand::RngCore;
use rand::rngs::OsRng;

use crate::codec::{
    collect_volume_objects, ensure_rasterized_mask_blob, load_edit_log, load_json, load_roi_set,
    load_volume, map_cas_err, store_edit_log, store_json, store_roi_set, store_volume, to_cas_hash,
};
use crate::db::{AuthPrincipal, MetadataDb};

const TOOL_VERSION: &str = concat!("med-vault/", env!("CARGO_PKG_VERSION"));

/// Input payload for committing a clinical volume and ROI set snapshot.
#[derive(Debug)]
pub struct CommitInput<'a> {
    pub case_id: &'a CaseId,
    pub branch: &'a BranchName,
    pub expected_branch_head: Option<CommitId>,
    pub parents: Vec<CommitId>,
    pub volume: &'a ImageVolume,
    pub rois: &'a mut RoiSet,
    pub edit_commands: &'a [serde_json::Value],
    pub author: &'a ActorId,
    pub message: &'a str,
    pub initial_provenance: Vec<(ProvenanceEdgeKind, String, serde_json::Value)>,
}

/// Hydrated commit state loaded from CAS for viewing, editing, or verification.
#[derive(Debug, Clone)]
pub struct CheckedOutCommit {
    pub commit: CommitRecord,
    pub volume: ImageVolume,
    pub rois: RoiSet,
    pub edit_commands: Vec<serde_json::Value>,
}

/// Outcome of merging two diverged commits on a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    CleanMerge {
        merge_commit_id: CommitId,
        branch: BranchName,
    },
    ConflictBranch {
        conflict_branch: BranchName,
        local_commit_id: CommitId,
        remote_commit_id: CommitId,
    },
}

/// Complete local or server vault combining SQLite metadata, BLAKE3 CAS, and Ed25519 signing.
#[derive(Debug)]
pub struct Vault {
    root: PathBuf,
    db: MetadataDb,
    cas: CasStore,
    signing_key: SigningKey,
}

impl Vault {
    /// Opens or initializes a vault directory at `root`.
    pub fn open(root: impl AsRef<Path>) -> VaultResult<Self> {
        let root_path = root.as_ref().to_path_buf();
        fs::create_dir_all(&root_path)?;
        let db = MetadataDb::open(&root_path.join("vault.db"))?;
        let cas = CasStore::open(&root_path).map_err(map_cas_err)?;
        let signing_key = load_or_create_signing_key(&root_path.join("keys"))?;
        Ok(Self {
            root: root_path,
            db,
            cas,
            signing_key,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn cas(&self) -> &CasStore {
        &self.cas
    }

    pub fn signer_pubkey_hex(&self) -> String {
        hex_encode(self.signing_key.verifying_key().as_bytes())
    }

    pub fn create_case(
        &self,
        case_id: CaseId,
        external_ref: Option<String>,
        modality: impl Into<String>,
        description: impl Into<String>,
    ) -> VaultResult<CaseRecord> {
        let record = CaseRecord {
            case_id,
            external_ref,
            modality: modality.into(),
            description: description.into(),
            created_at: unix_now_secs(),
        };
        self.db.upsert_case(&record)?;
        Ok(record)
    }

    pub fn get_case(&self, case_id: &CaseId) -> VaultResult<Option<CaseRecord>> {
        self.db.get_case(case_id)
    }

    pub fn list_cases(&self) -> VaultResult<Vec<CaseRecord>> {
        self.db.list_cases()
    }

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

    /// Irreversibly locks a commit: rasterizes all ROIs, verifies & promotes blobs to WORM, signs root.
    pub fn lock_commit(
        &self,
        commit_id: &CommitId,
        locked_by: &ActorId,
        reason: impl Into<String>,
        explicit_lock_id: Option<LockId>,
    ) -> VaultResult<LockRecord> {
        let reason_str = reason.into();
        if reason_str.trim().is_empty() {
            return Err(VaultError::InvalidInput(
                "lock reason must be non-empty".into(),
            ));
        }
        let commit = self
            .db
            .get_commit(commit_id)?
            .ok_or_else(|| VaultError::NotFound(format!("commit '{commit_id}'")))?;
        let volume = load_volume(&self.cas, &commit.volume_id)?;
        let mut rois = load_roi_set(&self.cas, &commit.roi_set_id)?;

        let mut pinned_rois = Vec::with_capacity(commit.rois.len());
        let mut worm_objects = collect_volume_objects(&self.cas, &commit.volume_id)?;
        worm_objects.insert(commit.roi_set_id.clone());
        if let Some(ref eid) = commit.edit_log_id {
            worm_objects.insert(eid.clone());
        }

        for summary in &commit.rois {
            let roi = rois.get_mut_or_err(summary.roi_id)?;
            let (mask_blob, volume_cc, voxel_count) = ensure_rasterized_mask_blob(
                &self.cas,
                roi,
                &volume.geometry,
                &summary.authoritative_blob,
            )?;
            worm_objects.insert(summary.authoritative_blob.clone());
            worm_objects.insert(mask_blob.clone());
            pinned_rois.push(LockRoiPin {
                roi_id: summary.roi_id,
                name: summary.name.clone(),
                rt_type: summary.rt_type,
                authoritative_kind: summary.authoritative_kind,
                authoritative_blob: summary.authoritative_blob.clone(),
                rasterized_mask_blob: mask_blob,
                volume_cc,
                voxel_count,
            });
        }

        for obj in &worm_objects {
            let hash = to_cas_hash(obj)?;
            self.cas.promote_to_worm(&hash).map_err(map_cas_err)?;
        }

        let merkle_root = compute_lock_merkle_root(commit_id, &commit.volume_id, &pinned_rois);
        let now = unix_now_secs();
        let lock_id = match explicit_lock_id {
            Some(id) => id,
            None => LockId::new(format!("lock_{}", &merkle_root.as_str()[..16]))?,
        };
        let sig = self.signing_key.sign(merkle_root.as_str().as_bytes());
        let lock = LockRecord {
            lock_id,
            commit_id: commit_id.clone(),
            case_id: commit.case_id,
            merkle_root,
            locked_by: locked_by.clone(),
            reason: reason_str,
            signature: Some(hex_encode(&sig.to_bytes())),
            signer_pubkey: Some(self.signer_pubkey_hex()),
            locked_at: now,
            pinned_rois,
        };
        self.db.insert_lock(&lock)?;
        Ok(lock)
    }

    /// Verifies a `LockRecord`'s Merkle root, Ed25519 signature, and WORM CAS integrity.
    pub fn verify_lock(&self, lock_id: &LockId) -> VaultResult<LockRecord> {
        let lock = self
            .db
            .get_lock(lock_id)?
            .ok_or_else(|| VaultError::NotFound(format!("lock '{lock_id}'")))?;
        let commit = self
            .db
            .get_commit(&lock.commit_id)?
            .ok_or_else(|| VaultError::NotFound(format!("commit '{}'", lock.commit_id)))?;
        let expected_root =
            compute_lock_merkle_root(&lock.commit_id, &commit.volume_id, &lock.pinned_rois);
        if expected_root != lock.merkle_root {
            return Err(VaultError::Corrupted(format!(
                "lock '{}' merkle_root mismatch: expected {expected_root}, got {}",
                lock.lock_id, lock.merkle_root
            )));
        }
        if let (Some(sig_hex), Some(pk_hex)) = (&lock.signature, &lock.signer_pubkey) {
            let pk_bytes = decode_fixed_hex::<32>(pk_hex)?;
            let sig_bytes = decode_fixed_hex::<64>(sig_hex)?;
            let vk = VerifyingKey::from_bytes(&pk_bytes)
                .map_err(|e| VaultError::Corrupted(format!("invalid lock pubkey: {e}")))?;
            let sig = Signature::from_bytes(&sig_bytes);
            vk.verify(lock.merkle_root.as_str().as_bytes(), &sig)
                .map_err(|e| VaultError::Corrupted(format!("invalid lock signature: {e}")))?;
        }
        let _ = load_volume(&self.cas, &commit.volume_id)?;
        for pin in &lock.pinned_rois {
            let hash = to_cas_hash(&pin.rasterized_mask_blob)?;
            let _ = self
                .cas
                .get(&hash, med_vault_types::BlobKind::VoxelMask.tag())
                .map_err(map_cas_err)?;
        }
        Ok(lock)
    }

    pub fn get_lock(&self, lock_id: &LockId) -> VaultResult<Option<LockRecord>> {
        self.db.get_lock(lock_id)
    }

    pub fn list_locks(&self, case_id: Option<&CaseId>) -> VaultResult<Vec<LockRecord>> {
        self.db.list_locks(case_id)
    }

    /// Groups verified locked case versions into a named immutable release.
    pub fn create_release(
        &self,
        release_id: ReleaseId,
        description: impl Into<String>,
        lock_ids: Vec<LockId>,
        created_by: &ActorId,
    ) -> VaultResult<ReleaseRecord> {
        if lock_ids.is_empty() {
            return Err(VaultError::InvalidInput(
                "release must include at least one lock_id".into(),
            ));
        }
        let mut sorted_ids = Vec::new();
        let mut seen = HashSet::new();
        let mut items_for_hash = Vec::with_capacity(lock_ids.len());
        for lid in lock_ids {
            if !seen.insert(lid.clone()) {
                continue;
            }
            let lock = self.verify_lock(&lid)?;
            items_for_hash.push((lock.case_id, lock.lock_id.clone(), lock.merkle_root));
            sorted_ids.push(lid);
        }
        sorted_ids.sort();
        let merkle_root = compute_release_merkle_root(&items_for_hash);
        let release = ReleaseRecord {
            release_id,
            description: description.into(),
            created_by: created_by.clone(),
            merkle_root,
            created_at: unix_now_secs(),
            lock_ids: sorted_ids,
        };
        self.db.insert_release(&release)?;
        Ok(release)
    }

    pub fn get_release(&self, release_id: &ReleaseId) -> VaultResult<Option<ReleaseRecord>> {
        self.db.get_release(release_id)
    }

    pub fn list_releases(&self) -> VaultResult<Vec<ReleaseRecord>> {
        self.db.list_releases()
    }

    pub fn provenance_for(&self, id: &str) -> VaultResult<Vec<ProvenanceEdge>> {
        self.db.list_provenance_for(id)
    }

    pub fn record_export_provenance(
        &self,
        src_id: &str,
        out_path: &Path,
        actor: &ActorId,
        manifest_hash: &str,
    ) -> VaultResult<()> {
        let now = unix_now_secs();
        let edge = ProvenanceEdge {
            edge_id: 0,
            src_id: src_id.to_string(),
            dst_id: out_path.display().to_string(),
            edge_kind: ProvenanceEdgeKind::ExportedTo,
            metadata: serde_json::json!({ "manifest_blake3": manifest_hash }),
            created_at: now,
        };
        self.db.record_provenance_and_audit(
            &[edge],
            actor,
            "export",
            src_id,
            &serde_json::json!({ "out_dir": out_path.display().to_string(), "manifest_blake3": manifest_hash }),
            now,
        )
    }

    pub fn list_audit_entries(&self) -> VaultResult<Vec<AuditEntry>> {
        self.db.list_audit_entries()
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

    /// Reclaims unreferenced hot blobs while keeping all active branches and WORM locks intact.
    pub fn gc_hot(&self) -> VaultResult<GcReport> {
        let root_objs = self.db.live_object_ids()?;
        let mut live_hashes = HashSet::new();
        for obj in root_objs {
            let hash = to_cas_hash(&obj)?;
            live_hashes.insert(hash);
            if let Ok(vol_objs) = collect_volume_objects(&self.cas, &obj) {
                for vo in vol_objs {
                    live_hashes.insert(to_cas_hash(&vo)?);
                }
            }
        }
        self.cas.gc_hot(&live_hashes).map_err(map_cas_err)
    }

    /// Scrubs all CAS blobs on disk for bit rot.
    pub fn scrub(&self) -> VaultResult<ScrubReport> {
        self.cas.scrub().map_err(map_cas_err)
    }

    /// Runs full verification: CAS scrub, audit hash chain check, and DB immutability triggers.
    pub fn verify_all(&self) -> VaultResult<ScrubReport> {
        let report = self.scrub()?;
        if !report.corrupted.is_empty() {
            return Err(VaultError::Corrupted(format!(
                "corrupted CAS blobs: {}",
                report.corrupted.join(", ")
            )));
        }
        if !self.db.verify_audit_chain()? {
            return Err(VaultError::Corrupted(
                "audit log hash chain verification failed".into(),
            ));
        }
        self.db.verify_immutability_triggers()?;
        Ok(report)
    }

    pub fn status(&self) -> VaultResult<VaultStatus> {
        let counts = self.db.counts()?;
        let cas_stats = self.cas.stats().map_err(map_cas_err)?;
        let audit_chain_valid = self.db.verify_audit_chain()?;
        Ok(VaultStatus {
            cases: counts.cases,
            commits: counts.commits,
            branches: counts.branches,
            locks: counts.locks,
            releases: counts.releases,
            hot_blobs: cas_stats.hot_blobs,
            worm_blobs: cas_stats.worm_blobs,
            hot_bytes: cas_stats.hot_bytes,
            worm_bytes: cas_stats.worm_bytes,
            audit_entries: counts.audit_entries,
            audit_chain_valid,
            signer_pubkey: Some(self.signer_pubkey_hex()),
        })
    }

    pub fn ensure_bootstrap_admin(
        &self,
        override_token: Option<&str>,
    ) -> VaultResult<Option<String>> {
        let admin = ActorId::new("admin")?;
        if let Some(tok) = override_token {
            self.db
                .store_token(tok, &admin, Role::Admin, "bootstrap", unix_now_secs())?;
            return Ok(Some(tok.to_string()));
        }
        if self.db.has_any_active_tokens()? {
            return Ok(None);
        }
        let generated = generate_bearer_token();
        self.db.store_token(
            &generated,
            &admin,
            Role::Admin,
            "bootstrap-auto",
            unix_now_secs(),
        )?;
        Ok(Some(generated))
    }

    pub fn create_api_token(
        &self,
        actor: &ActorId,
        role: Role,
        label: impl Into<String>,
    ) -> VaultResult<String> {
        let tok = generate_bearer_token();
        self.db
            .store_token(&tok, actor, role, &label.into(), unix_now_secs())?;
        Ok(tok)
    }

    pub fn store_specific_token(
        &self,
        raw_token: &str,
        actor: &ActorId,
        role: Role,
        label: impl Into<String>,
    ) -> VaultResult<()> {
        self.db
            .store_token(raw_token, actor, role, &label.into(), unix_now_secs())
    }

    pub fn authenticate_token(&self, raw_token: &str) -> VaultResult<AuthPrincipal> {
        self.db.authenticate_token(raw_token)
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

fn obj_to_hash(obj: &ObjectId) -> VaultResult<med_cas::CasHash> {
    to_cas_hash(obj)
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

fn load_or_create_signing_key(keys_dir: &Path) -> VaultResult<SigningKey> {
    fs::create_dir_all(keys_dir)?;
    let key_path = keys_dir.join("vault.key");
    if key_path.exists() {
        let hex = fs::read_to_string(&key_path)?;
        let bytes = decode_fixed_hex::<32>(hex.trim())?;
        return Ok(SigningKey::from_bytes(&bytes));
    }
    let mut secret = [0u8; 32];
    OsRng.fill_bytes(&mut secret);
    let key = SigningKey::from_bytes(&secret);
    fs::write(&key_path, hex_encode(&secret))?;
    Ok(key)
}

fn generate_bearer_token() -> String {
    let mut bytes = [0u8; 24];
    OsRng.fill_bytes(&mut bytes);
    format!("mv1_{}", hex_encode(&bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let hi = b >> 4;
        let lo = b & 0x0f;
        out.push(if hi < 10 {
            (b'0' + hi) as char
        } else {
            (b'a' + hi - 10) as char
        });
        out.push(if lo < 10 {
            (b'0' + lo) as char
        } else {
            (b'a' + lo - 10) as char
        });
    }
    out
}

fn decode_fixed_hex<const N: usize>(hex: &str) -> VaultResult<[u8; N]> {
    if hex.len() != N * 2 {
        return Err(VaultError::Corrupted(format!(
            "expected {} hex chars, got {}",
            N * 2,
            hex.len()
        )));
    }
    let mut out = [0u8; N];
    let raw = hex.as_bytes();
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(raw[i * 2])?;
        let lo = hex_nibble(raw[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> VaultResult<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        other => Err(VaultError::Corrupted(format!(
            "invalid hex byte 0x{other:02x}"
        ))),
    }
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
