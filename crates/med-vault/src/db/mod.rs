use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::sync::Mutex;

use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use med_roi::{RepresentationKind, RoiId, RtRoiType};
use med_vault_types::{
    ActorId, AuditEntry, BranchName, BranchRef, CaseId, CaseRecord, CommitId, CommitRecord,
    CommitRoiSummary, LockId, LockRecord, LockRoiPin, ObjectId, ProvenanceEdge, ProvenanceEdgeKind,
    ReleaseId, ReleaseRecord, Role, SyncPushRequest, VaultError, VaultResult,
};
use rand::rngs::OsRng;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

const SCHEMA_SQL: &str = include_str!("schema.sql");
const GENESIS_AUDIT_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Authenticated API identity resolved from a bearer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthPrincipal {
    pub actor: ActorId,
    pub role: Role,
}

/// Summary counts returned by the SQLite metadata database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbCounts {
    pub cases: usize,
    pub commits: usize,
    pub branches: usize,
    pub locks: usize,
    pub releases: usize,
    pub audit_entries: usize,
}

/// Thread-safe SQLite WAL metadata store with DB-enforced immutability triggers.
pub struct MetadataDb {
    conn: Mutex<Connection>,
}

impl fmt::Debug for MetadataDb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MetadataDb").finish_non_exhaustive()
    }
}

impl MetadataDb {
    /// Opens or creates the SQLite WAL database and applies the immutable schema.
    pub fn open(path: &Path) -> VaultResult<Self> {
        let conn = Connection::open(path).map_err(map_db_err)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(map_db_err)?;
        conn.execute_batch(SCHEMA_SQL).map_err(map_db_err)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn upsert_case(&self, record: &CaseRecord) -> VaultResult<()> {
        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;
        insert_case_tx(&tx, record)?;
        tx.commit().map_err(map_db_err)
    }

    pub fn get_case(&self, case_id: &CaseId) -> VaultResult<Option<CaseRecord>> {
        let guard = self.lock_conn()?;
        guard
            .query_row(
                "SELECT case_id, external_ref, modality, description, created_at
                 FROM cases WHERE case_id = ?1",
                params![case_id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                },
            )
            .optional()
            .map_err(map_db_err)?
            .map(|(cid, ext, modality, desc, created_at)| {
                Ok(CaseRecord {
                    case_id: CaseId::new(cid)?,
                    external_ref: ext,
                    modality,
                    description: desc,
                    created_at,
                })
            })
            .transpose()
    }

    pub fn list_cases(&self) -> VaultResult<Vec<CaseRecord>> {
        let guard = self.lock_conn()?;
        let mut stmt = guard
            .prepare(
                "SELECT case_id, external_ref, modality, description, created_at
                 FROM cases ORDER BY created_at ASC, case_id ASC",
            )
            .map_err(map_db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })
            .map_err(map_db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (cid, ext, modality, desc, created_at) = row.map_err(map_db_err)?;
            out.push(CaseRecord {
                case_id: CaseId::new(cid)?,
                external_ref: ext,
                modality,
                description: desc,
                created_at,
            });
        }
        Ok(out)
    }

