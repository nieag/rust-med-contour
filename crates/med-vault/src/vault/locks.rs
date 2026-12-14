use std::collections::HashSet;
use std::path::Path;

use ed25519_dalek::{Signature, Signer, Verifier, VerifyingKey};
use med_vault_types::{
    ActorId, AuditEntry, CaseId, CommitId, LockId, LockRecord, LockRoiPin, ProvenanceEdge,
    ProvenanceEdgeKind, ReleaseId, ReleaseRecord, VaultError, VaultResult,
    compute_lock_merkle_root, compute_release_merkle_root,
};

use crate::codec::{
    collect_volume_objects, ensure_rasterized_mask_blob, load_roi_set, load_volume, map_cas_err,
    to_cas_hash,
};

use super::{Vault, decode_fixed_hex, hex_encode, unix_now_secs};

impl Vault {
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
}
