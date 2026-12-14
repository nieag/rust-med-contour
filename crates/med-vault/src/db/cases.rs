use med_vault_types::{CaseId, CaseRecord, VaultResult};
use rusqlite::{OptionalExtension, Transaction, params};

use super::{MetadataDb, map_db_err};

impl MetadataDb {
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
}

pub fn insert_case_tx(tx: &Transaction<'_>, record: &CaseRecord) -> VaultResult<()> {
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
