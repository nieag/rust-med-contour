use std::collections::HashSet;

use med_cas::{CasError, CasHash, CasStore};
use med_core::{ImageVolume, VolumeGeometry};
use med_roi::{ContourSet, RepresentationKind, RoiSet, RoiStructure, TriangleMesh, VoxelMask};
use serde::Serialize;
use serde::de::DeserializeOwned;

use med_vault_types::{
    BlobKind, CommitRoiSummary, ObjectId, RoiSetSnapshot, RoiSnapshotEntry, VaultError,
    VaultResult, VolumeManifest,
};

const SLICES_PER_CHUNK: usize = 32;

/// Maps a `CasError` into a `VaultError`.
pub fn map_cas_err(err: CasError) -> VaultError {
    match err {
        CasError::NotFound(h) => VaultError::NotFound(format!("CAS blob {h}")),
        CasError::Corrupted { hash, detail } => {
            VaultError::Corrupted(format!("CAS blob {hash}: {detail}"))
        }
        CasError::TagMismatch {
            hash,
            expected,
            actual,
        } => VaultError::Corrupted(format!(
            "CAS tag mismatch for {hash}: expected {expected}, got {actual}"
        )),
        CasError::InvalidHash(msg) | CasError::InvalidFrame(msg) => VaultError::Corrupted(msg),
        CasError::Io(e) => VaultError::Io(e),
    }
}

/// Converts a validated `ObjectId` into a `CasHash`.
pub fn to_cas_hash(id: &ObjectId) -> VaultResult<CasHash> {
    CasHash::from_hex(id.as_str()).map_err(map_cas_err)
}

/// Converts a `CasHash` into an `ObjectId`.
pub fn to_object_id(hash: &CasHash) -> ObjectId {
    ObjectId::from_bytes(hash.as_bytes())
}

/// Stores an `ImageVolume` as chunked axial slabs plus a `VolumeManifest` blob.
pub fn store_volume(cas: &CasStore, volume: &ImageVolume) -> VaultResult<ObjectId> {
    volume.geometry.validate()?;
    let [nx, ny, nz] = volume.geometry.dims;
    let slice_voxels = nx * ny;
    let mut chunk_ids = Vec::with_capacity(nz.div_ceil(SLICES_PER_CHUNK));

    let mut k_start = 0usize;
    while k_start < nz {
        let k_end = (k_start + SLICES_PER_CHUNK).min(nz);
        let start_idx = k_start * slice_voxels;
        let end_idx = k_end * slice_voxels;
        let mut raw = Vec::with_capacity((end_idx - start_idx) * 4);
        for &val in &volume.voxels[start_idx..end_idx] {
            let canonical = canonical_f32(val);
            raw.extend_from_slice(&canonical.to_le_bytes());
        }
        let chunk_hash = cas
            .put(BlobKind::VolumeChunk.tag(), &raw)
            .map_err(map_cas_err)?;
        chunk_ids.push(to_object_id(&chunk_hash));
        k_start = k_end;
    }

    let manifest = VolumeManifest {
        geometry: volume.geometry.clone(),
        modality: volume.modality.clone(),
        series_description: volume.series_description.clone(),
        slices_per_chunk: SLICES_PER_CHUNK,
        chunk_ids,
    };
    store_json(cas, BlobKind::VolumeManifest, &manifest)
}

