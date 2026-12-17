use std::path::Path;

use serde::{Deserialize, Serialize};

use med_core::{MedError, Result, SlicePlane, VolumeGeometry};
use med_io::{
    PhantomKind, read_nifti_bytes, read_rtstruct_bytes, write_nifti_gz_bytes, write_rtstruct_bytes,
};
use med_render::{
    BadgeStyle, RgbaCanvas, ViewState, ViewportRenderer, ViewportTarget, compose_grid_rgba,
    encode_rgba_png, stamp_badge,
};
use med_roi::{
    BooleanOp, ContourPolygon, ContourSet, RepresentationKind, RoiMetadata, RoiSet, RtRoiType,
    VoxelMask, contour_to_mesh, contour_to_voxel, mesh_to_contour, slice_mesh_on_plane,
    voxel_to_contour, voxel_to_mesh,
};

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
    pub conversion_edges: ConversionEdgeCounts,
}

/// Observed conversion counts across backends during the QA workflow.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversionEdgeCounts {
    pub voxel_to_contour: usize,
    pub contour_to_voxel: usize,
    pub voxel_to_mesh: usize,
    pub mesh_to_voxel: usize,
    pub mesh_to_contour: usize,
    pub contour_to_mesh: usize,
}

impl ConversionEdgeCounts {
    fn record_from_rois(&mut self, rois: &RoiSet) {
        for roi in &rois.rois {
            for ev in &roi.conversion_log {
                match (ev.from, ev.to) {
                    (RepresentationKind::Voxel, RepresentationKind::Contour) => {
                        self.voxel_to_contour += 1;
                    }
                    (RepresentationKind::Contour, RepresentationKind::Voxel) => {
                        self.contour_to_voxel += 1;
                    }
                    (RepresentationKind::Voxel, RepresentationKind::Mesh) => {
                        self.voxel_to_mesh += 1;
                    }
                    (RepresentationKind::Mesh, RepresentationKind::Voxel) => {
                        self.mesh_to_voxel += 1;
                    }
                    (RepresentationKind::Mesh, RepresentationKind::Contour) => {
                        self.mesh_to_contour += 1;
                    }
                    (RepresentationKind::Contour, RepresentationKind::Mesh) => {
                        self.contour_to_mesh += 1;
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Runs the built-in headless GPU Visual QA suite and writes labeled PNG artifacts,
/// `qa_metrics.json`, and `qa_report.html` into `out_dir`.
pub fn run_visual_qa(out_dir: &Path) -> Result<QaReport> {
    std::fs::create_dir_all(out_dir)
        .map_err(|e| MedError::Io(format!("failed creating {}: {e}", out_dir.display())))?;

    let mut renderer = ViewportRenderer::new_headless()?;
    let mut checks = Vec::new();
    let mut artifacts = Vec::new();
    let mut edge_counts = ConversionEdgeCounts::default();
    let dark = [15, 23, 42, 225];
    let fg = [226, 232, 240, 255];

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let mut rgba = renderer.render_to_rgba(
            1024,
            1024,
            ViewportTarget::Quad,
            &session.volume,
            &mut session.rois,
            &session.view_state,
        )?;
        edge_counts.record_from_rois(&session.rois);

        let [ci, cj, ck] = session.view_state.crosshair_ijk;
        let mut canvas = RgbaCanvas {
            pixels: &mut rgba,
            width: 1024,
            height: 1024,
        };
        let title_style = BadgeStyle {
            fg,
            bg: dark,
            scale: 2,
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
        stamp_badge(&mut canvas, 526, 526, "3D SURFACE NETS", title_style);

        stamp_badge(
            &mut canvas,
            14,
            452,
            "PROSTATE [CONTOUR]",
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
            "BLADDER  [VOXEL]",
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
            "RECTUM   [MESH]",
            BadgeStyle {
                fg: [48, 208, 200, 255],
                bg: dark,
                scale: 1,
            },
        );

        let png = encode_rgba_png(1024, 1024, &rgba)?;
        std::fs::write(out_dir.join("01_pelvis_quad.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("01_pelvis_quad.png".to_string());

        let non_bg = rgba
            .chunks_exact(4)
            .filter(|px| px[0] > 30 || px[1] > 30 || px[2] > 30)
            .count();
        checks.push(QaCheck {
            name: "pelvis_quad_non_blank".into(),
            passed: non_bg > 50_000,
            detail: format!("active pixels = {non_bg}"),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Calibration)?;
        let geom = session.volume.geometry.clone();
        session.rois.rois[1].metadata.visible = false;
        let orig_mask = session.rois.rois[0].ensure_voxel(&geom)?.clone();
        let analytic_cc = (4.0 / 3.0) * std::f64::consts::PI * 24.0_f64.powi(3) / 1000.0;
        let voxel_cc = orig_mask.volume_cc();
        let voxel_err = (voxel_cc - analytic_cc).abs() / analytic_cc;

        let mut vs_vox = ViewState::for_volume(&session.volume);
        vs_vox.show_voxel_fill = true;
        vs_vox.show_contours = false;
        let mut p_vox = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &session.volume,
            &mut session.rois,
            &vs_vox,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p_vox,
                width: 320,
                height: 320,
            },
            10,
            10,
            &format!("1. VOXEL V={voxel_cc:.1}CC"),
            BadgeStyle {
                fg: [56, 189, 248, 255],
                bg: dark,
                scale: 1,
            },
        );

        let contours = voxel_to_contour(&orig_mask, &geom)?;
        edge_counts.voxel_to_contour += 1;
        let contour_cc = contours.volume_cc(&geom);
        let mut c_set = RoiSet::new();
        c_set.add_contour(
            RoiMetadata::new("CalSphere", [245, 196, 54, 255], RtRoiType::Gtv),
            contours.clone(),
        );
        let mut vs_con = ViewState::for_volume(&session.volume);
        vs_con.show_voxel_fill = false;
        vs_con.show_contours = true;
        let mut p_con = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &session.volume,
            &mut c_set,
            &vs_con,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p_con,
                width: 320,
                height: 320,
            },
            10,
            10,
            &format!("2. CONTOUR V={contour_cc:.1}CC"),
            BadgeStyle {
                fg: [251, 191, 36, 255],
                bg: dark,
                scale: 1,
            },
        );

        let mesh = voxel_to_mesh(&orig_mask)?;
        edge_counts.voxel_to_mesh += 1;
        let mesh_cc = mesh.signed_volume_cc();
        let mut m_set = RoiSet::new();
        m_set.add_mesh(
            RoiMetadata::new("CalSphere", [168, 138, 255, 255], RtRoiType::Gtv),
            mesh.clone(),
        );
        let mut vs_mesh = ViewState::for_volume(&session.volume);
        vs_mesh.camera_distance = 175.0;
        let mut p_mesh = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mesh3D,
            &session.volume,
            &mut m_set,
            &vs_mesh,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p_mesh,
                width: 320,
                height: 320,
            },
            10,
            10,
            &format!("3. MESH V={mesh_cc:.1}CC"),
            BadgeStyle {
                fg: [192, 132, 252, 255],
                bg: dark,
                scale: 1,
            },
        );

        let m_contours = mesh_to_contour(&mesh, &geom)?;
        edge_counts.mesh_to_contour += 1;
        let rt_mask = contour_to_voxel(&m_contours, &geom)?;
        edge_counts.contour_to_voxel += 1;
        let dice_rt = orig_mask.dice(&rt_mask);
        let mut rt_set = RoiSet::new();
        rt_set.add_voxel(
            RoiMetadata::new("Roundtrip", [48, 208, 200, 255], RtRoiType::Gtv),
            rt_mask,
        );
        let mut p_rt = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &session.volume,
            &mut rt_set,
            &vs_vox,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p_rt,
                width: 320,
                height: 320,
            },
            10,
            10,
            &format!("4. M>C>V DICE={dice_rt:.3}"),
            BadgeStyle {
                fg: [45, 212, 191, 255],
                bg: dark,
                scale: 1,
            },
        );

        let (gw, gh, grid) = compose_grid_rgba(
            &[
                (&p_vox, 320, 320),
                (&p_con, 320, 320),
                (&p_mesh, 320, 320),
                (&p_rt, 320, 320),
            ],
            4,
            12,
        );
        let png = encode_rgba_png(gw, gh, &grid)?;
        std::fs::write(out_dir.join("02_backend_conversion_matrix.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("02_backend_conversion_matrix.png".to_string());

        let dice_vcv = orig_mask.dice(&contour_to_voxel(&contours, &geom)?);
        checks.push(QaCheck {
            name: "calibration_analytic_volume".into(),
            passed: voxel_err < 0.05,
            detail: format!("voxel={voxel_cc:.2}cc analytic={analytic_cc:.2}cc err={voxel_err:.4}"),
        });
        checks.push(QaCheck {
            name: "voxel_contour_voxel_dice".into(),
            passed: dice_vcv > 0.94,
            detail: format!("dice={dice_vcv:.4} (>0.94)"),
        });
        checks.push(QaCheck {
            name: "mesh_contour_voxel_dice".into(),
            passed: dice_rt > 0.88,
            detail: format!("dice={dice_rt:.4} (>0.88)"),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let geom = session.volume.geometry.clone();
        session.rois.rois[0].metadata.visible = false;
        session.rois.rois[1].metadata.visible = false;
        session.rois.rois[3].metadata.visible = false;
        let rectum_id = session.rois.rois[2].id;

        session.dispatch(EditCommand::CreateRoi {
            name: "Workflow_Target".into(),
            color: [245, 76, 76, 255],
            rt_type: RtRoiType::Ptv,
            backend: RepresentationKind::Contour,
        })?;
        let work_id = session
            .last_created_roi_id
            .ok_or_else(|| MedError::InvalidRoi("created workflow ROI missing".into()))?;

        let make_ring = |k: i32, r: f64| -> Vec<[f64; 3]> {
            let z = geom.ijk_to_lps([0.0, 0.0, k as f64])[2];
            (0..24)
                .map(|i| {
                    let a = (i as f64 / 24.0) * std::f64::consts::TAU;
                    [r * a.cos(), 4.0 + r * a.sin(), z]
                })
                .collect()
        };
        session.dispatch(EditCommand::AddContourPolygon {
            roi_id: work_id,
            slice_index: 25,
            points_lps: make_ring(25, 16.0),
        })?;
        session.dispatch(EditCommand::AddContourPolygon {
            roi_id: work_id,
            slice_index: 33,
            points_lps: make_ring(33, 14.0),
        })?;
        session.dispatch(EditCommand::InterpolateContours { roi_id: work_id })?;
        session.dispatch(EditCommand::SetCrosshair { ijk: [64, 64, 29] })?;
        let mut p1 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &session.volume,
            &mut session.rois,
            &session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p1,
                width: 320,
                height: 320,
            },
            10,
            10,
            "1. CONTOUR + INTERP",
            BadgeStyle {
                fg: [251, 191, 36, 255],
                bg: dark,
                scale: 1,
            },
        );

        let z29 = geom.ijk_to_lps([0.0, 0.0, 29.0])[2];
        session.dispatch(EditCommand::ContourBrush2D {
            roi_id: work_id,
            plane: SlicePlane::Axial,
            slice_index: 29,
            center_lps: [12.0, -2.0, z29],
            prev_lps: Some([4.0, -2.0, z29]),
            radius_mm: 8.0,
            erase: false,
        })?;
        session.dispatch(EditCommand::ContourBrush2D {
            roi_id: work_id,
            plane: SlicePlane::Axial,
            slice_index: 29,
            center_lps: [-8.0, 4.0, z29],
            prev_lps: None,
            radius_mm: 4.5,
            erase: true,
        })?;
        session.dispatch(EditCommand::MarginRoi {
            roi_id: work_id,
            margin_mm: 6.0,
        })?;
        let pre_sub_vol = session
            .rois
            .get_mut_or_err(work_id)?
            .ensure_voxel(&geom)?
            .volume_cc();
        let mut p2 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &session.volume,
            &mut session.rois,
            &session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p2,
                width: 320,
                height: 320,
            },
            10,
            10,
            "2. CONTOUR BRUSH + PTV",
            BadgeStyle {
                fg: [56, 189, 248, 255],
                bg: dark,
                scale: 1,
            },
        );

        session.dispatch(EditCommand::ConvertRoiBackend {
            roi_id: work_id,
            target: RepresentationKind::Mesh,
        })?;
        session.dispatch(EditCommand::SmoothMesh {
            roi_id: work_id,
            iterations: 3,
            lambda: 0.5,
        })?;
        session.dispatch(EditCommand::DeformMesh {
            roi_id: work_id,
            center_lps: [0.0, -18.0, -5.0],
            radius_mm: 16.0,
            delta_lps: [0.0, -6.5, 0.0],
        })?;
        let mut vs_3d = session.view_state.clone();
        vs_3d.camera_distance = 220.0;
        let mut p3 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mesh3D,
            &session.volume,
            &mut session.rois,
            &vs_3d,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p3,
                width: 320,
                height: 320,
            },
            10,
            10,
            "3. SMOOTH + DEFORM 3D",
            BadgeStyle {
                fg: [192, 132, 252, 255],
                bg: dark,
                scale: 1,
            },
        );

