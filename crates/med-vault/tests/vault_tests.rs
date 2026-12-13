use med_cas::CasTier;
use med_core::{ImageVolume, VolumeGeometry};
use med_io::{PhantomKind, generate_phantom, read_nifti_file, read_nifti_mask_bytes};
use med_roi::{RepresentationKind, RoiMetadata, RoiSet, RtRoiType, VoxelMask};
use med_vault::{CommitInput, MergeOutcome, Vault, fetch_lock_to_dir, to_cas_hash};
use med_vault_types::{
    ActorId, BranchName, CaseId, LockId, ProvenanceEdgeKind, ReleaseId, Role, VaultError,
};
use proptest::prelude::*;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn commit_lock_edit_after_lock_and_fetch_roundtrip() -> TestResult {
    let dir = TempDir::new()?;
    let export_dir = TempDir::new()?;
    let vault = Vault::open(dir.path())?;

    let case_id = CaseId::new("case-pelvis")?;
    let branch = BranchName::new("main")?;
    let alice = ActorId::new("alice")?;
    let reviewer = ActorId::new("reviewer")?;

    vault.create_case(case_id.clone(), None, "CT", "Test pelvis")?;
    let (volume, mut rois) = generate_phantom(PhantomKind::Pelvis)?;

    let c1 = vault.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: None,
        parents: vec![],
        volume: &volume,
        rois: &mut rois,
        edit_commands: &[serde_json::json!({"type": "load_phantom", "kind": "pelvis"})],
        author: &alice,
        message: "Initial contour",
        initial_provenance: vec![(
            ProvenanceEdgeKind::ImportedFrom,
            "dicom:series_1".into(),
            serde_json::json!({"modality": "CT"}),
        )],
    })?;

    let lock_id = LockId::new("lock_v1")?;
    let lock = vault.lock_commit(&c1.commit_id, &reviewer, "Approved", Some(lock_id.clone()))?;
    assert_eq!(lock.pinned_rois.len(), rois.rois.len());
    for pin in &lock.pinned_rois {
        let h = to_cas_hash(&pin.rasterized_mask_blob)?;
        assert_eq!(vault.cas().tier(&h), Some(CasTier::Worm));
    }

    let dup_err = vault
        .lock_commit(&c1.commit_id, &reviewer, "Overwrite", Some(lock_id.clone()))
        .err();
    assert!(matches!(dup_err, Some(VaultError::Immutable(_))));

    let mut rois_v2 = rois.clone();
    let new_roi = rois_v2.create_empty(
        RoiMetadata::new("PostLockTarget", [0, 255, 0, 255], RtRoiType::Ptv),
        RepresentationKind::Voxel,
        &volume.geometry,
    )?;
    rois_v2
        .get_mut_or_err(new_roi)?
        .mutate_voxel(&volume.geometry, |m| {
            m.set(10, 10, 10, true);
            Ok(())
        })?;
    let c2 = vault.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: Some(c1.commit_id.clone()),
        parents: vec![c1.commit_id.clone()],
        volume: &volume,
        rois: &mut rois_v2,
        edit_commands: &[],
        author: &alice,
        message: "Post-lock revision",
        initial_provenance: vec![],
    })?;
    assert_eq!(c2.parents, vec![c1.commit_id]);

    let manifest = fetch_lock_to_dir(&vault, &lock_id, export_dir.path())?;
    assert_eq!(manifest.rois.len(), lock.pinned_rois.len());
    let exported_vol = read_nifti_file(&export_dir.path().join(&manifest.volume.file))?;
    assert_eq!(exported_vol.geometry.dims, volume.geometry.dims);
    let labels_vol = read_nifti_file(&export_dir.path().join(&manifest.labels_file))?;
    assert_eq!(labels_vol.geometry.dims, volume.geometry.dims);
    for entry in &manifest.rois {
        let raw = std::fs::read(export_dir.path().join(&entry.file))?;
        let (mask, _) = read_nifti_mask_bytes(&raw)?;
        assert_eq!(mask.count_ones(), entry.voxel_count);
    }

    vault.verify_all()?;
    Ok(())
}

