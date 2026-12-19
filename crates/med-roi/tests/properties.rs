use med_core::{PlaneFrame, SlicePlane, VolumeGeometry};
use med_roi::{BooleanOp, RoiId, RoiKind, RoiMetadata, RoiStructure, RtRoiType, SparseSdfGrid};
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum SdfStep {
    OrthoBrush {
        k: usize,
        center_uv: [f64; 2],
        radius: f64,
        erase: bool,
        slice_lock: bool,
    },
    ObliqueBrush {
        tilt_x: f64,
        tilt_y: f64,
        offset: f64,
        radius: f64,
        erase: bool,
        slice_lock: bool,
    },
    Nudge {
        prev: [f64; 3],
        next: [f64; 3],
        radius: f64,
    },
    Deform {
        center: [f64; 3],
        radius: f64,
        delta: [f64; 3],
    },
    Sculpt {
        center: [f64; 3],
        radius: f64,
        disp: f64,
    },
    Margin(f64),
    CurvatureSmooth,
    FinishStroke,
}

fn sdf_step_strategy() -> impl Strategy<Value = SdfStep> {
    prop_oneof![
        (
            8usize..16,
            prop::array::uniform2(-10.0f64..10.0),
            3.5f64..9.0,
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(
                |(k, center_uv, radius, erase, slice_lock)| SdfStep::OrthoBrush {
                    k,
                    center_uv,
                    radius,
                    erase,
                    slice_lock,
                }
            ),
        (
            -45.0f64..45.0,
            -45.0f64..45.0,
            -8.0f64..8.0,
            4.0f64..9.0,
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(|(tilt_x, tilt_y, offset, radius, erase, slice_lock)| {
                SdfStep::ObliqueBrush {
                    tilt_x,
                    tilt_y,
                    offset,
                    radius,
                    erase,
                    slice_lock,
                }
            }),
        (
            prop::array::uniform3(-10.0f64..10.0),
            prop::array::uniform3(-10.0f64..10.0),
            5.0f64..11.0,
        )
            .prop_map(|(prev, next, radius)| SdfStep::Nudge { prev, next, radius }),
        (
            prop::array::uniform3(-10.0f64..10.0),
            5.0f64..11.0,
            prop::array::uniform3(-3.0f64..3.0),
        )
            .prop_map(|(center, radius, delta)| SdfStep::Deform {
                center,
                radius,
                delta,
            }),
        (
            prop::array::uniform3(-10.0f64..10.0),
            5.0f64..10.0,
            prop_oneof![Just(2.0), Just(-2.0)],
        )
            .prop_map(|(center, radius, disp)| SdfStep::Sculpt {
                center,
                radius,
                disp,
            }),
        prop_oneof![Just(2.0), Just(-2.0)].prop_map(SdfStep::Margin),
        Just(SdfStep::CurvatureSmooth),
        Just(SdfStep::FinishStroke),
    ]
}

fn sphere_sdf(p: [f64; 3]) -> f32 {
    ((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() - 12.0) as f32
}

fn big_sphere_sdf(p: [f64; 3]) -> f32 {
    ((p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt() - 16.0) as f32
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn canonical_sdf_boolean_laws_and_dice(
        ax in -8.0f64..8.0,
        ay in -8.0f64..8.0,
        bx in -8.0f64..8.0,
        by in -8.0f64..8.0,
        ra in 4.0f64..10.0,
        rb in 4.0f64..10.0,
    ) {
        if let Ok(geom) = VolumeGeometry::axis_aligned([20, 20, 20], [-19.0, -19.0, -19.0], [2.0, 2.0, 2.0]) {
            let a = SparseSdfGrid::from_analytic_sdf(
                [ax - ra - 2.0, ay - ra - 2.0, -ra - 2.0],
                [ax + ra + 2.0, ay + ra + 2.0, ra + 2.0],
                |p| (((p[0] - ax).powi(2) + (p[1] - ay).powi(2) + p[2] * p[2]).sqrt() - ra) as f32,
            );
            let b = SparseSdfGrid::from_analytic_sdf(
                [bx - rb - 2.0, by - rb - 2.0, -rb - 2.0],
                [bx + rb + 2.0, by + rb + 2.0, rb + 2.0],
                |p| (((p[0] - bx).powi(2) + (p[1] - by).powi(2) + p[2] * p[2]).sqrt() - rb) as f32,
            );

            let ab = a.boolean_with(&b, BooleanOp::Union);
            let ba = b.boolean_with(&a, BooleanOp::Union);
            prop_assert!((ab.volume_cc() - ba.volume_cc()).abs() < 1e-3);

            let sub_self = a.boolean_with(&a, BooleanOp::Subtract);
            prop_assert!(sub_self.is_empty() || sub_self.volume_cc() < 1e-3);

            if let (Ok(ma), Ok(mb)) = (a.to_voxel_mask(&geom), b.to_voxel_mask(&geom)) {
                prop_assert!((ma.dice(&ma) - 1.0).abs() < 1e-12);
                prop_assert!((ma.dice(&mb) - mb.dice(&ma)).abs() < 1e-12);
                let d = ma.dice(&mb);
                prop_assert!((0.0..=1.0).contains(&d));
            }
        }
    }

    #[test]
    fn canonical_sdf_roi_state_machine_invariants(
        steps in prop::collection::vec(sdf_step_strategy(), 3..14)
    ) {
        if let Ok(geom) = VolumeGeometry::axis_aligned([24, 24, 24], [-23.0, -23.0, -23.0], [2.0, 2.0, 2.0]) {
            let sdf = SparseSdfGrid::from_analytic_sdf([-15.0, -15.0, -15.0], [15.0, 15.0, 15.0], sphere_sdf);
            let mut roi = RoiStructure::from_sdf(
                RoiId(1),
                RoiMetadata::new("PropSDF", [245, 76, 76, 255], RtRoiType::Gtv),
                sdf,
            );

            for step in steps {
                let is_finish = matches!(step, SdfStep::FinishStroke);
                let res = match step {
                    SdfStep::OrthoBrush {
                        k,
                        center_uv,
                        radius,
                        erase,
                        slice_lock,
                    } => {
                        let frame = PlaneFrame::from_orthogonal(&geom, SlicePlane::Axial, k);
                        let z = geom.ijk_to_lps([0.0, 0.0, k as f64])[2];
                        let pt = [center_uv[0], center_uv[1], z];
                        roi.apply_brush_on_frame(&frame, pt, pt, radius, erase, slice_lock)
                    }
                    SdfStep::ObliqueBrush {
                        tilt_x,
                        tilt_y,
                        offset,
                        radius,
                        erase,
                        slice_lock,
                    } => {
                        let frame = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], tilt_x, tilt_y, 0.0)
                            .offset_along_normal(offset);
                        let pt = frame.norm_uv_to_lps(0.55, 0.55);
                        roi.apply_brush_on_frame(&frame, pt, pt, radius, erase, slice_lock)
                    }
                    SdfStep::Nudge { prev, next, radius } => {
                        roi.apply_nudge_3d(prev, next, radius, None)
                    }
                    SdfStep::Deform {
                        center,
                        radius,
                        delta,
                    } => roi.apply_deform_3d(center, radius, delta),
                    SdfStep::Sculpt { center, radius, disp } => {
                        roi.apply_sculpt_3d(center, radius, disp)
                    }
                    SdfStep::Margin(mm) => roi.apply_margin_mm(mm),
                    SdfStep::CurvatureSmooth => roi.apply_curvature_smooth(1),
                    SdfStep::FinishStroke => {
                        let _ = roi.finish_stroke();
                        Ok(())
                    }
                };
                prop_assert!(res.is_ok());
                prop_assert_eq!(roi.kind(), RoiKind::Sdf);
                if !is_finish {
                    prop_assert!(!roi.is_mesh_fresh());
                }

                let metrics = roi.metrics();
                prop_assert!(metrics.volume_cc >= 0.0 && metrics.volume_cc.is_finite());

                let mesh = roi.ensure_mesh();
                for &p in &mesh.positions {
                    prop_assert!(p[0].is_finite() && p[1].is_finite() && p[2].is_finite());
                }
                for &n in &mesh.normals {
                    prop_assert!(n[0].is_finite() && n[1].is_finite() && n[2].is_finite());
                }
                for &idx in &mesh.indices {
                    prop_assert!((idx as usize) < mesh.positions.len());
                }
                prop_assert!(mesh.signed_volume_cc() >= -1e-3);
                prop_assert!(roi.is_mesh_fresh());
            }
        }
    }

    #[test]
    fn oblique_brush_preserves_opposite_hemisphere_at_arbitrary_angles(
        tilt_x in -70.0f64..70.0,
        tilt_y in -70.0f64..70.0,
        spin_z in -180.0f64..180.0,
    ) {
        if let Ok(geom) = VolumeGeometry::axis_aligned([40, 40, 40], [-39.0, -39.0, -39.0], [2.0, 2.0, 2.0]) {
            let sdf = SparseSdfGrid::from_analytic_sdf([-20.0, -20.0, -20.0], [20.0, 20.0, 20.0], big_sphere_sdf);
            let mut roi = RoiStructure::from_sdf(
                RoiId(1),
                RoiMetadata::new("ObliqueProp", [255, 0, 0, 255], RtRoiType::Gtv),
                sdf,
            );
            let orig_vol = roi.metrics().volume_cc;
            let frame = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], tilt_x, tilt_y, spin_z);
            let brush_center = [
                frame.u_axis[0] * 14.0,
                frame.u_axis[1] * 14.0,
                frame.u_axis[2] * 14.0,
            ];
            let res = roi.apply_brush_on_frame(&frame, brush_center, brush_center, 7.0, false, false);
            prop_assert!(res.is_ok());
            let after_vol = roi.metrics().volume_cc;
            prop_assert!(after_vol > orig_vol);
            let after_mesh = roi.ensure_mesh();
            let mut min_u = f64::INFINITY;
            let mut max_u = f64::NEG_INFINITY;
            for &p in &after_mesh.positions {
                let [u, _] = frame.lps_to_uv_mm([p[0] as f64, p[1] as f64, p[2] as f64]);
                min_u = min_u.min(u);
                max_u = max_u.max(u);
            }
            prop_assert!(
                (min_u + 16.0).abs() < 1.2,
                "opposite pole drifted: min_u={min_u:.2} vs -16.0"
            );
            prop_assert!(max_u > 18.5, "brushed pole did not extend: max_u={max_u:.2}");
        }
    }
}
