use std::collections::HashSet;

use med_vault_types::{
    ActorId, AuditEntry, CommitId, ObjectId, ProvenanceEdge, ProvenanceEdgeKind, VaultError,
    VaultResult,
};
use rusqlite::{OptionalExtension, Transaction, params};

use super::commits::load_commit_conn;
use super::{DbCounts, MetadataDb, map_db_err};

const GENESIS_AUDIT_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

impl MetadataDb {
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
}

pub fn insert_provenance_edge_tx(tx: &Transaction<'_>, edge: &ProvenanceEdge) -> VaultResult<()> {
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

pub fn append_audit_tx(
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
