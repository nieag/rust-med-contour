use med_app::{EditCommand, WorkspaceSession};
use med_core::SlicePlane;
use med_io::PhantomKind;
use med_roi::RoiKind;
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum SessionOp {
    Brush {
        center: [f64; 3],
        radius: f64,
        erase: bool,
        slice_lock: bool,
    },
    Nudge {
        prev: [f64; 3],
        center: [f64; 3],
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
        displacement: f64,
    },
    Margin(f64),
    Smooth,
}

fn session_op_strategy() -> impl Strategy<Value = SessionOp> {
    prop_oneof![
        (
            prop::array::uniform3(-12.0f64..12.0),
            4.0f64..10.0,
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(|(center, radius, erase, slice_lock)| SessionOp::Brush {
                center,
                radius,
                erase,
                slice_lock,
            }),
        (
            prop::array::uniform3(-10.0f64..10.0),
            prop::array::uniform3(-10.0f64..10.0),
            5.0f64..11.0,
        )
            .prop_map(|(prev, center, radius)| SessionOp::Nudge {
                prev,
                center,
                radius,
            }),
        (
            prop::array::uniform3(-10.0f64..10.0),
            5.0f64..11.0,
            prop::array::uniform3(-3.0f64..3.0),
        )
            .prop_map(|(center, radius, delta)| SessionOp::Deform {
                center,
                radius,
                delta,
            }),
        (
            prop::array::uniform3(-10.0f64..10.0),
            5.0f64..11.0,
            prop_oneof![Just(2.0), Just(-2.0)],
        )
            .prop_map(|(center, radius, displacement)| SessionOp::Sculpt {
                center,
                radius,
                displacement,
            }),
        prop_oneof![Just(2.0), Just(-2.0)].prop_map(SessionOp::Margin),
        Just(SessionOp::Smooth),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn workspace_undo_redo_and_io_roundtrip_invariants(
        ops in prop::collection::vec(session_op_strategy(), 1..8)
    ) {
        if let Ok(mut session) = WorkspaceSession::from_phantom(PhantomKind::Calibration) {
            let target_id = session.rois.rois[0].id;
            let nz = session.volume.geometry.dims[2];
            for op in ops {
                let cmd = match op {
                    SessionOp::Brush {
                        center,
                        radius,
                        erase,
                        slice_lock,
                    } => {
                        let k = session
                            .volume
                            .geometry
                            .lps_to_ijk(center)[2]
                            .round()
                            .clamp(0.0, nz.saturating_sub(1) as f64)
                            as usize;
                        EditCommand::Brush2D {
                            roi_id: target_id,
                            plane: SlicePlane::Axial,
                            slice_index: k,
                            center_lps: center,
                            prev_lps: None,
                            radius_mm: radius,
                            erase,
                            slice_lock,
                        }
                    }
                    SessionOp::Nudge {
                        prev,
                        center,
                        radius,
                    } => EditCommand::Nudge3D {
                        roi_id: target_id,
                        center_lps: center,
                        prev_lps: prev,
                        radius_mm: radius,
                        erase_override: None,
                    },
                    SessionOp::Deform {
                        center,
                        radius,
                        delta,
                    } => EditCommand::Deform3D {
                        roi_id: target_id,
                        center_lps: center,
                        radius_mm: radius,
                        delta_lps: delta,
                    },
                    SessionOp::Sculpt {
                        center,
                        radius,
                        displacement,
                    } => EditCommand::Sculpt3D {
                        roi_id: target_id,
                        center_lps: center,
                        radius_mm: radius,
                        displacement_mm: displacement,
                    },
                    SessionOp::Margin(margin_mm) => EditCommand::MarginRoi {
                        roi_id: target_id,
                        margin_mm,
                    },
                    SessionOp::Smooth => EditCommand::CurvatureSmoothRoi {
                        roi_id: target_id,
                        iterations: 1,
                    },
                };
                let pre = session.summary();
                prop_assert!(pre.is_ok());
                let after = session.dispatch(cmd);
                prop_assert!(after.is_ok());

                if let (Ok(before_sum), Ok(after_sum)) = (pre, after)
                    && after_sum.undo_depth > before_sum.undo_depth
                {
                    let undone = session.dispatch(EditCommand::Undo);
                    prop_assert!(undone.is_ok());
                    if let Ok(u) = undone {
                        prop_assert_eq!(u.rois.len(), before_sum.rois.len());
                        prop_assert_eq!(u.rois[0].kind, before_sum.rois[0].kind);
                        prop_assert!(
                            (u.rois[0].metrics.volume_cc - before_sum.rois[0].metrics.volume_cc).abs()
                                < 1e-6
                        );
                    }
                    let redone = session.dispatch(EditCommand::Redo);
                    prop_assert!(redone.is_ok());
                    if let Ok(r) = redone {
                        prop_assert_eq!(r.rois[0].kind, after_sum.rois[0].kind);
                        prop_assert!(
                            (r.rois[0].metrics.volume_cc - after_sum.rois[0].metrics.volume_cc).abs()
                                < 1e-6
                        );
                    }
                    let depth_before_finish = session.undo_stack.len();
                    let finished = session.dispatch(EditCommand::FinishStroke { roi_id: target_id });
                    prop_assert!(finished.is_ok());
                    if let Ok(f_sum) = finished {
                        prop_assert_eq!(f_sum.undo_depth, depth_before_finish);
                    }
                }
            }

            let rt_bytes = session.export_rtstruct_bytes();
            let nii_bytes = session.export_nifti_gz_bytes();
            prop_assert!(rt_bytes.is_ok() && nii_bytes.is_ok());
            if let (Ok(dcm), Ok(gz), Ok(expected_summary)) = (rt_bytes, nii_bytes, session.summary()) {
                let mut reloaded = WorkspaceSession::from_phantom(PhantomKind::Calibration)
                    .map_err(|e| TestCaseError::fail(e.to_string()))?;
                prop_assert!(reloaded.load_nifti_bytes(&gz).is_ok());
                let rt_sum = reloaded.load_rtstruct_bytes(&dcm);
                prop_assert!(rt_sum.is_ok());
                if let Ok(sum) = rt_sum {
                    prop_assert_eq!(sum.rois.len(), expected_summary.rois.len());
                    for (a, b) in sum.rois.iter().zip(expected_summary.rois.iter()) {
                        prop_assert_eq!(&a.name, &b.name);
                        prop_assert_eq!(a.kind, RoiKind::Sdf);
                    }
                }
            }
        }
    }
}
