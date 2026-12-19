use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use med_core::{MedError, PlaneFrame, Result, SlicePlane};
use med_io::PhantomKind;
use med_render::{RenderCacheStats, ViewportRenderer, ViewportTarget};
use med_roi::{BooleanOp, RoiId, RoiKind, RtRoiType};

use crate::command::EditCommand;
use crate::session::WorkspaceSession;

/// Latency summary for one repeatable benchmark scenario.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerfMetric {
    pub name: String,
    pub samples: usize,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub budget_median_ms: f64,
    pub budget_p95_ms: f64,
    pub passed: bool,
    pub detail: String,
}

/// Hardware-independent algorithmic invariant verified alongside latency budgets.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerfInvariant {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// Complete performance verification report written by [`run_perf_suite`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerfReport {
    pub profile: String,
    pub timing_enforced: bool,
    pub all_passed: bool,
    pub benchmarks: Vec<PerfMetric>,
    pub invariants: Vec<PerfInvariant>,
}

fn summarize_samples(
    name: &str,
    mut samples_ms: Vec<f64>,
    budget_median_ms: f64,
    budget_p95_ms: f64,
    timing_enforced: bool,
) -> PerfMetric {
    samples_ms.sort_by(f64::total_cmp);
    let n = samples_ms.len().max(1);
    let median_ms = if n % 2 == 1 {
        samples_ms[n / 2]
    } else {
        0.5 * (samples_ms[n / 2 - 1] + samples_ms[n / 2])
    };
    let p95_idx = ((n as f64) * 0.95).ceil() as usize;
    let p95_ms = samples_ms[p95_idx.saturating_sub(1).min(n - 1)];
    let max_ms = *samples_ms.last().unwrap_or(&0.0);
    let within_budget = median_ms <= budget_median_ms && p95_ms <= budget_p95_ms;
    let passed = if timing_enforced { within_budget } else { true };
    let detail = format!(
        "median={median_ms:.3}ms (budget {budget_median_ms:.1}ms), p95={p95_ms:.3}ms (budget {budget_p95_ms:.1}ms), max={max_ms:.3}ms"
    );
    PerfMetric {
        name: name.to_string(),
        samples: samples_ms.len(),
        median_ms,
        p95_ms,
        max_ms,
        budget_median_ms,
        budget_p95_ms,
        passed,
        detail,
    }
}

fn pelvis_oblique_frame(session: &WorkspaceSession) -> PlaneFrame {
    let mut vs = session.view_state.clone();
    vs.oblique_enabled = true;
    vs.oblique_tilt_x_deg = 24.0;
    vs.oblique_tilt_y_deg = -18.0;
    vs.oblique_spin_z_deg = 12.0;
    vs.oblique_offset_mm = -8.0;
    vs.active_oblique_frame(&session.volume.geometry)
}

