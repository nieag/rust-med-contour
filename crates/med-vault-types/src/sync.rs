use serde::{Deserialize, Serialize};

use crate::ids::{ActorId, BranchName, CaseId, CommitId, LockId, ObjectId, ReleaseId};
use crate::model::{
    BranchRef, CaseRecord, CommitRecord, LockRecord, ProvenanceEdge, ReleaseRecord, Role,
};

/// Client-to-server negotiation request advertising known commits and optionally filtering by case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncNegotiateRequest {
    pub case_id: Option<CaseId>,
    pub known_commits: Vec<CommitId>,
    pub known_locks: Vec<LockId>,
    pub known_releases: Vec<ReleaseId>,
}

/// Server-to-client response listing branches and missing immutable metadata records to pull.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncNegotiateResponse {
    pub cases: Vec<CaseRecord>,
    pub branches: Vec<BranchRef>,
    pub missing_commits: Vec<CommitRecord>,
    pub missing_locks: Vec<LockRecord>,
    pub missing_releases: Vec<ReleaseRecord>,
    pub provenance_edges: Vec<ProvenanceEdge>,
}

/// Query asking which `ObjectId` blobs the receiver still needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncMissingBlobsRequest {
    pub object_ids: Vec<ObjectId>,
}

/// Subset of requested `ObjectId`s missing on the receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncMissingBlobsResponse {
    pub missing: Vec<ObjectId>,
}

/// Atomic push payload containing case metadata, new immutable commits, provenance, and CAS branch ref.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncPushRequest {
    pub case: CaseRecord,
    pub branch: BranchName,
    pub expected_head: Option<CommitId>,
    pub new_head: CommitId,
    pub commits: Vec<CommitRecord>,
    pub provenance_edges: Vec<ProvenanceEdge>,
}

/// Outcome of a `SyncPushRequest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncPushStatus {
    Updated,
    Conflict,
}

/// Response returned after attempting a CAS branch push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPushResponse {
    pub status: SyncPushStatus,
    pub branch: BranchName,
    pub server_head: Option<CommitId>,
    pub accepted_commits: usize,
}

/// Request to lock an existing commit on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateLockRequest {
    pub commit_id: CommitId,
    pub reason: String,
    pub lock_id: Option<LockId>,
}

/// Request to create a named release from existing locked versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateReleaseRequest {
    pub release_id: ReleaseId,
    pub description: String,
    pub lock_ids: Vec<LockId>,
}

/// Request to mint a new API bearer token for an actor and role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTokenRequest {
    pub actor: ActorId,
    pub role: Role,
    pub label: String,
}

/// Newly created API token (plaintext secret returned once on creation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTokenResponse {
    pub actor: ActorId,
    pub role: Role,
    pub token: String,
}

/// Detailed commit view including provenance edges and locks targeting the commit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommitDetailResponse {
    pub commit: CommitRecord,
    pub locks: Vec<LockRecord>,
    pub provenance: Vec<ProvenanceEdge>,
}

/// Request to upload and commit an editor session snapshot (NIfTI volume + RTSTRUCT ROIs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UploadCommitRequest {
    pub branch: BranchName,
    pub expected_branch_head: Option<CommitId>,
    pub parents: Vec<CommitId>,
    pub message: String,
    pub modality: Option<String>,
    pub description: Option<String>,
    pub reuse_volume_from_commit: Option<CommitId>,
    pub nifti_gz_b64: Option<String>,
    pub rtstruct_b64: Option<String>,
    pub edit_commands: Vec<serde_json::Value>,
}

/// Health, counts, and integrity summary for a vault instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultStatus {
    pub cases: usize,
    pub commits: usize,
    pub branches: usize,
    pub locks: usize,
    pub releases: usize,
    pub hot_blobs: usize,
    pub worm_blobs: usize,
    pub hot_bytes: u64,
    pub worm_bytes: u64,
    pub audit_entries: usize,
    pub audit_chain_valid: bool,
    pub signer_pubkey: Option<String>,
}

/// Live WebSocket collaboration room summary included in hub catalog responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubRoomSnapshot {
    pub case_id: CaseId,
    pub peer_count: usize,
    pub peer_actors: Vec<ActorId>,
    pub pending_commands: usize,
}

/// Aggregated case metadata, latest commit/ROIs, lockdown status, and live activity for the Vault Hub.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubCaseEntry {
    pub case: CaseRecord,
    pub branches: Vec<BranchRef>,
    pub commit_count: usize,
    pub latest_commit: Option<CommitRecord>,
    pub lock_count: usize,
    pub latest_lock_id: Option<LockId>,
    pub release_ids: Vec<ReleaseId>,
    pub active_peers: Vec<ActorId>,
    pub pending_commands: usize,
    pub updated_at: i64,
}

/// Built-in deterministic phantom preset selectable when creating a server-side case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhantomPreset {
    Pelvis,
    Thorax,
    Calibration,
}

/// Request to generate and commit a deterministic synthetic phantom case on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatePhantomCaseRequest {
    pub branch: BranchName,
    pub kind: PhantomPreset,
    pub description: Option<String>,
    pub message: Option<String>,
}

/// Single-shot hub catalog snapshot powering search, filtering, and inspection across the vault.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HubCatalogResponse {
    pub status: VaultStatus,
    pub cases: Vec<HubCaseEntry>,
    pub locks: Vec<LockRecord>,
    pub releases: Vec<ReleaseRecord>,
    pub active_rooms: Vec<HubRoomSnapshot>,
}
