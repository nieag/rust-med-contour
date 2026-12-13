use std::collections::HashSet;
use std::fs;
use std::path::Path;

use med_core::ImageVolume;
use med_io::{write_nifti_gz_bytes, write_nifti_mask_gz_bytes};
use med_vault_types::{
    FetchManifest, FetchRoiEntry, FetchVolumeEntry, LockId, ReleaseCaseSummary,
    ReleaseFetchManifest, ReleaseId, VaultError, VaultResult,
};

use crate::codec::{load_volume, load_voxel_mask};
use crate::vault::Vault;

/// Exports a locked commit as verified rasterized NIfTI volumes and `manifest.json`.
pub fn fetch_lock_to_dir(
    vault: &Vault,
    lock_id: &LockId,
    out_dir: impl AsRef<Path>,
) -> VaultResult<FetchManifest> {
    let out_dir = out_dir.as_ref();
    let lock = vault.verify_lock(lock_id)?;
    let commit = vault
        .get_commit(&lock.commit_id)?
        .ok_or_else(|| VaultError::NotFound(format!("commit '{}'", lock.commit_id)))?;
    let volume = load_volume(vault.cas(), &commit.volume_id)?;

    let masks_dir = out_dir.join("masks");
    fs::create_dir_all(&masks_dir)?;

    let vol_bytes = write_nifti_gz_bytes(&volume)?;
    let vol_hash = blake3::hash(&vol_bytes).to_hex().to_string();
    fs::write(out_dir.join("image.nii.gz"), &vol_bytes)?;

    let [nx, ny, nz] = volume.geometry.dims;
    let mut label_voxels = vec![0.0f32; volume.geometry.voxel_count()];
    let mut used_names = HashSet::new();
    let mut roi_entries = Vec::with_capacity(lock.pinned_rois.len());

    let mut sorted_pins = lock.pinned_rois.clone();
    sorted_pins.sort_by_key(|p| p.roi_id);

    for (idx, pin) in sorted_pins.iter().enumerate() {
        let label_index = (idx + 1) as u16;
        let raw_mask = load_voxel_mask(vault.cas(), &pin.rasterized_mask_blob)?;
        let mask = raw_mask.resample_to(&volume.geometry)?;
        let base_slug = sanitize_filename(&pin.name);
        let file_stem = if used_names.insert(base_slug.clone()) {
            base_slug
        } else {
            let unique = format!("{base_slug}_{}", pin.roi_id.0);
            used_names.insert(unique.clone());
            unique
        };
        let rel_path = format!("masks/{file_stem}.nii.gz");
        let mask_bytes = write_nifti_mask_gz_bytes(&mask, &volume.geometry)?;
        let mask_hash = blake3::hash(&mask_bytes).to_hex().to_string();
        fs::write(out_dir.join(&rel_path), &mask_bytes)?;

        for k in 0..nz {
            for j in 0..ny {
                for i in 0..nx {
                    if mask.get(i, j, k) {
                        let lin = volume.geometry.linear_index(i, j, k);
                        label_voxels[lin] = label_index as f32;
                    }
                }
            }
        }

        roi_entries.push(FetchRoiEntry {
            roi_id: pin.roi_id,
            name: pin.name.clone(),
            rt_type: pin.rt_type,
            label_index,
            authoritative_kind: pin.authoritative_kind,
            authoritative_object_id: pin.authoritative_blob.clone(),
            rasterized_mask_object_id: pin.rasterized_mask_blob.clone(),
            volume_cc: pin.volume_cc,
            voxel_count: pin.voxel_count,
            file: rel_path,
            file_blake3: mask_hash,
        });
    }

    let labels_vol = ImageVolume::new(
        volume.geometry.clone(),
        label_voxels,
        "SEG",
        "Combined ROI Labels",
    )?;
    let labels_bytes = write_nifti_gz_bytes(&labels_vol)?;
    let labels_hash = blake3::hash(&labels_bytes).to_hex().to_string();
    fs::write(out_dir.join("labels.nii.gz"), &labels_bytes)?;

    let manifest = FetchManifest {
        lock_id: lock.lock_id.clone(),
        case_id: lock.case_id.clone(),
        commit_id: lock.commit_id.clone(),
        merkle_root: lock.merkle_root.clone(),
        locked_by: lock.locked_by.clone(),
        locked_at: lock.locked_at,
        tool_version: commit.tool_version,
        labels_file: "labels.nii.gz".to_string(),
        labels_file_blake3: labels_hash,
        volume: FetchVolumeEntry {
            object_id: commit.volume_id,
            dims: volume.geometry.dims,
            spacing_mm: volume.geometry.spacing_mm,
            origin_lps: volume.geometry.origin_lps,
            modality: volume.modality,
            file: "image.nii.gz".to_string(),
            file_blake3: vol_hash,
        },
        rois: roi_entries,
        parent_commits: commit.parents,
    };

    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| VaultError::Serialization(e.to_string()))?;
    let manifest_hash = blake3::hash(&manifest_bytes).to_hex().to_string();
    fs::write(out_dir.join("manifest.json"), &manifest_bytes)?;
    vault.record_export_provenance(
        lock.lock_id.as_str(),
        out_dir,
        &lock.locked_by,
        &manifest_hash,
    )?;

    Ok(manifest)
}

/// Exports every locked case inside a named `ReleaseRecord` into subdirectories under `out_dir`.
pub fn fetch_release_to_dir(
    vault: &Vault,
    release_id: &ReleaseId,
    out_dir: impl AsRef<Path>,
) -> VaultResult<ReleaseFetchManifest> {
    let out_dir = out_dir.as_ref();
    let release = vault
        .get_release(release_id)?
        .ok_or_else(|| VaultError::NotFound(format!("release '{release_id}'")))?;
    fs::create_dir_all(out_dir)?;

    let mut cases = Vec::with_capacity(release.lock_ids.len());
    for lock_id in &release.lock_ids {
        let lock = vault.verify_lock(lock_id)?;
        let rel_dir = format!("{}_{}", lock.case_id.as_str(), lock.lock_id.as_str());
        let case_out = out_dir.join(&rel_dir);
        let _ = fetch_lock_to_dir(vault, lock_id, &case_out)?;
        let manifest_bytes = fs::read(case_out.join("manifest.json"))?;
        let manifest_blake3 = blake3::hash(&manifest_bytes).to_hex().to_string();
        cases.push(ReleaseCaseSummary {
            case_id: lock.case_id,
            lock_id: lock.lock_id,
            commit_id: lock.commit_id,
            merkle_root: lock.merkle_root,
            relative_dir: rel_dir,
            manifest_blake3,
        });
    }

    let rel_manifest = ReleaseFetchManifest {
        release_id: release.release_id.clone(),
        description: release.description,
        created_by: release.created_by.clone(),
        merkle_root: release.merkle_root,
        created_at: release.created_at,
        cases,
    };
    let rel_bytes = serde_json::to_vec_pretty(&rel_manifest)
        .map_err(|e| VaultError::Serialization(e.to_string()))?;
    let rel_hash = blake3::hash(&rel_bytes).to_hex().to_string();
    fs::write(out_dir.join("release_manifest.json"), &rel_bytes)?;
    vault.record_export_provenance(
        release.release_id.as_str(),
        out_dir,
        &release.created_by,
        &rel_hash,
    )?;

    Ok(rel_manifest)
}

fn sanitize_filename(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if (ch.is_whitespace() || ch == '.') && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_').to_string();
    if trimmed.is_empty() {
        "roi".to_string()
    } else {
        trimmed
    }
}
