use std::fs;
use std::path::Path;

use med_cas::CasTier;
use med_io::{PhantomKind, generate_phantom, read_nifti_file, read_nifti_mask_bytes};
use med_roi::{RepresentationKind, RoiMetadata, RoiSet, RtRoiType};
use med_vault_types::{
    ActorId, BlobKind, BranchName, CaseId, FetchManifest, LockId, ProvenanceEdgeKind, ReleaseId,
    VaultError, VaultResult,
};
use serde::{Deserialize, Serialize};

use crate::codec::to_cas_hash;
use crate::export::fetch_release_to_dir;
use crate::vault::{CommitInput, MergeOutcome, Vault};

/// Single automated QA check result for `med-vault`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultQaCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// Complete report emitted by `run_vault_qa`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultQaReport {
    pub all_passed: bool,
    pub checks: Vec<VaultQaCheck>,
    pub artifacts: Vec<String>,
}

/// Executes the end-to-end deterministic Vault Provenance, Lockdown, Sync, and Fetch QA suite.
pub fn run_vault_qa(out_dir: impl AsRef<Path>) -> VaultResult<VaultQaReport> {
    let out_dir = out_dir.as_ref();
    if out_dir.exists() {
        fs::remove_dir_all(out_dir)?;
    }
    fs::create_dir_all(out_dir)?;

    let mut checks = Vec::new();
    let mut artifacts = Vec::new();

    let vault_a_dir = out_dir.join("vault_alpha");
    let vault_b_dir = out_dir.join("vault_beta");
    let export_dir = out_dir.join("export_release");
    let corrupt_dir = out_dir.join("vault_corrupt_probe");

    let va = Vault::open(&vault_a_dir)?;
    let vb = Vault::open(&vault_b_dir)?;

    let case_id = CaseId::new("pelvis-001")?;
    let branch = BranchName::new("main")?;
    let alice = ActorId::new("alice")?;
    let bob = ActorId::new("bob")?;
    let reviewer = ActorId::new("dr_smith")?;

    let (volume, mut rois) = generate_phantom(PhantomKind::Pelvis)?;
    let _ = va.create_case(
        case_id.clone(),
        Some("STUDY-PELVIS-001".to_string()),
        "CT",
        "Pelvis multi-backend phantom",
    )?;

    let contour_roi_id = rois
        .rois
        .iter()
        .find(|r| r.authoritative == RepresentationKind::Contour)
        .map(|r| r.id)
        .ok_or_else(|| VaultError::InvalidInput("expected contour ROI in pelvis phantom".into()))?;
    let mesh_roi_id = rois
        .rois
        .iter()
        .find(|r| r.authoritative == RepresentationKind::Mesh)
        .map(|r| r.id)
        .ok_or_else(|| VaultError::InvalidInput("expected mesh ROI in pelvis phantom".into()))?;

    let c1 = va.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: None,
        parents: vec![],
        volume: &volume,
        rois: &mut rois,
        edit_commands: &[serde_json::json!({"type": "load_phantom", "kind": "pelvis"})],
        author: &alice,
        message: "Initial multi-backend phantom",
        initial_provenance: vec![(
            ProvenanceEdgeKind::ImportedFrom,
            "phantom:pelvis".to_string(),
            serde_json::json!({"source": "synthetic"}),
        )],
    })?;

    checks.push(VaultQaCheck {
        name: "multi_backend_commit_and_checkout".to_string(),
        passed: c1
            .rois
            .iter()
            .any(|r| r.authoritative_kind == RepresentationKind::Contour)
            && c1
                .rois
                .iter()
                .any(|r| r.authoritative_kind == RepresentationKind::Mesh)
            && va.checkout_commit(&c1.commit_id)?.rois.rois.len() == rois.rois.len(),
        detail: format!("commit {} persisted {} ROIs", c1.commit_id, c1.rois.len()),
    });

    let stats_before_edit = va.cas().stats().map_err(crate::codec::map_cas_err)?;
    let mut rois_draft = rois.clone();
    let draft_roi = rois_draft.create_empty(
        RoiMetadata::new("DraftMargin", [255, 160, 0, 255], RtRoiType::Ptv),
        RepresentationKind::Voxel,
        &volume.geometry,
    )?;
    rois_draft
        .get_mut_or_err(draft_roi)?
        .mutate_voxel(&volume.geometry, |mask| {
            mask.set(20, 20, 20, true);
            Ok(())
        })?;

    let draft_branch = BranchName::new("draft/alice")?;
    let _draft_commit = va.commit_state(CommitInput {
        case_id: &case_id,
        branch: &draft_branch,
        expected_branch_head: None,
        parents: vec![c1.commit_id.clone()],
        volume: &volume,
        rois: &mut rois_draft,
        edit_commands: &[],
        author: &alice,
        message: "Draft PTV margin",
        initial_provenance: vec![],
    })?;
    let stats_after_edit = va.cas().stats().map_err(crate::codec::map_cas_err)?;
    let added_blobs = stats_after_edit.hot_blobs - stats_before_edit.hot_blobs;
    checks.push(VaultQaCheck {
        name: "structural_sharing_blob_dedup".to_string(),
        passed: added_blobs <= 2,
        detail: format!("editing 1 ROI added only {added_blobs} CAS blobs (volume chunks reused)"),
    });

    let _ = vb.create_case(
        case_id.clone(),
        Some("STUDY-PELVIS-001".to_string()),
        "CT",
        "Pelvis multi-backend phantom",
    )?;
    let sync_from_a = va.sync_negotiate(&med_vault_types::SyncNegotiateRequest {
        case_id: Some(case_id.clone()),
        known_commits: vec![],
        known_locks: vec![],
        known_releases: vec![],
    })?;
    for c in &sync_from_a.missing_commits {
        for obj in va.collect_commit_objects(c)? {
            let h = to_cas_hash(&obj)?;
            let frame = va
                .cas()
                .get_raw_frame(&h)
                .map_err(crate::codec::map_cas_err)?;
            vb.cas()
                .put_raw_frame(&h, &frame)
                .map_err(crate::codec::map_cas_err)?;
        }
    }
    vb.import_pulled_metadata(&sync_from_a, Some(&case_id))?;

    let mut rois_a_edit = va.checkout_commit(&c1.commit_id)?.rois;
    rois_a_edit.get_mut_or_err(contour_roi_id)?.metadata.name = "Rectum_Reviewed".to_string();
    let head_a = va
        .get_branch(&case_id, &branch)?
        .ok_or_else(|| VaultError::NotFound("branch main on va".into()))?
        .head_commit_id;
    let ca_2 = va.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: Some(head_a),
        parents: vec![c1.commit_id.clone()],
        volume: &volume,
        rois: &mut rois_a_edit,
        edit_commands: &[],
        author: &alice,
        message: "Alice renamed contour ROI",
        initial_provenance: vec![],
    })?;

    let mut rois_b_edit = vb.checkout_commit(&c1.commit_id)?.rois;
    rois_b_edit.get_mut_or_err(mesh_roi_id)?.metadata.name = "Bladder_Reviewed".to_string();
    let cb_2 = vb.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: Some(c1.commit_id.clone()),
        parents: vec![c1.commit_id.clone()],
        volume: &volume,
        rois: &mut rois_b_edit,
        edit_commands: &[],
        author: &bob,
        message: "Bob renamed mesh ROI",
        initial_provenance: vec![],
    })?;

    for obj in vb.collect_commit_objects(&cb_2)? {
        let h = to_cas_hash(&obj)?;
        let frame = vb
            .cas()
            .get_raw_frame(&h)
            .map_err(crate::codec::map_cas_err)?;
        va.cas()
            .put_raw_frame(&h, &frame)
            .map_err(crate::codec::map_cas_err)?;
    }
    let pull_b_into_a = vb.sync_negotiate(&med_vault_types::SyncNegotiateRequest {
        case_id: Some(case_id.clone()),
        known_commits: vec![c1.commit_id.clone()],
        known_locks: vec![],
        known_releases: vec![],
    })?;
    for c in &pull_b_into_a.missing_commits {
        let _ = va.get_commit(&c.commit_id)?;
    }
    va.import_pulled_metadata(
        &med_vault_types::SyncNegotiateResponse {
            cases: vec![],
            branches: vec![],
            missing_commits: pull_b_into_a.missing_commits,
            missing_locks: vec![],
            missing_releases: vec![],
            provenance_edges: vec![],
        },
        Some(&case_id),
    )?;
    let merge_outcome =
        va.merge_commits(&case_id, &branch, &ca_2.commit_id, &cb_2.commit_id, &alice)?;
    let merge_id = match merge_outcome {
        MergeOutcome::CleanMerge {
            merge_commit_id, ..
        } => merge_commit_id,
        MergeOutcome::ConflictBranch { .. } => {
            return Err(VaultError::InvalidInput(
                "expected clean merge in QA".into(),
            ));
        }
    };
    let merged_rois = va.checkout_commit(&merge_id)?.rois;
    let merge_ok = merged_rois
        .get(contour_roi_id)
        .is_some_and(|r| r.metadata.name == "Rectum_Reviewed")
        && merged_rois
            .get(mesh_roi_id)
            .is_some_and(|r| r.metadata.name == "Bladder_Reviewed");
    checks.push(VaultQaCheck {
        name: "offline_sync_and_disjoint_merge".to_string(),
        passed: merge_ok,
        detail: format!("2-parent merge commit {merge_id} preserved both ROI edits"),
    });

    let lock_id = LockId::new("lock_pelvis_qa_v1")?;
    let lock = va.lock_commit(
        &merge_id,
        &reviewer,
        "Clinical QA sign-off",
        Some(lock_id.clone()),
    )?;
    let all_worm = lock.pinned_rois.iter().all(|p| {
        to_cas_hash(&p.rasterized_mask_blob)
            .ok()
            .and_then(|h| va.cas().tier(&h))
            == Some(CasTier::Worm)
    });
    let verified = va.verify_lock(&lock_id).is_ok();
    checks.push(VaultQaCheck {
        name: "lockdown_worm_and_raster_pinning".to_string(),
        passed: all_worm && verified && lock.signature.is_some(),
        detail: format!(
            "locked {} ROIs into WORM tier with Ed25519 signature",
            lock.pinned_rois.len()
        ),
    });

    let immut_ok = va.verify_all().is_ok();
    checks.push(VaultQaCheck {
        name: "db_immutability_and_audit_chain".to_string(),
        passed: immut_ok,
        detail: "SQLite immutability triggers, audit hash chain, and CAS scrub verified"
            .to_string(),
    });

    let _orphan = va
        .cas()
        .put(BlobKind::EditLog.tag(), b"orphaned-draft-blob")
        .map_err(crate::codec::map_cas_err)?;
    let gc_report = va.gc_hot()?;
    let lock_still_valid = va.verify_lock(&lock_id).is_ok();
    checks.push(VaultQaCheck {
        name: "hot_gc_preserves_worm_locks".to_string(),
        passed: lock_still_valid && gc_report.removed_blobs >= 1,
        detail: format!(
            "GC reclaimed {} hot blobs ({} bytes); WORM lock intact",
            gc_report.removed_blobs, gc_report.reclaimed_bytes
        ),
    });

    copy_dir_recursive(&vault_a_dir, &corrupt_dir)?;
    let mut flipped = false;
    if let Some(blob_file) = find_any_blob(&corrupt_dir) {
        let mut bytes = fs::read(&blob_file)?;
        if let Some(last) = bytes.last_mut() {
            *last ^= 0x01;
            fs::remove_file(&blob_file)?;
            fs::write(&blob_file, &bytes)?;
            flipped = true;
        }
    }
    let corrupt_vault = Vault::open(&corrupt_dir)?;
    let scrub_corrupt = corrupt_vault.scrub()?;
    checks.push(VaultQaCheck {
        name: "bit_rot_detection_on_scrub".to_string(),
        passed: flipped && !scrub_corrupt.corrupted.is_empty(),
        detail: format!(
            "detected {} corrupted blob(s) after 1-bit flip",
            scrub_corrupt.corrupted.len()
        ),
    });

    let release_id = ReleaseId::new("pelvis-qa-release-v1")?;
    let _release = va.create_release(
        release_id.clone(),
        "QA validation dataset release",
        vec![lock_id.clone()],
        &reviewer,
    )?;
    let rel_manifest = fetch_release_to_dir(&va, &release_id, &export_dir)?;
    let case_dir = export_dir.join(&rel_manifest.cases[0].relative_dir);
    let manifest_raw = fs::read_to_string(case_dir.join("manifest.json"))?;
    let fetch_manifest: FetchManifest = serde_json::from_str(&manifest_raw)
        .map_err(|e| VaultError::Serialization(e.to_string()))?;

    let exported_vol = read_nifti_file(&case_dir.join(&fetch_manifest.volume.file))?;
    let mut min_dice = 1.0f64;
    let mut checked_rois = 0usize;
    let mut expected_rois: RoiSet = va.checkout_commit(&merge_id)?.rois;
    for entry in &fetch_manifest.rois {
        let mask_bytes = fs::read(case_dir.join(&entry.file))?;
        let (exported_mask, _) = read_nifti_mask_bytes(&mask_bytes)?;
        let roi = expected_rois.get_mut_or_err(entry.roi_id)?;
        let expected_mask = roi.ensure_voxel(&exported_vol.geometry)?;
        let dice = expected_mask.dice(&exported_mask);
        if dice < min_dice {
            min_dice = dice;
        }
        checked_rois += 1;
    }
    let fetch_ok = exported_vol.geometry.dims == volume.geometry.dims
        && checked_rois == fetch_manifest.rois.len()
        && (min_dice - 1.0).abs() < 1e-6;
    checks.push(VaultQaCheck {
        name: "release_fetch_rasterized_nifti_roundtrip".to_string(),
        passed: fetch_ok,
        detail: format!("exported {checked_rois} NIfTI masks; min Dice = {min_dice:.6}"),
    });

    let all_passed = checks.iter().all(|c| c.passed);
    let report = VaultQaReport {
        all_passed,
        checks,
        artifacts: vec![
            "vault_qa_report.json".to_string(),
            "vault_qa_report.html".to_string(),
            "export_release/release_manifest.json".to_string(),
        ],
    };

    let json_path = out_dir.join("vault_qa_report.json");
    fs::write(
        &json_path,
        serde_json::to_string_pretty(&report)
            .map_err(|e| VaultError::Serialization(e.to_string()))?,
    )?;
    artifacts.push(json_path.display().to_string());

    let html_path = out_dir.join("vault_qa_report.html");
    fs::write(&html_path, render_qa_html(&report))?;

    Ok(report)
}