    /// Inserts an immutable commit and advances `branch` using compare-and-swap on `expected_head`.
    pub fn insert_commit_and_advance_branch(
        &self,
        commit: &CommitRecord,
        branch: &BranchName,
        expected_head: Option<&CommitId>,
        edges: &[ProvenanceEdge],
        audit_actor: &ActorId,
    ) -> VaultResult<()> {
        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;

        let current_head: Option<String> = tx
            .query_row(
                "SELECT head_commit_id FROM branches WHERE case_id = ?1 AND name = ?2",
                params![commit.case_id.as_str(), branch.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_db_err)?;

        let expected_str = expected_head.map(|c| c.as_str().to_string());
        if current_head != expected_str {
            return Err(VaultError::Conflict {
                branch: branch.to_string(),
                expected: expected_str,
                actual: current_head,
            });
        }

        insert_commit_tx(&tx, commit)?;
        set_branch_head_tx(
            &tx,
            &commit.case_id,
            branch,
            &commit.commit_id,
            commit.created_at,
        )?;
        for edge in edges {
            insert_provenance_edge_tx(&tx, edge)?;
        }
        append_audit_tx(
            &tx,
            audit_actor.as_str(),
            "commit",
            commit.commit_id.as_str(),
            &serde_json::json!({
                "case_id": commit.case_id,
                "branch": branch,
                "parents": commit.parents,
                "message": commit.message,
            }),
            commit.created_at,
        )?;
        tx.commit().map_err(map_db_err)
    }

    /// Atomically applies a remote push (case + commits + provenance + CAS branch head).
    pub fn apply_sync_push(
        &self,
        req: &SyncPushRequest,
        actor: &ActorId,
        now_secs: i64,
    ) -> VaultResult<Result<(), Option<CommitId>>> {
        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;

        insert_case_tx(&tx, &req.case)?;
        for commit in &req.commits {
            insert_commit_tx(&tx, commit)?;
        }

        let current_head: Option<String> = tx
            .query_row(
                "SELECT head_commit_id FROM branches WHERE case_id = ?1 AND name = ?2",
                params![req.case.case_id.as_str(), req.branch.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_db_err)?;

        let expected_str = req.expected_head.as_ref().map(|c| c.as_str().to_string());
        if current_head != expected_str {
            tx.commit().map_err(map_db_err)?;
            let actual = current_head.map(CommitId::parse).transpose()?;
            return Ok(Err(actual));
        }

        if let Some(ref ch) = current_head {
            let is_ff: bool = tx
                .query_row(
                    "WITH RECURSIVE anc(cid) AS (
                        SELECT ?1
                        UNION
                        SELECT cp.parent_id FROM commit_parents cp JOIN anc ON cp.commit_id = anc.cid
                    )
                    SELECT EXISTS(SELECT 1 FROM anc WHERE cid = ?2)",
                    params![req.new_head.as_str(), ch],
                    |row| row.get(0),
                )
                .map_err(map_db_err)?;
            if !is_ff {
                tx.commit().map_err(map_db_err)?;
                let actual = CommitId::parse(ch)?;
                return Ok(Err(Some(actual)));
            }
        }

        set_branch_head_tx(&tx, &req.case.case_id, &req.branch, &req.new_head, now_secs)?;
        for edge in &req.provenance_edges {
            insert_provenance_edge_tx(&tx, edge)?;
        }
        append_audit_tx(
            &tx,
            actor.as_str(),
            "sync_push",
            req.new_head.as_str(),
            &serde_json::json!({
                "case_id": req.case.case_id,
                "branch": req.branch,
                "commits": req.commits.len(),
            }),
            now_secs,
        )?;
        tx.commit().map_err(map_db_err)?;
        Ok(Ok(()))
    }

    pub fn insert_commit_only(&self, commit: &CommitRecord) -> VaultResult<()> {
        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;
        insert_commit_tx(&tx, commit)?;
        tx.commit().map_err(map_db_err)
    }

    pub fn upsert_branch_direct(&self, branch: &BranchRef) -> VaultResult<()> {
        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;
        set_branch_head_tx(
            &tx,
            &branch.case_id,
            &branch.name,
            &branch.head_commit_id,
            branch.updated_at,
        )?;
        tx.commit().map_err(map_db_err)
    }

    pub fn get_commit(&self, commit_id: &CommitId) -> VaultResult<Option<CommitRecord>> {
        let guard = self.lock_conn()?;
        load_commit_conn(&guard, commit_id)
    }

    pub fn list_commits(&self, case_id: Option<&CaseId>) -> VaultResult<Vec<CommitRecord>> {
        let guard = self.lock_conn()?;
        let mut ids = Vec::new();
        match case_id {
            Some(cid) => {
                let mut stmt = guard
                    .prepare(
                        "SELECT commit_id FROM commits
                         WHERE case_id = ?1 ORDER BY created_at ASC, commit_id ASC",
                    )
                    .map_err(map_db_err)?;
                let rows = stmt
                    .query_map(params![cid.as_str()], |row| row.get::<_, String>(0))
                    .map_err(map_db_err)?;
                for row in rows {
                    ids.push(CommitId::parse(row.map_err(map_db_err)?)?);
                }
            }
            None => {
                let mut stmt = guard
                    .prepare(
                        "SELECT commit_id FROM commits
                         ORDER BY created_at ASC, commit_id ASC",
                    )
                    .map_err(map_db_err)?;
                let rows = stmt
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(map_db_err)?;
                for row in rows {
                    ids.push(CommitId::parse(row.map_err(map_db_err)?)?);
                }
            }
        }
        let mut out = Vec::with_capacity(ids.len());
        for cid in &ids {
            if let Some(c) = load_commit_conn(&guard, cid)? {
                out.push(c);
            }
        }
        Ok(out)
    }

    pub fn get_branch(
        &self,
        case_id: &CaseId,
        branch: &BranchName,
    ) -> VaultResult<Option<BranchRef>> {
        let guard = self.lock_conn()?;
        guard
            .query_row(
                "SELECT head_commit_id, updated_at FROM branches WHERE case_id = ?1 AND name = ?2",
                params![case_id.as_str(), branch.as_str()],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()
            .map_err(map_db_err)?
            .map(|(head, updated_at)| {
                Ok(BranchRef {
                    case_id: case_id.clone(),
                    name: branch.clone(),
                    head_commit_id: CommitId::parse(head)?,
                    updated_at,
                })
            })
            .transpose()
    }

    pub fn list_branches(&self, case_id: Option<&CaseId>) -> VaultResult<Vec<BranchRef>> {
        let guard = self.lock_conn()?;
        let sql = if case_id.is_some() {
            "SELECT case_id, name, head_commit_id, updated_at FROM branches
             WHERE case_id = ?1 ORDER BY case_id ASC, name ASC"
        } else {
            "SELECT case_id, name, head_commit_id, updated_at FROM branches
             ORDER BY case_id ASC, name ASC"
        };
        let mut stmt = guard.prepare(sql).map_err(map_db_err)?;
        let rows = if let Some(cid) = case_id {
            stmt.query_map(params![cid.as_str()], map_branch_row)
                .map_err(map_db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_db_err)?
        } else {
            stmt.query_map([], map_branch_row)
                .map_err(map_db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(map_db_err)?
        };
        let mut out = Vec::with_capacity(rows.len());
        for (cid, name, head, updated_at) in rows {
            out.push(BranchRef {
                case_id: CaseId::new(cid)?,
                name: BranchName::new(name)?,
                head_commit_id: CommitId::parse(head)?,
                updated_at,
            });
        }
        Ok(out)
    }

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

    pub fn record_provenance_and_audit(
        &self,
        edges: &[ProvenanceEdge],
        actor: &ActorId,
        action: &str,
        target_id: &str,
        detail: &serde_json::Value,
        created_at: i64,
    ) -> VaultResult<()> {
        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;
        for edge in edges {
            insert_provenance_edge_tx(&tx, edge)?;
        }
        append_audit_tx(&tx, actor.as_str(), action, target_id, detail, created_at)?;
        tx.commit().map_err(map_db_err)
    }

    pub fn list_provenance_for(&self, id: &str) -> VaultResult<Vec<ProvenanceEdge>> {
        let guard = self.lock_conn()?;
        let mut stmt = guard
            .prepare(
                "SELECT edge_id, src_id, dst_id, edge_kind, metadata_json, created_at
                 FROM provenance_edges
                 WHERE src_id = ?1 OR dst_id = ?1
                 ORDER BY edge_id ASC",
            )
            .map_err(map_db_err)?;
        let rows = stmt
            .query_map(params![id], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(map_db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (edge_id, src_id, dst_id, kind_str, meta_str, created_at) =
                row.map_err(map_db_err)?;
            let metadata: serde_json::Value = serde_json::from_str(&meta_str)
                .map_err(|e| VaultError::Serialization(e.to_string()))?;
            out.push(ProvenanceEdge {
                edge_id,
                src_id,
                dst_id,
                edge_kind: ProvenanceEdgeKind::parse(&kind_str)?,
                metadata,
                created_at,
            });
        }
        Ok(out)
    }

    pub fn list_all_provenance_edges(&self) -> VaultResult<Vec<ProvenanceEdge>> {
        let guard = self.lock_conn()?;
        let mut stmt = guard
            .prepare(
                "SELECT edge_id, src_id, dst_id, edge_kind, metadata_json, created_at
                 FROM provenance_edges ORDER BY edge_id ASC",
            )
            .map_err(map_db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(map_db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (edge_id, src_id, dst_id, kind_str, meta_str, created_at) =
                row.map_err(map_db_err)?;
            let metadata: serde_json::Value = serde_json::from_str(&meta_str)
                .map_err(|e| VaultError::Serialization(e.to_string()))?;
            out.push(ProvenanceEdge {
                edge_id,
                src_id,
                dst_id,
                edge_kind: ProvenanceEdgeKind::parse(&kind_str)?,
                metadata,
                created_at,
            });
        }
        Ok(out)
    }

    /// Walks backward ancestors of `commit_id` via recursive CTE (nearest first).
    pub fn ancestors_of(&self, commit_id: &CommitId) -> VaultResult<Vec<CommitId>> {
        let guard = self.lock_conn()?;
        let mut stmt = guard
            .prepare(
                "WITH RECURSIVE anc(cid, depth) AS (
                    SELECT ?1, 0
                    UNION
                    SELECT cp.parent_id, anc.depth + 1
                    FROM commit_parents cp
                    JOIN anc ON cp.commit_id = anc.cid
                )
                SELECT cid FROM anc GROUP BY cid ORDER BY MIN(depth) ASC",
            )
            .map_err(map_db_err)?;
        let rows = stmt
            .query_map(params![commit_id.as_str()], |row| row.get::<_, String>(0))
            .map_err(map_db_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(CommitId::parse(row.map_err(map_db_err)?)?);
        }
        Ok(out)
    }

    /// Collects all `ObjectId`s referenced by active branches, commits reachable from branches, and locks.
    pub fn live_object_ids(&self) -> VaultResult<HashSet<ObjectId>> {
        let guard = self.lock_conn()?;
        let mut live = HashSet::new();
        let mut reachable_commits = HashSet::new();

        {
            let mut stmt = guard
                .prepare(
                    "WITH RECURSIVE reach(cid) AS (
                        SELECT head_commit_id FROM branches
                        UNION
                        SELECT commit_id FROM locks
                        UNION
                        SELECT cp.parent_id FROM commit_parents cp JOIN reach r ON cp.commit_id = r.cid
                    )
                    SELECT DISTINCT cid FROM reach",
                )
                .map_err(map_db_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(map_db_err)?;
            for row in rows {
                reachable_commits.insert(row.map_err(map_db_err)?);
            }
        }

        for cid in &reachable_commits {
            if let Some(commit) = load_commit_conn(&guard, &CommitId::parse(cid)?)? {
                live.insert(commit.volume_id);
                live.insert(commit.roi_set_id);
                if let Some(eid) = commit.edit_log_id {
                    live.insert(eid);
                }
                for roi in commit.rois {
                    live.insert(roi.authoritative_blob);
                }
            }
        }

        {
            let mut stmt = guard
                .prepare("SELECT authoritative_blob, rasterized_mask_blob FROM lock_rois")
                .map_err(map_db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(map_db_err)?;
            for row in rows {
                let (auth, mask) = row.map_err(map_db_err)?;
                live.insert(ObjectId::parse(auth)?);
                live.insert(ObjectId::parse(mask)?);
            }
        }

        Ok(live)
    }

    pub fn list_audit_entries(&self) -> VaultResult<Vec<AuditEntry>> {
        let guard = self.lock_conn()?;
        let mut stmt = guard
            .prepare(
                "SELECT seq, prev_hash, entry_hash, actor, action, target_id, detail_json, created_at
                 FROM audit_log ORDER BY seq ASC",
            )
            .map_err(map_db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            })
            .map_err(map_db_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, prev_hash, entry_hash, actor, action, target_id, detail_str, created_at) =
                row.map_err(map_db_err)?;
            let detail: serde_json::Value = serde_json::from_str(&detail_str)
                .map_err(|e| VaultError::Serialization(e.to_string()))?;
            out.push(AuditEntry {
                seq,
                prev_hash,
                entry_hash,
                actor,
                action,
                target_id,
                detail,
                created_at,
            });
        }
        Ok(out)
    }

    pub fn verify_audit_chain(&self) -> VaultResult<bool> {
        let guard = self.lock_conn()?;
        let mut stmt = guard
            .prepare(
                "SELECT prev_hash, entry_hash, actor, action, target_id, detail_json, created_at
                 FROM audit_log ORDER BY seq ASC",
            )
            .map_err(map_db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                ))
            })
            .map_err(map_db_err)?;

        let mut expected_prev = GENESIS_AUDIT_HASH.to_string();
        for row in rows {
            let (prev_hash, entry_hash, actor, action, target_id, detail_json, created_at) =
                row.map_err(map_db_err)?;
            if prev_hash != expected_prev {
                return Ok(false);
            }
            let computed = compute_audit_hash(
                &prev_hash,
                &actor,
                &action,
                &target_id,
                &detail_json,
                created_at,
            );
            if computed != entry_hash {
                return Ok(false);
            }
            expected_prev = entry_hash;
        }
        Ok(true)
    }

