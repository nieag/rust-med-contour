use std::collections::HashMap;

use med_core::{ImageVolume, PlaneFrame, SlicePlane, VolumeGeometry};
use med_roi::{
    BooleanOp, ContourPolygon, ContourSet, RoiId, RoiKind, RoiMetadata, RoiSet, RoiStructure,
    RtRoiType, SdfDebugBoxKind, SparseSdfGrid, TriangleMesh, VoxelMask, slice_mesh_on_plane,
    slice_mesh_on_plane_frame,
};

fn sphere_geom() -> med_core::Result<VolumeGeometry> {
    VolumeGeometry::axis_aligned([40, 40, 40], [-39.0, -39.0, -39.0], [2.0, 2.0, 2.0])
}

fn sphere_24_sdf(p: [f64; 3]) -> f32 {
    ((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() - 24.0) as f32
}

fn sphere_16_sdf(p: [f64; 3]) -> f32 {
    ((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() - 16.0) as f32
}

fn make_sphere_mask(geom: &VolumeGeometry, radius_mm: f64) -> med_core::Result<VoxelMask> {
    let mut mask = VoxelMask::new_empty(geom.clone())?;
    let [nx, ny, nz] = geom.dims;
    for k in 0..nz {
        for j in 0..ny {
            for i in 0..nx {
                let p = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                if (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() <= radius_mm {
                    mask.set(i, j, k, true);
                }
            }
        }
    }
    Ok(mask)
}

fn assert_strict_manifold(mesh: &TriangleMesh, label: &str) {
    assert!(!mesh.is_empty(), "{label}: mesh is empty");
    let mut edges: HashMap<(u32, u32), usize> = HashMap::new();
    for tri in mesh.indices.as_chunks::<3>().0 {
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
    for tri in mesh.indices.as_chunks::<3>().0 {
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
fn analytic_sdf_sphere_volume_and_boundary_roundtrips() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let sdf =
        SparseSdfGrid::from_analytic_sdf([-26.0, -26.0, -26.0], [26.0, 26.0, 26.0], sphere_24_sdf);
    let mut roi = RoiStructure::from_sdf(
        RoiId(1),
        RoiMetadata::new("AnalyticSphere", [245, 76, 76, 255], RtRoiType::Gtv),
        sdf,
    );

    let analytic_cc = (4.0 / 3.0) * std::f64::consts::PI * 24.0_f64.powi(3) / 1000.0;
    let sdf_cc = roi.metrics().volume_cc;
    assert!(
        (sdf_cc - analytic_cc).abs() / analytic_cc < 0.04,
        "analytic sphere mismatch: got {sdf_cc:.2} vs {analytic_cc:.2}"
    );
    assert!(!roi.is_mesh_fresh());

    let mesh = roi.ensure_mesh();
    assert_strict_manifold(mesh, "analytic_sphere_dual_contouring");
    let mesh_cc = mesh.signed_volume_cc();
    assert!(
        (mesh_cc - analytic_cc).abs() / analytic_cc < 0.05,
        "lazy DC mesh volume mismatch: got {mesh_cc:.2} vs {analytic_cc:.2}"
    );

    let mask_exp = roi.export_to_voxel_mask(&geom)?;
    let mask_ref = make_sphere_mask(&geom, 24.0)?;
    assert!(mask_exp.dice(&mask_ref) > 0.92);

    let roi_from_vox = RoiStructure::from_voxel_mask(
        RoiId(2),
        RoiMetadata::new("FromVox", [56, 189, 248, 255], RtRoiType::Gtv),
        &mask_ref,
    )?;
    assert_eq!(roi_from_vox.kind(), RoiKind::Sdf);
    let back_mask = roi_from_vox.export_to_voxel_mask(&geom)?;
    assert!(back_mask.dice(&mask_ref) > 0.90);

    let contours = roi.export_to_contours(&geom)?;
    assert!(contours.slice_count() >= 18);
    let roi_from_con = RoiStructure::from_contours(
        RoiId(3),
        RoiMetadata::new("FromCon", [74, 222, 128, 255], RtRoiType::Ctv),
        &contours,
        &geom,
    )?;
    let con_vox = roi_from_con.export_to_voxel_mask(&geom)?;
    assert!(con_vox.dice(&mask_ref) > 0.85);
    Ok(())
}

#[test]
fn slice_lock_vs_3d_falloff_and_mixed_plane_brushes() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let make_roi = || {
        RoiStructure::from_sdf(
            RoiId(1),
            RoiMetadata::new("Sphere", [245, 76, 76, 255], RtRoiType::Gtv),
            SparseSdfGrid::from_analytic_sdf(
                [-20.0, -20.0, -20.0],
                [20.0, 20.0, 20.0],
                sphere_16_sdf,
            ),
        )
    };

    let mut roi_falloff = make_roi();
    let mut roi_locked = make_roi();
    let mid_frame = PlaneFrame::from_orthogonal(&geom, SlicePlane::Axial, 20);
    let p_a = mid_frame.norm_uv_to_lps(0.65, 0.50);
    let p_b = mid_frame.norm_uv_to_lps(0.75, 0.50);

    let base_vol = roi_falloff.metrics().volume_cc;
    roi_falloff.apply_brush_on_frame(&mid_frame, p_a, p_b, 9.0, false, false)?;
    roi_locked.apply_brush_on_frame(&mid_frame, p_a, p_b, 9.0, false, true)?;
    let vol_falloff = roi_falloff.metrics().volume_cc;
    let vol_locked = roi_locked.metrics().volume_cc;

    assert!(vol_falloff > base_vol);
    assert!(vol_locked > base_vol);
    assert!(
        vol_falloff > vol_locked,
        "3D Z-falloff brush should add more out-of-plane volume ({vol_falloff:.2}) than slice-locked brush ({vol_locked:.2})"
    );
    assert_eq!(roi_falloff.perf_stats().mesh_rebuilds, 0);
    assert!(!roi_falloff.is_mesh_fresh());

    let ob_frame = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 32.0, -24.0, 10.0);
    let ob_pt = ob_frame.norm_uv_to_lps(0.62, 0.50);
    roi_falloff.apply_brush_on_frame(&ob_frame, ob_pt, ob_pt, 8.0, false, false)?;
    assert_eq!(roi_falloff.perf_stats().sdf_edits, 2);
    assert_eq!(roi_falloff.perf_stats().mesh_rebuilds, 0);

    let sag_frame = PlaneFrame::from_orthogonal(&geom, SlicePlane::Sagittal, 20);
    let loops_sag = roi_falloff.slice_on_plane_frame(&sag_frame, 0.0);
    assert!(!loops_sag.is_empty());

    let mesh = roi_falloff.ensure_mesh();
    assert_closed_surface(mesh, "mixed_plane_brush");
    assert_eq!(roi_falloff.perf_stats().mesh_rebuilds, 1);
    assert!(roi_falloff.is_mesh_fresh());
    Ok(())
}

#[test]
fn polygon_spline_erase_nudge_sculpt_and_finish_stroke() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let frame = PlaneFrame::from_orthogonal(&geom, SlicePlane::Axial, 20);
    let mut roi = RoiStructure::new_empty(
        RoiId(1),
        RoiMetadata::new("PolySpline", [56, 189, 248, 255], RtRoiType::Ptv),
        RoiKind::Sdf,
    );

    let poly: Vec<[f64; 3]> = (0..16)
        .map(|i| {
            let a = (i as f64 / 16.0) * std::f64::consts::TAU;
            [14.0 * a.cos(), 14.0 * a.sin(), frame.origin_lps[2]]
        })
        .collect();
    roi.apply_polygon_on_frame(&frame, &poly, false)?;
    assert!(roi.metrics().volume_cc > 0.5);

    roi.apply_brush_on_frame(
        &frame,
        [0.0, 0.0, frame.origin_lps[2]],
        [0.0, 0.0, frame.origin_lps[2]],
        5.0,
        true,
        true,
    )?;
    let loops = roi.slice_on_plane_frame(&frame, 0.0);
    assert!(
        loops.len() >= 2,
        "erased inner hole should yield outer+inner loops"
    );

    let ctrl = vec![
        [10.0, -8.0, frame.origin_lps[2]],
        [18.0, 0.0, frame.origin_lps[2]],
        [10.0, 10.0, frame.origin_lps[2]],
    ];
    roi.apply_spline_on_frame(&frame, &ctrl)?;

    let before_nudge = roi.metrics().volume_cc;
    roi.apply_nudge_3d(
        [14.0, 0.0, frame.origin_lps[2]],
        [20.0, 0.0, frame.origin_lps[2]],
        9.0,
        None,
    )?;
    roi.apply_sculpt_3d([0.0, 14.0, frame.origin_lps[2]], 9.0, 2.5)?;
    let after_sculpt = roi.metrics().volume_cc;
    assert!((after_sculpt - before_nudge).abs() > 0.05);

    let _ = roi.finish_stroke();
    let mesh = roi.ensure_mesh();
    assert_closed_surface(mesh, "nudge_sculpt_finish");
    Ok(())
}

#[test]
fn continuous_sdf_margin_boolean_smooth_and_threshold() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let sdf_a =
        SparseSdfGrid::from_analytic_sdf([-20.0, -20.0, -20.0], [20.0, 20.0, 20.0], sphere_16_sdf);
    let mut roi_a = RoiStructure::from_sdf(
        RoiId(1),
        RoiMetadata::new("PTV", [245, 76, 76, 255], RtRoiType::Ptv),
        sdf_a,
    );
    let mut rois = RoiSet::new();
    let id_a = rois.add_sdf(
        RoiMetadata::new("PTV", [245, 76, 76, 255], RtRoiType::Ptv),
        roi_a.sdf().expect("sdf").clone(),
    );
    let id_b = rois.add_sdf(
        RoiMetadata::new("OAR", [48, 208, 200, 255], RtRoiType::Oar),
        SparseSdfGrid::from_analytic_sdf([0.0, -14.0, -14.0], [28.0, 14.0, 14.0], |p| {
            (((p[0] - 14.0).powi(2) + p[1] * p[1] + p[2] * p[2]).sqrt() - 10.0) as f32
        }),
    );

    let v0 = roi_a.metrics().volume_cc;
    roi_a.apply_margin_mm(3.0)?;
    let v_pos = roi_a.metrics().volume_cc;
    assert!(v_pos > v0 * 1.4);
    roi_a.apply_margin_mm(-3.0)?;
    let v_back = roi_a.metrics().volume_cc;
    assert!((v_back - v0).abs() / v0 < 0.08);

    rois.boolean_op(id_a, id_b, BooleanOp::Subtract)?;
    let carved_vol = rois.get(id_a).expect("id_a").metrics().volume_cc;
    assert!(carved_vol < v0);

    let roi_carved = rois.get_mut_or_err(id_a)?;
    roi_carved.apply_curvature_smooth(3)?;
    let smoothed_vol = roi_carved.metrics().volume_cc;
    assert!((smoothed_vol - carved_vol).abs() / carved_vol < 0.10);
    assert_strict_manifold(roi_carved.ensure_mesh(), "carved_and_smoothed");

    let voxels: Vec<f32> = (0..geom.voxel_count())
        .map(|idx| {
            let k = idx / (geom.dims[0] * geom.dims[1]);
            let rem = idx % (geom.dims[0] * geom.dims[1]);
            let j = rem / geom.dims[0];
            let i = rem % geom.dims[0];
            let p = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
            if (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() <= 12.0 {
                600.0
            } else {
                -900.0
            }
        })
        .collect();
    let vol = ImageVolume::new(geom, voxels, "CT", "Synthetic")?;
    let mut thresh_roi = RoiStructure::new_empty(
        RoiId(10),
        RoiMetadata::new("Thresh", [192, 132, 252, 255], RtRoiType::Other),
        RoiKind::Sdf,
    );
    thresh_roi.replace_with_threshold(&vol, 250.0, 2000.0, None)?;
    assert!(thresh_roi.metrics().volume_cc > 3.0);
    Ok(())
}

#[test]
fn direct_2d_slicing_margin_preview_and_debug_bricks() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut roi = RoiStructure::from_sdf(
        RoiId(1),
        RoiMetadata::new("Sphere24", [245, 76, 76, 255], RtRoiType::Gtv),
        SparseSdfGrid::from_analytic_sdf([-26.0, -26.0, -26.0], [26.0, 26.0, 26.0], sphere_24_sdf),
    );

    let frame = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 25.0, -15.0, 0.0);
    let loops_0 = roi.slice_on_plane_frame(&frame, 0.0);
    let loops_pos = roi.slice_on_plane_frame(&frame, 3.0);
    let loops_neg = roi.slice_on_plane_frame(&frame, -3.0);
    assert_eq!(loops_0.len(), 1);
    assert_eq!(loops_pos.len(), 1);
    assert_eq!(loops_neg.len(), 1);

    let max_r = |pts: &[[f64; 3]]| -> f64 {
        pts.iter()
            .map(|p| (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt())
            .fold(0.0_f64, f64::max)
    };
    assert!(max_r(&loops_pos[0]) > max_r(&loops_0[0]) + 2.0);
    assert!(max_r(&loops_neg[0]) < max_r(&loops_0[0]) - 2.0);

    let snap = roi.sdf_debug_snapshot().expect("debug snapshot");
    assert!(snap.l1_bricks > 0 && snap.narrow_band_bricks > 0);
    assert!(
        snap.boxes
            .iter()
            .any(|b| b.kind == SdfDebugBoxKind::SolidInside)
    );

    let ob_pt = frame.norm_uv_to_lps(0.55, 0.55);
    roi.apply_brush_on_frame(&frame, ob_pt, ob_pt, 6.0, false, false)?;
    let snap_refined = roi.sdf_debug_snapshot().expect("refined snapshot");
    assert!(snap_refined.l2_bricks > 0);
    let _ = roi.finish_stroke();
    let mesh = roi.ensure_mesh();
    assert_closed_surface(mesh, "adaptive_sdf_dual_contouring");
    Ok(())
}

#[test]
fn mesh_native_exception_and_sparse_large_350mm_region() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let box_mesh = make_box_mesh([-8.0, -8.0, -8.0], [8.0, 8.0, 8.0], [4, 4, 4]);
    let mut guide = RoiStructure::from_mesh_native(
        RoiId(9),
        RoiMetadata::new("GuidePlate", [236, 72, 153, 255], RtRoiType::Other),
        box_mesh,
    );
    assert_eq!(guide.kind(), RoiKind::MeshNative);
    assert!(guide.is_mesh_fresh());
    assert!(guide.sdf().is_none());

    let frame = PlaneFrame::from_orthogonal(&geom, SlicePlane::Axial, 20);
    let guide_loops = guide.slice_on_plane_frame(&frame, 0.0);
    let guide_mesh_loops = slice_mesh_on_plane(guide.ensure_mesh(), &geom, SlicePlane::Axial, 20);
    assert_eq!(guide_loops.len(), guide_mesh_loops.len());
    let ob_frame = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 20.0, 15.0, 0.0);
    let ob_loops = slice_mesh_on_plane_frame(guide.ensure_mesh(), &ob_frame);
    assert!(!ob_loops.is_empty());

    let mut large_sdf =
        SparseSdfGrid::from_analytic_sdf([-175.0, -175.0, -175.0], [175.0, 175.0, 175.0], |p| {
            (((p[0] - 140.0).powi(2) + (p[1] - 140.0).powi(2) + (p[2] - 140.0).powi(2)).sqrt()
                - 18.0) as f32
        });
    let counts = large_sdf.brick_counts();
    assert!(
        counts.narrow_band_bricks < 500,
        "sparse narrow band stayed compact: {}",
        counts.narrow_band_bricks
    );
    large_sdf.apply_sculpt_3d([156.0, 140.0, 140.0], 8.0, 2.0);
    let _ = large_sdf.prune_and_coarsen();
    let mesh = large_sdf.ensure_surface_mesh();
    assert_closed_surface(&mesh, "sparse_large_world");
    Ok(())
}

