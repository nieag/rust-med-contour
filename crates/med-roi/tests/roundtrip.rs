use std::collections::HashMap;

use med_core::{PlaneFrame, SlicePlane, VolumeGeometry};
use med_roi::{
    BooleanOp, ContourBrushStroke, ContourPolygon, ContourSet, ObliqueBrushStroke,
    RepresentationKind, RoiId, RoiMetadata, RoiSet, RoiStructure, RtRoiType, SdfDebugBoxKind,
    SparseSdfGrid, TriangleMesh, VoxelMask, build_mesh_slice_bvh, contour_to_mesh,
    contour_to_voxel, mesh_to_contour, mesh_to_voxel, slice_mesh_on_plane,
    slice_mesh_on_plane_frame, slice_mesh_on_plane_frame_with_bvh, voxel_to_contour, voxel_to_mesh,
};

fn sphere_geom() -> med_core::Result<VolumeGeometry> {
    VolumeGeometry::axis_aligned([64, 64, 64], [-63.0, -63.0, -63.0], [2.0, 2.0, 2.0])
}

fn make_sphere_mask(geom: &VolumeGeometry, radius_mm: f64) -> med_core::Result<VoxelMask> {
    let mut mask = VoxelMask::new_empty(geom.clone())?;
    mask.paint_sphere_lps([0.0, 0.0, 0.0], radius_mm, true);
    Ok(mask)
}

#[test]
fn analytic_sphere_and_conversions_high_dice() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let radius = 24.0_f64;
    let analytic_cc = (4.0 / 3.0) * std::f64::consts::PI * radius.powi(3) / 1000.0;
    let mask = make_sphere_mask(&geom, radius)?;
    let voxel_cc = mask.volume_cc();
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

    let mesh = voxel_to_mesh(&mask)?;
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
    let mut oar_mask = VoxelMask::new_empty(geom.clone())?;
    oar_mask.paint_sphere_lps([16.0, 0.0, 0.0], 10.0, true);
    let oar_id = set.add_voxel(
        RoiMetadata::new("OAR", [60, 180, 255, 255], RtRoiType::Oar),
        oar_mask,
    );

    let orig_vol = set.get_mut_or_err(gtv_id)?.ensure_voxel(&geom)?.volume_cc();
    set.get_mut_or_err(gtv_id)?.mutate_voxel(&geom, |m| {
        *m = m.apply_margin_mm(6.0)?;
        Ok(())
    })?;
    let ptv_vol = set.get_mut_or_err(gtv_id)?.ensure_voxel(&geom)?.volume_cc();
    assert!(ptv_vol > orig_vol * 2.0);

    set.boolean_op(&geom, gtv_id, oar_id, BooleanOp::Subtract)?;
    let carved_vol = set.get_mut_or_err(gtv_id)?.ensure_voxel(&geom)?.volume_cc();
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
    let mut mesh = voxel_to_mesh(&mask)?;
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

#[test]
fn decoupled_voxel_mask_independent_resolution_and_cross_grid_ops() -> med_core::Result<()> {
    let ct_geom =
        VolumeGeometry::axis_aligned([64, 64, 32], [-63.0, -63.0, -46.5], [2.0, 2.0, 3.0])?;
    let ai_geom =
        VolumeGeometry::axis_aligned([48, 48, 48], [-35.25, -35.25, -35.25], [1.5, 1.5, 1.5])?;

    let mut ai_mask = VoxelMask::new_empty(ai_geom)?;
    let r = 18.0_f64;
    ai_mask.paint_sphere_lps([0.0, 0.0, 0.0], r, true);
    let analytic_cc = (4.0 / 3.0) * std::f64::consts::PI * r.powi(3) / 1000.0;
    let mask_err = (ai_mask.volume_cc() - analytic_cc).abs() / analytic_cc;
    assert!(mask_err < 0.05, "ai_mask err {mask_err:.4}");

    let mesh = voxel_to_mesh(&ai_mask)?;
    let mesh_err = (mesh.signed_volume_cc() - analytic_cc).abs() / analytic_cc;
    assert!(mesh_err < 0.06, "ai_mesh err {mesh_err:.4}");

    let contours = voxel_to_contour(&ai_mask, &ct_geom)?;
    assert!(contours.slice_count() >= 10);

    let (_, _, slice_pixels) = ai_mask.extract_slice_mask_on(&ct_geom, SlicePlane::Axial, 16)?;
    assert!(slice_pixels.iter().any(|&v| v > 0));

    let mut ct_mask = VoxelMask::new_empty(ct_geom.clone())?;
    ct_mask.paint_sphere_lps([6.0, 0.0, 0.0], 14.0, true);
    let before = ct_mask.count_ones();
    let merged = ct_mask.boolean_op(&ai_mask, BooleanOp::Union)?;
    assert_eq!(merged.geometry, ct_geom);
    assert!(merged.count_ones() > before);
    Ok(())
}

#[test]
fn thick_slice_contour_to_mesh_is_smooth_and_sub_voxel() -> med_core::Result<()> {
    let coarse_geom =
        VolumeGeometry::axis_aligned([64, 64, 24], [-47.25, -47.25, -57.5], [1.5, 1.5, 5.0])?;
    let r_sphere = 20.0_f64;
    let mut cs = ContourSet::new();

    for k in 8..=15_i32 {
        let z = coarse_geom.ijk_to_lps([0.0, 0.0, k as f64])[2];
        let r2 = r_sphere * r_sphere - z * z;
        if r2 <= 4.0 {
            continue;
        }
        let r = r2.sqrt();
        let pts: Vec<[f64; 3]> = (0..48)
            .map(|idx| {
                let ang = (idx as f64 / 48.0) * std::f64::consts::TAU;
                [r * ang.cos(), r * ang.sin(), z]
            })
            .collect();
        cs.add_polygon(k, ContourPolygon::new(pts));
    }

    let mesh = contour_to_mesh(&cs, &coarse_geom)?;
    let analytic_cc = (4.0 / 3.0) * std::f64::consts::PI * r_sphere.powi(3) / 1000.0;
    let vol_err = (mesh.signed_volume_cc() - analytic_cc).abs() / analytic_cc;
    assert!(
        vol_err < 0.06,
        "coarse contour mesh vol err {vol_err:.4} ({:.2} vs {:.2})",
        mesh.signed_volume_cc(),
        analytic_cc
    );

    let cor_loops = slice_mesh_on_plane(&mesh, &coarse_geom, SlicePlane::Coronal, 31);
    assert!(!cor_loops.is_empty());
    assert!(
        cor_loops[0].len() >= 24,
        "expected smooth coronal slice loop, got {} pts",
        cor_loops[0].len()
    );

    let ax_loops = slice_mesh_on_plane(&mesh, &coarse_geom, SlicePlane::Axial, 11);
    assert!(!ax_loops.is_empty());
    let z11 = coarse_geom.ijk_to_lps([0.0, 0.0, 11.0])[2];
    let expected_r = (r_sphere * r_sphere - z11 * z11).sqrt();
    let mean_r: f64 =
        ax_loops[0].iter().map(|p| p[0].hypot(p[1])).sum::<f64>() / ax_loops[0].len() as f64;
    assert!(
        (mean_r - expected_r).abs() < 0.8,
        "axial slice radius {mean_r:.2} vs expected {expected_r:.2}"
    );
    Ok(())
}

