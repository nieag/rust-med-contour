use med_core::{SlicePlane, VolumeGeometry};
use med_roi::{
    BooleanOp, ContourBrushStroke, ContourPolygon, ContourSet, RepresentationKind, RoiId,
    RoiMetadata, RoiSet, RoiStructure, RtRoiType, VoxelMask, contour_to_voxel, mesh_to_contour,
    mesh_to_voxel, slice_mesh_on_plane, voxel_to_contour, voxel_to_mesh,
};

fn sphere_geom() -> med_core::Result<VolumeGeometry> {
    VolumeGeometry::axis_aligned([64, 64, 64], [-63.0, -63.0, -63.0], [2.0, 2.0, 2.0])
}

fn make_sphere_mask(geom: &VolumeGeometry, radius_mm: f64) -> med_core::Result<VoxelMask> {
    let mut mask = VoxelMask::new_empty(geom.dims)?;
    mask.paint_sphere_lps(geom, [0.0, 0.0, 0.0], radius_mm, true);
    Ok(mask)
}

#[test]
fn analytic_sphere_and_conversions_high_dice() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let radius = 24.0_f64;
    let analytic_cc = (4.0 / 3.0) * std::f64::consts::PI * radius.powi(3) / 1000.0;
    let mask = make_sphere_mask(&geom, radius)?;
    let voxel_cc = mask.volume_cc(&geom);
    let rel_err = (voxel_cc - analytic_cc).abs() / analytic_cc;
    assert!(
        rel_err < 0.05,
        "voxel volume {voxel_cc:.2} cc vs analytic {analytic_cc:.2} cc"
    );

    let contours = voxel_to_contour(&mask, &geom)?;
    assert!(contours.slice_count() >= 20);
    let mask_vc = contour_to_voxel(&contours, &geom)?;
    let dice_vc = mask.dice(&mask_vc);
    assert!(dice_vc > 0.94, "voxel->contour->voxel dice {dice_vc:.4}");

    let mesh = voxel_to_mesh(&mask, &geom)?;
    let mesh_vol = mesh.signed_volume_cc();
    let mesh_rel_err = (mesh_vol - voxel_cc).abs() / voxel_cc;
    assert!(
        mesh_rel_err < 0.08,
        "mesh volume {mesh_vol:.2} cc vs voxel {voxel_cc:.2} cc"
    );
    let mask_vm = mesh_to_voxel(&mesh, &geom)?;
    let dice_vm = mask.dice(&mask_vm);
    assert!(dice_vm > 0.90, "voxel->mesh->voxel dice {dice_vm:.4}");

    let mesh_contours = mesh_to_contour(&mesh, &geom)?;
    let mask_mcv = contour_to_voxel(&mesh_contours, &geom)?;
    let dice_mcv = mask.dice(&mask_mcv);
    assert!(dice_mcv > 0.88, "mesh->contour->voxel dice {dice_mcv:.4}");
    Ok(())
}

#[test]
fn shape_based_contour_interpolation_fills_gap_smoothly() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut cs = ContourSet::new();
    let make_circle = |k: i32, r: f64| -> ContourPolygon {
        let z = geom.ijk_to_lps([0.0, 0.0, k as f64])[2];
        let pts = (0..32)
            .map(|idx| {
                let a = (idx as f64 / 32.0) * std::f64::consts::TAU;
                [r * a.cos(), r * a.sin(), z]
            })
            .collect();
        ContourPolygon::new(pts)
    };
    cs.add_polygon(10, make_circle(10, 20.0));
    cs.add_polygon(20, make_circle(20, 10.0));
    cs.interpolate_slices(&geom);

    assert_eq!(cs.slice_count(), 11);
    let a10 = cs.slices[&10][0].area_mm2_axial();
    let a15 = cs.slices[&15][0].area_mm2_axial();
    let a20 = cs.slices[&20][0].area_mm2_axial();
    assert!(
        a10 > a15 && a15 > a20,
        "areas: {a10:.1} -> {a15:.1} -> {a20:.1}"
    );
    Ok(())
}

#[test]
fn master_representation_lazy_cache_and_promotion() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mask = make_sphere_mask(&geom, 18.0)?;
    let mut roi = RoiStructure::from_voxel(
        RoiId(1),
        RoiMetadata::new("Target", [255, 0, 0, 255], RtRoiType::Gtv),
        mask,
    );
    assert_eq!(roi.authoritative, RepresentationKind::Voxel);
    assert!(roi.cache_status().voxel_fresh);
    assert!(!roi.cache_status().mesh_fresh);

    let _ = roi.ensure_mesh(&geom)?;
    assert!(roi.cache_status().mesh_fresh);
    assert_eq!(roi.conversion_log.len(), 1);

    roi.mutate_mesh(&geom, |m| {
        m.taubin_smooth(2, 0.5, -0.53);
        Ok(())
    })?;
    let st = roi.cache_status();
    assert_eq!(st.authoritative, RepresentationKind::Mesh);
    assert_eq!(st.generation, 2);
    assert!(st.mesh_fresh);
    assert!(!st.voxel_fresh);
    assert!(!st.contour_fresh);
    Ok(())
}