fn render_qa_html(report: &VaultQaReport) -> String {
    let mut rows = String::new();
    for c in &report.checks {
        let badge = if c.passed { "PASS" } else { "FAIL" };
        let color = if c.passed { "#16a34a" } else { "#dc2626" };
        rows.push_str(&format!(
            "<tr><td><code>{}</code></td><td style=\"color:{};font-weight:bold\">{}</td><td>{}</td></tr>\n",
            c.name, color, badge, c.detail
        ));
    }
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>med-vault QA Report</title>\
         <style>body{{font-family:system-ui,sans-serif;margin:2rem;background:#0f172a;color:#e2e8f0}}\
         table{{border-collapse:collapse;width:100%}}th,td{{border:1px solid #334155;padding:.6rem;text-align:left}}\
         th{{background:#1e293b}}</style></head><body>\
         <h1>med-vault Provenance &amp; Sync QA Report</h1>\
         <p>Overall status: <strong>{}</strong></p>\
         <table><thead><tr><th>Check</th><th>Status</th><th>Detail</th></tr></thead><tbody>{}</tbody></table>\
         </body></html>",
        if report.all_passed {
            "ALL PASSED"
        } else {
            "FAILED"
        },
        rows
    )
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> VaultResult<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else {
            fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

fn find_any_blob(dir: &Path) -> Option<std::path::PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|s| s.to_str()) == Some("blob") {
                return Some(path);
            }
        }
    }
    None
}
