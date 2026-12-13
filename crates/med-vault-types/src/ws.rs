use med_core::SlicePlane;
use serde::{Deserialize, Serialize};

use crate::ids::{ActorId, BranchName, CaseId, CommitId, LockId, ReleaseId};
use crate::model::Role;

/// Normalized viewport cursor position `[0.0, 1.0]` across the 2x2 quad stage.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CollabCursor {
    pub norm_x: f64,
    pub norm_y: f64,
}

/// Collaborator position in 3D anatomical/voxel space.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpatialPresence {
    pub crosshair_ijk: [usize; 3],
    pub lps: [f64; 3],
    pub plane: Option<SlicePlane>,
    pub slice_index: Option<usize>,
}

/// Ephemeral presence state for a collaborator connected to a case room.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerPresence {
    pub client_id: String,
    pub actor: ActorId,
    pub color: String,
    pub active_roi_id: Option<u32>,
    pub cursor: Option<CollabCursor>,
    #[serde(default)]
    pub spatial: Option<SpatialPresence>,
}

/// Uncommitted live `EditCommand` buffered in a case room for late-join catch-up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingCommand {
    pub seq: u64,
    pub client_id: String,
    pub actor: ActorId,
    pub command: serde_json::Value,
    pub timestamp_ms: i64,
}

/// WebSocket messages sent from editor clients to `med-vault-server`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientWsMessage {
    Auth {
        token: String,
    },
    JoinRoom {
        case_id: CaseId,
        base_commit_id: Option<CommitId>,
    },
    LeaveRoom,
    ApplyCommand {
        command: serde_json::Value,
    },
    Presence {
        active_roi_id: Option<u32>,
        cursor: Option<CollabCursor>,
        #[serde(default)]
        spatial: Option<SpatialPresence>,
    },
    Ping,
}

/// WebSocket messages broadcast from `med-vault-server` to connected clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerWsMessage {
    AuthOk {
        client_id: String,
        actor: ActorId,
        role: Role,
        color: String,
    },
    RoomState {
        case_id: CaseId,
        base_commit_id: Option<CommitId>,
        seq: u64,
        peers: Vec<PeerPresence>,
        pending_commands: Vec<PendingCommand>,
    },
    CommandApplied {
        case_id: CaseId,
        seq: u64,
        client_id: String,
        actor: ActorId,
        command: serde_json::Value,
        timestamp_ms: i64,
    },
    PresenceSnapshot {
        case_id: CaseId,
        peers: Vec<PeerPresence>,
    },
    BranchUpdated {
        case_id: CaseId,
        branch: BranchName,
        head_commit_id: CommitId,
        author: ActorId,
    },
    VersionLocked {
        case_id: CaseId,
        lock_id: LockId,
        commit_id: CommitId,
        locked_by: ActorId,
    },
    ReleaseCreated {
        release_id: ReleaseId,
        created_by: ActorId,
        lock_count: usize,
    },
    Error {
        message: String,
    },
    Pong,
}