#[test]
fn margin_and_boolean_subtract() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut set = RoiSet::new();
    let gtv_id = set.add_voxel(
        RoiMetadata::new("GTV", [255, 60, 60, 255], RtRoiType::Gtv),
        make_sphere_mask(&geom, 14.0)?,
    );
    let mut oar_mask = VoxelMask::new_empty(geom.dims)?;
    oar_mask.paint_sphere_lps(&geom, [16.0, 0.0, 0.0], 10.0, true);
    let oar_id = set.add_voxel(
        RoiMetadata::new("OAR", [60, 180, 255, 255], RtRoiType::Oar),
        oar_mask,
    );

    let orig_vol = set
        .get_mut_or_err(gtv_id)?
        .ensure_voxel(&geom)?
        .volume_cc(&geom);
    set.get_mut_or_err(gtv_id)?.mutate_voxel(&geom, |m| {
        *m = m.apply_margin_mm(&geom, 6.0)?;
        Ok(())
    })?;
    let ptv_vol = set
        .get_mut_or_err(gtv_id)?
        .ensure_voxel(&geom)?
        .volume_cc(&geom);
    assert!(ptv_vol > orig_vol * 2.0);

    set.boolean_op(&geom, gtv_id, oar_id, BooleanOp::Subtract)?;
    let carved_vol = set
        .get_mut_or_err(gtv_id)?
        .ensure_voxel(&geom)?
        .volume_cc(&geom);
    assert!(carved_vol < ptv_vol);
    Ok(())
}

#[test]
fn contour_brush_union_erase_and_hole_volume() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut cs = ContourSet::new();
    let k = 31usize;
    let z = geom.ijk_to_lps([0.0, 0.0, k as f64])[2];

    cs.brush_2d(
        &geom,
        ContourBrushStroke {
            plane: SlicePlane::Axial,
            slice_index: k,
            center_lps: [0.0, 0.0, z],
            prev_lps: None,
            radius_mm: 14.0,
            erase: false,
        },
    );
    assert_eq!(cs.slices.get(&(k as i32)).map_or(0, Vec::len), 1);
    let expected_circle_cc = std::f64::consts::PI * 14.0 * 14.0 * geom.spacing_mm[2] / 1000.0;
    let vol_circle = cs.volume_cc(&geom);
    assert!((vol_circle - expected_circle_cc).abs() / expected_circle_cc < 0.02);

    cs.brush_2d(
        &geom,
        ContourBrushStroke {
            plane: SlicePlane::Axial,
            slice_index: k,
            center_lps: [10.0, 0.0, z],
            prev_lps: Some([0.0, 0.0, z]),
            radius_mm: 14.0,
            erase: false,
        },
    );
    assert_eq!(cs.slices.get(&(k as i32)).map_or(0, Vec::len), 1);
    let vol_capsule = cs.volume_cc(&geom);
    assert!(vol_capsule > vol_circle * 1.3);

    cs.brush_2d(
        &geom,
        ContourBrushStroke {
            plane: SlicePlane::Axial,
            slice_index: k,
            center_lps: [0.0, 0.0, z],
            prev_lps: None,
            radius_mm: 5.0,
            erase: true,
        },
    );
    assert_eq!(cs.slices.get(&(k as i32)).map_or(0, Vec::len), 2);
    let hole_cc = std::f64::consts::PI * 5.0 * 5.0 * geom.spacing_mm[2] / 1000.0;
    let vol_holed = cs.volume_cc(&geom);
    assert!(((vol_capsule - vol_holed) - hole_cc).abs() < 0.03);

    let mask = contour_to_voxel(&cs, &geom)?;
    assert!(!mask.get(31, 31, k));
    Ok(())
}

#[test]
fn mesh_deform_3d_and_orthogonal_plane_slicing() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mask = make_sphere_mask(&geom, 18.0)?;
    let mut mesh = voxel_to_mesh(&mask, &geom)?;
    let pre_vol = mesh.signed_volume_cc();
    let pre_max_x = mesh
        .positions
        .iter()
        .map(|p| p[0])
        .fold(f32::NEG_INFINITY, f32::max);

    mesh.deform_3d([18.0, 0.0, 0.0], 14.0, [8.0, 0.0, 0.0]);
    let post_vol = mesh.signed_volume_cc();
    let post_max_x = mesh
        .positions
        .iter()
        .map(|p| p[0])
        .fold(f32::NEG_INFINITY, f32::max);
    assert!(post_max_x > pre_max_x + 5.0);
    assert!(post_vol > pre_vol);

    let ax_loops = slice_mesh_on_plane(&mesh, &geom, SlicePlane::Axial, 32);
    let cor_loops = slice_mesh_on_plane(&mesh, &geom, SlicePlane::Coronal, 32);
    let sag_loops = slice_mesh_on_plane(&mesh, &geom, SlicePlane::Sagittal, 32);
    assert!(!ax_loops.is_empty());
    assert!(!cor_loops.is_empty());
    assert!(!sag_loops.is_empty());
    Ok(())
}
