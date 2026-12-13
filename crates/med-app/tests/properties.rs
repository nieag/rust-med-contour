use med_app::{EditCommand, WorkspaceSession};
use med_io::PhantomKind;
use med_roi::RepresentationKind;
use proptest::prelude::*;

#[derive(Debug, Clone)]
enum SessionOp {
    Brush {
        center: [f64; 3],
        radius: f64,
        erase: bool,
    },
    Margin(f64),
    Smooth,
    Convert(RepresentationKind),
}

fn session_op_strategy() -> impl Strategy<Value = SessionOp> {
    prop_oneof![
        (
            prop::array::uniform3(-12.0f64..12.0),
            4.0f64..10.0,
            any::<bool>()
        )
            .prop_map(|(center, radius, erase)| SessionOp::Brush {
                center,
                radius,
                erase,
            }),
        prop_oneof![Just(2.0), Just(-2.0)].prop_map(SessionOp::Margin),
        Just(SessionOp::Smooth),
        prop_oneof![
            Just(RepresentationKind::Voxel),
            Just(RepresentationKind::Contour),
            Just(RepresentationKind::Mesh),
        ]
        .prop_map(SessionOp::Convert),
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
            for op in ops {
                let cmd = match op {
                    SessionOp::Brush { center, radius, erase } => EditCommand::PaintBrush3D {
                        roi_id: target_id,
                        center_lps: center,
                        radius_mm: radius,
                        erase,
                    },
                    SessionOp::Margin(margin_mm) => EditCommand::MarginRoi {
                        roi_id: target_id,
                        margin_mm,
                    },
                    SessionOp::Smooth => EditCommand::SmoothMesh {
                        roi_id: target_id,
                        iterations: 1,
                        lambda: 0.5,
                    },
                    SessionOp::Convert(target) => EditCommand::ConvertRoiBackend {
                        roi_id: target_id,
                        target,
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
                        prop_assert_eq!(u.rois[0].authoritative, before_sum.rois[0].authoritative);
                        prop_assert_eq!(u.rois[0].metrics.voxel_count, before_sum.rois[0].metrics.voxel_count);
                    }
                    let redone = session.dispatch(EditCommand::Redo);
                    prop_assert!(redone.is_ok());
                    if let Ok(r) = redone {
                        prop_assert_eq!(r.rois[0].authoritative, after_sum.rois[0].authoritative);
                        prop_assert_eq!(r.rois[0].metrics.voxel_count, after_sum.rois[0].metrics.voxel_count);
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
                    }
                }
            }
        }
    }
}
