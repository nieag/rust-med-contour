mod audit;
mod cases;
mod commits;
mod locks;
mod tokens;

use std::fmt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use med_roi::RepresentationKind;
use med_vault_types::{ActorId, Role, VaultError, VaultResult};
use rusqlite::Connection;

const SCHEMA_SQL: &str = include_str!("schema.sql");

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

    pub fn lock_conn(&self) -> VaultResult<MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| VaultError::Database("database mutex poisoned".into()))
    }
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
