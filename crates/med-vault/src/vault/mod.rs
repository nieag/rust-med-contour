mod admin;
mod commits;
mod locks;
mod sync;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::SigningKey;
use med_cas::CasStore;
use med_core::ImageVolume;
use med_roi::RoiSet;
use med_vault_types::{
    ActorId, BranchName, CaseId, CaseRecord, CommitId, CommitRecord, ObjectId, ProvenanceEdgeKind,
    VaultError, VaultResult,
};
use rand::RngCore;
use rand::rngs::OsRng;

use crate::codec::{map_cas_err, to_cas_hash};
use crate::db::MetadataDb;

pub const TOOL_VERSION: &str = concat!("med-vault/", env!("CARGO_PKG_VERSION"));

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
}

fn obj_to_hash(obj: &ObjectId) -> VaultResult<med_cas::CasHash> {
    to_cas_hash(obj)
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