#[test]
fn overlapping_roi_edits_create_conflict_branch() -> TestResult {
    let dir = TempDir::new()?;
    let vault = Vault::open(dir.path())?;
    let case_id = CaseId::new("case-conflict")?;
    let branch = BranchName::new("main")?;
    let alice = ActorId::new("alice")?;
    let bob = ActorId::new("bob")?;

    vault.create_case(case_id.clone(), None, "CT", "Conflict test")?;
    let geom = VolumeGeometry::axis_aligned([16, 16, 8], [0.0, 0.0, 0.0], [1.0, 1.0, 2.0])?;
    let volume = ImageVolume::filled(geom.clone(), -1000.0, "CT", "Empty")?;

    let mut base_rois = RoiSet::new();
    let r1 = base_rois.create_empty(
        RoiMetadata::new("GTV", [255, 0, 0, 255], RtRoiType::Gtv),
        RepresentationKind::Voxel,
        &geom,
    )?;
    let base = vault.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: None,
        parents: vec![],
        volume: &volume,
        rois: &mut base_rois,
        edit_commands: &[],
        author: &alice,
        message: "base",
        initial_provenance: vec![],
    })?;

    let mut rois_a = base_rois.clone();
    rois_a.get_mut_or_err(r1)?.mutate_voxel(&geom, |m| {
        m.set(4, 4, 4, true);
        Ok(())
    })?;
    let ca = vault.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch,
        expected_branch_head: Some(base.commit_id.clone()),
        parents: vec![base.commit_id.clone()],
        volume: &volume,
        rois: &mut rois_a,
        edit_commands: &[],
        author: &alice,
        message: "alice edit",
        initial_provenance: vec![],
    })?;

    let branch_b = BranchName::new("draft/bob")?;
    let mut rois_b = base_rois;
    rois_b.get_mut_or_err(r1)?.mutate_voxel(&geom, |m| {
        m.set(8, 8, 4, true);
        Ok(())
    })?;
    let cb = vault.commit_state(CommitInput {
        case_id: &case_id,
        branch: &branch_b,
        expected_branch_head: None,
        parents: vec![base.commit_id],
        volume: &volume,
        rois: &mut rois_b,
        edit_commands: &[],
        author: &bob,
        message: "bob edit",
        initial_provenance: vec![],
    })?;

    let outcome = vault.merge_commits(&case_id, &branch, &ca.commit_id, &cb.commit_id, &alice)?;
    assert!(matches!(outcome, MergeOutcome::ConflictBranch { .. }));
    Ok(())
}

#[test]
fn release_requires_valid_lock_and_tokens_authenticate() -> TestResult {
    let dir = TempDir::new()?;
    let vault = Vault::open(dir.path())?;
    let reviewer = ActorId::new("reviewer")?;
    let editor = ActorId::new("editor")?;

    let tok = vault.create_api_token(&editor, Role::Editor, "workstation")?;
    let principal = vault.authenticate_token(&tok)?;
    assert_eq!(principal.actor, editor);
    assert_eq!(principal.role, Role::Editor);

    let bad = vault.authenticate_token("mv1_wrong").err();
    assert!(matches!(bad, Some(VaultError::Unauthorized(_))));

    let missing_rel = vault
        .create_release(
            ReleaseId::new("rel-missing")?,
            "missing",
            vec![LockId::new("nonexistent")?],
            &reviewer,
        )
        .err();
    assert!(matches!(missing_rel, Some(VaultError::NotFound(_))));
    Ok(())
}

proptest! {
    #[test]
    fn proptest_volume_and_voxel_roi_commit_checkout_roundtrip(
        nx in 4usize..12,
        ny in 4usize..12,
        nz in 2usize..8,
        fill in -1000.0f32..2000.0f32,
        set_x in 0usize..4,
        set_y in 0usize..4,
        set_z in 0usize..2,
    ) {
        let dir = TempDir::new();
        prop_assert!(dir.is_ok());
        if let Ok(dir) = dir {
            let vault = Vault::open(dir.path());
            prop_assert!(vault.is_ok());
            if let Ok(vault) = vault {
                let geom = VolumeGeometry::axis_aligned([nx, ny, nz], [0.0, 0.0, 0.0], [1.0, 1.0, 2.0]);
                prop_assert!(geom.is_ok());
                if let Ok(geom) = geom {
                    let vol = ImageVolume::filled(geom.clone(), fill, "CT", "Prop");
                    prop_assert!(vol.is_ok());
                    if let Ok(vol) = vol {
                        let case_id = CaseId::new("prop-case");
                        let branch = BranchName::new("main");
                        let actor = ActorId::new("prop-user");
                        if let (Ok(case_id), Ok(branch), Ok(actor)) = (case_id, branch, actor) {
                            let created = vault.create_case(case_id.clone(), None, "CT", "Prop");
                            prop_assert!(created.is_ok());
                            let mut mask = VoxelMask::new_empty(geom.clone());
                            if let Ok(ref mut m) = mask {
                                m.set(set_x, set_y, set_z, true);
                                let mut rois = RoiSet::new();
                                rois.add_voxel(
                                    RoiMetadata::new("Target", [255, 0, 0, 255], RtRoiType::Gtv),
                                    m.clone(),
                                );
                                let c = vault.commit_state(CommitInput {
                                    case_id: &case_id,
                                    branch: &branch,
                                    expected_branch_head: None,
                                    parents: vec![],
                                    volume: &vol,
                                    rois: &mut rois,
                                    edit_commands: &[],
                                    author: &actor,
                                    message: "prop",
                                    initial_provenance: vec![],
                                });
                                prop_assert!(c.is_ok());
                                if let Ok(c) = c {
                                    let checked = vault.checkout_commit(&c.commit_id);
                                    prop_assert!(checked.is_ok());
                                    if let Ok(mut checked) = checked {
                                        prop_assert_eq!(checked.volume.voxels, vol.voxels);
                                        prop_assert_eq!(checked.rois.rois.len(), 1);
                                        let loaded_mask = checked.rois.rois[0].ensure_voxel(&geom);
                                        prop_assert!(loaded_mask.is_ok());
                                        if let Ok(lm) = loaded_mask {
                                            prop_assert_eq!(lm.count_ones(), 1);
                                            prop_assert!(lm.get(set_x, set_y, set_z));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
