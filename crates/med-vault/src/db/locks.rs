use med_roi::{RoiId, RtRoiType};
use med_vault_types::{
    ActorId, CaseId, CommitId, LockId, LockRecord, LockRoiPin, ObjectId, ProvenanceEdge,
    ProvenanceEdgeKind, ReleaseId, ReleaseRecord, VaultError, VaultResult,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::audit::{append_audit_tx, insert_provenance_edge_tx};
use super::{MetadataDb, map_db_err, rep_to_str, str_to_rep};

impl MetadataDb {
    pub fn insert_lock(&self, lock: &LockRecord) -> VaultResult<()> {
        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;
        let exists: Option<String> = tx
            .query_row(
                "SELECT lock_id FROM locks WHERE lock_id = ?1",
                params![lock.lock_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_db_err)?;
        if exists.is_some() {
            return Err(VaultError::Immutable(format!(
                "lock '{}' already exists and cannot be overwritten",
                lock.lock_id
            )));
        }
        tx.execute(
            "INSERT INTO locks
             (lock_id, commit_id, case_id, merkle_root, locked_by, reason, signature, signer_pubkey, locked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                lock.lock_id.as_str(),
                lock.commit_id.as_str(),
                lock.case_id.as_str(),
                lock.merkle_root.as_str(),
                lock.locked_by.as_str(),
                lock.reason,
                lock.signature,
                lock.signer_pubkey,
                lock.locked_at,
            ],
        )
        .map_err(map_db_err)?;

        for pin in &lock.pinned_rois {
            tx.execute(
                "INSERT INTO lock_rois
                 (lock_id, roi_id, name, rt_type, authoritative_kind, authoritative_blob, rasterized_mask_blob, volume_cc, voxel_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    lock.lock_id.as_str(),
                    pin.roi_id.0 as i64,
                    pin.name,
                    pin.rt_type.as_dicom_str(),
                    rep_to_str(pin.authoritative_kind),
                    pin.authoritative_blob.as_str(),
                    pin.rasterized_mask_blob.as_str(),
                    pin.volume_cc,
                    pin.voxel_count as i64,
                ],
            )
            .map_err(map_db_err)?;
        }

        let edge = ProvenanceEdge {
            edge_id: 0,
            src_id: lock.commit_id.to_string(),
            dst_id: lock.lock_id.to_string(),
            edge_kind: ProvenanceEdgeKind::LockedAs,
            metadata: serde_json::json!({
                "merkle_root": lock.merkle_root,
                "reason": lock.reason,
            }),
            created_at: lock.locked_at,
        };
        insert_provenance_edge_tx(&tx, &edge)?;
        append_audit_tx(
            &tx,
            lock.locked_by.as_str(),
            "lock",
            lock.lock_id.as_str(),
            &serde_json::json!({
                "commit_id": lock.commit_id,
                "case_id": lock.case_id,
                "merkle_root": lock.merkle_root,
            }),
            lock.locked_at,
        )?;
        tx.commit().map_err(map_db_err)
    }

    pub fn insert_lock_if_absent(&self, lock: &LockRecord) -> VaultResult<()> {
        if self.get_lock(&lock.lock_id)?.is_some() {
            return Ok(());
        }
        self.insert_lock(lock)
    }

    pub fn get_lock(&self, lock_id: &LockId) -> VaultResult<Option<LockRecord>> {
        let guard = self.lock_conn()?;
        load_lock_conn(&guard, lock_id)
    }

    pub fn list_locks(&self, case_id: Option<&CaseId>) -> VaultResult<Vec<LockRecord>> {
        let guard = self.lock_conn()?;
        let ids: Vec<String> = match case_id {
            Some(cid) => {
                let mut stmt = guard
                    .prepare("SELECT lock_id FROM locks WHERE case_id = ?1 ORDER BY locked_at ASC, lock_id ASC")
                    .map_err(map_db_err)?;
                stmt.query_map(params![cid.as_str()], |row| row.get(0))
                    .map_err(map_db_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(map_db_err)?
            }
            None => {
                let mut stmt = guard
                    .prepare("SELECT lock_id FROM locks ORDER BY locked_at ASC, lock_id ASC")
                    .map_err(map_db_err)?;
                stmt.query_map([], |row| row.get(0))
                    .map_err(map_db_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(map_db_err)?
            }
        };
        let mut out = Vec::with_capacity(ids.len());
        for raw_id in ids {
            let lid = LockId::new(raw_id)?;
            if let Some(lock) = load_lock_conn(&guard, &lid)? {
                out.push(lock);
            }
        }
        Ok(out)
    }

    pub fn locks_for_commit(&self, commit_id: &CommitId) -> VaultResult<Vec<LockRecord>> {
        let guard = self.lock_conn()?;
        let mut stmt = guard
            .prepare("SELECT lock_id FROM locks WHERE commit_id = ?1 ORDER BY locked_at ASC")
            .map_err(map_db_err)?;
        let ids: Vec<String> = stmt
            .query_map(params![commit_id.as_str()], |row| row.get(0))
            .map_err(map_db_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_db_err)?;
        let mut out = Vec::with_capacity(ids.len());
        for raw_id in ids {
            let lid = LockId::new(raw_id)?;
            if let Some(lock) = load_lock_conn(&guard, &lid)? {
                out.push(lock);
            }
        }
        Ok(out)
    }

    pub fn insert_release(&self, release: &ReleaseRecord) -> VaultResult<()> {
        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;
        let exists: Option<String> = tx
            .query_row(
                "SELECT release_id FROM releases WHERE release_id = ?1",
                params![release.release_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_db_err)?;
        if exists.is_some() {
            return Err(VaultError::Immutable(format!(
                "release '{}' already exists and cannot be overwritten",
                release.release_id
            )));
        }
        tx.execute(
            "INSERT INTO releases (release_id, description, created_by, merkle_root, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                release.release_id.as_str(),
                release.description,
                release.created_by.as_str(),
                release.merkle_root.as_str(),
                release.created_at,
            ],
        )
        .map_err(map_db_err)?;

        for lock_id in &release.lock_ids {
            tx.execute(
                "INSERT INTO release_items (release_id, lock_id) VALUES (?1, ?2)",
                params![release.release_id.as_str(), lock_id.as_str()],
            )
            .map_err(map_db_err)?;
            let edge = ProvenanceEdge {
                edge_id: 0,
                src_id: lock_id.to_string(),
                dst_id: release.release_id.to_string(),
                edge_kind: ProvenanceEdgeKind::IncludedInRelease,
                metadata: serde_json::json!({ "merkle_root": release.merkle_root }),
                created_at: release.created_at,
            };
            insert_provenance_edge_tx(&tx, &edge)?;
        }

        append_audit_tx(
            &tx,
            release.created_by.as_str(),
            "release",
            release.release_id.as_str(),
            &serde_json::json!({
                "lock_count": release.lock_ids.len(),
                "merkle_root": release.merkle_root,
            }),
            release.created_at,
        )?;
        tx.commit().map_err(map_db_err)
    }

    pub fn insert_release_if_absent(&self, release: &ReleaseRecord) -> VaultResult<()> {
        if self.get_release(&release.release_id)?.is_some() {
            return Ok(());
        }
        self.insert_release(release)
    }

    pub fn get_release(&self, release_id: &ReleaseId) -> VaultResult<Option<ReleaseRecord>> {
        let guard = self.lock_conn()?;
        load_release_conn(&guard, release_id)
    }

    pub fn list_releases(&self) -> VaultResult<Vec<ReleaseRecord>> {
        let guard = self.lock_conn()?;
        let mut stmt = guard
            .prepare("SELECT release_id FROM releases ORDER BY created_at ASC, release_id ASC")
            .map_err(map_db_err)?;
        let ids: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .map_err(map_db_err)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(map_db_err)?;
        let mut out = Vec::with_capacity(ids.len());
        for raw_id in ids {
            let rid = ReleaseId::new(raw_id)?;
            if let Some(rel) = load_release_conn(&guard, &rid)? {
                out.push(rel);
            }
        }
        Ok(out)
    }
}

fn load_lock_conn(conn: &Connection, lock_id: &LockId) -> VaultResult<Option<LockRecord>> {
    type LockRow = (
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        i64,
    );
    let base: Option<LockRow> = conn
        .query_row(
            "SELECT commit_id, case_id, merkle_root, locked_by, reason, signature, signer_pubkey, locked_at
             FROM locks WHERE lock_id = ?1",
            params![lock_id.as_str()],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                ))
            },
        )
        .optional()
        .map_err(map_db_err)?;

    let Some((
        commit_id,
        case_id,
        merkle_root,
        locked_by,
        reason,
        signature,
        signer_pubkey,
        locked_at,
    )) = base
    else {
        return Ok(None);
    };

    let mut stmt = conn
        .prepare(
            "SELECT roi_id, name, rt_type, authoritative_kind, authoritative_blob, rasterized_mask_blob, volume_cc, voxel_count
             FROM lock_rois WHERE lock_id = ?1 ORDER BY roi_id ASC",
        )
        .map_err(map_db_err)?;
    let rows = stmt
        .query_map(params![lock_id.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, f64>(6)?,
                row.get::<_, i64>(7)?,
            ))
        })
        .map_err(map_db_err)?;

    let mut pinned_rois = Vec::new();
    for rr in rows {
        let (rid, name, rt, auth_kind, auth_blob, mask_blob, volume_cc, voxel_count) =
            rr.map_err(map_db_err)?;
        pinned_rois.push(LockRoiPin {
            roi_id: RoiId(rid as u32),
            name,
            rt_type: RtRoiType::from_dicom_str(&rt),
            authoritative_kind: str_to_rep(&auth_kind)?,
            authoritative_blob: ObjectId::parse(auth_blob)?,
            rasterized_mask_blob: ObjectId::parse(mask_blob)?,
            volume_cc,
            voxel_count: voxel_count as usize,
        });
    }

    Ok(Some(LockRecord {
        lock_id: lock_id.clone(),
        commit_id: CommitId::parse(commit_id)?,
        case_id: CaseId::new(case_id)?,
        merkle_root: ObjectId::parse(merkle_root)?,
        locked_by: ActorId::new(locked_by)?,
        reason,
        signature,
        signer_pubkey,
        locked_at,
        pinned_rois,
    }))
}

fn load_release_conn(
    conn: &Connection,
    release_id: &ReleaseId,
) -> VaultResult<Option<ReleaseRecord>> {
    let base: Option<(String, String, String, i64)> = conn
        .query_row(
            "SELECT description, created_by, merkle_root, created_at
             FROM releases WHERE release_id = ?1",
            params![release_id.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(map_db_err)?;

    let Some((description, created_by, merkle_root, created_at)) = base else {
        return Ok(None);
    };

    let mut stmt = conn
        .prepare("SELECT lock_id FROM release_items WHERE release_id = ?1 ORDER BY lock_id ASC")
        .map_err(map_db_err)?;
    let rows = stmt
        .query_map(params![release_id.as_str()], |row| row.get::<_, String>(0))
        .map_err(map_db_err)?;
    let mut lock_ids = Vec::new();
    for r in rows {
        lock_ids.push(LockId::new(r.map_err(map_db_err)?)?);
    }

    Ok(Some(ReleaseRecord {
        release_id: release_id.clone(),
        description,
        created_by: ActorId::new(created_by)?,
        merkle_root: ObjectId::parse(merkle_root)?,
        created_at,
        lock_ids,
    }))
}
