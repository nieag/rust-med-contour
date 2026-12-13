use serde::{Deserialize, Serialize};

use med_core::VolumeGeometry;
use med_roi::{RepresentationKind, RoiId, RoiMetadata, RoiMetrics, RtRoiType};

use crate::error::{VaultError, VaultResult};
use crate::ids::{ActorId, BranchName, CaseId, CommitId, LockId, ObjectId, ReleaseId};

/// Content-addressed blob type tags stored inside `med-cas`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum BlobKind {
    VolumeManifest = 1,
    VolumeChunk = 2,
    VoxelMask = 3,
    ContourSet = 4,
    TriangleMesh = 5,
    RoiSetSnapshot = 6,
    EditLog = 7,
    RawSource = 8,
}

impl BlobKind {
    pub const fn tag(self) -> u8 {
        self as u8
    }
}

/// Bricked manifest describing an immutable `ImageVolume` in CAS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeManifest {
    pub geometry: VolumeGeometry,
    pub modality: String,
    pub series_description: String,
    pub slices_per_chunk: usize,
    pub chunk_ids: Vec<ObjectId>,
}

/// Serialized entry for one `RoiStructure` inside a `RoiSetSnapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoiSnapshotEntry {
    pub roi_id: RoiId,
    pub metadata: RoiMetadata,
    pub authoritative: RepresentationKind,
    pub authoritative_blob: ObjectId,
    pub generation: u64,
    pub metrics: RoiMetrics,
}

/// Complete ordered ROI set snapshot stored in CAS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoiSetSnapshot {
    pub entries: Vec<RoiSnapshotEntry>,
    pub next_id: u32,
}

/// Top-level clinical study/series record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseRecord {
    pub case_id: CaseId,
    pub external_ref: Option<String>,
    pub modality: String,
    pub description: String,
    pub created_at: i64,
}

/// Denormalized ROI index row attached to a `CommitRecord`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitRoiSummary {
    pub roi_id: RoiId,
    pub name: String,
    pub rt_type: RtRoiType,
    pub authoritative_kind: RepresentationKind,
    pub authoritative_blob: ObjectId,
    pub volume_cc: f64,
    pub voxel_count: usize,
}

/// Immutable Merkle-DAG version snapshot for a case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitRecord {
    pub commit_id: CommitId,
    pub case_id: CaseId,
    pub parents: Vec<CommitId>,
    pub volume_id: ObjectId,
    pub roi_set_id: ObjectId,
    pub edit_log_id: Option<ObjectId>,
    pub author: ActorId,
    pub message: String,
    pub tool_version: String,
    pub created_at: i64,
    pub rois: Vec<CommitRoiSummary>,
}

/// Mutable branch pointer referencing an immutable `CommitId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchRef {
    pub case_id: CaseId,
    pub name: BranchName,
    pub head_commit_id: CommitId,
    pub updated_at: i64,
}

/// Rasterized and authoritative blob pins captured at lockdown time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockRoiPin {
    pub roi_id: RoiId,
    pub name: String,
    pub rt_type: RtRoiType,
    pub authoritative_kind: RepresentationKind,
    pub authoritative_blob: ObjectId,
    pub rasterized_mask_blob: ObjectId,
    pub volume_cc: f64,
    pub voxel_count: usize,
}

/// Irreversible cryptographic version lockdown record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockRecord {
    pub lock_id: LockId,
    pub commit_id: CommitId,
    pub case_id: CaseId,
    pub merkle_root: ObjectId,
    pub locked_by: ActorId,
    pub reason: String,
    pub signature: Option<String>,
    pub signer_pubkey: Option<String>,
    pub locked_at: i64,
    pub pinned_rois: Vec<LockRoiPin>,
}

/// Named collection of locked case versions for downstream ML/analysis export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseRecord {
    pub release_id: ReleaseId,
    pub description: String,
    pub created_by: ActorId,
    pub merkle_root: ObjectId,
    pub created_at: i64,
    pub lock_ids: Vec<LockId>,
}

/// Typed relationship in the end-to-end provenance graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProvenanceEdgeKind {
    ImportedFrom,
    PredictedBy,
    EditedFrom,
    MergedFrom,
    LockedAs,
    IncludedInRelease,
    ExportedTo,
}

impl ProvenanceEdgeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ImportedFrom => "imported_from",
            Self::PredictedBy => "predicted_by",
            Self::EditedFrom => "edited_from",
            Self::MergedFrom => "merged_from",
            Self::LockedAs => "locked_as",
            Self::IncludedInRelease => "included_in_release",
            Self::ExportedTo => "exported_to",
        }
    }

    pub fn parse(raw: &str) -> VaultResult<Self> {
        match raw {
            "imported_from" => Ok(Self::ImportedFrom),
            "predicted_by" => Ok(Self::PredictedBy),
            "edited_from" => Ok(Self::EditedFrom),
            "merged_from" => Ok(Self::MergedFrom),
            "locked_as" => Ok(Self::LockedAs),
            "included_in_release" => Ok(Self::IncludedInRelease),
            "exported_to" => Ok(Self::ExportedTo),
            other => Err(VaultError::InvalidInput(format!(
                "unknown provenance edge kind: {other}"
            ))),
        }
    }
}