    /// Verifies inside a rolled-back savepoint that SQLite triggers reject mutations/deletes.
    pub fn verify_immutability_triggers(&self) -> VaultResult<()> {
        let guard = self.lock_conn()?;
        guard
            .execute_batch("SAVEPOINT immutability_probe;")
            .map_err(map_db_err)?;
        let check = (|| -> VaultResult<()> {
            guard
                .execute(
                    "INSERT OR IGNORE INTO cases (case_id, external_ref, modality, description, created_at)
                     VALUES ('probe_case', NULL, 'CT', 'probe', 0)",
                    [],
                )
                .map_err(map_db_err)?;
            guard
                .execute(
                    "INSERT OR IGNORE INTO commits
                     (commit_id, case_id, volume_id, roi_set_id, edit_log_id, author, message, tool_version, created_at)
                     VALUES ('probe_commit', 'probe_case', 'probe_vol', 'probe_rois', NULL, 'probe', 'probe', 'probe', 0)",
                    [],
                )
                .map_err(map_db_err)?;
            guard
                .execute(
                    "INSERT OR IGNORE INTO locks
                     (lock_id, commit_id, case_id, merkle_root, locked_by, reason, signature, signer_pubkey, locked_at)
                     VALUES ('probe_lock', 'probe_commit', 'probe_case', 'probe_root', 'probe', 'probe', NULL, NULL, 0)",
                    [],
                )
                .map_err(map_db_err)?;
            guard
                .execute(
                    "INSERT OR IGNORE INTO releases
                     (release_id, description, created_by, merkle_root, created_at)
                     VALUES ('probe_release', 'probe', 'probe', 'probe_root', 0)",
                    [],
                )
                .map_err(map_db_err)?;
            guard
                .execute(
                    "INSERT INTO audit_log
                     (prev_hash, entry_hash, actor, action, target_id, detail_json, created_at)
                     VALUES ('probe_prev', 'probe_entry_hash_unique', 'probe', 'probe', 'probe', '{}', 0)",
                    [],
                )
                .map_err(map_db_err)?;

            let probes = [
                "UPDATE commits SET message = 'tamper' WHERE commit_id = 'probe_commit'",
                "DELETE FROM commits WHERE commit_id = 'probe_commit'",
                "UPDATE locks SET reason = 'tamper' WHERE lock_id = 'probe_lock'",
                "DELETE FROM locks WHERE lock_id = 'probe_lock'",
                "UPDATE releases SET description = 'tamper' WHERE release_id = 'probe_release'",
                "DELETE FROM releases WHERE release_id = 'probe_release'",
                "UPDATE audit_log SET action = 'tamper' WHERE entry_hash = 'probe_entry_hash_unique'",
                "DELETE FROM audit_log WHERE entry_hash = 'probe_entry_hash_unique'",
            ];
            for sql in probes {
                let res = guard.execute(sql, []);
                if res.is_ok() {
                    return Err(VaultError::Immutable(format!(
                        "SQLite immutability trigger failed to block: {sql}"
                    )));
                }
            }
            Ok(())
        })();
        let _ = guard.execute_batch("ROLLBACK TO immutability_probe; RELEASE immutability_probe;");
        check
    }