        session.dispatch(EditCommand::BooleanRoi {
            target_roi: work_id,
            other_roi: rectum_id,
            op: BooleanOp::Subtract,
        })?;
        let post_sub_vol = session
            .rois
            .get_mut_or_err(work_id)?
            .ensure_voxel(&geom)?
            .volume_cc();
        let mut p4 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &session.volume,
            &mut session.rois,
            &session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p4,
                width: 320,
                height: 320,
            },
            10,
            10,
            "4. SUBTRACT RECTUM",
            BadgeStyle {
                fg: [45, 212, 191, 255],
                bg: dark,
                scale: 1,
            },
        );

        edge_counts.record_from_rois(&session.rois);

        session.dispatch(EditCommand::Undo)?;
        let undo_ok = session.rois.get(work_id).is_some() && post_sub_vol < pre_sub_vol + 5.0;
        let (gw, gh, grid) = compose_grid_rgba(
            &[
                (&p1, 320, 320),
                (&p2, 320, 320),
                (&p3, 320, 320),
                (&p4, 320, 320),
            ],
            4,
            12,
        );
        let png = encode_rgba_png(gw, gh, &grid)?;
        std::fs::write(out_dir.join("03_tool_workflow_story.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("03_tool_workflow_story.png".to_string());

        checks.push(QaCheck {
            name: "multi_backend_workflow_and_undo".into(),
            passed: undo_ok,
            detail: format!("pre_sub={pre_sub_vol:.1}cc post_sub={post_sub_vol:.1}cc"),
        });
    }

    {
        let mut orig = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let gz = write_nifti_gz_bytes(&orig.volume)?;
        let dcm = write_rtstruct_bytes(&orig.volume, &mut orig.rois)?;

        let reloaded_vol = read_nifti_bytes(&gz)?;
        let reloaded_rois = read_rtstruct_bytes(&dcm, &reloaded_vol.geometry)?;
        let mut rt_session = WorkspaceSession::from_volume(reloaded_vol, reloaded_rois);
        rt_session.view_state.crosshair_ijk = orig.view_state.crosshair_ijk;

        let max_hu_diff = orig
            .volume
            .voxels
            .iter()
            .zip(rt_session.volume.voxels.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);

        let mut p_orig = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &orig.volume,
            &mut orig.rois,
            &orig.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p_orig,
                width: 512,
                height: 512,
            },
            12,
            12,
            "ORIGINAL PHANTOM",
            BadgeStyle {
                fg,
                bg: dark,
                scale: 2,
            },
        );

        let mut p_rel = renderer.render_to_rgba(
            512,
            512,
            ViewportTarget::Mpr(SlicePlane::Axial),
            &rt_session.volume,
            &mut rt_session.rois,
            &rt_session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut p_rel,
                width: 512,
                height: 512,
            },
            12,
            12,
            &format!("NII.GZ + RTSTRUCT DIFF={max_hu_diff:.1E}"),
            BadgeStyle {
                fg: [45, 212, 191, 255],
                bg: dark,
                scale: 1,
            },
        );

        let (gw, gh, grid) = compose_grid_rgba(&[(&p_orig, 512, 512), (&p_rel, 512, 512)], 2, 12);
        let png = encode_rgba_png(gw, gh, &grid)?;
        std::fs::write(out_dir.join("04_format_roundtrip_qa.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("04_format_roundtrip_qa.png".to_string());

        checks.push(QaCheck {
            name: "nifti_rtstruct_roundtrip".into(),
            passed: max_hu_diff < 1e-4 && rt_session.rois.rois.len() == orig.rois.rois.len(),
            detail: format!(
                "max_hu_diff={max_hu_diff:.2e}, rois={}/{}",
                rt_session.rois.rois.len(),
                orig.rois.rois.len()
            ),
        });
    }

    {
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
        let c_mesh = contour_to_mesh(&cs, &coarse_geom)?;
        let analytic_c_cc = (4.0 / 3.0) * std::f64::consts::PI * r_sphere.powi(3) / 1000.0;
        let c_err = (c_mesh.signed_volume_cc() - analytic_c_cc).abs() / analytic_c_cc;
        let cor_loops = slice_mesh_on_plane(&c_mesh, &coarse_geom, SlicePlane::Coronal, 31);
        let cor_pts = cor_loops.first().map_or(0, Vec::len);

        let ai_geom =
            VolumeGeometry::axis_aligned([48, 48, 48], [-35.25, -35.25, -35.25], [1.5, 1.5, 1.5])?;
        let mut ai_mask = VoxelMask::new_empty(ai_geom)?;
        let r_ai = 18.0_f64;
        ai_mask.paint_sphere_lps([0.0, 0.0, 0.0], r_ai, true);
        let ai_mesh = voxel_to_mesh(&ai_mask)?;
        let analytic_ai_cc = (4.0 / 3.0) * std::f64::consts::PI * r_ai.powi(3) / 1000.0;
        let ai_err = (ai_mesh.signed_volume_cc() - analytic_ai_cc).abs() / analytic_ai_cc;

        checks.push(QaCheck {
            name: "decoupled_smooth_slicing".into(),
            passed: c_err < 0.06 && cor_pts >= 24 && ai_err < 0.06,
            detail: format!(
                "5mm_contour_err={c_err:.4} cor_pts={cor_pts} ai_1.5mm_err={ai_err:.4}"
            ),
        });
    }

    {
        let mut ob_pelvis = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        ob_pelvis.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 35.0,
            tilt_y_deg: 15.0,
            spin_z_deg: 0.0,
            offset_mm: 0.0,
        })?;
        let mut q1 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Oblique,
            &ob_pelvis.volume,
            &mut ob_pelvis.rois,
            &ob_pelvis.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut q1,
                width: 320,
                height: 320,
            },
            10,
            10,
            "1. PELVIS OBLIQUE 35DEG",
            BadgeStyle {
                fg: [45, 212, 191, 255],
                bg: dark,
                scale: 1,
            },
        );

        let mut work = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ob_geom = work.volume.geometry.clone();
        for roi in &mut work.rois.rois {
            roi.metadata.visible = false;
        }
        work.dispatch(EditCommand::CreateRoi {
            name: "Oblique_Target".into(),
            color: [251, 191, 36, 255],
            rt_type: RtRoiType::Gtv,
            backend: RepresentationKind::Contour,
        })?;
        let ob_id = work
            .last_created_roi_id
            .ok_or_else(|| MedError::InvalidRoi("created oblique ROI missing".into()))?;

        work.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 30.0,
            tilt_y_deg: 0.0,
            spin_z_deg: 0.0,
            offset_mm: 0.0,
        })?;
        let frame_a_base = work.view_state.active_oblique_frame(&ob_geom);
        for step in -2..=2_i32 {
            let f = frame_a_base.offset_along_normal(step as f64 * frame_a_base.slice_step_mm);
            work.dispatch(EditCommand::ObliqueContourBrush {
                roi_id: ob_id,
                frame: f,
                center_lps: f.origin_lps,
                prev_lps: None,
                radius_mm: 18.0,
                erase: false,
            })?;
        }
        let stayed_contour =
            work.rois.get_mut_or_err(ob_id)?.authoritative == RepresentationKind::Contour;
        let ob_vol_a = work
            .rois
            .get_mut_or_err(ob_id)?
            .metrics(&ob_geom)?
            .volume_cc;
        let mut q2 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Oblique,
            &work.volume,
            &mut work.rois,
            &work.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut q2,
                width: 320,
                height: 320,
            },
            10,
            10,
            "2. CONTOUR AXIS +30DEG",
            BadgeStyle {
                fg: [251, 191, 36, 255],
                bg: dark,
                scale: 1,
            },
        );

        work.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: -35.0,
            tilt_y_deg: 30.0,
            spin_z_deg: 0.0,
            offset_mm: 0.0,
        })?;
        let frame_b = work.view_state.active_oblique_frame(&ob_geom);
        let p_b = frame_b.norm_uv_to_lps(0.55, 0.50);
        work.dispatch(EditCommand::ObliqueContourBrush {
            roi_id: ob_id,
            frame: frame_b,
            center_lps: p_b,
            prev_lps: None,
            radius_mm: 12.0,
            erase: false,
        })?;
        work.dispatch(EditCommand::DeformMesh {
            roi_id: ob_id,
            center_lps: [p_b[0] as f32, p_b[1] as f32, p_b[2] as f32],
            radius_mm: 16.0,
            delta_lps: [7.0, 0.0, 0.0],
        })?;
        let promoted_mesh =
            work.rois.get_mut_or_err(ob_id)?.authoritative == RepresentationKind::Mesh;
        let ob_vol_b = work
            .rois
            .get_mut_or_err(ob_id)?
            .metrics(&ob_geom)?
            .volume_cc;

        let mut q3 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Oblique,
            &work.volume,
            &mut work.rois,
            &work.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut q3,
                width: 320,
                height: 320,
            },
            10,
            10,
            "3. SWAP -35/30 BRIDGE",
            BadgeStyle {
                fg: [192, 132, 252, 255],
                bg: dark,
                scale: 1,
            },
        );

        let mut vs_3d = work.view_state.clone();
        vs_3d.camera_distance = 210.0;
        let mut q4 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mesh3D,
            &work.volume,
            &mut work.rois,
            &vs_3d,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut q4,
                width: 320,
                height: 320,
            },
            10,
            10,
            "4. 3D MULTI-AXIS MESH",
            BadgeStyle {
                fg: [56, 189, 248, 255],
                bg: dark,
                scale: 1,
            },
        );

        let (gw, gh, grid) = compose_grid_rgba(
            &[
                (&q1, 320, 320),
                (&q2, 320, 320),
                (&q3, 320, 320),
                (&q4, 320, 320),
            ],
            4,
            12,
        );
        let png = encode_rgba_png(gw, gh, &grid)?;
        std::fs::write(out_dir.join("05_oblique_plane_workflow.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("05_oblique_plane_workflow.png".to_string());

        let ob_non_bg = q1
            .chunks_exact(4)
            .filter(|px| px[0] > 30 || px[1] > 30 || px[2] > 30)
            .count();
        checks.push(QaCheck {
            name: "oblique_plane_and_mesh_bridge".into(),
            passed: stayed_contour && promoted_mesh && ob_vol_b > ob_vol_a && ob_non_bg > 15_000,
            detail: format!("vol_a={ob_vol_a:.2}cc vol_b={ob_vol_b:.2}cc active_px={ob_non_bg}"),
        });
    }

    {
        let mut bone_session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let geom = bone_session.volume.geometry.clone();
        let prostate_id = bone_session.rois.rois[0].id;
        let bone_id = bone_session.rois.rois[3].id;
        let (init_bmin, init_bmax) = bone_session
            .rois
            .get_mut_or_err(bone_id)?
            .ensure_mesh(&geom)?
            .bounding_box_lps()
            .unwrap_or(([0.0; 3], [0.0; 3]));

        bone_session.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 30.0,
            tilt_y_deg: 0.0,
            spin_z_deg: 0.0,
            offset_mm: 0.0,
        })?;
        let f_ob = bone_session.view_state.active_oblique_frame(&geom);
        for step in 0..6_usize {
            let dy = step as f64 * 2.5 - 6.0;
            let f_step = f_ob.offset_along_normal((step as f64 - 2.5) * 1.5);
            bone_session.dispatch(EditCommand::ObliqueContourBrush {
                roi_id: prostate_id,
                frame: f_step,
                center_lps: [8.0, dy, -10.0],
                prev_lps: None,
                radius_mm: 8.0,
                erase: false,
            })?;
        }
        let (post_bmin, post_bmax) = bone_session
            .rois
            .get_mut_or_err(bone_id)?
            .ensure_mesh(&geom)?
            .bounding_box_lps()
            .unwrap_or(([0.0; 3], [0.0; 3]));
        let bone_drift = (0..3)
            .map(|a| {
                (post_bmin[a] - init_bmin[a])
                    .abs()
                    .max((post_bmax[a] - init_bmax[a]).abs())
            })
            .fold(0.0_f32, f32::max);

        let mut s1 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Oblique,
            &bone_session.volume,
            &mut bone_session.rois,
            &bone_session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut s1,
                width: 320,
                height: 320,
            },
            10,
            10,
            "1. OBLIQUE NO DRIFT",
            BadgeStyle {
                fg: [45, 212, 191, 255],
                bg: dark,
                scale: 1,
            },
        );

        let mut cross_session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let c_geom = cross_session.volume.geometry.clone();
        for roi in &mut cross_session.rois.rois {
            roi.metadata.visible = false;
        }
        cross_session.dispatch(EditCommand::CreateRoi {
            name: "ObliqueThenAxial".into(),
            color: [251, 191, 36, 255],
            rt_type: RtRoiType::Gtv,
            backend: RepresentationKind::Contour,
        })?;
        let cid = cross_session
            .last_created_roi_id
            .ok_or_else(|| MedError::InvalidRoi("cross-plane ROI missing".into()))?;
        cross_session.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 35.0,
            tilt_y_deg: 0.0,
            spin_z_deg: 0.0,
            offset_mm: 0.0,
        })?;
        let f_a = cross_session.view_state.active_oblique_frame(&c_geom);
        for step in -2..=2_i32 {
            let f_s = f_a.offset_along_normal(step as f64 * f_a.slice_step_mm);
            cross_session.dispatch(EditCommand::ObliqueContourBrush {
                roi_id: cid,
                frame: f_s,
                center_lps: f_s.origin_lps,
                prev_lps: None,
                radius_mm: 12.0,
                erase: false,
            })?;
        }

        let k_ax = 30usize;
        let z_ax = c_geom.ijk_to_lps([0.0, 0.0, k_ax as f64])[2];
        cross_session.dispatch(EditCommand::SetCrosshair {
            ijk: [64, 62, k_ax],
        })?;
        cross_session.dispatch(EditCommand::ContourBrush2D {
            roi_id: cid,
            plane: SlicePlane::Axial,
            slice_index: k_ax,
            center_lps: [26.0, 0.0, z_ax],
            prev_lps: Some([14.0, 0.0, z_ax]),
            radius_mm: 7.0,
            erase: false,
        })?;
        let wing_zs: Vec<f64> = cross_session
            .rois
            .get_mut_or_err(cid)?
            .ensure_mesh(&c_geom)?
            .positions
            .iter()
            .filter(|p| p[0] > 18.0)
            .map(|p| p[2] as f64)
            .collect();
        let wing_ok = !wing_zs.is_empty() && {
            let mean_z = wing_zs.iter().sum::<f64>() / wing_zs.len() as f64;
            (mean_z - z_ax).abs() < 1.2
        };

        let mut s2 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mpr(SlicePlane::Sagittal),
            &cross_session.volume,
            &mut cross_session.rois,
            &cross_session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut s2,
                width: 320,
                height: 320,
            },
            10,
            10,
            "2. SAGITTAL +35DEG CUT",
            BadgeStyle {
                fg: [251, 191, 36, 255],
                bg: dark,
                scale: 1,
            },
        );

        let mut s3 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mpr(SlicePlane::Coronal),
            &cross_session.volume,
            &mut cross_session.rois,
            &cross_session.view_state,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut s3,
                width: 320,
                height: 320,
            },
            10,
            10,
            "3. CORONAL HORIZ WING",
            BadgeStyle {
                fg: [192, 132, 252, 255],
                bg: dark,
                scale: 1,
            },
        );

        let mut vs_3d = cross_session.view_state.clone();
        vs_3d.camera_distance = 200.0;
        let mut s4 = renderer.render_to_rgba(
            320,
            320,
            ViewportTarget::Mesh3D,
            &cross_session.volume,
            &mut cross_session.rois,
            &vs_3d,
        )?;
        stamp_badge(
            &mut RgbaCanvas {
                pixels: &mut s4,
                width: 320,
                height: 320,
            },
            10,
            10,
            "4. 3D OBLIQUE + AXIAL",
            BadgeStyle {
                fg: [56, 189, 248, 255],
                bg: dark,
                scale: 1,
            },
        );

        let (gw, gh, grid) = compose_grid_rgba(
            &[
                (&s1, 320, 320),
                (&s2, 320, 320),
                (&s3, 320, 320),
                (&s4, 320, 320),
            ],
            4,
            12,
        );
        let png = encode_rgba_png(gw, gh, &grid)?;
        std::fs::write(out_dir.join("06_oblique_cross_plane_stability.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("06_oblique_cross_plane_stability.png".to_string());

        checks.push(QaCheck {
            name: "oblique_cross_plane_stability".into(),
            passed: bone_drift < 0.01 && wing_ok,
            detail: format!("untouched_bone_drift={bone_drift:.4}mm axial_wing_ok={wing_ok}"),
        });
    }

    {
        let mut dbg_session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let geom = dbg_session.volume.geometry.clone();
        let prostate_id = dbg_session.rois.rois[0].id;
        let rectum_id = dbg_session.rois.rois[2].id;
        dbg_session.rois.rois[1].metadata.visible = false;
        dbg_session.rois.rois[3].metadata.visible = false;

        dbg_session.dispatch(EditCommand::BooleanRoi {
            target_roi: prostate_id,
            other_roi: rectum_id,
            op: BooleanOp::Subtract,
        })?;
        dbg_session.rois.rois[2].metadata.visible = false;

        dbg_session.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 28.0,
            tilt_y_deg: -14.0,
            spin_z_deg: 0.0,
            offset_mm: 0.0,
        })?;
        let ob_frame = dbg_session.view_state.active_oblique_frame(&geom);
        dbg_session.dispatch(EditCommand::ObliqueContourBrush {
            roi_id: prostate_id,
            frame: ob_frame,
            center_lps: [10.0, 2.0, -8.0],
            prev_lps: Some([2.0, 2.0, -8.0]),
            radius_mm: 5.5,
            erase: false,
        })?;
        dbg_session.dispatch(EditCommand::SetCamera3D {
            yaw: 0.65,
            pitch: 0.35,
            distance: 165.0,
        })?;
        dbg_session.dispatch(EditCommand::SetSdfDebug { enabled: true })?;

        let snap = dbg_session
            .rois
            .get_mut_or_err(prostate_id)?
            .ensure_sdf_debug_snapshot(&geom)?;
        let dirty_count = snap
            .boxes
            .iter()
            .filter(|b| b.kind == med_roi::SdfDebugBoxKind::DirtyRecent)
            .count();

        let mut quad_dbg = renderer.render_to_rgba(
            1024,
            1024,
            ViewportTarget::Quad,
            &dbg_session.volume,
            &mut dbg_session.rois,
            &dbg_session.view_state,
        )?;
        let mut canvas_dbg = RgbaCanvas {
            pixels: &mut quad_dbg,
            width: 1024,
            height: 1024,
        };
        stamp_badge(
            &mut canvas_dbg,
            16,
            14,
            "AXIAL / OBLIQUE + 2D BRICKS",
            BadgeStyle {
                fg: [56, 189, 248, 255],
                bg: dark,
                scale: 2,
            },
        );
        stamp_badge(
            &mut canvas_dbg,
            528,
            14,
            "CORONAL + 2D BRICKS",
            BadgeStyle {
                fg: [166, 140, 250, 255],
                bg: dark,
                scale: 2,
            },
        );
        stamp_badge(
            &mut canvas_dbg,
            16,
            526,
            "SAGITTAL + 2D BRICKS",
            BadgeStyle {
                fg: [250, 191, 36, 255],
                bg: dark,
                scale: 2,
            },
        );
        stamp_badge(
            &mut canvas_dbg,
            528,
            526,
            "3D SDF DEBUG + DUAL CONTOURING",
            BadgeStyle {
                fg: [255, 107, 46, 255],
                bg: dark,
                scale: 2,
            },
        );
        let mut non_bg_3d = 0usize;
        for y in 512..1024_usize {
            for x in 512..1024_usize {
                let idx = (y * 1024 + x) * 4;
                if quad_dbg[idx] > 30 || quad_dbg[idx + 1] > 30 || quad_dbg[idx + 2] > 30 {
                    non_bg_3d += 1;
                }
            }
        }
        let png = encode_rgba_png(1024, 1024, &quad_dbg)?;
        std::fs::write(out_dir.join("07_sdf_debug_3d_dual_contouring.png"), &png)
            .map_err(|e| MedError::Io(e.to_string()))?;
        artifacts.push("07_sdf_debug_3d_dual_contouring.png".to_string());

        let passed = !snap.boxes.is_empty()
            && !snap.normals.is_empty()
            && snap.l2_bricks > 0
            && dirty_count > 0
            && non_bg_3d > 2_000;
        checks.push(QaCheck {
            name: "sdf_debug_3d_dual_contouring".into(),
            passed,
            detail: format!(
                "boxes={} L0={} L1={} L2={} normals={} dirty={} px3d={}",
                snap.boxes.len(),
                snap.l0_bricks,
                snap.l1_bricks,
                snap.l2_bricks,
                snap.normals.len(),
                dirty_count,
                non_bg_3d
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
        conversion_edges: edge_counts,
    };

    let metrics_json = serde_json::to_string_pretty(&report)
        .map_err(|e| MedError::Io(format!("json serialize failed: {e}")))?;
    std::fs::write(out_dir.join("qa_metrics.json"), &metrics_json)
        .map_err(|e| MedError::Io(e.to_string()))?;

    let html = build_qa_html(&report);
    std::fs::write(out_dir.join("qa_report.html"), html)
        .map_err(|e| MedError::Io(e.to_string()))?;

    Ok(report)
}

fn build_statechart_svg(edges: &ConversionEdgeCounts) -> String {
    format!(
        r##"<svg viewBox="0 0 760 230" width="760" height="230" style="max-width:100%;background:#0b0f14;border:1px solid #1f2937;border-radius:8px;margin-bottom:20px" xmlns="http://www.w3.org/2000/svg">
  <defs>
    <marker id="arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
      <path d="M 0 1 L 10 5 L 0 9 z" fill="#64748b"/>
    </marker>
  </defs>
  <rect x="40" y="34" width="160" height="58" rx="8" fill="#111827" stroke="#38bdf8" stroke-width="2"/>
  <text x="120" y="60" text-anchor="middle" fill="#38bdf8" font-size="14" font-weight="700" font-family="system-ui">VOXEL</text>
  <text x="120" y="78" text-anchor="middle" fill="#94a3b8" font-size="11" font-family="system-ui">Brush / Margin / Bool</text>

  <rect x="560" y="34" width="160" height="58" rx="8" fill="#111827" stroke="#fbbf24" stroke-width="2"/>
  <text x="640" y="60" text-anchor="middle" fill="#fbbf24" font-size="14" font-weight="700" font-family="system-ui">CONTOUR</text>
  <text x="640" y="78" text-anchor="middle" fill="#94a3b8" font-size="11" font-family="system-ui">Draw / Nudge / SDF</text>

  <rect x="300" y="148" width="160" height="58" rx="8" fill="#111827" stroke="#c084fc" stroke-width="2"/>
  <text x="380" y="174" text-anchor="middle" fill="#c084fc" font-size="14" font-weight="700" font-family="system-ui">MESH</text>
  <text x="380" y="192" text-anchor="middle" fill="#94a3b8" font-size="11" font-family="system-ui">Surface Nets / Sculpt</text>

  <line x1="205" y1="50" x2="555" y2="50" stroke="#64748b" stroke-width="1.5" marker-end="url(#arr)"/>
  <text x="380" y="42" text-anchor="middle" fill="#e2e8f0" font-size="11" font-family="system-ui">Marching Squares ({})</text>
  <line x1="555" y1="74" x2="205" y2="74" stroke="#64748b" stroke-width="1.5" marker-end="url(#arr)"/>
  <text x="380" y="92" text-anchor="middle" fill="#e2e8f0" font-size="11" font-family="system-ui">Scanline Parity ({})</text>

  <line x1="150" y1="96" x2="296" y2="164" stroke="#64748b" stroke-width="1.5" marker-end="url(#arr)"/>
  <text x="172" y="142" text-anchor="middle" fill="#e2e8f0" font-size="11" font-family="system-ui">EDT SDF ({})</text>
  <line x1="316" y1="145" x2="176" y2="96" stroke="#64748b" stroke-width="1.5" marker-end="url(#arr)"/>
  <text x="275" y="116" text-anchor="middle" fill="#e2e8f0" font-size="11" font-family="system-ui">Ray Parity ({})</text>

  <line x1="464" y1="164" x2="610" y2="96" stroke="#64748b" stroke-width="1.5" marker-end="url(#arr)"/>
  <text x="582" y="142" text-anchor="middle" fill="#e2e8f0" font-size="11" font-family="system-ui">Plane Slice ({})</text>
  <line x1="584" y1="96" x2="446" y2="145" stroke="#64748b" stroke-width="1.5" marker-end="url(#arr)"/>
  <text x="486" y="116" text-anchor="middle" fill="#e2e8f0" font-size="11" font-family="system-ui">Local SDF ({})</text>
</svg>"##,
        edges.voxel_to_contour,
        edges.contour_to_voxel,
        edges.voxel_to_mesh,
        edges.mesh_to_voxel,
        edges.mesh_to_contour,
        edges.contour_to_mesh,
    )
}

fn build_qa_html(report: &QaReport) -> String {
    let rows: String = report
        .checks
        .iter()
        .map(|c| {
            let status = if c.passed { "PASS" } else { "FAIL" };
            let cls = if c.passed { "#2dd4bf" } else { "#f87171" };
            format!(
                "<tr><td>{}</td><td style='color:{};font-weight:700'>{}</td><td>{}</td></tr>",
                c.name, cls, status, c.detail
            )
        })
        .collect();
    let imgs: String = report
        .artifacts
        .iter()
        .map(|a| format!("<div class='card'><h3>{a}</h3><img src='{a}' alt='{a}'/></div>"))
        .collect();
    let statechart = build_statechart_svg(&report.conversion_edges);
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>rust-med-contour Visual QA</title>
<style>
body {{ background:#0b0f14; color:#e2e8f0; font-family:system-ui,sans-serif; margin:24px; }}
h1 {{ margin:0 0 8px 0; }} .meta {{ color:#94a3b8; margin-bottom:20px; }}
table {{ border-collapse:collapse; width:100%; margin-bottom:24px; background:#111827; }}
th,td {{ border:1px solid #1f2937; padding:8px 12px; text-align:left; font-size:14px; }}
.card {{ background:#111827; border:1px solid #1f2937; border-radius:8px; padding:12px; margin-bottom:20px; }}
img {{ max-width:100%; border-radius:4px; display:block; }}
</style></head><body>
<h1>rust-med-contour Visual QA Report</h1>
<div class="meta">GPU: {} ({}) | Overall: <strong>{}</strong></div>
<h2>Multi-Backend ROI Conversion Statechart</h2>
{}
<table><thead><tr><th>Check</th><th>Status</th><th>Detail</th></tr></thead><tbody>{}</tbody></table>
{}
</body></html>"#,
        report.gpu_adapter,
        report.gpu_backend,
        if report.all_passed {
            "ALL PASSED"
        } else {
            "FAILED"
        },
        statechart,
        rows,
        imgs
    )
}