/// Loads and verifies an `ImageVolume` from its `VolumeManifest` `ObjectId`.
pub fn load_volume(cas: &CasStore, manifest_id: &ObjectId) -> VaultResult<ImageVolume> {
    let manifest: VolumeManifest = load_json(cas, BlobKind::VolumeManifest, manifest_id)?;
    manifest.geometry.validate()?;
    let total = manifest.geometry.voxel_count();
    let mut voxels = Vec::with_capacity(total);

    for chunk_id in &manifest.chunk_ids {
        let hash = to_cas_hash(chunk_id)?;
        let raw = cas
            .get(&hash, BlobKind::VolumeChunk.tag())
            .map_err(map_cas_err)?;
        if raw.len() % 4 != 0 {
            return Err(VaultError::Corrupted(format!(
                "volume chunk {chunk_id} byte length {} is not a multiple of 4",
                raw.len()
            )));
        }
        for bytes in raw.chunks_exact(4) {
            let mut arr = [0u8; 4];
            arr.copy_from_slice(bytes);
            voxels.push(f32::from_le_bytes(arr));
        }
    }

    Ok(ImageVolume::new(
        manifest.geometry,
        voxels,
        manifest.modality,
        manifest.series_description,
    )?)
}

/// Persists every ROI's authoritative backend in CAS and returns `(snapshot_id, roi_summaries)`.
pub fn store_roi_set(
    cas: &CasStore,
    rois: &mut RoiSet,
    geom: &VolumeGeometry,
) -> VaultResult<(ObjectId, Vec<CommitRoiSummary>)> {
    let mut entries = Vec::with_capacity(rois.rois.len());
    let mut summaries = Vec::with_capacity(rois.rois.len());

    for roi in &mut rois.rois {
        let auth_blob = match roi.authoritative {
            RepresentationKind::Voxel => {
                let mask = roi.ensure_voxel(geom)?;
                store_json(cas, BlobKind::VoxelMask, mask)?
            }
            RepresentationKind::Contour => {
                let contours = roi.ensure_contour(geom)?;
                store_json(cas, BlobKind::ContourSet, contours)?
            }
            RepresentationKind::Mesh => {
                let mesh = roi.ensure_mesh(geom)?;
                store_json(cas, BlobKind::TriangleMesh, mesh)?
            }
        };
        let metrics = roi.metrics(geom)?;
        let voxel_count = if roi.authoritative == RepresentationKind::Voxel {
            metrics.voxel_count
        } else {
            0
        };
        entries.push(RoiSnapshotEntry {
            roi_id: roi.id,
            metadata: roi.metadata.clone(),
            authoritative: roi.authoritative,
            authoritative_blob: auth_blob.clone(),
            generation: roi.generation,
            metrics,
        });
        summaries.push(CommitRoiSummary {
            roi_id: roi.id,
            name: roi.metadata.name.clone(),
            rt_type: roi.metadata.rt_type,
            authoritative_kind: roi.authoritative,
            authoritative_blob: auth_blob,
            volume_cc: metrics.volume_cc,
            voxel_count,
        });
    }

    let snapshot = RoiSetSnapshot {
        entries,
        next_id: rois.next_id(),
    };
    let snapshot_id = store_json(cas, BlobKind::RoiSetSnapshot, &snapshot)?;
    Ok((snapshot_id, summaries))
}

/// Reconstructs a `RoiSet` from a `RoiSetSnapshot` stored in CAS.
pub fn load_roi_set(cas: &CasStore, snapshot_id: &ObjectId) -> VaultResult<RoiSet> {
    let snapshot: RoiSetSnapshot = load_json(cas, BlobKind::RoiSetSnapshot, snapshot_id)?;
    let mut rois = Vec::with_capacity(snapshot.entries.len());
    for entry in snapshot.entries {
        let mut structure = match entry.authoritative {
            RepresentationKind::Voxel => {
                let mask: VoxelMask =
                    load_json(cas, BlobKind::VoxelMask, &entry.authoritative_blob)?;
                RoiStructure::from_voxel(entry.roi_id, entry.metadata, mask)
            }
            RepresentationKind::Contour => {
                let contours: ContourSet =
                    load_json(cas, BlobKind::ContourSet, &entry.authoritative_blob)?;
                RoiStructure::from_contour(entry.roi_id, entry.metadata, contours)
            }
            RepresentationKind::Mesh => {
                let mesh: TriangleMesh =
                    load_json(cas, BlobKind::TriangleMesh, &entry.authoritative_blob)?;
                RoiStructure::from_mesh(entry.roi_id, entry.metadata, mesh)
            }
        };
        structure.generation = entry.generation;
        rois.push(structure);
    }
    Ok(RoiSet::from_parts(rois, snapshot.next_id))
}