    pub fn counts(&self) -> VaultResult<DbCounts> {
        let guard = self.lock_conn()?;
        let cases: i64 = guard
            .query_row("SELECT COUNT(*) FROM cases", [], |r| r.get(0))
            .map_err(map_db_err)?;
        let commits: i64 = guard
            .query_row("SELECT COUNT(*) FROM commits", [], |r| r.get(0))
            .map_err(map_db_err)?;
        let branches: i64 = guard
            .query_row("SELECT COUNT(*) FROM branches", [], |r| r.get(0))
            .map_err(map_db_err)?;
        let locks: i64 = guard
            .query_row("SELECT COUNT(*) FROM locks", [], |r| r.get(0))
            .map_err(map_db_err)?;
        let releases: i64 = guard
            .query_row("SELECT COUNT(*) FROM releases", [], |r| r.get(0))
            .map_err(map_db_err)?;
        let audit_entries: i64 = guard
            .query_row("SELECT COUNT(*) FROM audit_log", [], |r| r.get(0))
            .map_err(map_db_err)?;
        Ok(DbCounts {
            cases: cases as usize,
            commits: commits as usize,
            branches: branches as usize,
            locks: locks as usize,
            releases: releases as usize,
            audit_entries: audit_entries as usize,
        })
    }

    pub fn has_any_active_tokens(&self) -> VaultResult<bool> {
        let guard = self.lock_conn()?;
        let count: i64 = guard
            .query_row(
                "SELECT COUNT(*) FROM api_tokens WHERE revoked = 0",
                [],
                |r| r.get(0),
            )
            .map_err(map_db_err)?;
        Ok(count > 0)
    }