#[test]
fn slice_mesh_on_plane_frame_arbitrary_angles() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mask = make_sphere_mask(&geom, 20.0)?;
    let mesh = voxel_to_mesh(&mask)?;

    for (tx, ty) in [(0.0, 0.0), (30.0, 0.0), (45.0, 25.0), (-60.0, 35.0)] {
        let frame = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], tx, ty, 12.0);
        let loops = slice_mesh_on_plane_frame(&mesh, &frame);
        assert!(!loops.is_empty(), "empty loop at tilt ({tx}, {ty})");
        assert!(loops[0].len() >= 16, "too few pts at tilt ({tx}, {ty})");
        for &pt in &loops[0] {
            assert!(
                frame.signed_distance_mm(pt).abs() < 1e-3,
                "loop point off-plane by {:.5} mm",
                frame.signed_distance_mm(pt)
            );
        }
        let mean_r = loops[0]
            .iter()
            .map(|p| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt())
            .sum::<f64>()
            / loops[0].len() as f64;
        assert!(
            (mean_r - 20.0).abs() < 0.8,
            "oblique sphere radius {mean_r:.2} vs 20.0 at ({tx}, {ty})"
        );
    }
    Ok(())
}

#[test]
fn oblique_contour_stack_and_plane_swap_mesh_bridge() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut roi = RoiStructure::new_empty(
        RoiId(7),
        RoiMetadata::new("ObliqueTarget", [245, 76, 76, 255], RtRoiType::Gtv),
        RepresentationKind::Contour,
        &geom,
    )?;

    let frame_a = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 30.0, 15.0, 0.0);
    for step in -2..=2_i32 {
        let f = frame_a.offset_along_normal(step as f64 * frame_a.slice_step_mm);
        roi.apply_oblique_brush(
            &geom,
            ObliqueBrushStroke {
                frame: f,
                center_lps: f.origin_lps,
                prev_lps: None,
                radius_mm: 15.0,
                erase: false,
            },
        )?;
    }

    assert_eq!(roi.authoritative, RepresentationKind::Contour);
    assert!(roi.ensure_contour(&geom)?.basis.is_some());
    let vol_a = roi.metrics(&geom)?.volume_cc;
    assert!(
        vol_a > 5.0,
        "expected oblique stack volume > 5cc, got {vol_a:.2}"
    );

    let frame_b = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], -35.0, 40.0, 0.0);
    let hit_b = frame_b.norm_uv_to_lps(0.58, 0.50);
    roi.apply_oblique_brush(
        &geom,
        ObliqueBrushStroke {
            frame: frame_b,
            center_lps: hit_b,
            prev_lps: None,
            radius_mm: 10.0,
            erase: false,
        },
    )?;

    assert_eq!(roi.authoritative, RepresentationKind::Mesh);
    let mesh = roi.ensure_mesh(&geom)?;
    let vol_b = mesh.signed_volume_cc();
    assert!(
        vol_b > vol_a,
        "expected plane-B extension to grow volume ({vol_a:.2} -> {vol_b:.2})"
    );
    assert!(!slice_mesh_on_plane_frame(mesh, &frame_a).is_empty());
    assert!(!slice_mesh_on_plane_frame(mesh, &frame_b).is_empty());

    let rt_axial = mesh_to_contour(mesh, &geom)?;
    assert!(rt_axial.slice_count() >= 5);
    assert!(rt_axial.basis.is_none());
    Ok(())
}

#[test]
fn repeated_oblique_brush_on_non_oblique_structure_preserves_untouched_region()
-> med_core::Result<()> {
    let geom =
        VolumeGeometry::axis_aligned([96, 64, 64], [-71.25, -47.25, -47.25], [1.5, 1.5, 1.5])?;
    let mut mask = VoxelMask::new_empty(geom.clone())?;
    mask.paint_sphere_lps([-30.0, 0.0, 0.0], 12.0, true);
    mask.paint_sphere_lps([36.0, 0.0, 0.0], 12.0, true);

    let contours = voxel_to_contour(&mask, &geom)?;
    let mut roi = RoiStructure::from_contour(
        RoiId(10),
        RoiMetadata::new("TwoComponent", [168, 138, 255, 255], RtRoiType::Other),
        contours,
    );

    let measure_right_lobe = |mesh: &med_roi::TriangleMesh| -> ([f32; 3], [f32; 3], usize) {
        let mut bmin = [f32::INFINITY; 3];
        let mut bmax = [f32::NEG_INFINITY; 3];
        for &p in &mesh.positions {
            if p[0] > 10.0 {
                for a in 0..3 {
                    bmin[a] = bmin[a].min(p[a]);
                    bmax[a] = bmax[a].max(p[a]);
                }
            }
        }
        let vox = mesh_to_voxel(mesh, &geom).map_or(0, |vm| {
            let mut count = 0usize;
            for k in 0..geom.dims[2] {
                for j in 0..geom.dims[1] {
                    for i in 54..geom.dims[0] {
                        if vm.get(i, j, k) {
                            count += 1;
                        }
                    }
                }
            }
            count
        });
        (bmin, bmax, vox)
    };

    let init_vol = roi.ensure_mesh(&geom)?.signed_volume_cc();
    let (init_min, init_max, init_vox) = measure_right_lobe(roi.ensure_mesh(&geom)?);

    let frame_a = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 30.0, 0.0, 0.0);
    let frame_b = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], -35.0, 25.0, 0.0);

    for step in 0..8_usize {
        let f = if step < 4 { frame_a } else { frame_b };
        let dy = (step % 4) as f64 * 3.0;
        let center = [-30.0, 8.0 + dy, 0.0];
        let on_plane = f.lps_to_uv_mm(center);
        let projected = [
            f.origin_lps[0] + f.u_axis[0] * on_plane[0] + f.v_axis[0] * on_plane[1],
            f.origin_lps[1] + f.u_axis[1] * on_plane[0] + f.v_axis[1] * on_plane[1],
            f.origin_lps[2] + f.u_axis[2] * on_plane[0] + f.v_axis[2] * on_plane[1],
        ];
        roi.apply_oblique_brush(
            &geom,
            ObliqueBrushStroke {
                frame: f,
                center_lps: projected,
                prev_lps: None,
                radius_mm: 9.0,
                erase: false,
            },
        )?;
    }

    let final_mesh = roi.ensure_mesh(&geom)?;
    let final_vol = final_mesh.signed_volume_cc();
    assert!(
        final_vol > init_vol,
        "expected volume growth ({init_vol:.2} -> {final_vol:.2})"
    );

    let (post_min, post_max, post_vox) = measure_right_lobe(final_mesh);
    for a in 0..3 {
        assert!(
            (post_min[a] - init_min[a]).abs() < 1.0,
            "untouched lobe min axis {a} shifted: {:.2} -> {:.2}",
            init_min[a],
            post_min[a]
        );
        assert!(
            (post_max[a] - init_max[a]).abs() < 1.0,
            "untouched lobe max axis {a} shifted: {:.2} -> {:.2}",
            init_max[a],
            post_max[a]
        );
    }
    let rel_vox_err = (post_vox as f64 - init_vox as f64).abs() / (init_vox.max(1) as f64);
    assert!(
        rel_vox_err < 0.03,
        "untouched lobe voxel drift {rel_vox_err:.4} ({init_vox} -> {post_vox})"
    );
    Ok(())
}

