use std::path::Path;

use serde::{Deserialize, Serialize};

use med_core::{MedError, Result, SlicePlane};
use med_io::{
    PhantomKind, read_nifti_bytes, read_rtstruct_bytes, write_nifti_gz_bytes, write_rtstruct_bytes,
};
use med_render::{
    BadgeStyle, RgbaCanvas, ViewportRenderer, ViewportTarget, compose_grid_rgba, encode_rgba_png,
    stamp_badge,
};
use med_roi::{BooleanOp, RoiId, RoiKind, RoiMetadata, RtRoiType, TriangleMesh};

use crate::command::EditCommand;
use crate::session::WorkspaceSession;

/// Single automated QA assertion record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QaCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// Summary report produced by `run_visual_qa`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QaReport {
    pub gpu_adapter: String,
    pub gpu_backend: String,
    pub all_passed: bool,
    pub artifacts: Vec<String>,
    pub checks: Vec<QaCheck>,
}

fn non_bg_fraction(rgba: &[u8]) -> f64 {
    let mut non_bg = 0usize;
    let total = rgba.len() / 4;
    for px in rgba.as_chunks::<4>().0 {
        if px[0] > 18 || px[1] > 22 || px[2] > 28 {
            non_bg += 1;
        }
    }
    non_bg as f64 / total.max(1) as f64
}

fn make_implant_plate_mesh(cx: f32, cy: f32, cz: f32, hx: f32, hy: f32, hz: f32) -> TriangleMesh {
    let positions = vec![
        [cx - hx, cy - hy, cz - hz],
        [cx + hx, cy - hy, cz - hz],
        [cx + hx, cy + hy, cz - hz],
        [cx - hx, cy + hy, cz - hz],
        [cx - hx, cy - hy, cz + hz],
        [cx + hx, cy - hy, cz + hz],
        [cx + hx, cy + hy, cz + hz],
        [cx - hx, cy + hy, cz + hz],
    ];
    let indices = vec![
        0, 2, 1, 0, 3, 2, 4, 5, 6, 4, 6, 7, 0, 1, 5, 0, 5, 4, 1, 2, 6, 1, 6, 5, 2, 3, 7, 2, 7, 6,
        3, 0, 4, 3, 4, 7,
    ];
    TriangleMesh::new(positions, indices)
}