    pub fn store_token(
        &self,
        raw_token: &str,
        actor: &ActorId,
        role: Role,
        label: &str,
        created_at: i64,
    ) -> VaultResult<()> {
        let token_id = token_lookup_key(raw_token);
        let salt = SaltString::generate(&mut OsRng);
        let token_hash = Argon2::default()
            .hash_password(raw_token.as_bytes(), &salt)
            .map_err(|e| VaultError::Database(format!("token hash error: {e}")))?
            .to_string();

        let mut guard = self.lock_conn()?;
        let tx = guard.transaction().map_err(map_db_err)?;
        tx.execute(
            "INSERT OR REPLACE INTO api_tokens (token_id, actor, role, label, token_hash, created_at, revoked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
            params![
                token_id,
                actor.as_str(),
                role.as_str(),
                label,
                token_hash,
                created_at,
            ],
        )
        .map_err(map_db_err)?;
        append_audit_tx(
            &tx,
            actor.as_str(),
            "create_token",
            &token_id,
            &serde_json::json!({ "role": role, "label": label }),
            created_at,
        )?;
        tx.commit().map_err(map_db_err)
    }

    pub fn authenticate_token(&self, raw_token: &str) -> VaultResult<AuthPrincipal> {
        let token_id = token_lookup_key(raw_token);
        let guard = self.lock_conn()?;
        let row: Option<(String, String, String, i64)> = guard
            .query_row(
                "SELECT actor, role, token_hash, revoked FROM api_tokens WHERE token_id = ?1",
                params![token_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(map_db_err)?;

        let Some((actor_str, role_str, hash_str, revoked)) = row else {
            return Err(VaultError::Unauthorized("invalid bearer token".into()));
        };
        if revoked != 0 {
            return Err(VaultError::Unauthorized("bearer token revoked".into()));
        }
        let parsed = PasswordHash::new(&hash_str)
            .map_err(|e| VaultError::Database(format!("stored password hash invalid: {e}")))?;
        Argon2::default()
            .verify_password(raw_token.as_bytes(), &parsed)
            .map_err(|_| VaultError::Unauthorized("invalid bearer token".into()))?;

        Ok(AuthPrincipal {
            actor: ActorId::new(actor_str)?,
            role: Role::parse(&role_str)?,
        })
    }

    fn lock_conn(&self) -> VaultResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| VaultError::Database("database mutex poisoned".into()))
    }
}

