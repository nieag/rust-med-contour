import type { PhantomKind, RepresentationKind, RtRoiType, SlicePlane } from "./editor.ts";

export interface VaultStatus {
  cases: number;
  commits: number;
  branches: number;
  locks: number;
  releases: number;
  hot_blobs: number;
  worm_blobs: number;
  hot_bytes: number;
  worm_bytes: number;
  audit_entries: number;
  audit_chain_valid: boolean;
  signer_pubkey: string | null;
}

export interface VaultCase {
  case_id: string;
  external_ref: string | null;
  modality: string;
  description: string;
  created_at: number;
}

export interface VaultBranch {
  case_id: string;
  name: string;
  head_commit_id: string;
  updated_at: number;
}

export interface VaultCommitRoi {
  roi_id: number;
  name: string;
  rt_type: RtRoiType;
  authoritative_kind: RepresentationKind;
  authoritative_blob: string;
  volume_cc: number;
  voxel_count: number;
}

export interface VaultCommit {
  commit_id: string;
  case_id: string;
  parents: string[];
  volume_id: string;
  roi_set_id: string;
  edit_log_id: string | null;
  author: string;
  message: string;
  tool_version: string;
  created_at: number;
  rois: VaultCommitRoi[];
}

export interface VaultLockRoiPin {
  roi_id: number;
  name: string;
  rt_type: RtRoiType;
  authoritative_kind: RepresentationKind;
  authoritative_blob: string;
  rasterized_mask_blob: string;
  volume_cc: number;
  voxel_count: number;
}

export interface VaultLock {
  lock_id: string;
  commit_id: string;
  case_id: string;
  merkle_root: string;
  locked_by: string;
  reason: string;
  signature: string | null;
  signer_pubkey: string | null;
  locked_at: number;
  pinned_rois: VaultLockRoiPin[];
}

export interface VaultRelease {
  release_id: string;
  description: string;
  created_by: string;
  merkle_root: string;
  created_at: number;
  lock_ids: string[];
}

export interface VaultUploadCommitRequest {
  branch: string;
  expected_branch_head: string | null;
  parents: string[];
  message: string;
  modality: string | null;
  description: string | null;
  reuse_volume_from_commit: string | null;
  nifti_gz_b64: string | null;
  rtstruct_b64: string | null;
  edit_commands: unknown[];
}

export interface CreatePhantomCaseRequest {
  branch: string;
  kind: PhantomKind;
  description: string | null;
  message: string | null;
}

export interface VaultConnectionConfig {
  serverUrl: string;
  token: string;
}

export interface CollabCursor {
  norm_x: number;
  norm_y: number;
}

export interface SpatialPresence {
  crosshair_ijk: [number, number, number];
  lps: [number, number, number];
  plane: SlicePlane | null;
  slice_index: number | null;
}

export interface CollabPeer {
  client_id: string;
  actor: string;
  color: string;
  active_roi_id: number | null;
  cursor: CollabCursor | null;
  spatial?: SpatialPresence | null;
}

export interface PendingCollabCommand {
  seq: number;
  client_id: string;
  actor: string;
  command: unknown;
  timestamp_ms: number;
}

export type ClientWsMessage =
  | { type: "auth"; token: string }
  | { type: "join_room"; case_id: string; base_commit_id: string | null }
  | { type: "leave_room" }
  | { type: "apply_command"; command: unknown }
  | {
      type: "presence";
      active_roi_id: number | null;
      cursor: CollabCursor | null;
      spatial?: SpatialPresence | null;
    }
  | { type: "ping" };

export type ServerWsMessage =
  | { type: "auth_ok"; client_id: string; actor: string; role: string; color: string }
  | {
      type: "room_state";
      case_id: string;
      base_commit_id: string | null;
      seq: number;
      peers: CollabPeer[];
      pending_commands: PendingCollabCommand[];
    }
  | {
      type: "command_applied";
      case_id: string;
      seq: number;
      client_id: string;
      actor: string;
      command: unknown;
      timestamp_ms: number;
    }
  | { type: "presence_snapshot"; case_id: string; peers: CollabPeer[] }
  | {
      type: "branch_updated";
      case_id: string;
      branch: string;
      head_commit_id: string;
      author: string;
    }
  | {
      type: "version_locked";
      case_id: string;
      lock_id: string;
      commit_id: string;
      locked_by: string;
    }
  | {
      type: "release_created";
      release_id: string;
      created_by: string;
      lock_count: number;
    }
  | { type: "error"; message: string }
  | { type: "pong" };

export interface HubRoomSnapshot {
  case_id: string;
  peer_count: number;
  peer_actors: string[];
  pending_commands: number;
}

export interface HubCaseEntry {
  case: VaultCase;
  branches: VaultBranch[];
  commit_count: number;
  latest_commit: VaultCommit | null;
  lock_count: number;
  latest_lock_id: string | null;
  release_ids: string[];
  active_peers: string[];
  pending_commands: number;
  updated_at: number;
}

export interface HubCatalogResponse {
  status: VaultStatus;
  cases: HubCaseEntry[];
  locks: VaultLock[];
  releases: VaultRelease[];
  active_rooms: HubRoomSnapshot[];
}