/// Directed provenance edge connecting commits, locks, releases, or external artifacts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProvenanceEdge {
    pub edge_id: i64,
    pub src_id: String,
    pub dst_id: String,
    pub edge_kind: ProvenanceEdgeKind,
    pub metadata: serde_json::Value,
    pub created_at: i64,
}

/// Hash-chained tamper-evident audit log entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub seq: i64,
    pub prev_hash: String,
    pub entry_hash: String,
    pub actor: String,
    pub action: String,
    pub target_id: String,
    pub detail: serde_json::Value,
    pub created_at: i64,
}

/// Role-based access control level for vault server APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Viewer = 1,
    Editor = 2,
    Reviewer = 3,
    Admin = 4,
}

impl Role {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Editor => "editor",
            Self::Reviewer => "reviewer",
            Self::Admin => "admin",
        }
    }

    pub fn parse(raw: &str) -> VaultResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "viewer" => Ok(Self::Viewer),
            "editor" => Ok(Self::Editor),
            "reviewer" => Ok(Self::Reviewer),
            "admin" => Ok(Self::Admin),
            other => Err(VaultError::InvalidInput(format!("unknown role: {other}"))),
        }
    }

    pub fn has_at_least(self, required: Self) -> bool {
        self >= required
    }
}

/// Borrowed fields hashed deterministically into a `CommitId`.
#[derive(Debug, Clone, Copy)]
pub struct CommitHashInput<'a> {
    pub case_id: &'a CaseId,
    pub parents: &'a [CommitId],
    pub volume_id: &'a ObjectId,
    pub roi_set_id: &'a ObjectId,
    pub edit_log_id: Option<&'a ObjectId>,
    pub author: &'a ActorId,
    pub message: &'a str,
    pub tool_version: &'a str,
    pub created_at: i64,
}

/// Computes the deterministic content-addressed `CommitId` for a commit payload.
pub fn compute_commit_id(input: &CommitHashInput<'_>) -> CommitId {
    let mut h = blake3::Hasher::new();
    h.update(b"med-vault/commit/v1");
    hash_str(&mut h, input.case_id.as_str());
    h.update(&(input.parents.len() as u64).to_le_bytes());
    for p in input.parents {
        hash_str(&mut h, p.as_str());
    }
    hash_str(&mut h, input.volume_id.as_str());
    hash_str(&mut h, input.roi_set_id.as_str());
    match input.edit_log_id {
        Some(eid) => {
            h.update(&[1]);
            hash_str(&mut h, eid.as_str());
        }
        None => {
            h.update(&[0]);
        }
    }
    hash_str(&mut h, input.author.as_str());
    hash_str(&mut h, input.message);
    hash_str(&mut h, input.tool_version);
    h.update(&input.created_at.to_le_bytes());
    CommitId::from_bytes(h.finalize().as_bytes())
}

/// Computes the canonical Merkle root sealing a locked commit and its pinned raster masks.
pub fn compute_lock_merkle_root(
    commit_id: &CommitId,
    volume_id: &ObjectId,
    pinned_rois: &[LockRoiPin],
) -> ObjectId {
    let mut sorted = pinned_rois.to_vec();
    sorted.sort_by_key(|r| r.roi_id);
    let mut h = blake3::Hasher::new();
    h.update(b"med-vault/lock/v1");
    hash_str(&mut h, commit_id.as_str());
    hash_str(&mut h, volume_id.as_str());
    h.update(&(sorted.len() as u64).to_le_bytes());
    for pin in &sorted {
        h.update(&pin.roi_id.0.to_le_bytes());
        hash_str(&mut h, &pin.name);
        hash_str(&mut h, pin.rt_type.as_dicom_str());
        hash_str(&mut h, pin.authoritative_kind.badge());
        hash_str(&mut h, pin.authoritative_blob.as_str());
        hash_str(&mut h, pin.rasterized_mask_blob.as_str());
    }
    ObjectId::from_bytes(h.finalize().as_bytes())
}

/// Computes the canonical Merkle root sealing a named release over sorted locks.
pub fn compute_release_merkle_root(locks: &[(CaseId, LockId, ObjectId)]) -> ObjectId {
    let mut sorted = locks.to_vec();
    sorted.sort_by(|a, b| a.1.cmp(&b.1));
    let mut h = blake3::Hasher::new();
    h.update(b"med-vault/release/v1");
    h.update(&(sorted.len() as u64).to_le_bytes());
    for (case_id, lock_id, root) in &sorted {
        hash_str(&mut h, case_id.as_str());
        hash_str(&mut h, lock_id.as_str());
        hash_str(&mut h, root.as_str());
    }
    ObjectId::from_bytes(h.finalize().as_bytes())
}

fn hash_str(h: &mut blake3::Hasher, s: &str) {
    h.update(&(s.len() as u64).to_le_bytes());
    h.update(s.as_bytes());
}