fn token_lookup_key(raw_token: &str) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"med-vault/token-id/v1");
    h.update(raw_token.as_bytes());
    let hex = h.finalize().to_hex();
    hex[..32].to_string()
}

fn insert_case_tx(tx: &Transaction<'_>, record: &CaseRecord) -> VaultResult<()> {
    let exists: Option<String> = tx
        .query_row(
            "SELECT case_id FROM cases WHERE case_id = ?1",
            params![record.case_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_db_err)?;
    if exists.is_none() {
        tx.execute(
            "INSERT INTO cases (case_id, external_ref, modality, description, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                record.case_id.as_str(),
                record.external_ref,
                record.modality,
                record.description,
                record.created_at,
            ],
        )
        .map_err(map_db_err)?;
    }
    Ok(())
}

fn insert_commit_tx(tx: &Transaction<'_>, commit: &CommitRecord) -> VaultResult<()> {
    let exists: Option<String> = tx
        .query_row(
            "SELECT commit_id FROM commits WHERE commit_id = ?1",
            params![commit.commit_id.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_db_err)?;
    if exists.is_some() {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO commits
         (commit_id, case_id, volume_id, roi_set_id, edit_log_id, author, message, tool_version, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            commit.commit_id.as_str(),
            commit.case_id.as_str(),
            commit.volume_id.as_str(),
            commit.roi_set_id.as_str(),
            commit.edit_log_id.as_ref().map(|e| e.as_str()),
            commit.author.as_str(),
            commit.message,
            commit.tool_version,
            commit.created_at,
        ],
    )
    .map_err(map_db_err)?;

    for (ord, parent_id) in commit.parents.iter().enumerate() {
        tx.execute(
            "INSERT INTO commit_parents (commit_id, parent_id, ord) VALUES (?1, ?2, ?3)",
            params![commit.commit_id.as_str(), parent_id.as_str(), ord as i64],
        )
        .map_err(map_db_err)?;
    }

    for roi in &commit.rois {
        tx.execute(
            "INSERT INTO commit_rois
             (commit_id, roi_id, name, rt_type, authoritative_kind, authoritative_blob, volume_cc, voxel_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                commit.commit_id.as_str(),
                roi.roi_id.0 as i64,
                roi.name,
                roi.rt_type.as_dicom_str(),
                rep_to_str(roi.authoritative_kind),
                roi.authoritative_blob.as_str(),
                roi.volume_cc,
                roi.voxel_count as i64,
            ],
        )
        .map_err(map_db_err)?;
    }
    Ok(())
}

fn set_branch_head_tx(
    tx: &Transaction<'_>,
    case_id: &CaseId,
    branch: &BranchName,
    head_commit_id: &CommitId,
    updated_at: i64,
) -> VaultResult<()> {
    tx.execute(
        "INSERT INTO branches (case_id, name, head_commit_id, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(case_id, name) DO UPDATE SET
            head_commit_id = excluded.head_commit_id,
            updated_at = excluded.updated_at",
        params![
            case_id.as_str(),
            branch.as_str(),
            head_commit_id.as_str(),
            updated_at,
        ],
    )
    .map_err(map_db_err)?;
    Ok(())
}

fn insert_provenance_edge_tx(tx: &Transaction<'_>, edge: &ProvenanceEdge) -> VaultResult<()> {
    let meta_json = serde_json::to_string(&edge.metadata)
        .map_err(|e| VaultError::Serialization(e.to_string()))?;
    let existing: Option<i64> = tx
        .query_row(
            "SELECT edge_id FROM provenance_edges
             WHERE src_id = ?1 AND dst_id = ?2 AND edge_kind = ?3",
            params![edge.src_id, edge.dst_id, edge.edge_kind.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_db_err)?;
    if existing.is_none() {
        tx.execute(
            "INSERT INTO provenance_edges (src_id, dst_id, edge_kind, metadata_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                edge.src_id,
                edge.dst_id,
                edge.edge_kind.as_str(),
                meta_json,
                edge.created_at,
            ],
        )
        .map_err(map_db_err)?;
    }
    Ok(())
}

fn append_audit_tx(
    tx: &Transaction<'_>,
    actor: &str,
    action: &str,
    target_id: &str,
    detail: &serde_json::Value,
    created_at: i64,
) -> VaultResult<()> {
    let prev_hash: String = tx
        .query_row(
            "SELECT entry_hash FROM audit_log ORDER BY seq DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(map_db_err)?
        .unwrap_or_else(|| GENESIS_AUDIT_HASH.to_string());
    let detail_json =
        serde_json::to_string(detail).map_err(|e| VaultError::Serialization(e.to_string()))?;
    let entry_hash = compute_audit_hash(
        &prev_hash,
        actor,
        action,
        target_id,
        &detail_json,
        created_at,
    );
    tx.execute(
        "INSERT INTO audit_log (prev_hash, entry_hash, actor, action, target_id, detail_json, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            prev_hash,
            entry_hash,
            actor,
            action,
            target_id,
            detail_json,
            created_at,
        ],
    )
    .map_err(map_db_err)?;
    Ok(())
}

fn compute_audit_hash(
    prev_hash: &str,
    actor: &str,
    action: &str,
    target_id: &str,
    detail_json: &str,
    created_at: i64,
) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"med-vault/audit/v1");
    for s in [prev_hash, actor, action, target_id, detail_json] {
        h.update(&(s.len() as u64).to_le_bytes());
        h.update(s.as_bytes());
    }
    h.update(&created_at.to_le_bytes());
    h.finalize().to_hex().to_string()
}

