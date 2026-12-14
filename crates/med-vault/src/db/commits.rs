use med_roi::{RoiId, RtRoiType};
use med_vault_types::{
    ActorId, BranchName, BranchRef, CaseId, CommitId, CommitRecord, CommitRoiSummary, ObjectId,
    ProvenanceEdge, SyncPushRequest, VaultError, VaultResult,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::audit::{append_audit_tx, insert_provenance_edge_tx};
use super::cases::insert_case_tx;
use super::{MetadataDb, map_db_err, rep_to_str, str_to_rep};

impl MetadataDb {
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

pub fn load_commit_conn(
    conn: &Connection,
    commit_id: &CommitId,
) -> VaultResult<Option<CommitRecord>> {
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

fn map_branch_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, String, String, i64)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}