#[test]
fn editing_oblique_contour_in_axial_bridges_horizontally_without_tilt() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut roi = RoiStructure::new_empty(
        RoiId(11),
        RoiMetadata::new("ObliqueThenAxial", [251, 191, 36, 255], RtRoiType::Gtv),
        RepresentationKind::Contour,
        &geom,
    )?;

    let frame_obl = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 35.0, 0.0, 0.0);
    for step in -2..=2_i32 {
        let f = frame_obl.offset_along_normal(step as f64 * frame_obl.slice_step_mm);
        roi.apply_oblique_brush(
            &geom,
            ObliqueBrushStroke {
                frame: f,
                center_lps: f.origin_lps,
                prev_lps: None,
                radius_mm: 12.0,
                erase: false,
            },
        )?;
    }
    assert!(roi.has_oblique_contour_basis());

    let k_ax = 32usize;
    let z32 = geom.ijk_to_lps([0.0, 0.0, k_ax as f64])[2];
    roi.apply_orthogonal_brush(
        &geom,
        ContourBrushStroke {
            plane: SlicePlane::Axial,
            slice_index: k_ax,
            center_lps: [24.0, 0.0, z32],
            prev_lps: Some([16.0, 0.0, z32]),
            radius_mm: 7.0,
            erase: false,
        },
    )?;

    assert_eq!(roi.authoritative, RepresentationKind::Mesh);
    assert!(!roi.has_oblique_contour_basis());
    let mesh = roi.ensure_mesh(&geom)?;

    let wing_zs: Vec<f64> = mesh
        .positions
        .iter()
        .filter(|p| p[0] > 18.0)
        .map(|p| p[2] as f64)
        .collect();
    assert!(
        !wing_zs.is_empty(),
        "expected horizontal axial wing vertices"
    );
    let mean_z = wing_zs.iter().sum::<f64>() / wing_zs.len() as f64;
    let max_dev = wing_zs
        .iter()
        .map(|&z| (z - z32).abs())
        .fold(0.0_f64, f64::max);
    assert!(
        (mean_z - z32).abs() < 1.2,
        "axial wing tilted/shifted: mean_z={mean_z:.2} vs z32={z32:.2}"
    );
    assert!(
        max_dev < 4.0,
        "axial wing vertical extent {max_dev:.2} exceeded horizontal slab band"
    );

    assert!(!slice_mesh_on_plane_frame(mesh, &frame_obl).is_empty());
    assert!(!slice_mesh_on_plane(mesh, &geom, SlicePlane::Axial, k_ax).is_empty());
    Ok(())
}

#[test]
fn mesh_to_voxel_winding_parity_has_zero_column_holes_on_rotated_mesh() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let src_mask = make_sphere_mask(&geom, 18.0)?;
    let mesh = voxel_to_mesh(&src_mask)?;

    let frame = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 37.0, -24.0, 19.0);
    let rot_origin = frame.norm_uv_to_lps(0.0, 0.0);
    let rot_origin_shifted = [
        rot_origin[0] - frame.normal[0] * 36.0,
        rot_origin[1] - frame.normal[1] * 36.0,
        rot_origin[2] - frame.normal[2] * 36.0,
    ];
    let _ = rot_origin_shifted;
    let rot_geom = VolumeGeometry::with_direction(
        [48, 48, 48],
        [
            -35.25 * frame.u_axis[0] - 35.25 * frame.v_axis[0] - 35.25 * frame.normal[0],
            -35.25 * frame.u_axis[1] - 35.25 * frame.v_axis[1] - 35.25 * frame.normal[1],
            -35.25 * frame.u_axis[2] - 35.25 * frame.v_axis[2] - 35.25 * frame.normal[2],
        ],
        [1.5, 1.5, 1.5],
        [frame.u_axis, frame.v_axis, frame.normal],
    )?;

    let voxelized = mesh_to_voxel(&mesh, &rot_geom)?;
    let mut analytic = VoxelMask::new_empty(rot_geom.clone())?;
    analytic.paint_sphere_lps([0.0, 0.0, 0.0], 18.0, true);

    for k in 0..48 {
        for j in 0..48 {
            for i in 0..48 {
                let p = rot_geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
                if r < 16.0 {
                    assert!(
                        voxelized.get(i, j, k),
                        "column hole inside sphere at ({i},{j},{k}) r={r:.2}"
                    );
                } else if r > 20.0 {
                    assert!(
                        !voxelized.get(i, j, k),
                        "spurious outside fill at ({i},{j},{k}) r={r:.2}"
                    );
                }
            }
        }
    }

    let d = voxelized.dice(&analytic);
    assert!(d > 0.95, "rotated mesh_to_voxel Dice {d:.4} <= 0.95");
    Ok(())
}