/// Rasterizes an ROI into a `VoxelMask` aligned with `geom` and stores it in CAS.
pub fn ensure_rasterized_mask_blob(
    cas: &CasStore,
    roi: &mut RoiStructure,
    geom: &VolumeGeometry,
    authoritative_blob: &ObjectId,
) -> VaultResult<(ObjectId, f64, usize)> {
    let is_voxel = roi.authoritative == RepresentationKind::Voxel;
    let raw_mask = roi.ensure_voxel(geom)?;
    let aligned_mask;
    let (mask, resampled) = if raw_mask.geometry != *geom {
        aligned_mask = raw_mask.resample_to(geom)?;
        (&aligned_mask, true)
    } else {
        (raw_mask, false)
    };
    let voxel_count = mask.count_ones();
    let volume_cc = mask.volume_cc();
    let blob_id = if is_voxel && !resampled {
        authoritative_blob.clone()
    } else {
        store_json(cas, BlobKind::VoxelMask, mask)?
    };
    Ok((blob_id, volume_cc, voxel_count))
}

/// Loads a `VoxelMask` blob from CAS.
pub fn load_voxel_mask(cas: &CasStore, mask_blob: &ObjectId) -> VaultResult<VoxelMask> {
    load_json(cas, BlobKind::VoxelMask, mask_blob)
}

/// Stores an optional edit command log as a JSON CAS blob.
pub fn store_edit_log(cas: &CasStore, commands: &[serde_json::Value]) -> VaultResult<ObjectId> {
    store_json(cas, BlobKind::EditLog, &commands)
}

/// Loads an edit command log JSON array from CAS.
pub fn load_edit_log(cas: &CasStore, log_id: &ObjectId) -> VaultResult<Vec<serde_json::Value>> {
    load_json(cas, BlobKind::EditLog, log_id)
}

/// Collects all CAS `ObjectId`s reachable from a volume manifest (manifest + every chunk).
pub fn collect_volume_objects(
    cas: &CasStore,
    volume_id: &ObjectId,
) -> VaultResult<HashSet<ObjectId>> {
    let manifest: VolumeManifest = load_json(cas, BlobKind::VolumeManifest, volume_id)?;
    let mut set = HashSet::with_capacity(1 + manifest.chunk_ids.len());
    set.insert(volume_id.clone());
    for cid in manifest.chunk_ids {
        set.insert(cid);
    }
    Ok(set)
}

/// Serializes any value canonically as JSON into CAS under `kind`.
pub fn store_json<T: Serialize>(
    cas: &CasStore,
    kind: BlobKind,
    value: &T,
) -> VaultResult<ObjectId> {
    let bytes = serde_json::to_vec(value).map_err(|e| VaultError::Serialization(e.to_string()))?;
    let hash = cas.put(kind.tag(), &bytes).map_err(map_cas_err)?;
    Ok(to_object_id(&hash))
}

/// Loads and deserializes a JSON blob from CAS under `kind`, verifying its BLAKE3 hash.
pub fn load_json<T: DeserializeOwned>(
    cas: &CasStore,
    kind: BlobKind,
    id: &ObjectId,
) -> VaultResult<T> {
    let hash = to_cas_hash(id)?;
    let bytes = cas.get(&hash, kind.tag()).map_err(map_cas_err)?;
    serde_json::from_slice(&bytes).map_err(|e| VaultError::Serialization(e.to_string()))
}

fn canonical_f32(v: f32) -> f32 {
    if v == 0.0 {
        0.0f32
    } else if v.is_nan() {
        f32::from_bits(0x7fc0_0000)
    } else {
        v
    }
}