#[test]
fn boundary_contours_from_rotated_frame_keep_lps_fidelity() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut cs = ContourSet::new();
    for k in 12..=28 {
        let z = geom.ijk_to_lps([0.0, 0.0, k as f64])[2];
        let r = (20.0_f64 * 20.0 - z * z).max(9.0).sqrt();
        let pts = (0..20)
            .map(|i| {
                let th = (i as f64 / 20.0) * std::f64::consts::TAU;
                [r * th.cos(), r * th.sin(), z]
            })
            .collect();
        cs.add_polygon(k, ContourPolygon::new(pts));
    }
    let roi = RoiStructure::from_contours(
        RoiId(1),
        RoiMetadata::new("BoundaryCon", [245, 76, 76, 255], RtRoiType::Ctv),
        &cs,
        &geom,
    )?;
    assert_eq!(roi.kind(), RoiKind::Sdf);
    assert!(roi.metrics().volume_cc > 10.0);
    Ok(())
}

#[test]
fn prostate_ellipsoid_contour_slice_and_rtstruct_volume_fidelity() -> med_core::Result<()> {
    let geom = VolumeGeometry::axis_aligned([96, 96, 48], [-95.0, -95.0, -59.0], [2.0, 2.0, 2.5])?;
    let sdf = SparseSdfGrid::from_analytic_sdf([-20.0, -21.0, -32.0], [20.0, 13.0, 4.0], |p| {
        let dx = p[0];
        let dy = p[1] + 4.0;
        let dz = p[2] + 14.0;
        let k0 = ((dx / 18.0).powi(2) + (dy / 15.0).powi(2) + (dz / 16.0).powi(2)).sqrt();
        let k1 = ((dx / (18.0 * 18.0)).powi(2)
            + (dy / (15.0 * 15.0)).powi(2)
            + (dz / (16.0 * 16.0)).powi(2))
        .sqrt();
        if k1 < 1e-9 {
            -15.0
        } else {
            (k0 * (k0 - 1.0) / k1) as f32
        }
    });
    let roi = RoiStructure::from_sdf(
        RoiId(1),
        RoiMetadata::new("ProstateEllipsoid", [245, 76, 76, 255], RtRoiType::Gtv),
        sdf,
    );
    let orig_vol = roi.metrics().volume_cc;

    let mid_frame = PlaneFrame::from_orthogonal(&geom, SlicePlane::Axial, 18);
    let loops = roi.slice_on_plane_frame(&mid_frame, 0.0);
    assert_eq!(loops.len(), 1);
    let loop_area = ContourPolygon::new(loops[0].clone()).area_mm2_axial();
    let expected_area = std::f64::consts::PI * 18.0 * 15.0;
    let area_err = (loop_area - expected_area).abs() / expected_area;
    assert!(
        area_err < 0.02,
        "midplane contour area drifted: {loop_area:.2} vs {expected_area:.2}"
    );

    let contours = roi.export_to_contours(&geom)?;
    let reloaded = RoiStructure::from_contours(
        RoiId(2),
        RoiMetadata::new("ProstateBack", [74, 222, 128, 255], RtRoiType::Gtv),
        &contours,
        &geom,
    )?;
    let back_vol = reloaded.metrics().volume_cc;
    let rel_vol_err = (back_vol - orig_vol).abs() / orig_vol.max(1e-6);
    assert!(
        rel_vol_err < 0.05,
        "contour roundtrip volume drifted: {back_vol:.2} vs {orig_vol:.2}"
    );
    Ok(())
}