#[test]
fn sdf_cache_reused_across_mixed_planes_with_zero_drift() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut mask = VoxelMask::new_empty(geom.clone())?;
    mask.paint_sphere_lps([-36.0, 0.0, 0.0], 11.0, true);
    mask.paint_sphere_lps([36.0, 0.0, 0.0], 11.0, true);

    let mut roi = RoiStructure::from_voxel(
        RoiId(12),
        RoiMetadata::new("MixedCacheBone", [168, 138, 255, 255], RtRoiType::Other),
        mask,
    );
    let _ = roi.ensure_mesh(&geom)?;

    let left_centroid = |r: &mut RoiStructure| -> med_core::Result<(usize, [f64; 3])> {
        let m = r.ensure_mesh(&geom)?;
        let mut sum = [0.0_f64; 3];
        let mut count = 0usize;
        for p in &m.positions {
            if p[0] < -15.0 {
                sum[0] += p[0] as f64;
                sum[1] += p[1] as f64;
                sum[2] += p[2] as f64;
                count += 1;
            }
        }
        if count > 0 {
            sum[0] /= count as f64;
            sum[1] /= count as f64;
            sum[2] /= count as f64;
        }
        Ok((count, sum))
    };
    let (cnt_before, c_before) = left_centroid(&mut roi)?;

    let ob_frame = PlaneFrame::from_euler_deg(&geom, [36.0, 0.0, 0.0], 30.0, -15.0, 0.0);
    let z32 = geom.ijk_to_lps([0.0, 0.0, 32.0])[2];
    let x_right = 36.0;
    let y32 = geom.ijk_to_lps([0.0, 32.0, 0.0])[1];

    for step in 0..30 {
        let offset = (step as f64 - 15.0) * 0.4;
        match step % 4 {
            0 => roi.apply_oblique_brush(
                &geom,
                ObliqueBrushStroke {
                    frame: ob_frame,
                    center_lps: [36.0 + offset, 0.0, 0.0],
                    prev_lps: None,
                    radius_mm: 7.0,
                    erase: false,
                },
            )?,
            1 => roi.apply_orthogonal_brush(
                &geom,
                ContourBrushStroke {
                    plane: SlicePlane::Axial,
                    slice_index: 32,
                    center_lps: [36.0 + offset, 0.0, z32],
                    prev_lps: None,
                    radius_mm: 7.0,
                    erase: false,
                },
            )?,
            2 => roi.apply_orthogonal_brush(
                &geom,
                ContourBrushStroke {
                    plane: SlicePlane::Sagittal,
                    slice_index: 56,
                    center_lps: [x_right, offset, 0.0],
                    prev_lps: None,
                    radius_mm: 7.0,
                    erase: false,
                },
            )?,
            _ => roi.apply_orthogonal_brush(
                &geom,
                ContourBrushStroke {
                    plane: SlicePlane::Coronal,
                    slice_index: 32,
                    center_lps: [36.0 + offset, y32, 0.0],
                    prev_lps: None,
                    radius_mm: 7.0,
                    erase: false,
                },
            )?,
        }
    }

    let stats = roi.perf_stats();
    assert_eq!(
        stats.sdf_cache_rebuilds, 1,
        "expected exactly 1 cold rebuild across mixed planes, got {}",
        stats.sdf_cache_rebuilds
    );
    assert_eq!(
        stats.sdf_cache_hits, 29,
        "expected 29 warm SDF cache hits across 30 strokes, got {}",
        stats.sdf_cache_hits
    );

    let (cnt_after, c_after) = left_centroid(&mut roi)?;
    assert_eq!(cnt_before, cnt_after, "untouched lobe vertex count changed");
    let drift_mm = ((c_after[0] - c_before[0]).powi(2)
        + (c_after[1] - c_before[1]).powi(2)
        + (c_after[2] - c_before[2]).powi(2))
    .sqrt();
    assert!(
        drift_mm < 1e-4,
        "untouched lobe drifted by {drift_mm:.6} mm"
    );
    Ok(())
}