fn load_commit_conn(conn: &Connection, commit_id: &CommitId) -> VaultResult<Option<CommitRecord>> {
    type CommitBaseRow = (
        String,
        String,
        String,
        Option<String>,
        String,
        String,
        String,
        i64,
    );
    let base: Option<CommitBaseRow> = conn
        .query_row(
            "SELECT case_id, volume_id, roi_set_id, edit_log_id, author, message, tool_version, created_at
             FROM commits WHERE commit_id = ?1",
            params![commit_id.as_str()],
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
        case_id,
        volume_id,
        roi_set_id,
        edit_log_id,
        author,
        message,
        tool_version,
        created_at,
    )) = base
    else {
        return Ok(None);
    };

    let mut parent_stmt = conn
        .prepare("SELECT parent_id FROM commit_parents WHERE commit_id = ?1 ORDER BY ord ASC")
        .map_err(map_db_err)?;
    let parent_rows = parent_stmt
        .query_map(params![commit_id.as_str()], |row| row.get::<_, String>(0))
        .map_err(map_db_err)?;
    let mut parents = Vec::new();
    for pr in parent_rows {
        parents.push(CommitId::parse(pr.map_err(map_db_err)?)?);
    }

    let mut roi_stmt = conn
        .prepare(
            "SELECT roi_id, name, rt_type, authoritative_kind, authoritative_blob, volume_cc, voxel_count
             FROM commit_rois WHERE commit_id = ?1 ORDER BY roi_id ASC",
        )
        .map_err(map_db_err)?;
    let roi_rows = roi_stmt
        .query_map(params![commit_id.as_str()], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, f64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })
        .map_err(map_db_err)?;
    let mut rois = Vec::new();
    for rr in roi_rows {
        let (rid, name, rt, auth_kind, auth_blob, volume_cc, voxel_count) =
            rr.map_err(map_db_err)?;
        rois.push(CommitRoiSummary {
            roi_id: RoiId(rid as u32),
            name,
            rt_type: RtRoiType::from_dicom_str(&rt),
            authoritative_kind: str_to_rep(&auth_kind)?,
            authoritative_blob: ObjectId::parse(auth_blob)?,
            volume_cc,
            voxel_count: voxel_count as usize,
        });
    }

    Ok(Some(CommitRecord {
        commit_id: commit_id.clone(),
        case_id: CaseId::new(case_id)?,
        parents,
        volume_id: ObjectId::parse(volume_id)?,
        roi_set_id: ObjectId::parse(roi_set_id)?,
        edit_log_id: edit_log_id.map(ObjectId::parse).transpose()?,
        author: ActorId::new(author)?,
        message,
        tool_version,
        created_at,
        rois,
    }))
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

fn map_branch_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String, i64)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn rep_to_str(kind: RepresentationKind) -> &'static str {
    match kind {
        RepresentationKind::Voxel => "voxel",
        RepresentationKind::Contour => "contour",
        RepresentationKind::Mesh => "mesh",
    }
}

fn str_to_rep(raw: &str) -> VaultResult<RepresentationKind> {
    match raw {
        "voxel" => Ok(RepresentationKind::Voxel),
        "contour" => Ok(RepresentationKind::Contour),
        "mesh" => Ok(RepresentationKind::Mesh),
        other => Err(VaultError::Database(format!(
            "unknown representation kind in DB: {other}"
        ))),
    }
}

fn map_db_err(err: rusqlite::Error) -> VaultError {
    let msg = err.to_string();
    if msg.contains("immutable record:") {
        VaultError::Immutable(msg)
    } else {
        VaultError::Database(msg)
    }
}