/// Runs the built-in headless GPU Visual QA suite and writes 4 labeled PNG artifacts,
/// `qa_metrics.json`, and `qa_report.html` into `out_dir`.
pub fn run_visual_qa(out_dir: &Path) -> Result<QaReport> {
    std::fs::create_dir_all(out_dir)
        .map_err(|e| MedError::Io(format!("failed creating {}: {e}", out_dir.display())))?;

    let mut renderer = ViewportRenderer::new_headless()?;
    let mut checks = Vec::new();
    let mut artifacts = Vec::new();
    let dark = [15, 23, 42, 225];
    let fg = [226, 232, 240, 255];
    let title_style = BadgeStyle {
        fg,
        bg: dark,
        scale: 2,
    };
    let sub_style = BadgeStyle {
        fg: [148, 163, 184, 255],
        bg: dark,
        scale: 1,
    };

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let guide_mesh = make_implant_plate_mesh(34.0, -8.0, -8.0, 9.0, 3.0, 12.0);
        session.rois.add_mesh_native(
            RoiMetadata::new("GuidePlate", [236, 72, 153, 255], RtRoiType::Other),
            guide_mesh,
        );
        session.dispatch(EditCommand::SetDisplayFlags {
            show_fill: true,
            show_contours: true,
            show_crosshair: true,
        })?;
        let pre_mesh_fresh = session
            .rois
            .get(RoiId(1))
            .map(|r| r.is_mesh_fresh())
            .unwrap_or(true);

        let mut rgba = renderer.render_to_rgba(
            1024,
            1024,
            ViewportTarget::Quad,
            &session.volume,
            &mut session.rois,
            &session.view_state,
        )?;
        let [ci, cj, ck] = session.view_state.crosshair_ijk;
        let mut canvas = RgbaCanvas {
            pixels: &mut rgba,
            width: 1024,
            height: 1024,
        };
        stamp_badge(&mut canvas, 14, 14, &format!("AXIAL K={ck}"), title_style);
        stamp_badge(
            &mut canvas,
            526,
            14,
            &format!("CORONAL J={cj}"),
            title_style,
        );
        stamp_badge(
            &mut canvas,
            14,
            526,
            &format!("SAGITTAL I={ci}"),
            title_style,
        );
        stamp_badge(&mut canvas, 526, 526, "3D DUAL CONTOURING", title_style);
        stamp_badge(
            &mut canvas,
            14,
            452,
            "PROSTATE [SDF]",
            BadgeStyle {
                fg: [245, 76, 76, 255],
                bg: dark,
                scale: 1,
            },
        );
        stamp_badge(
            &mut canvas,
            14,
            470,
            "BLADDER  [SDF]",
            BadgeStyle {
                fg: [245, 196, 54, 255],
                bg: dark,
                scale: 1,
            },
        );
        stamp_badge(
            &mut canvas,
            14,
            488,
            "GUIDE    [MESH]",
            BadgeStyle {
                fg: [236, 72, 153, 255],
                bg: dark,
                scale: 1,
            },
        );

        let png = encode_rgba_png(1024, 1024, &rgba)?;
        std::fs::write(out_dir.join("01_pelvis_quad_sdf.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("01_pelvis_quad_sdf.png".to_string());

        let frac = non_bg_fraction(&rgba);
        let summary = session.summary()?;
        let all_canonical = summary
            .rois
            .iter()
            .filter(|r| r.name != "GuidePlate")
            .all(|r| r.kind == RoiKind::Sdf)
            && summary.rois.iter().any(|r| {
                r.name == "GuidePlate"
                    && r.kind == RoiKind::MeshNative
                    && r.metrics.triangle_count == 12
            });
        let post_mesh_fresh = summary
            .rois
            .iter()
            .find(|r| r.id == RoiId(1))
            .map(|r| r.mesh_fresh && r.metrics.volume_cc > 5.0)
            .unwrap_or(false);
        checks.push(QaCheck {
            name: "pelvis_quad_sdf_and_mesh_native_render".to_string(),
            passed: frac > 0.15 && all_canonical && !pre_mesh_fresh && post_mesh_fresh,
            detail: format!(
                "non_bg={:.1}%, rois={}, pre_fresh={pre_mesh_fresh}, post_fresh={post_mesh_fresh}",
                frac * 100.0,
                summary.rois.len()
            ),
        });
    }

    {
        let mut cal = WorkspaceSession::from_phantom(PhantomKind::Calibration)?;
        let analytic_sphere_cc = (4.0 / 3.0) * std::f64::consts::PI * 24.0_f64.powi(3) / 1000.0;
        let cal_vol = cal
            .rois
            .get(RoiId(1))
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);
        let cal_err = ((cal_vol - analytic_sphere_cc).abs() / analytic_sphere_cc) * 100.0;

        cal.dispatch(EditCommand::SetMarginPreview { margin_mm: 3.0 })?;
        let mut p1 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &cal.volume,
            &mut cal.rois,
            &cal.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p1,
                width: 512,
                height: 512,
            },
            10,
            10,
            "CAL SPHERE +3MM PREVIEW",
            sub_style,
        );

        cal.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 28.0,
            tilt_y_deg: -22.0,
            spin_z_deg: 10.0,
            offset_mm: 0.0,
        })?;
        cal.dispatch(EditCommand::SetMarginPreview { margin_mm: -3.0 })?;
        let mut p2 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Oblique,
            &cal.volume,
            &mut cal.rois,
            &cal.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p2,
                width: 512,
                height: 512,
            },
            10,
            10,
            "CAL OBLIQUE -3MM PREVIEW",
            sub_style,
        );

        let mut pelvis = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ptv_id = pelvis
            .dispatch(EditCommand::CreateRoi {
                name: "Prostate_PTV".to_string(),
                color: [16, 185, 129, 255],
                rt_type: RtRoiType::Ptv,
                kind: RoiKind::Sdf,
            })?
            .last_created_roi_id
            .ok_or_else(|| MedError::InvalidRoi("missing created PTV".into()))?;
        pelvis.dispatch(EditCommand::BooleanRoi {
            target_id: ptv_id,
            other_id: RoiId(1),
            op: BooleanOp::Union,
        })?;
        let base_vol = pelvis
            .rois
            .get(ptv_id)
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);
        pelvis.dispatch(EditCommand::MarginRoi {
            roi_id: ptv_id,
            margin_mm: 3.0,
        })?;
        let expanded_vol = pelvis
            .rois
            .get(ptv_id)
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);
        pelvis.dispatch(EditCommand::BooleanRoi {
            target_id: ptv_id,
            other_id: RoiId(3),
            op: BooleanOp::Subtract,
        })?;
        let carved_vol = pelvis
            .rois
            .get(ptv_id)
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);

        let mut p3 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &pelvis.volume,
            &mut pelvis.rois,
            &pelvis.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p3,
                width: 512,
                height: 512,
            },
            10,
            10,
            "PTV = (PROSTATE +3MM) - RECTUM",
            sub_style,
        );

        pelvis.dispatch(EditCommand::CurvatureSmoothRoi {
            roi_id: ptv_id,
            iterations: 4,
        })?;
        let bone_clone_id = pelvis
            .dispatch(EditCommand::CreateRoi {
                name: "AutoBone".to_string(),
                color: [192, 132, 252, 255],
                rt_type: RtRoiType::Other,
                kind: RoiKind::Sdf,
            })?
            .last_created_roi_id
            .ok_or_else(|| MedError::InvalidRoi("missing threshold ROI".into()))?;
        pelvis.dispatch(EditCommand::ThresholdRoi {
            roi_id: bone_clone_id,
            min_hu: 250.0,
            max_hu: 2000.0,
            bounds_lps: Some(([-85.0, -35.0, -55.0], [85.0, 65.0, 55.0])),
        })?;
        let thresh_vol = pelvis
            .rois
            .get(bone_clone_id)
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);
        pelvis.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 20.0,
            tilt_y_deg: -14.0,
            spin_z_deg: 0.0,
            offset_mm: -8.0,
        })?;
        let mut p4 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Oblique,
            &pelvis.volume,
            &mut pelvis.rois,
            &pelvis.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p4,
                width: 512,
                height: 512,
            },
            10,
            10,
            "CURVATURE SMOOTH + HU THRESHOLD",
            sub_style,
        );

        let (gw, gh, grid) = compose_grid_rgba(
            &[
                (&p1, 512, 512),
                (&p2, 512, 512),
                (&p3, 512, 512),
                (&p4, 512, 512),
            ],
            2,
            8,
        );
        let png = encode_rgba_png(gw, gh, &grid)?;
        std::fs::write(out_dir.join("02_sdf_slice_margin_preview.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("02_sdf_slice_margin_preview.png".to_string());

        let metrics_ok = cal_err < 6.0
            && expanded_vol > base_vol * 1.15
            && carved_vol < expanded_vol
            && thresh_vol > 10.0;
        checks.push(QaCheck {
            name: "calibration_volume_margin_boolean_threshold".to_string(),
            passed: metrics_ok,
            detail: format!(
                "cal={cal_vol:.2}cc vs {analytic_sphere_cc:.2}cc (err={cal_err:.2}%), base={base_vol:.2} -> +3mm={expanded_vol:.2} -> diff={carved_vol:.2}, thresh={thresh_vol:.2}cc"
            ),
        });
    }

    {
        let mut work = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ob_id = work
            .dispatch(EditCommand::CreateRoi {
                name: "Oblique_SDF".to_string(),
                color: [244, 114, 182, 255],
                rt_type: RtRoiType::Ctv,
                kind: RoiKind::Sdf,
            })?
            .last_created_roi_id
            .ok_or_else(|| MedError::InvalidRoi("missing created oblique ROI".into()))?;
        work.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 28.0,
            tilt_y_deg: -20.0,
            spin_z_deg: 15.0,
            offset_mm: -6.0,
        })?;
        let ob_frame = work.view_state.active_oblique_frame(&work.volume.geometry);
        let center = ob_frame.norm_uv_to_lps(0.5, 0.5);

        let poly = (0..16)
            .map(|i| {
                let th = (i as f64 / 16.0) * std::f64::consts::TAU;
                let du = 18.0 * th.cos();
                let dv = 14.0 * th.sin();
                [
                    center[0] + ob_frame.u_axis[0] * du + ob_frame.v_axis[0] * dv,
                    center[1] + ob_frame.u_axis[1] * du + ob_frame.v_axis[1] * dv,
                    center[2] + ob_frame.u_axis[2] * du + ob_frame.v_axis[2] * dv,
                ]
            })
            .collect::<Vec<_>>();
        work.dispatch(EditCommand::AddPolygon {
            roi_id: ob_id,
            frame: ob_frame,
            points_lps: poly,
            erase: false,
        })?;

        let mut p1 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Oblique,
            &work.volume,
            &mut work.rois,
            &work.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p1,
                width: 512,
                height: 512,
            },
            10,
            10,
            "1. OBLIQUE POLYGON IN SDF",
            sub_style,
        );

        let before_drag_rebuilds = work
            .rois
            .get(ob_id)
            .map(|r| r.perf_stats().mesh_rebuilds)
            .unwrap_or(99);
        for i in 0..8 {
            let off = -12.0 + i as f64 * 3.5;
            let pt = [
                center[0] + ob_frame.u_axis[0] * off + ob_frame.v_axis[0] * 10.0,
                center[1] + ob_frame.u_axis[1] * off + ob_frame.v_axis[1] * 10.0,
                center[2] + ob_frame.u_axis[2] * off + ob_frame.v_axis[2] * 10.0,
            ];
            let prev = (i > 0).then(|| {
                let poff = -12.0 + (i - 1) as f64 * 3.5;
                [
                    center[0] + ob_frame.u_axis[0] * poff + ob_frame.v_axis[0] * 10.0,
                    center[1] + ob_frame.u_axis[1] * poff + ob_frame.v_axis[1] * 10.0,
                    center[2] + ob_frame.u_axis[2] * poff + ob_frame.v_axis[2] * 10.0,
                ]
            });
            work.dispatch(EditCommand::ObliqueBrush {
                roi_id: ob_id,
                frame: ob_frame,
                center_lps: pt,
                prev_lps: prev,
                radius_mm: 7.5,
                erase: false,
                slice_lock: true,
            })?;
        }
        let after_drag_roi = work
            .rois
            .get(ob_id)
            .ok_or_else(|| MedError::InvalidRoi("missing oblique ROI".into()))?;
        let drag_skipped_mesh = !after_drag_roi.is_mesh_fresh()
            && after_drag_roi.perf_stats().mesh_rebuilds == before_drag_rebuilds;

        work.dispatch(EditCommand::FinishStroke { roi_id: ob_id })?;
        let mut p2 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Oblique,
            &work.volume,
            &mut work.rois,
            &work.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p2,
                width: 512,
                height: 512,
            },
            10,
            10,
            "2. SLICE-LOCK OBLIQUE BRUSH + COMPACT",
            sub_style,
        );

        let spline_pts = vec![
            [center[0] - 12.0, center[1] - 14.0, center[2]],
            [center[0] + 12.0, center[1] - 14.0, center[2]],
            [center[0] + 16.0, center[1] + 10.0, center[2]],
            [center[0] - 14.0, center[1] + 12.0, center[2]],
        ];
        work.dispatch(EditCommand::ApplySpline {
            roi_id: ob_id,
            frame: Some(ob_frame),
            plane: SlicePlane::Axial,
            slice_index: 0,
            control_points_lps: spline_pts,
        })?;
        let spline_vol = work
            .rois
            .get(ob_id)
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);

        let mut p3 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Mesh3D,
            &work.volume,
            &mut work.rois,
            &work.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p3,
                width: 512,
                height: 512,
            },
            10,
            10,
            "3. LAZY 3D MESH AFTER OBLIQUE + SPLINE",
            sub_style,
        );
        let post_3d_fresh = work
            .rois
            .get(ob_id)
            .map(|r| r.is_mesh_fresh() && r.perf_stats().mesh_rebuilds > before_drag_rebuilds)
            .unwrap_or(false);

        let pre_undo_vol = work
            .rois
            .get(ob_id)
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);
        work.dispatch(EditCommand::Undo)?;
        work.dispatch(EditCommand::Redo)?;
        let post_redo_vol = work
            .rois
            .get(ob_id)
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);

        let mut p4 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Mpr(SlicePlane::Sagittal),
            &work.volume,
            &mut work.rois,
            &work.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p4,
                width: 512,
                height: 512,
            },
            10,
            10,
            "4. SAGITTAL CROSS-PLANE SDF PARITY",
            sub_style,
        );

        let (gw, gh, grid) = compose_grid_rgba(
            &[
                (&p1, 512, 512),
                (&p2, 512, 512),
                (&p3, 512, 512),
                (&p4, 512, 512),
            ],
            2,
            8,
        );
        let png = encode_rgba_png(gw, gh, &grid)?;
        std::fs::write(out_dir.join("03_oblique_drag_and_3d_lazy.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("03_oblique_drag_and_3d_lazy.png".to_string());

        let undo_ok = (pre_undo_vol - post_redo_vol).abs() < 0.05 && spline_vol > 1.0;
        checks.push(QaCheck {
            name: "oblique_drag_lazy_3d_and_undo_redo".to_string(),
            passed: drag_skipped_mesh && post_3d_fresh && undo_ok,
            detail: format!(
                "drag_skipped_mesh={drag_skipped_mesh}, post_3d_fresh={post_3d_fresh}, vol={spline_vol:.2}cc, redo_delta={:.4}",
                (pre_undo_vol - post_redo_vol).abs()
            ),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        session.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 22.0,
            tilt_y_deg: -16.0,
            spin_z_deg: 0.0,
            offset_mm: -12.0,
        })?;
        session.dispatch(EditCommand::SetSdfDebug { enabled: true })?;
        session.dispatch(EditCommand::SetCamera3D {
            yaw: 0.65,
            pitch: 0.34,
            distance: 280.0,
        })?;
        let pre_edit_vol = session
            .rois
            .get(RoiId(1))
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);

        for i in 0..8 {
            let x = 10.0 + i as f64 * 1.4;
            session.dispatch(EditCommand::Nudge3D {
                roi_id: RoiId(1),
                prev_lps: [x - 1.5, -4.0, -14.0],
                center_lps: [x + 1.5, -4.0, -14.0],
                radius_mm: 9.0,
                erase_override: None,
            })?;
        }
        session.dispatch(EditCommand::Sculpt3D {
            roi_id: RoiId(1),
            center_lps: [-18.0, -4.0, -14.0],
            radius_mm: 11.0,
            displacement_mm: 3.0,
        })?;
        session.dispatch(EditCommand::Deform3D {
            roi_id: RoiId(1),
            center_lps: [0.0, -19.0, -14.0],
            radius_mm: 10.0,
            delta_lps: [0.0, -4.0, 0.0],
        })?;
        session.dispatch(EditCommand::FinishStroke { roi_id: RoiId(1) })?;
        let post_edit_vol = session
            .rois
            .get(RoiId(1))
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);
        let debug_bricks = session
            .rois
            .get(RoiId(1))
            .and_then(|r| r.sdf_debug_snapshot())
            .map(|s| s.boxes.len())
            .unwrap_or(0);

        let mut p1 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Oblique,
            &session.volume,
            &mut session.rois,
            &session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p1,
                width: 512,
                height: 512,
            },
            10,
            10,
            "1. NUDGE + DEFORM + SCULPT DEBUG",
            sub_style,
        );

        let mut p2 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Mesh3D,
            &session.volume,
            &mut session.rois,
            &session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p2,
                width: 512,
                height: 512,
            },
            10,
            10,
            "2. 3D OCTREE SHELL + SOLID BRICKS",
            sub_style,
        );

        let nii_gz = write_nifti_gz_bytes(&session.volume)?;
        let rt_dcm = write_rtstruct_bytes(&session.volume, &mut session.rois)?;
        let reloaded_vol = read_nifti_bytes(&nii_gz)?;
        let reloaded_rois = read_rtstruct_bytes(&rt_dcm, &reloaded_vol.geometry)?;
        let mut rt_session = WorkspaceSession::from_volume(reloaded_vol, reloaded_rois);
        rt_session.dispatch(EditCommand::SetSdfDebug { enabled: false })?;
        let rt_vol_1 = rt_session
            .rois
            .get(RoiId(1))
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);
        let rt_all_sdf = rt_session
            .rois
            .rois
            .iter()
            .all(|r| r.kind() == RoiKind::Sdf);
        let rt_diff_pct = if post_edit_vol > 0.1 {
            ((rt_vol_1 - post_edit_vol).abs() / post_edit_vol) * 100.0
        } else {
            100.0
        };

        let mut p3 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &rt_session.volume,
            &mut rt_session.rois,
            &rt_session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p3,
                width: 512,
                height: 512,
            },
            10,
            10,
            "3. RTSTRUCT + NIFTI RE-IMPORT AXIAL",
            sub_style,
        );

        let mut p4 = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Mesh3D,
            &rt_session.volume,
            &mut rt_session.rois,
            &rt_session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p4,
                width: 512,
                height: 512,
            },
            10,
            10,
            "4. ROUNDTRIP 3D DUAL CONTOURING",
            sub_style,
        );

        let (gw, gh, grid) = compose_grid_rgba(
            &[
                (&p1, 512, 512),
                (&p2, 512, 512),
                (&p3, 512, 512),
                (&p4, 512, 512),
            ],
            2,
            8,
        );
        let png = encode_rgba_png(gw, gh, &grid)?;
        std::fs::write(out_dir.join("04_nudge_sculpt_roundtrip_debug.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("04_nudge_sculpt_roundtrip_debug.png".to_string());

        let rt_ok = (post_edit_vol - pre_edit_vol).abs() > 0.2
            && debug_bricks > 0
            && rt_all_sdf
            && rt_diff_pct < 12.0;
        checks.push(QaCheck {
            name: "nudge_sculpt_sdf_debug_and_dicom_roundtrip".to_string(),
            passed: rt_ok,
            detail: format!(
                "pre={pre_edit_vol:.2}cc -> edited={post_edit_vol:.2}cc, bricks={debug_bricks}, roundtrip={rt_vol_1:.2}cc (diff={rt_diff_pct:.2}%), all_sdf={rt_all_sdf}"
            ),
        });
    }

    let all_passed = checks.iter().all(|c| c.passed);
    let report = QaReport {
        gpu_adapter: renderer.ctx.adapter_name.clone(),
        gpu_backend: renderer.ctx.backend_name.clone(),
        all_passed,
        artifacts,
        checks,
    };

    let json = serde_json::to_string_pretty(&report)
        .map_err(|e| MedError::Io(format!("failed serializing qa_metrics.json: {e}")))?;
    std::fs::write(out_dir.join("qa_metrics.json"), json)
        .map_err(|e| MedError::Io(format!("failed writing qa_metrics.json: {e}")))?;

    let html = build_qa_html(&report);
    std::fs::write(out_dir.join("qa_report.html"), html)
        .map_err(|e| MedError::Io(format!("failed writing qa_report.html: {e}")))?;

    Ok(report)
}