fn assert_strict_manifold(mesh: &TriangleMesh, label: &str) {
    assert!(!mesh.is_empty(), "{label}: mesh is empty");
    let mut edges: HashMap<(u32, u32), usize> = HashMap::new();
    for tri in mesh.indices.chunks_exact(3) {
        for &(u, v) in &[(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let key = if u < v { (u, v) } else { (v, u) };
            *edges.entry(key).or_insert(0) += 1;
        }
    }
    let bad = edges.values().filter(|&&c| c != 2).count();
    assert_eq!(
        bad,
        0,
        "{label}: expected all edges shared by 2 triangles, found {bad} non-manifold/open edges out of {}",
        edges.len()
    );
}

fn assert_closed_surface(mesh: &TriangleMesh, label: &str) {
    assert!(!mesh.is_empty(), "{label}: mesh is empty");
    let mut edges: HashMap<(u32, u32), usize> = HashMap::new();
    for tri in mesh.indices.chunks_exact(3) {
        for &(u, v) in &[(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            let key = if u < v { (u, v) } else { (v, u) };
            *edges.entry(key).or_insert(0) += 1;
        }
    }
    let odd_edges = edges.values().filter(|&&c| c % 2 != 0).count();
    assert_eq!(
        odd_edges,
        0,
        "{label}: expected 0 open/odd boundary edges across bricks, found {odd_edges} out of {}",
        edges.len()
    );
    let pinch_edges = edges.values().filter(|&&c| c > 2).count();
    assert!(
        pinch_edges * 200 <= edges.len(),
        "{label}: excessive non-manifold pinch edges ({pinch_edges}/{})",
        edges.len()
    );
}

fn make_box_mesh(bmin: [f32; 3], bmax: [f32; 3], div: [usize; 3]) -> TriangleMesh {
    let mut pos_map: HashMap<[i64; 3], u32> = HashMap::new();
    let mut positions = Vec::new();
    let mut indices = Vec::new();

    let mut intern = |p: [f32; 3]| -> u32 {
        let key = [
            (p[0] * 1000.0).round() as i64,
            (p[1] * 1000.0).round() as i64,
            (p[2] * 1000.0).round() as i64,
        ];
        *pos_map.entry(key).or_insert_with(|| {
            let id = positions.len() as u32;
            positions.push(p);
            id
        })
    };

    let lerp = |a: f32, b: f32, i: usize, n: usize| a + (b - a) * (i as f32 / n as f32);

    for (axis, sign_max) in [
        (0usize, false),
        (0, true),
        (1, false),
        (1, true),
        (2, false),
        (2, true),
    ] {
        let u_axis = (axis + 1) % 3;
        let v_axis = (axis + 2) % 3;
        let nu = div[u_axis];
        let nv = div[v_axis];
        let fixed = if sign_max { bmax[axis] } else { bmin[axis] };
        for iv in 0..nv {
            for iu in 0..nu {
                let mut corners = [[0.0_f32; 3]; 4];
                for (c, (du, dv)) in [(0, 0), (1, 0), (1, 1), (0, 1)].iter().enumerate() {
                    corners[c][axis] = fixed;
                    corners[c][u_axis] = lerp(bmin[u_axis], bmax[u_axis], iu + du, nu);
                    corners[c][v_axis] = lerp(bmin[v_axis], bmax[v_axis], iv + dv, nv);
                }
                let q = [
                    intern(corners[0]),
                    intern(corners[1]),
                    intern(corners[2]),
                    intern(corners[3]),
                ];
                if sign_max {
                    indices.extend_from_slice(&[q[0], q[1], q[2], q[0], q[2], q[3]]);
                } else {
                    indices.extend_from_slice(&[q[0], q[2], q[1], q[0], q[3], q[2]]);
                }
            }
        }
    }

    TriangleMesh::new(positions, indices)
}

#[test]
fn sparse_sdf_large_350mm_organ_keeps_fine_detail_and_zero_drift() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let bar = make_box_mesh([-175.0, -24.0, -24.0], [175.0, 24.0, 24.0], [36, 6, 6]);
    let meta = RoiMetadata::new("LargeBar350mm", [56, 189, 248, 255], RtRoiType::External);
    let mut roi = RoiStructure::from_mesh(RoiId(20), meta, bar);

    let ob_frame = PlaneFrame::from_euler_deg(&geom, [165.0, 0.0, 0.0], 25.0, 15.0, 0.0);
    let mut left_before: Vec<[f32; 3]> = Vec::new();
    for step in 0..10_usize {
        let off = step as f64 * 0.6;
        if step % 2 == 0 {
            roi.apply_oblique_brush(
                &geom,
                ObliqueBrushStroke {
                    frame: ob_frame,
                    center_lps: [165.0 + off, 0.0, 0.0],
                    prev_lps: None,
                    radius_mm: 8.0,
                    erase: false,
                },
            )?;
        } else {
            roi.apply_orthogonal_brush(
                &geom,
                ContourBrushStroke {
                    plane: SlicePlane::Axial,
                    slice_index: 32,
                    center_lps: [165.0 + off, 0.0, 1.0],
                    prev_lps: None,
                    radius_mm: 8.0,
                    erase: false,
                },
            )?;
        }
        if step == 0 {
            left_before = roi
                .ensure_mesh(&geom)?
                .positions
                .iter()
                .copied()
                .filter(|p| p[0] < -100.0)
                .collect();
        }
    }

    let stats = roi.perf_stats();
    assert_eq!(stats.sdf_cache_rebuilds, 1);
    assert_eq!(stats.sdf_cache_hits, 9);
    assert!(
        stats.sdf_active_bricks > 100 && stats.sdf_active_bricks < 8_000,
        "unexpected active brick count {} for 350mm sparse bar",
        stats.sdf_active_bricks
    );

    let final_mesh = roi.ensure_mesh(&geom)?;
    assert_closed_surface(final_mesh, "large_350mm_sparse_bar");
    let left_after: Vec<[f32; 3]> = final_mesh
        .positions
        .iter()
        .copied()
        .filter(|p| p[0] < -100.0)
        .collect();
    assert_eq!(
        left_before.len(),
        left_after.len(),
        "untouched left end changed vertex count"
    );
    let max_drift = left_before
        .iter()
        .zip(left_after.iter())
        .map(|(a, b)| {
            ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
        })
        .fold(0.0_f32, f32::max);
    assert!(
        max_drift < 1e-4,
        "untouched end of 350mm organ drifted by {max_drift:.6} mm"
    );
    Ok(())
}

#[test]
fn sparse_sdf_fine_sub_mm_structure_edit() -> med_core::Result<()> {
    let geom = VolumeGeometry::axis_aligned([32, 32, 32], [-15.5, -15.5, -15.5], [1.0, 1.0, 1.0])?;
    let meta = RoiMetadata::new("MicroStructure", [244, 114, 182, 255], RtRoiType::Oar);
    let mut roi = RoiStructure::new_empty(RoiId(21), meta, RepresentationKind::Mesh, &geom)?;

    let frame_ax = PlaneFrame::from_orthogonal(&geom, SlicePlane::Axial, 16);
    let frame_ob = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 30.0, 0.0, 0.0);
    for step in -2..=2_i32 {
        let f = frame_ax.offset_along_normal(step as f64 * 0.6);
        roi.apply_oblique_brush(
            &geom,
            ObliqueBrushStroke {
                frame: f,
                center_lps: f.origin_lps,
                prev_lps: None,
                radius_mm: 3.0,
                erase: false,
            },
        )?;
    }
    roi.apply_oblique_brush(
        &geom,
        ObliqueBrushStroke {
            frame: frame_ob,
            center_lps: [2.0, 0.0, 0.0],
            prev_lps: None,
            radius_mm: 2.0,
            erase: false,
        },
    )?;

    let mesh = roi.ensure_mesh(&geom)?;
    assert_closed_surface(mesh, "fine_sub_mm_micro");
    let vol = mesh.signed_volume_cc();
    assert!(
        vol > 0.05 && vol < 0.5,
        "unexpected micro volume {vol:.3} cc"
    );
    let sag_loops = slice_mesh_on_plane(mesh, &geom, SlicePlane::Sagittal, 15);
    assert!(!sag_loops.is_empty());
    assert!(
        sag_loops[0].len() >= 12,
        "expected fine sagittal loop >= 12 pts, got {}",
        sag_loops[0].len()
    );
    Ok(())
}

#[test]
fn continuous_sdf_margin_expand_and_erode_mesh() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let fine =
        VolumeGeometry::axis_aligned([64, 64, 64], [-47.25, -47.25, -47.25], [1.5, 1.5, 1.5])?;
    let mut seed = VoxelMask::new_empty(fine)?;
    seed.paint_sphere_lps([0.0, 0.0, 0.0], 16.0, true);
    let mesh_seed = voxel_to_mesh(&seed)?;

    let meta = RoiMetadata::new("MeshSphere", [245, 76, 76, 255], RtRoiType::Gtv);
    let mut roi = RoiStructure::from_mesh(RoiId(22), meta, mesh_seed);

    roi.apply_margin_mm(&geom, 5.0)?;
    assert_eq!(roi.authoritative, RepresentationKind::Mesh);
    let expanded = roi.ensure_mesh(&geom)?;
    assert_closed_surface(expanded, "sdf_margin_plus5");
    let exp_cc = expanded.signed_volume_cc();
    let expected_21 = (4.0 / 3.0) * std::f64::consts::PI * 21.0_f64.powi(3) / 1000.0;
    let err_21 = (exp_cc - expected_21).abs() / expected_21;
    assert!(
        err_21 < 0.06,
        "SDF +5mm margin volume {exp_cc:.2}cc vs {expected_21:.2}cc (err={err_21:.4})"
    );

    roi.apply_margin_mm(&geom, -4.0)?;
    assert_eq!(roi.authoritative, RepresentationKind::Mesh);
    let eroded = roi.ensure_mesh(&geom)?;
    assert_closed_surface(eroded, "sdf_margin_minus4");
    let er_cc = eroded.signed_volume_cc();
    let expected_17 = (4.0 / 3.0) * std::f64::consts::PI * 17.0_f64.powi(3) / 1000.0;
    let err_17 = (er_cc - expected_17).abs() / expected_17;
    assert!(
        err_17 < 0.06,
        "SDF -4mm margin volume {er_cc:.2}cc vs {expected_17:.2}cc (err={err_17:.4})"
    );
    Ok(())
}