/// Runs latency budgets and algorithmic SDF/caching invariants, writing `perf_report.{json,html}`.
pub fn run_perf_suite(out_dir: &Path) -> Result<PerfReport> {
    std::fs::create_dir_all(out_dir)
        .map_err(|e| MedError::Io(format!("failed creating {}: {e}", out_dir.display())))?;

    let timing_enforced = !cfg!(debug_assertions);
    let profile = if timing_enforced {
        "release".to_string()
    } else {
        "debug".to_string()
    };

    let mut benchmarks = Vec::new();
    let mut invariants = Vec::new();

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let z30 = session.volume.geometry.ijk_to_lps([0.0, 0.0, 30.0])[2];
        let mut times = Vec::with_capacity(30);
        for i in 0..30 {
            let x = -12.0 + i as f64 * 0.8;
            let prev_lps = (i > 0).then(|| [-12.0 + (i - 1) as f64 * 0.8, -4.0, z30]);
            let t0 = Instant::now();
            session.dispatch(EditCommand::Brush2D {
                roi_id: RoiId(1),
                plane: SlicePlane::Axial,
                slice_index: 30,
                center_lps: [x, -4.0, z30],
                prev_lps,
                radius_mm: 9.0,
                erase: false,
                slice_lock: false,
            })?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "axial_sdf_brush_drag",
            times,
            6.0,
            14.0,
            timing_enforced,
        ));
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ob_frame = pelvis_oblique_frame(&session);
        let base_pt = ob_frame.norm_uv_to_lps(0.5, 0.5);
        let mut times = Vec::with_capacity(30);
        for i in 0..30 {
            let dx = -10.0 + i as f64 * 0.7;
            let pt = [
                base_pt[0] + ob_frame.u_axis[0] * dx,
                base_pt[1] + ob_frame.u_axis[1] * dx,
                base_pt[2] + ob_frame.u_axis[2] * dx,
            ];
            let prev_lps = (i > 0).then(|| {
                let pdx = -10.0 + (i - 1) as f64 * 0.7;
                [
                    base_pt[0] + ob_frame.u_axis[0] * pdx,
                    base_pt[1] + ob_frame.u_axis[1] * pdx,
                    base_pt[2] + ob_frame.u_axis[2] * pdx,
                ]
            });
            let t0 = Instant::now();
            session.dispatch(EditCommand::ObliqueBrush {
                roi_id: RoiId(1),
                frame: ob_frame,
                center_lps: pt,
                prev_lps,
                radius_mm: 9.0,
                erase: false,
                slice_lock: false,
            })?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let stats = session
            .rois
            .get(RoiId(1))
            .map(|r| (r.perf_stats(), r.is_mesh_fresh()))
            .ok_or_else(|| MedError::InvalidRoi("ROI 1 missing".into()))?;
        benchmarks.push(summarize_samples(
            "oblique_sdf_brush_drag",
            times,
            8.0,
            16.0,
            timing_enforced,
        ));
        let ok = stats.0.sdf_edits == 30 && stats.0.mesh_rebuilds == 0 && !stats.1;
        invariants.push(PerfInvariant {
            name: "drag_skips_3d_mesh_rebuild".to_string(),
            passed: ok,
            detail: format!(
                "sdf_edits={}, mesh_rebuilds={} (expected 0), mesh_fresh={}",
                stats.0.sdf_edits, stats.0.mesh_rebuilds, stats.1
            ),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ob_frame = pelvis_oblique_frame(&session);
        let z30 = session.volume.geometry.ijk_to_lps([0.0, 0.0, 30.0])[2];
        let x64 = session.volume.geometry.ijk_to_lps([64.0, 0.0, 0.0])[0];
        let y62 = session.volume.geometry.ijk_to_lps([0.0, 62.0, 0.0])[1];

        let mut times = Vec::with_capacity(30);
        for step in 0..30 {
            let delta = (step as f64 - 15.0) * 0.6;
            let cmd = match step % 4 {
                0 => EditCommand::ObliqueBrush {
                    roi_id: RoiId(1),
                    frame: ob_frame,
                    center_lps: [delta, -4.0, -10.0],
                    prev_lps: None,
                    radius_mm: 9.0,
                    erase: false,
                    slice_lock: false,
                },
                1 => EditCommand::Brush2D {
                    roi_id: RoiId(1),
                    plane: SlicePlane::Axial,
                    slice_index: 30,
                    center_lps: [delta, -4.0, z30],
                    prev_lps: None,
                    radius_mm: 9.0,
                    erase: false,
                    slice_lock: false,
                },
                2 => EditCommand::Brush2D {
                    roi_id: RoiId(1),
                    plane: SlicePlane::Sagittal,
                    slice_index: 64,
                    center_lps: [x64, delta, -12.0],
                    prev_lps: None,
                    radius_mm: 9.0,
                    erase: false,
                    slice_lock: false,
                },
                _ => EditCommand::Brush2D {
                    roi_id: RoiId(1),
                    plane: SlicePlane::Coronal,
                    slice_index: 62,
                    center_lps: [delta, y62, -12.0],
                    prev_lps: None,
                    radius_mm: 9.0,
                    erase: false,
                    slice_lock: false,
                },
            };
            let t0 = Instant::now();
            session.dispatch(cmd)?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "mixed_plane_sdf_drag",
            times,
            8.0,
            16.0,
            timing_enforced,
        ));
        let stats = session
            .rois
            .get(RoiId(1))
            .map(|r| r.perf_stats())
            .unwrap_or_default();
        let ok = stats.sdf_edits == 30 && stats.mesh_rebuilds == 0 && stats.sdf_active_bricks > 0;
        invariants.push(PerfInvariant {
            name: "mixed_plane_direct_sdf_edits".to_string(),
            passed: ok,
            detail: format!(
                "sdf_edits={}, mesh_rebuilds={}, active_bricks={}",
                stats.sdf_edits, stats.mesh_rebuilds, stats.sdf_active_bricks
            ),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let mut nudge_times = Vec::with_capacity(30);
        for i in 0..30 {
            let x = -12.0 + i as f64 * 0.6;
            let t0 = Instant::now();
            session.dispatch(EditCommand::Nudge3D {
                roi_id: RoiId(1),
                prev_lps: [x - 0.8, -4.0, -14.0],
                center_lps: [x + 0.8, -4.0, -14.0],
                radius_mm: 10.0,
                erase_override: None,
            })?;
            nudge_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "nudge_3d_sdf_drag",
            nudge_times,
            8.0,
            18.0,
            timing_enforced,
        ));

        let mut sculpt_times = Vec::with_capacity(30);
        for i in 0..30 {
            let y = -10.0 + i as f64 * 0.5;
            let t0 = Instant::now();
            session.dispatch(EditCommand::Sculpt3D {
                roi_id: RoiId(1),
                center_lps: [8.0, y, -14.0],
                radius_mm: 11.0,
                displacement_mm: 1.5,
            })?;
            sculpt_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "sculpt_3d_sdf_drag",
            sculpt_times,
            8.0,
            18.0,
            timing_enforced,
        ));

        let mut deform_times = Vec::with_capacity(30);
        for i in 0..30 {
            let x = 18.0 + i as f64 * 0.2;
            let t0 = Instant::now();
            session.dispatch(EditCommand::Deform3D {
                roi_id: RoiId(1),
                center_lps: [x, -4.0, -14.0],
                radius_mm: 10.0,
                delta_lps: [0.4, 0.2, 0.0],
            })?;
            deform_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "deform_3d_sdf_drag",
            deform_times,
            8.0,
            18.0,
            timing_enforced,
        ));
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let z30 = session.volume.geometry.ijk_to_lps([0.0, 0.0, 30.0])[2];
        let pre_vol = session
            .rois
            .get(RoiId(1))
            .map(|r| r.metrics().volume_cc)
            .unwrap_or(0.0);
        let mut finish_times = Vec::with_capacity(10);
        for i in 0..10 {
            session.dispatch(EditCommand::Brush2D {
                roi_id: RoiId(1),
                plane: SlicePlane::Axial,
                slice_index: 30,
                center_lps: [-6.0 + i as f64 * 1.2, -4.0, z30],
                prev_lps: None,
                radius_mm: 8.0,
                erase: false,
                slice_lock: false,
            })?;
            let t0 = Instant::now();
            session.dispatch(EditCommand::FinishStroke { roi_id: RoiId(1) })?;
            finish_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let post_metrics = session
            .rois
            .get(RoiId(1))
            .map(|r| r.metrics())
            .ok_or_else(|| MedError::InvalidRoi("ROI 1 missing".into()))?;
        let undo_depth = session.undo_stack.len();
        benchmarks.push(summarize_samples(
            "finish_stroke_prune_coarsen",
            finish_times,
            15.0,
            35.0,
            timing_enforced,
        ));
        let ok = post_metrics.volume_cc > pre_vol * 0.90
            && (post_metrics.narrow_band_bricks + post_metrics.solid_inside_bricks) > 0
            && undo_depth == 10;
        invariants.push(PerfInvariant {
            name: "finish_stroke_compacts_without_undo_bloat".to_string(),
            passed: ok,
            detail: format!(
                "pre={pre_vol:.2}cc, post={:.2}cc, bricks={}, undo_depth={undo_depth}",
                post_metrics.volume_cc,
                post_metrics.narrow_band_bricks + post_metrics.solid_inside_bricks,
            ),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ob_frame = pelvis_oblique_frame(&session);
        let cor_frame =
            PlaneFrame::from_orthogonal(&session.volume.geometry, SlicePlane::Coronal, 62);
        let sag_frame =
            PlaneFrame::from_orthogonal(&session.volume.geometry, SlicePlane::Sagittal, 64);

        let mut slice_times = Vec::with_capacity(10);
        for _ in 0..10 {
            let t0 = Instant::now();
            for roi in &session.rois.rois {
                let _ = roi.slice_on_plane_frame(&ob_frame, 0.0);
                let _ = roi.slice_on_plane_frame(&cor_frame, 0.0);
                let _ = roi.slice_on_plane_frame(&sag_frame, 0.0);
            }
            slice_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "direct_sdf_slice_all_rois_3_planes",
            slice_times,
            6.0,
            14.0,
            timing_enforced,
        ));

        let mut mesh_times = Vec::with_capacity(5);
        for step in 0..5 {
            session.dispatch(EditCommand::Sculpt3D {
                roi_id: RoiId(1),
                center_lps: [step as f64 * 1.5, -4.0, -14.0],
                radius_mm: 10.0,
                displacement_mm: 0.8,
            })?;
            let roi = session.rois.get_mut_or_err(RoiId(1))?;
            let t0 = Instant::now();
            let _ = roi.ensure_mesh();
            mesh_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let roi1 = session
            .rois
            .get(RoiId(1))
            .ok_or_else(|| MedError::InvalidRoi("ROI 1 missing".into()))?;
        let stats = roi1.perf_stats();
        let fresh = roi1.is_mesh_fresh();
        benchmarks.push(summarize_samples(
            "lazy_dual_contouring_rebuild",
            mesh_times,
            25.0,
            55.0,
            timing_enforced,
        ));
        invariants.push(PerfInvariant {
            name: "lazy_mesh_builds_on_demand".to_string(),
            passed: fresh && stats.mesh_rebuilds == 5,
            detail: format!("mesh_fresh={fresh}, mesh_rebuilds={}", stats.mesh_rebuilds),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let mut times = Vec::with_capacity(5);
        for _ in 0..5 {
            let work_id = session
                .dispatch(EditCommand::CreateRoi {
                    name: "Perf_PTV".to_string(),
                    color: [100, 220, 140, 255],
                    rt_type: RtRoiType::Ptv,
                    kind: RoiKind::Sdf,
                })?
                .last_created_roi_id
                .ok_or_else(|| MedError::InvalidRoi("missing created ROI".into()))?;
            let t0 = Instant::now();
            session.dispatch(EditCommand::BooleanRoi {
                target_id: work_id,
                other_id: RoiId(1),
                op: BooleanOp::Union,
            })?;
            session.dispatch(EditCommand::MarginRoi {
                roi_id: work_id,
                margin_mm: 2.0,
            })?;
            session.dispatch(EditCommand::CurvatureSmoothRoi {
                roi_id: work_id,
                iterations: 2,
            })?;
            session.dispatch(EditCommand::BooleanRoi {
                target_id: work_id,
                other_id: RoiId(3),
                op: BooleanOp::Subtract,
            })?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
            session.dispatch(EditCommand::DeleteRoi { roi_id: work_id })?;
        }
        benchmarks.push(summarize_samples(
            "sdf_boolean_margin_smooth_cycle",
            times,
            35.0,
            75.0,
            timing_enforced,
        ));
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let mut times = Vec::with_capacity(60);
        for i in 0..60 {
            let t0 = Instant::now();
            session.dispatch(EditCommand::SetCrosshair {
                ijk: [64, 62, 16 + (i % 32)],
            })?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "crosshair_scroll_dispatch",
            times,
            0.5,
            2.0,
            timing_enforced,
        ));
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let mut renderer = ViewportRenderer::new_headless()?;
        session.dispatch(EditCommand::SetMarginPreview { margin_mm: 2.5 })?;
        let _ = renderer.render_to_rgba(
            640,
            640,
            ViewportTarget::Quad,
            &session.volume,
            &mut session.rois,
            &session.view_state,
        )?;
        renderer.reset_cache_stats();

        let mut render_times = Vec::with_capacity(30);
        for i in 0..30 {
            let yaw = 0.40 + (i as f32) * 0.03;
            session.dispatch(EditCommand::SetCamera3D {
                yaw,
                pitch: 0.28,
                distance: 320.0,
            })?;
            let t0 = Instant::now();
            let _ = renderer.render_to_rgba(
                640,
                640,
                ViewportTarget::Quad,
                &session.volume,
                &mut session.rois,
                &session.view_state,
            )?;
            render_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        let stats: RenderCacheStats = renderer.cache_stats();
        let cache_ok =
            stats.mpr_hu_hits >= 27 && stats.mpr_contour_hits >= 50 && stats.mesh_gpu_hits >= 27;
        let adapter_lower = renderer.ctx.adapter_name.to_ascii_lowercase();
        let is_software_gpu = [
            "llvmpipe",
            "lavapipe",
            "swiftshader",
            "software",
            "basic render",
        ]
        .iter()
        .any(|needle| adapter_lower.contains(needle));
        let (gpu_med_budget, gpu_p95_budget) = if is_software_gpu {
            (110.0, 160.0)
        } else {
            (16.0, 32.0)
        };
        benchmarks.push(summarize_samples(
            "quad_render_camera_orbit_cached",
            render_times,
            gpu_med_budget,
            gpu_p95_budget,
            timing_enforced,
        ));
        invariants.push(PerfInvariant {
            name: "mpr_slice_cache_hit_ratio".to_string(),
            passed: cache_ok,
            detail: format!(
                "hu_hits={} (>=27), contour_hits={} (>=50), mesh_gpu_hits={} (>=27)",
                stats.mpr_hu_hits, stats.mpr_contour_hits, stats.mesh_gpu_hits
            ),
        });
    }

    let all_passed = benchmarks.iter().all(|b| b.passed) && invariants.iter().all(|inv| inv.passed);
    let report = PerfReport {
        profile,
        timing_enforced,
        all_passed,
        benchmarks,
        invariants,
    };

    let json = serde_json::to_string_pretty(&report)
        .map_err(|e| MedError::Io(format!("failed serializing perf_report.json: {e}")))?;
    std::fs::write(out_dir.join("perf_report.json"), json)
        .map_err(|e| MedError::Io(format!("failed writing perf_report.json: {e}")))?;

    let html = build_perf_html(&report);
    std::fs::write(out_dir.join("perf_report.html"), html)
        .map_err(|e| MedError::Io(format!("failed writing perf_report.html: {e}")))?;

    Ok(report)
}

fn build_perf_html(report: &PerfReport) -> String {
    let mut rows = String::new();
    for b in &report.benchmarks {
        let badge = if b.passed { "PASS" } else { "FAIL" };
        let color = if b.passed { "#22c55e" } else { "#ef4444" };
        rows.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{:.3}</td><td>{:.3}</td><td>{:.3}</td><td>{:.1}</td><td>{:.1}</td><td style='color:{};font-weight:700'>{}</td></tr>\n",
            b.name, b.samples, b.median_ms, b.p95_ms, b.max_ms, b.budget_median_ms, b.budget_p95_ms, color, badge
        ));
    }
    let mut inv_rows = String::new();
    for inv in &report.invariants {
        let badge = if inv.passed { "PASS" } else { "FAIL" };
        let color = if inv.passed { "#22c55e" } else { "#ef4444" };
        inv_rows.push_str(&format!(
            "<tr><td>{}</td><td style='color:{};font-weight:700'>{}</td><td>{}</td></tr>\n",
            inv.name, color, badge, inv.detail
        ));
    }
    format!(
        "<!doctype html><html><head><meta charset='utf-8'><title>Performance Report</title>\
<style>body{{font-family:system-ui,sans-serif;background:#0b0f14;color:#e2e8f0;margin:24px}}\
table{{border-collapse:collapse;width:100%;margin-top:16px}}\
th,td{{border:1px solid #334155;padding:8px 10px;text-align:left}}\
th{{background:#1e293b}}</style></head><body>\
<h1>SDF Segmentation Performance Report ({})</h1>\
<p>Timing Enforced: <b>{}</b> | Overall Status: <b>{}</b></p>\
<h2>Latency Benchmarks (ms)</h2>\
<table><tr><th>Scenario</th><th>N</th><th>Median</th><th>P95</th><th>Max</th><th>Budget Med</th><th>Budget P95</th><th>Status</th></tr>{}</table>\
<h2>Algorithmic Invariants</h2>\
<table><tr><th>Invariant</th><th>Status</th><th>Detail</th></tr>{}</table>\
</body></html>",
        report.profile,
        report.timing_enforced,
        if report.all_passed {
            "ALL PASSED"
        } else {
            "FAILED"
        },
        rows,
        inv_rows
    )
}
