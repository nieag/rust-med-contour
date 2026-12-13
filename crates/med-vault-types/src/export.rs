use serde::{Deserialize, Serialize};

use med_roi::{RepresentationKind, RoiId, RtRoiType};

use crate::ids::{ActorId, CaseId, CommitId, LockId, ObjectId, ReleaseId};

/// Provenance and checksum metadata for an exported rasterized image volume.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchVolumeEntry {
    pub object_id: ObjectId,
    pub dims: [usize; 3],
    pub spacing_mm: [f64; 3],
    pub origin_lps: [f64; 3],
    pub modality: String,
    pub file: String,
    pub file_blake3: String,
}

/// Provenance and checksum metadata for one exported rasterized ROI mask.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchRoiEntry {
    pub roi_id: RoiId,
    pub name: String,
    pub rt_type: RtRoiType,
    pub label_index: u16,
    pub authoritative_kind: RepresentationKind,
    pub authoritative_object_id: ObjectId,
    pub rasterized_mask_object_id: ObjectId,
    pub volume_cc: f64,
    pub voxel_count: usize,
    pub file: String,
    pub file_blake3: String,
}

/// Manifest written alongside exported NIfTI volumes for a locked commit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchManifest {
    pub lock_id: LockId,
    pub case_id: CaseId,
    pub commit_id: CommitId,
    pub merkle_root: ObjectId,
    pub locked_by: ActorId,
    pub locked_at: i64,
    pub tool_version: String,
    pub labels_file: String,
    pub labels_file_blake3: String,
    pub volume: FetchVolumeEntry,
    pub rois: Vec<FetchRoiEntry>,
    pub parent_commits: Vec<CommitId>,
}

/// One exported case entry inside a `ReleaseFetchManifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseCaseSummary {
    pub case_id: CaseId,
    pub lock_id: LockId,
    pub commit_id: CommitId,
    pub merkle_root: ObjectId,
    pub relative_dir: String,
    pub manifest_blake3: String,
}

/// Top-level manifest written when exporting an entire locked release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseFetchManifest {
    pub release_id: ReleaseId,
    pub description: String,
    pub created_by: ActorId,
    pub merkle_root: ObjectId,
    pub created_at: i64,
    pub cases: Vec<ReleaseCaseSummary>,
}