#[test]
fn continuous_sdf_boolean_union_subtract_intersect_mesh() -> med_core::Result<()> {
    let fine =
        VolumeGeometry::axis_aligned([64, 64, 64], [-47.25, -47.25, -47.25], [1.5, 1.5, 1.5])?;
    let mut mask_a = VoxelMask::new_empty(fine.clone())?;
    mask_a.paint_sphere_lps([0.0, 0.0, 0.0], 16.0, true);
    let mut mask_b = VoxelMask::new_empty(fine.clone())?;
    mask_b.paint_sphere_lps([12.0, 0.0, 0.0], 14.0, true);

    let mesh_a = voxel_to_mesh(&mask_a)?;
    let mesh_b = voxel_to_mesh(&mask_b)?;
    let vol_a = mesh_a.signed_volume_cc();
    let vol_b = mesh_b.signed_volume_cc();

    let mut set = RoiSet::new();
    let id_a = set.add_mesh(
        RoiMetadata::new("A", [245, 76, 76, 255], RtRoiType::Gtv),
        mesh_a.clone(),
    );
    let id_sub = set.add_mesh(
        RoiMetadata::new("A_sub", [245, 160, 76, 255], RtRoiType::Ctv),
        mesh_a.clone(),
    );
    let id_int = set.add_mesh(
        RoiMetadata::new("A_int", [76, 160, 245, 255], RtRoiType::Ptv),
        mesh_a,
    );
    let id_b = set.add_mesh(
        RoiMetadata::new("B", [48, 208, 200, 255], RtRoiType::Oar),
        mesh_b,
    );

    set.boolean_op(&fine, id_a, id_b, BooleanOp::Union)?;
    set.boolean_op(&fine, id_sub, id_b, BooleanOp::Subtract)?;
    set.boolean_op(&fine, id_int, id_b, BooleanOp::Intersect)?;

    assert_eq!(
        set.get_mut_or_err(id_a)?.authoritative,
        RepresentationKind::Mesh
    );
    assert_eq!(
        set.get_mut_or_err(id_sub)?.authoritative,
        RepresentationKind::Mesh
    );
    assert_eq!(
        set.get_mut_or_err(id_int)?.authoritative,
        RepresentationKind::Mesh
    );

    let m_union = set.get_mut_or_err(id_a)?.ensure_mesh(&fine)?.clone();
    let m_sub = set.get_mut_or_err(id_sub)?.ensure_mesh(&fine)?.clone();
    let m_int = set.get_mut_or_err(id_int)?.ensure_mesh(&fine)?.clone();

    assert_closed_surface(&m_union, "sdf_union");
    assert_closed_surface(&m_sub, "sdf_subtract");
    assert_closed_surface(&m_int, "sdf_intersect");

    let v_union = m_union.signed_volume_cc();
    let v_sub = m_sub.signed_volume_cc();
    let v_int = m_int.signed_volume_cc();

    let partition_err = ((v_sub + v_int) - vol_a).abs() / vol_a;
    let inclusion_err = (v_union - (vol_a + vol_b - v_int)).abs() / v_union;
    assert!(
        partition_err < 0.05,
        "V(A\\B)+V(A∩B)={:.2} vs V(A)={vol_a:.2} (err={partition_err:.4})",
        v_sub + v_int
    );
    assert!(
        inclusion_err < 0.05,
        "V(A∪B)={v_union:.2} vs inclusion-exclusion {:.2} (err={inclusion_err:.4})",
        vol_a + vol_b - v_int
    );
    Ok(())
}

#[test]
fn adaptive_deform_3d_subdivides_stretched_region_watertight() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mask = make_sphere_mask(&geom, 18.0)?;
    let mut mesh = voxel_to_mesh(&mask)?;
    let pre_tris = mesh.triangle_count();

    for step in 0..4 {
        let x = 18.0 + step as f32 * 3.5;
        mesh.deform_3d([x, 0.0, 0.0], 12.0, [3.5, 0.0, 0.0]);
    }
    let post_tris = mesh.triangle_count();
    assert!(
        post_tris > pre_tris,
        "expected adaptive deform_3d to subdivide stretched triangles ({pre_tris} -> {post_tris})"
    );
    assert_strict_manifold(&mesh, "adaptive_deform_3d");
    Ok(())
}

#[test]
fn dual_contouring_svd_sharp_boolean_and_smooth_sphere_no_spikes() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let box_a = make_box_mesh([-16.0, -16.0, -16.0], [16.0, 16.0, 16.0], [6, 6, 6]);
    let box_b = make_box_mesh([2.0, 2.0, 2.0], [22.0, 22.0, 22.0], [5, 5, 5]);

    let mut set = RoiSet::new();
    let meta_a = RoiMetadata::new("BoxA", [245, 76, 76, 255], RtRoiType::Gtv);
    let meta_b = RoiMetadata::new("BoxB", [56, 189, 248, 255], RtRoiType::Oar);
    let id_a = set.add_mesh(meta_a, box_a);
    let id_b = set.add_mesh(meta_b, box_b);

    set.boolean_op(&geom, id_a, id_b, BooleanOp::Subtract)?;
    let roi_sub = set.get_mut_or_err(id_a)?;
    let sub_mesh = roi_sub.ensure_mesh(&geom)?.clone();
    assert_closed_surface(&sub_mesh, "dual_contouring_box_subtract");

    let snap = roi_sub.ensure_sdf_debug_snapshot(&geom)?;
    assert!(
        snap.qef_sharp_verts > 0,
        "expected QEF sharp vertices on subtracted box corner, got 0"
    );
    assert!(
        snap.boxes
            .iter()
            .any(|b| b.kind == SdfDebugBoxKind::NarrowBandL2),
        "expected NarrowBandL2 boxes on sharp boolean cut"
    );

    let fine_geom =
        VolumeGeometry::axis_aligned([64, 64, 64], [-47.25, -47.25, -47.25], [1.5, 1.5, 1.5])?;
    let sphere_mask = make_sphere_mask(&fine_geom, 20.0)?;
    let sphere_mesh = voxel_to_mesh(&sphere_mask)?;
    let grid = SparseSdfGrid::from_mesh(&sphere_mesh);
    let dc_sphere = grid.extract_mesh();
    assert_closed_surface(&dc_sphere, "dual_contouring_smooth_sphere");
    for p in &dc_sphere.positions {
        let r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
        assert!(
            (18.5..=21.5).contains(&r),
            "unexpected radial spike on smooth sphere Dual Contouring vertex: r={r:.3} mm"
        );
    }
    Ok(())
}

