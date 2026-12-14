//! WASM-safe domain, provenance, lockdown, export, and sync protocol types for `med-vault`.
//!
//! Layer 2: depends strictly on `med-core` and `med-roi`.

mod error;
mod export;
mod ids;
mod model;
mod sync;
mod ws;

pub use error::{VaultError, VaultResult};
pub use export::{
    FetchManifest, FetchRoiEntry, FetchVolumeEntry, ReleaseCaseSummary, ReleaseFetchManifest,
};
pub use ids::{ActorId, BranchName, CaseId, CommitId, LockId, ObjectId, ReleaseId};
pub use model::{
    AuditEntry, BlobKind, BranchRef, CaseRecord, CommitHashInput, CommitRecord, CommitRoiSummary,
    LockRecord, LockRoiPin, ProvenanceEdge, ProvenanceEdgeKind, ReleaseRecord, RoiSetSnapshot,
    RoiSnapshotEntry, Role, VolumeManifest, compute_commit_id, compute_lock_merkle_root,
    compute_release_merkle_root,
};
pub use sync::{
    CommitDetailResponse, CreateLockRequest, CreatePhantomCaseRequest, CreateReleaseRequest,
    CreateTokenRequest, CreateTokenResponse, HubCaseEntry, HubCatalogResponse, HubRoomSnapshot,
    PhantomPreset, SyncMissingBlobsRequest, SyncMissingBlobsResponse, SyncNegotiateRequest,
    SyncNegotiateResponse, SyncPushRequest, SyncPushResponse, SyncPushStatus, UploadCommitRequest,
    VaultStatus,
};
pub use ws::{
    ClientWsMessage, CollabCursor, PeerPresence, PendingCommand, ServerWsMessage, SpatialPresence,
};