fn build_qa_html(report: &QaReport) -> String {
    let mut rows = String::new();
    for c in &report.checks {
        let badge = if c.passed { "PASS" } else { "FAIL" };
        let color = if c.passed { "#22c55e" } else { "#ef4444" };
        rows.push_str(&format!(
            "<tr><td>{}</td><td style='color:{color};font-weight:700'>{badge}</td><td>{}</td></tr>\n",
            c.name, c.detail
        ));
    }
    let mut imgs = String::new();
    for a in &report.artifacts {
        imgs.push_str(&format!(
            "<div class='card'><h3>{a}</h3><img src='{a}' alt='{a}'/></div>\n"
        ));
    }
    format!(
        "<!doctype html><html><head><meta charset='utf-8'><title>SDF Visual QA Report</title>\
<style>body{{font-family:system-ui,sans-serif;background:#0b0f14;color:#e2e8f0;margin:24px}}\
.grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(460px,1fr));gap:16px}}\
.card{{background:#111827;border:1px solid #1e293b;border-radius:8px;padding:12px}}\
.card img{{width:100%;height:auto;border-radius:4px}}\
table{{border-collapse:collapse;width:100%;margin-top:16px}}\
th,td{{border:1px solid #334155;padding:8px 10px;text-align:left}}\
th{{background:#1e293b}}</style></head><body>\
<h1>SDF Canonical Segmentation — Visual QA Report</h1>\
<p>Adapter: <b>{}</b> ({}) | Status: <b>{}</b></p>\
<div class='grid'>{imgs}</div>\
<h2>Checks</h2>\
<table><tr><th>Check</th><th>Status</th><th>Detail</th></tr>{rows}</table>\
</body></html>",
        report.gpu_adapter,
        report.gpu_backend,
        if report.all_passed {
            "ALL PASSED"
        } else {
            "FAILED"
        },
    )
}