#[test]
fn bvh_culled_slice_matches_brute_force_across_planes() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mask = make_sphere_mask(&geom, 22.0)?;
    let mesh = voxel_to_mesh(&mask)?;
    let bvh = build_mesh_slice_bvh(&mesh);

    let planes = [
        PlaneFrame::from_orthogonal(&geom, SlicePlane::Axial, 32),
        PlaneFrame::from_orthogonal(&geom, SlicePlane::Coronal, 32),
        PlaneFrame::from_orthogonal(&geom, SlicePlane::Sagittal, 32),
        PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 32.0, -21.0, 15.0),
    ];

    for (idx, frame) in planes.iter().enumerate() {
        let brute = slice_mesh_on_plane_frame(&mesh, frame);
        let fast = slice_mesh_on_plane_frame_with_bvh(&mesh, &bvh, frame);
        assert_eq!(
            brute.len(),
            fast.len(),
            "plane {idx}: loop count mismatch ({} vs {})",
            brute.len(),
            fast.len()
        );
        let brute_verts: usize = brute.iter().map(Vec::len).sum();
        let fast_verts: usize = fast.iter().map(Vec::len).sum();
        assert_eq!(
            brute_verts, fast_verts,
            "plane {idx}: vertex count mismatch ({brute_verts} vs {fast_verts})"
        );

        let bounds = |loops: &[Vec<[f64; 3]>]| -> ([f64; 3], [f64; 3]) {
            let mut mn = [f64::INFINITY; 3];
            let mut mx = [f64::NEG_INFINITY; 3];
            for poly in loops {
                for p in poly {
                    for a in 0..3 {
                        mn[a] = mn[a].min(p[a]);
                        mx[a] = mx[a].max(p[a]);
                    }
                }
            }
            (mn, mx)
        };
        let (bmn, bmx) = bounds(&brute);
        let (fmn, fmx) = bounds(&fast);
        for a in 0..3 {
            assert!((bmn[a] - fmn[a]).abs() < 1e-4);
            assert!((bmx[a] - fmx[a]).abs() < 1e-4);
        }
    }
    Ok(())
}

#[test]
fn sdf_curvature_smooth_preserves_volume() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let box_mesh = make_box_mesh([-18.0, -14.0, -14.0], [18.0, 14.0, 14.0], [8, 6, 6]);
    let meta = RoiMetadata::new("SmoothTarget", [74, 222, 128, 255], RtRoiType::Ctv);
    let mut roi = RoiStructure::from_mesh(RoiId(30), meta, box_mesh);
    let initial_vol = roi.ensure_mesh(&geom)?.signed_volume_cc();

    roi.apply_curvature_smooth(&geom, 3)?;
    let smoothed = roi.ensure_mesh(&geom)?;
    assert_closed_surface(smoothed, "curvature_smoothed_box");
    let final_vol = smoothed.signed_volume_cc();
    let rel_drift = (final_vol - initial_vol).abs() / initial_vol;
    assert!(
        rel_drift < 0.05,
        "expected <5% volume drift after curvature smoothing ({initial_vol:.2} -> {final_vol:.2} cc, drift={rel_drift:.4})"
    );
    Ok(())
}

#[test]
fn sdf_debug_snapshot_reports_tiers_and_dirty_bricks() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mask = make_sphere_mask(&geom, 18.0)?;
    let mesh = voxel_to_mesh(&mask)?;
    let meta = RoiMetadata::new("DebugSnapRoi", [56, 189, 248, 255], RtRoiType::Gtv);
    let mut roi = RoiStructure::from_mesh(RoiId(31), meta, mesh);

    let ob_frame = PlaneFrame::from_euler_deg(&geom, [18.0, 0.0, 0.0], 25.0, 0.0, 0.0);
    roi.apply_oblique_brush(
        &geom,
        ObliqueBrushStroke {
            frame: ob_frame,
            center_lps: [18.0, 0.0, 0.0],
            prev_lps: None,
            radius_mm: 5.5,
            erase: false,
        },
    )?;

    let snap = roi.ensure_sdf_debug_snapshot(&geom)?;
    assert!(!snap.normals.is_empty(), "expected sampled outward normals");
    assert!(
        snap.boxes
            .iter()
            .any(|b| b.kind == SdfDebugBoxKind::MacroTile),
        "expected MacroTile boxes in debug snapshot"
    );
    assert!(
        snap.boxes
            .iter()
            .any(|b| b.kind == SdfDebugBoxKind::DirtyRecent),
        "expected DirtyRecent boxes after brush stroke"
    );
    assert!(
        snap.boxes.iter().any(|b| matches!(
            b.kind,
            SdfDebugBoxKind::NarrowBandL0
                | SdfDebugBoxKind::NarrowBandL1
                | SdfDebugBoxKind::NarrowBandL2
        )),
        "expected NarrowBand brick tiers in debug snapshot"
    );
    Ok(())
}

#[test]
fn adaptive_octree_mixed_levels_2_to_1_balanced_and_watertight() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let bar = make_box_mesh([-175.0, -24.0, -24.0], [175.0, 24.0, 24.0], [36, 6, 6]);
    let meta = RoiMetadata::new("AdaptiveBar350mm", [56, 189, 248, 255], RtRoiType::External);
    let mut roi = RoiStructure::from_mesh(RoiId(32), meta, bar);

    let ob_frame = PlaneFrame::from_euler_deg(&geom, [160.0, 0.0, 0.0], 25.0, 15.0, 0.0);
    roi.apply_oblique_brush(
        &geom,
        ObliqueBrushStroke {
            frame: ob_frame,
            center_lps: [160.0, 0.0, 0.0],
            prev_lps: None,
            radius_mm: 4.0,
            erase: false,
        },
    )?;
    assert_closed_surface(roi.ensure_mesh(&geom)?, "adaptive_octree_warm_cache");

    let seed_pos = roi
        .ensure_mesh(&geom)?
        .positions
        .iter()
        .copied()
        .filter(|p| p[0] < -100.0)
        .collect::<Vec<_>>();

    roi.apply_oblique_brush(
        &geom,
        ObliqueBrushStroke {
            frame: ob_frame,
            center_lps: [164.0, 4.0, 0.0],
            prev_lps: Some([160.0, 0.0, 0.0]),
            radius_mm: 4.0,
            erase: false,
        },
    )?;

    let edited = roi.ensure_mesh(&geom)?;
    assert_closed_surface(edited, "adaptive_octree_mixed_levels");

    let left_after: Vec<[f32; 3]> = edited
        .positions
        .iter()
        .copied()
        .filter(|p| p[0] < -100.0)
        .collect();
    assert_eq!(
        seed_pos.len(),
        left_after.len(),
        "untouched left end changed vertex count across octree brush edit"
    );
    let max_drift = seed_pos
        .iter()
        .zip(left_after.iter())
        .map(|(a, b)| {
            ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
        })
        .fold(0.0_f32, f32::max);
    assert!(
        max_drift < 1e-4,
        "expected 0mm drift on untouched end, got {max_drift:.6}mm"
    );

    let snap = roi.ensure_sdf_debug_snapshot(&geom)?;
    assert!(
        snap.l0_bricks > 0 && snap.l1_bricks > 0 && snap.l2_bricks > 0,
        "expected L0={}, L1={}, L2={} all > 0 in mixed adaptive octree",
        snap.l0_bricks,
        snap.l1_bricks,
        snap.l2_bricks
    );

    let l0_boxes: Vec<_> = snap
        .boxes
        .iter()
        .filter(|b| {
            let ext = b.max_lps[0] - b.min_lps[0];
            b.kind != SdfDebugBoxKind::MacroTile && (ext - 12.8).abs() < 0.1
        })
        .collect();
    let l2_boxes: Vec<_> = snap
        .boxes
        .iter()
        .filter(|b| {
            let ext = b.max_lps[0] - b.min_lps[0];
            b.kind != SdfDebugBoxKind::MacroTile && (ext - 3.2).abs() < 0.1
        })
        .collect();
    for b0 in &l0_boxes {
        for b2 in &l2_boxes {
            let touching = (0..3).all(|a| {
                b0.min_lps[a] <= b2.max_lps[a] + 0.05 && b0.max_lps[a] + 0.05 >= b2.min_lps[a]
            });
            assert!(
                !touching,
                "2:1 octree balance violation: L0 box {:?}..{:?} touches L2 box {:?}..{:?}",
                b0.min_lps, b0.max_lps, b2.min_lps, b2.max_lps
            );
        }
    }
    Ok(())
}

