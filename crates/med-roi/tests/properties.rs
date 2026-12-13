use med_core::{PlaneFrame, SlicePlane, VolumeGeometry};
use med_roi::{
    BooleanOp, ContourBrushStroke, ContourPolygon, ObliqueBrushStroke, RepresentationKind, RoiId,
    RoiMetadata, RoiStructure, RtRoiType, VoxelMask,
};
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum RoiStep {
    PaintSphere {
        center: [f64; 3],
        radius: f64,
        add: bool,
    },
    AddContour {
        k: i32,
        radius: f64,
    },
    ContourBrush {
        k: i32,
        center: [f64; 2],
        radius: f64,
        erase: bool,
    },
    SmoothMesh,
    SculptMesh {
        center: [f32; 3],
        disp: f32,
    },
    DeformMesh {
        center: [f32; 3],
        delta: [f32; 3],
    },
    Convert(RepresentationKind),
}

fn roi_step_strategy() -> impl Strategy<Value = RoiStep> {
    prop_oneof![
        (
            prop::array::uniform3(-10.0f64..10.0),
            3.0f64..9.0,
            any::<bool>()
        )
            .prop_map(|(center, radius, add)| RoiStep::PaintSphere {
                center,
                radius,
                add
            }),
        (8i32..16, 4.0f64..12.0).prop_map(|(k, radius)| RoiStep::AddContour { k, radius }),
        (
            8usize..16,
            prop::array::uniform2(-10.0f64..10.0),
            3.0f64..8.0,
            any::<bool>()
        )
            .prop_map(|(k, center, radius, erase)| RoiStep::ContourBrush {
                k: k as i32,
                center,
                radius,
                erase
            }),
        Just(RoiStep::SmoothMesh),
        (prop::array::uniform3(-10.0f32..10.0), -2.0f32..2.0)
            .prop_map(|(center, disp)| RoiStep::SculptMesh { center, disp }),
        (
            prop::array::uniform3(-10.0f32..10.0),
            prop::array::uniform3(-3.0f32..3.0)
        )
            .prop_map(|(center, delta)| RoiStep::DeformMesh { center, delta }),
        prop_oneof![
            Just(RepresentationKind::Voxel),
            Just(RepresentationKind::Contour),
            Just(RepresentationKind::Mesh),
        ]
        .prop_map(RoiStep::Convert),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn voxel_mask_boolean_laws_and_dice(
        ax in -8.0f64..8.0,
        ay in -8.0f64..8.0,
        bx in -8.0f64..8.0,
        by in -8.0f64..8.0,
        ra in 3.0f64..10.0,
        rb in 3.0f64..10.0,
    ) {
        if let Ok(geom) = VolumeGeometry::axis_aligned([20, 20, 20], [-19.0, -19.0, -19.0], [2.0, 2.0, 2.0])
            && let (Ok(mut a), Ok(mut b)) = (
                VoxelMask::new_empty(geom.clone()),
                VoxelMask::new_empty(geom.clone()),
            )
        {
            a.paint_sphere_lps([ax, ay, 0.0], ra, true);
            b.paint_sphere_lps([bx, by, 0.0], rb, true);

            prop_assert!((a.dice(&a) - 1.0).abs() < 1e-12);
            prop_assert!((a.dice(&b) - b.dice(&a)).abs() < 1e-12);
            let d = a.dice(&b);
            prop_assert!((0.0..=1.0).contains(&d));

            if let (Ok(ab), Ok(ba), Ok(sub_self)) = (
                a.boolean_op(&b, BooleanOp::Union),
                b.boolean_op(&a, BooleanOp::Union),
                a.boolean_op(&a, BooleanOp::Subtract),
            ) {
                prop_assert_eq!(ab.bits, ba.bits);
                prop_assert_eq!(sub_self.count_ones(), 0);
            }
        }
    }

    #[test]
    fn multi_backend_roi_state_machine_invariants(
        steps in prop::collection::vec(roi_step_strategy(), 3..14)
    ) {
        if let Ok(geom) = VolumeGeometry::axis_aligned([24, 24, 24], [-23.0, -23.0, -23.0], [2.0, 2.0, 2.0])
            && let Ok(mut seed) = VoxelMask::new_empty(geom.clone())
        {
            seed.paint_sphere_lps([0.0, 0.0, 0.0], 10.0, true);
            let mut roi = RoiStructure::from_voxel(
                RoiId(1),
                RoiMetadata::new("PropROI", [245, 76, 76, 255], RtRoiType::Gtv),
                seed,
            );

            for step in steps {
                let res = match step {
                    RoiStep::PaintSphere { center, radius, add } => roi.mutate_voxel(&geom, |m| {
                        m.paint_sphere_lps(center, radius, add);
                        Ok(())
                    }),
                    RoiStep::AddContour { k, radius } => {
                        let z = geom.ijk_to_lps([0.0, 0.0, k as f64])[2];
                        let pts: Vec<[f64; 3]> = (0..16)
                            .map(|idx| {
                                let ang = (idx as f64 / 16.0) * std::f64::consts::TAU;
                                [radius * ang.cos(), radius * ang.sin(), z]
                            })
                            .collect();
                        roi.mutate_contour(&geom, |c| {
                            c.add_polygon(k, ContourPolygon::new(pts));
                            Ok(())
                        })
                    }
                    RoiStep::ContourBrush {
                        k,
                        center,
                        radius,
                        erase,
                    } => {
                        let z = geom.ijk_to_lps([0.0, 0.0, k as f64])[2];
                        roi.mutate_contour(&geom, |c| {
                            c.brush_2d(
                                &geom,
                                ContourBrushStroke {
                                    plane: SlicePlane::Axial,
                                    slice_index: k as usize,
                                    center_lps: [center[0], center[1], z],
                                    prev_lps: None,
                                    radius_mm: radius,
                                    erase,
                                },
                            );
                            Ok(())
                        })
                    }
                    RoiStep::SmoothMesh => roi.mutate_mesh(&geom, |m| {
                        m.taubin_smooth(1, 0.5, -0.53);
                        Ok(())
                    }),
                    RoiStep::SculptMesh { center, disp } => roi.mutate_mesh(&geom, |m| {
                        m.sculpt_brush(center, 10.0, disp);
                        Ok(())
                    }),
                    RoiStep::DeformMesh { center, delta } => roi.mutate_mesh(&geom, |m| {
                        m.deform_3d(center, 10.0, delta);
                        Ok(())
                    }),
                    RoiStep::Convert(target) => roi.convert_authoritative(&geom, target),
                };
                prop_assert!(res.is_ok());

                let status = roi.cache_status();
                match status.authoritative {
                    RepresentationKind::Voxel => prop_assert!(status.voxel_fresh),
                    RepresentationKind::Contour => prop_assert!(status.contour_fresh),
                    RepresentationKind::Mesh => prop_assert!(status.mesh_fresh),
                }

                prop_assert!(roi.ensure_voxel(&geom).is_ok());
                prop_assert!(roi.ensure_contour(&geom).is_ok());
                let mesh = roi.ensure_mesh(&geom);
                prop_assert!(mesh.is_ok());
                if let Ok(m) = mesh {
                    for &p in &m.positions {
                        prop_assert!(p[0].is_finite() && p[1].is_finite() && p[2].is_finite());
                    }
                    for &n in &m.normals {
                        prop_assert!(n[0].is_finite() && n[1].is_finite() && n[2].is_finite());
                    }
                    for &idx in &m.indices {
                        prop_assert!((idx as usize) < m.positions.len());
                    }
                    prop_assert!(m.signed_volume_cc() >= -1e-3);
                }
            }
        }
    }

    #[test]
    fn oblique_slab_csg_preserves_opposite_hemisphere_at_arbitrary_angles(
        tilt_x in -70.0f64..70.0,
        tilt_y in -70.0f64..70.0,
        spin_z in -180.0f64..180.0,
    ) {
        if let Ok(geom) = VolumeGeometry::axis_aligned([40, 40, 40], [-39.0, -39.0, -39.0], [2.0, 2.0, 2.0])
            && let Ok(mut seed) = VoxelMask::new_empty(geom.clone())
        {
            seed.paint_sphere_lps([0.0, 0.0, 0.0], 16.0, true);
            let mut roi = RoiStructure::from_voxel(
                RoiId(1),
                RoiMetadata::new("ObliqueProp", [255, 0, 0, 255], RtRoiType::Gtv),
                seed,
            );
            if let Ok(orig_mesh) = roi.ensure_mesh(&geom) {
                let orig_vol = orig_mesh.signed_volume_cc();
                let frame = PlaneFrame::from_euler_deg(&geom, [0.0, 0.0, 0.0], tilt_x, tilt_y, spin_z);
                let brush_center = [
                    frame.u_axis[0] * 14.0,
                    frame.u_axis[1] * 14.0,
                    frame.u_axis[2] * 14.0,
                ];
                let res = roi.apply_oblique_brush(
                    &geom,
                    ObliqueBrushStroke {
                        frame,
                        center_lps: brush_center,
                        prev_lps: None,
                        radius_mm: 7.0,
                        erase: false,
                    },
                );
                prop_assert!(res.is_ok());
                if let Ok(after) = roi.ensure_mesh(&geom) {
                    prop_assert!(after.signed_volume_cc() > orig_vol);
                    let mut min_u = f64::INFINITY;
                    let mut max_u = f64::NEG_INFINITY;
                    for &p in &after.positions {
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
    }
}