#[test]
fn deform_3d_warps_sdf_directionally_and_preserves_closed_mesh() -> med_core::Result<()> {
    let geom = sphere_geom()?;
    let mut roi = RoiStructure::from_sdf(
        RoiId(1),
        RoiMetadata::new("Sphere24Deform", [192, 132, 252, 255], RtRoiType::Gtv),
        SparseSdfGrid::from_analytic_sdf([-26.0, -26.0, -26.0], [26.0, 26.0, 26.0], sphere_24_sdf),
    );
    let base_vol = roi.metrics().volume_cc;
    let frame_z0 = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], 0.0, 0.0, 0.0);
    let frame_z4 = frame_z0.offset_along_normal(4.0);

    let x_bounds = |r: &RoiStructure, f: &PlaneFrame| -> (f64, f64) {
        let loops = r.slice_on_plane_frame(f, 0.0);
        let mut mn = f64::INFINITY;
        let mut mx = f64::NEG_INFINITY;
        for lp in loops {
            for p in lp {
                mn = mn.min(p[0]);
                mx = mx.max(p[0]);
            }
        }
        (mn, mx)
    };
    let (pre_min_x, pre_max_x) = x_bounds(&roi, &frame_z0);
    let (_, pre_z4_max_x) = x_bounds(&roi, &frame_z4);

    roi.apply_deform_3d([24.0, 0.0, 0.0], 12.0, [5.0, 0.0, 0.0])?;
    assert!(!roi.is_mesh_fresh());

    let (post_min_x, post_max_x) = x_bounds(&roi, &frame_z0);
    let (_, post_z4_max_x) = x_bounds(&roi, &frame_z4);
    let post_vol = roi.metrics().volume_cc;
    assert!(
        post_max_x > 27.5 && post_max_x > pre_max_x + 3.5,
        "expected +X tip expansion: pre={pre_max_x:.2}, post={post_max_x:.2}"
    );
    assert!(
        (post_min_x - pre_min_x).abs() < 0.3 && (post_min_x + 24.0).abs() < 0.3,
        "expected opposite -X side preserved: pre={pre_min_x:.2}, post={post_min_x:.2}"
    );
    assert!(
        post_z4_max_x > 24.5 && post_z4_max_x > pre_z4_max_x + 1.0,
        "expected adjacent z=+4mm slice dome expansion: pre={pre_z4_max_x:.2}, post={post_z4_max_x:.2}"
    );
    assert!(
        post_vol > base_vol,
        "expected volume increase after outward deform: base={base_vol:.2}, post={post_vol:.2}"
    );

    roi.apply_deform_3d([29.0, 0.0, 0.0], 12.0, [-5.0, 0.0, 0.0])?;
    let back_vol = roi.metrics().volume_cc;
    assert!(
        back_vol < post_vol,
        "expected volume decrease after inward deform: post={post_vol:.2}, back={back_vol:.2}"
    );

    let _ = roi.finish_stroke();
    let mesh = roi.ensure_mesh();
    assert_closed_surface(mesh, "deform_3d_warped_sphere");
    Ok(())
}