#[test]
fn sdf_nudge_3d_push_out_and_push_in_watertight_no_folds() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mask = make_sphere_mask(&geom, 20.0)?;
    let mesh = voxel_to_mesh(&mask)?;
    let meta = RoiMetadata::new("Nudge3DSphere", [245, 76, 76, 255], RtRoiType::Gtv);
    let mut roi = RoiStructure::from_mesh(RoiId(33), meta, mesh);
    let vol_orig = roi.ensure_mesh(&geom)?.signed_volume_cc();

    for i in 0..4 {
        let x = 14.0 + i as f32 * 3.0;
        roi.apply_nudge_3d(&geom, [x, 0.0, 0.0], 8.0, [3.0, 0.0, 0.0])?;
    }
    let pushed_out = roi.ensure_mesh(&geom)?.clone();
    assert_closed_surface(&pushed_out, "nudge_3d_push_out");
    let vol_out = pushed_out.signed_volume_cc();
    assert!(
        vol_out > vol_orig + 1.0,
        "expected outward 3D nudge to increase volume ({vol_orig:.2} -> {vol_out:.2} cc)"
    );
    let loops_out = slice_mesh_on_plane(&pushed_out, &geom, SlicePlane::Axial, 32);
    assert_eq!(
        loops_out.len(),
        1,
        "expected single clean contour loop after outward 3D nudge, got {}",
        loops_out.len()
    );

    for i in 0..5 {
        let x = 38.0 - i as f32 * 3.0;
        roi.apply_nudge_3d(&geom, [x, 0.0, 0.0], 8.0, [-3.0, 0.0, 0.0])?;
    }
    let pushed_in = roi.ensure_mesh(&geom)?.clone();
    assert_closed_surface(&pushed_in, "nudge_3d_push_in");
    let vol_in = pushed_in.signed_volume_cc();
    assert!(
        vol_in < vol_out - 1.0,
        "expected inward 3D nudge to decrease volume ({vol_out:.2} -> {vol_in:.2} cc)"
    );
    let loops_in = slice_mesh_on_plane(&pushed_in, &geom, SlicePlane::Axial, 32);
    assert_eq!(
        loops_in.len(),
        1,
        "expected single clean contour loop after inward 3D nudge, got {}",
        loops_in.len()
    );
    Ok(())
}

#[test]
fn smooth_spline_create_add_slice_remove_and_hole() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut roi = RoiStructure::new_empty(
        RoiId(34),
        RoiMetadata::new("SplineRoi", [245, 76, 76, 255], RtRoiType::Gtv),
        RepresentationKind::Mesh,
        &geom,
    )?;
    let frame = PlaneFrame::from_orthogonal(&geom, SlicePlane::Axial, 32);
    let z = frame.origin_lps[2];

    roi.apply_spline_edit(
        &geom,
        &frame,
        &[
            [-14.0, 0.0, z],
            [0.0, -14.0, z],
            [14.0, 0.0, z],
            [0.0, 14.0, z],
        ],
    )?;
    let created = roi.ensure_mesh(&geom)?.clone();
    assert_closed_surface(&created, "spline_created");
    let v_created = created.signed_volume_cc();
    assert!(
        v_created > 0.5,
        "expected created spline slab volume > 0.5cc, got {v_created:.2}"
    );
    let created_loops = slice_mesh_on_plane_frame(&created, &frame);
    assert_eq!(created_loops.len(), 1);
    assert!(
        created_loops[0].len() >= 16,
        "expected smooth spline contour (>= 16 pts), got {}",
        created_loops[0].len()
    );

    roi.apply_spline_edit(
        &geom,
        &frame,
        &[
            [6.0, -4.0, z],
            [22.0, -6.0, z],
            [22.0, 6.0, z],
            [6.0, 4.0, z],
        ],
    )?;
    let added = roi.ensure_mesh(&geom)?.clone();
    assert_closed_surface(&added, "spline_added_lobe");
    let v_added = added.signed_volume_cc();
    assert!(
        v_added > v_created + 0.1,
        "expected outward bridge spline to add volume ({v_created:.2} -> {v_added:.2})"
    );
    assert_eq!(slice_mesh_on_plane_frame(&added, &frame).len(), 1);

    roi.apply_spline_edit(
        &geom,
        &frame,
        &[
            [-6.0, -24.0, z],
            [-6.0, 0.0, z],
            [-6.0, 24.0, z],
        ],
    )?;
    let sliced = roi.ensure_mesh(&geom)?.clone();
    assert_closed_surface(&sliced, "spline_sliced_off");
    let v_sliced = sliced.signed_volume_cc();
    assert!(
        v_sliced < v_added - 0.1,
        "expected slice-through spline to remove area ({v_added:.2} -> {v_sliced:.2})"
    );
    assert_eq!(
        slice_mesh_on_plane_frame(&sliced, &frame).len(),
        1,
        "expected single clean remaining loop after slice-through removal"
    );

    roi.apply_spline_edit(
        &geom,
        &frame,
        &[
            [0.0, -4.0, z],
            [5.0, 0.0, z],
            [0.0, 4.0, z],
            [-3.0, 0.0, z],
        ],
    )?;
    let holed = roi.ensure_mesh(&geom)?.clone();
    assert_closed_surface(&holed, "spline_interior_hole");
    let v_holed = holed.signed_volume_cc();
    assert!(
        v_holed < v_sliced - 0.02,
        "expected interior spline hole to decrease volume ({v_sliced:.2} -> {v_holed:.2})"
    );
    assert_eq!(
        slice_mesh_on_plane_frame(&holed, &frame).len(),
        2,
        "expected outer loop + inner hole loop on slice"
    );
    Ok(())
}
