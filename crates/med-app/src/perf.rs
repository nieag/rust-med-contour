use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

use med_core::{MedError, PlaneFrame, Result, SlicePlane};
use med_io::PhantomKind;
use med_render::{RenderCacheStats, ViewportRenderer, ViewportTarget};
use med_roi::{
    RepresentationKind, RoiId, RoiMetadata, RtRoiType, TriangleMesh, slice_mesh_on_plane,
    slice_mesh_on_plane_frame,
};
use serde::{Deserialize, Serialize};

use crate::command::EditCommand;
use crate::session::WorkspaceSession;

/// Timed benchmark result for an interactive contouring workload.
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
    let p95_idx = ((n as f64 - 1.0) * 0.95).ceil() as usize;
    let p95_ms = samples_ms[p95_idx.min(n - 1)];
    let max_ms = samples_ms[n - 1];
    let within_budget = median_ms <= budget_median_ms && p95_ms <= budget_p95_ms;
    let passed = !timing_enforced || within_budget;
    let detail = format!(
        "median={median_ms:.2}ms (<= {budget_median_ms:.1}ms), p95={p95_ms:.2}ms (<= {budget_p95_ms:.1}ms), max={max_ms:.2}ms"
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
    vs.oblique_tilt_x_deg = 30.0;
    vs.oblique_tilt_y_deg = -15.0;
    vs.active_oblique_frame(&session.volume.geometry)
}

fn build_perf_box_mesh(bmin: [f32; 3], bmax: [f32; 3], div: [usize; 3]) -> TriangleMesh {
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

/// Runs the deterministic performance benchmark & cache invariant suite and emits
/// `perf_report.json` and `perf_report.html` into `out_dir`.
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
            let prev = (i > 0).then(|| [-12.0 + (i - 1) as f64 * 0.8, 0.0, z30]);
            let t0 = Instant::now();
            session.dispatch(EditCommand::ContourBrush2D {
                roi_id: RoiId(1),
                plane: SlicePlane::Axial,
                slice_index: 30,
                center_lps: [x, 0.0, z30],
                prev_lps: prev,
                radius_mm: 12.0,
                erase: false,
            })?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "axial_contour_brush_drag",
            times,
            2.0,
            5.0,
            timing_enforced,
        ));
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ob_frame = pelvis_oblique_frame(&session);
        let t0 = Instant::now();
        session.dispatch(EditCommand::ObliqueContourBrush {
            roi_id: RoiId(1),
            frame: ob_frame,
            center_lps: [0.0, 0.0, 0.0],
            prev_lps: None,
            radius_mm: 12.0,
            erase: false,
        })?;
        let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;
        benchmarks.push(summarize_samples(
            "oblique_brush_cold_promote",
            vec![cold_ms],
            60.0,
            60.0,
            timing_enforced,
        ));

        let mut warm_times = Vec::with_capacity(30);
        for i in 0..30 {
            let x = -14.0 + i as f64 * 0.9;
            let prev = (i > 0).then(|| [-14.0 + (i - 1) as f64 * 0.9, 0.0, 0.0]);
            let t1 = Instant::now();
            session.dispatch(EditCommand::ObliqueContourBrush {
                roi_id: RoiId(1),
                frame: ob_frame,
                center_lps: [x, 0.0, 0.0],
                prev_lps: prev,
                radius_mm: 12.0,
                erase: false,
            })?;
            warm_times.push(t1.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "oblique_brush_warm_drag",
            warm_times,
            6.0,
            12.0,
            timing_enforced,
        ));
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ob_frame = pelvis_oblique_frame(&session);
        let z30 = session.volume.geometry.ijk_to_lps([0.0, 0.0, 30.0])[2];
        let x64 = session.volume.geometry.ijk_to_lps([64.0, 0.0, 0.0])[0];
        let y62 = session.volume.geometry.ijk_to_lps([0.0, 62.0, 0.0])[1];

        session.dispatch(EditCommand::ObliqueContourBrush {
            roi_id: RoiId(1),
            frame: ob_frame,
            center_lps: [-12.0, 0.0, 0.0],
            prev_lps: None,
            radius_mm: 10.0,
            erase: false,
        })?;

        let mut times = Vec::with_capacity(30);
        for step in 0..30 {
            let delta = (step as f64 - 15.0) * 0.6;
            let cmd = match step % 4 {
                0 => EditCommand::ObliqueContourBrush {
                    roi_id: RoiId(1),
                    frame: ob_frame,
                    center_lps: [delta, 0.0, 0.0],
                    prev_lps: None,
                    radius_mm: 10.0,
                    erase: false,
                },
                1 => EditCommand::ContourBrush2D {
                    roi_id: RoiId(1),
                    plane: SlicePlane::Axial,
                    slice_index: 30,
                    center_lps: [delta, 0.0, z30],
                    prev_lps: None,
                    radius_mm: 10.0,
                    erase: false,
                },
                2 => EditCommand::ContourBrush2D {
                    roi_id: RoiId(1),
                    plane: SlicePlane::Sagittal,
                    slice_index: 64,
                    center_lps: [x64, delta, 0.0],
                    prev_lps: None,
                    radius_mm: 10.0,
                    erase: false,
                },
                _ => EditCommand::ContourBrush2D {
                    roi_id: RoiId(1),
                    plane: SlicePlane::Coronal,
                    slice_index: 62,
                    center_lps: [delta, y62, 0.0],
                    prev_lps: None,
                    radius_mm: 10.0,
                    erase: false,
                },
            };
            let t0 = Instant::now();
            session.dispatch(cmd)?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "mixed_plane_brush_drag",
            times,
            8.0,
            16.0,
            timing_enforced,
        ));
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ob_frame = pelvis_oblique_frame(&session);
        session.dispatch(EditCommand::ObliqueContourBrush {
            roi_id: RoiId(2),
            frame: ob_frame,
            center_lps: [-12.0, -26.0, 16.0],
            prev_lps: None,
            radius_mm: 10.0,
            erase: false,
        })?;
        session.dispatch(EditCommand::ObliqueContourBrush {
            roi_id: RoiId(4),
            frame: ob_frame,
            center_lps: [52.0, 4.0, 0.0],
            prev_lps: None,
            radius_mm: 9.0,
            erase: false,
        })?;

        let mut times = Vec::with_capacity(60);
        for i in 0..30 {
            let x = -12.0 + i as f64 * 0.8;
            let prev = (i > 0).then(|| [-12.0 + (i - 1) as f64 * 0.8, -26.0, 16.0]);
            let t0 = Instant::now();
            session.dispatch(EditCommand::ObliqueContourBrush {
                roi_id: RoiId(2),
                frame: ob_frame,
                center_lps: [x, -26.0, 16.0],
                prev_lps: prev,
                radius_mm: 10.0,
                erase: false,
            })?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        for i in 0..30 {
            let x = 48.0 + i as f64 * 0.4;
            let prev = (i > 0).then(|| [48.0 + (i - 1) as f64 * 0.4, 4.0, 0.0]);
            let t0 = Instant::now();
            session.dispatch(EditCommand::ObliqueContourBrush {
                roi_id: RoiId(4),
                frame: ob_frame,
                center_lps: [x, 4.0, 0.0],
                prev_lps: prev,
                radius_mm: 9.0,
                erase: false,
            })?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "large_organ_oblique_drag",
            times,
            12.0,
            25.0,
            timing_enforced,
        ));
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        session.dispatch(EditCommand::ConvertRoiBackend {
            roi_id: RoiId(1),
            target: RepresentationKind::Mesh,
        })?;
        session.dispatch(EditCommand::DeformMesh {
            roi_id: RoiId(1),
            center_lps: [-6.4, 0.0, -14.0],
            radius_mm: 14.0,
            delta_lps: [0.35, 0.15, 0.0],
        })?;
        let mut times = Vec::with_capacity(30);
        for i in 0..30 {
            let t0 = Instant::now();
            session.dispatch(EditCommand::DeformMesh {
                roi_id: RoiId(1),
                center_lps: [-6.0 + i as f32 * 0.4, 0.0, -14.0],
                radius_mm: 14.0,
                delta_lps: [0.35, 0.15, 0.0],
            })?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "deform_mesh_3d_drag",
            times,
            12.0,
            25.0,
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
        let geom = session.volume.geometry.clone();
        let ob_frame = pelvis_oblique_frame(&session);
        for roi in &mut session.rois.rois {
            let _ = roi.ensure_mesh(&geom)?;
        }
        let mut times = Vec::with_capacity(10);
        for _ in 0..10 {
            let t0 = Instant::now();
            for roi in &mut session.rois.rois {
                let mesh = roi.ensure_mesh(&geom)?;
                let _ = slice_mesh_on_plane_frame(mesh, &ob_frame);
                let _ = slice_mesh_on_plane(mesh, &geom, SlicePlane::Coronal, 62);
                let _ = slice_mesh_on_plane(mesh, &geom, SlicePlane::Sagittal, 64);
            }
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "mesh_slice_all_rois_3_planes",
            times,
            5.0,
            10.0,
            timing_enforced,
        ));
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let ob_frame = pelvis_oblique_frame(&session);
        let z30 = session.volume.geometry.ijk_to_lps([0.0, 0.0, 30.0])[2];
        let x64 = session.volume.geometry.ijk_to_lps([64.0, 0.0, 0.0])[0];
        let y62 = session.volume.geometry.ijk_to_lps([0.0, 62.0, 0.0])[1];

        for step in 0..30 {
            let delta = (step as f64 - 15.0) * 0.5;
            let cmd = if step < 10 {
                EditCommand::ObliqueContourBrush {
                    roi_id: RoiId(1),
                    frame: ob_frame,
                    center_lps: [delta, 0.0, 0.0],
                    prev_lps: None,
                    radius_mm: 10.0,
                    erase: false,
                }
            } else if step < 17 {
                EditCommand::ContourBrush2D {
                    roi_id: RoiId(1),
                    plane: SlicePlane::Axial,
                    slice_index: 30,
                    center_lps: [delta, 0.0, z30],
                    prev_lps: None,
                    radius_mm: 10.0,
                    erase: false,
                }
            } else if step < 24 {
                EditCommand::ContourBrush2D {
                    roi_id: RoiId(1),
                    plane: SlicePlane::Sagittal,
                    slice_index: 64,
                    center_lps: [x64, delta, 0.0],
                    prev_lps: None,
                    radius_mm: 10.0,
                    erase: false,
                }
            } else {
                EditCommand::ContourBrush2D {
                    roi_id: RoiId(1),
                    plane: SlicePlane::Coronal,
                    slice_index: 62,
                    center_lps: [delta, y62, 0.0],
                    prev_lps: None,
                    radius_mm: 10.0,
                    erase: false,
                }
            };
            session.dispatch(cmd)?;
        }
        let stats = session
            .rois
            .get(RoiId(1))
            .map(|r| r.perf_stats())
            .unwrap_or_default();
        let ok = stats.sdf_cache_rebuilds == 1 && stats.sdf_cache_hits == 29;
        invariants.push(PerfInvariant {
            name: "mixed_plane_sdf_cache_rebuilds".to_string(),
            passed: ok,
            detail: format!(
                "rebuilds={} (expected 1), hits={} (expected 29)",
                stats.sdf_cache_rebuilds, stats.sdf_cache_hits
            ),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let geom = session.volume.geometry.clone();
        let ob_frame = pelvis_oblique_frame(&session);
        let right_centroid = |s: &mut WorkspaceSession| -> Result<(usize, [f64; 3])> {
            let roi = s.rois.get_mut_or_err(RoiId(4))?;
            let mesh = roi.ensure_mesh(&geom)?;
            let mut sum = [0.0_f64; 3];
            let mut count = 0usize;
            for p in &mesh.positions {
                if p[0] < -25.0 {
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

        let (cnt_before, c_before) = right_centroid(&mut session)?;
        for i in 0..30 {
            let x = 48.0 + i as f64 * 0.4;
            let prev = (i > 0).then(|| [48.0 + (i - 1) as f64 * 0.4, 4.0, 0.0]);
            session.dispatch(EditCommand::ObliqueContourBrush {
                roi_id: RoiId(4),
                frame: ob_frame,
                center_lps: [x, 4.0, 0.0],
                prev_lps: prev,
                radius_mm: 9.0,
                erase: false,
            })?;
        }
        let (cnt_after, c_after) = right_centroid(&mut session)?;
        let drift_mm = ((c_after[0] - c_before[0]).powi(2)
            + (c_after[1] - c_before[1]).powi(2)
            + (c_after[2] - c_before[2]).powi(2))
        .sqrt();
        let ok = cnt_before > 100 && cnt_before == cnt_after && drift_mm < 1e-4;
        invariants.push(PerfInvariant {
            name: "pelvic_bone_untouched_lobe_drift".to_string(),
            passed: ok,
            detail: format!("drift={drift_mm:.4}mm, verts={cnt_before}->{cnt_after}"),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        session.dispatch(EditCommand::SetObliquePlane {
            enabled: true,
            tilt_x_deg: 30.0,
            tilt_y_deg: 0.0,
            spin_z_deg: 0.0,
            offset_mm: 0.0,
        })?;
        let ob_frame = session
            .view_state
            .active_oblique_frame(&session.volume.geometry);
        let mut renderer = ViewportRenderer::new_headless()?;
        renderer.reset_cache_stats();

        for frame_idx in 0..10 {
            if frame_idx > 0 {
                session.dispatch(EditCommand::ObliqueContourBrush {
                    roi_id: RoiId(1),
                    frame: ob_frame,
                    center_lps: [-6.0 + frame_idx as f64 * 1.2, 0.0, 0.0],
                    prev_lps: None,
                    radius_mm: 9.0,
                    erase: false,
                })?;
            }
            let _ = renderer.render_to_rgba(
                512,
                512,
                ViewportTarget::Quad,
                &session.volume,
                &mut session.rois,
                &session.view_state,
            )?;
        }
        let stats: RenderCacheStats = renderer.cache_stats();
        let ok =
            stats.mpr_hu_hits >= 27 && stats.mpr_contour_hits >= 81 && stats.mesh_gpu_hits >= 27;
        invariants.push(PerfInvariant {
            name: "render_cache_hit_rates".to_string(),
            passed: ok,
            detail: format!(
                "hu_hits={} (>=27), contour_hits={} (>=81), mesh_gpu_hits={} (>=27)",
                stats.mpr_hu_hits, stats.mpr_contour_hits, stats.mesh_gpu_hits
            ),
        });
    }

    {
        let mut session = WorkspaceSession::from_phantom(PhantomKind::Pelvis)?;
        let big_mesh = build_perf_box_mesh([-175.0, -24.0, -24.0], [175.0, 24.0, 24.0], [36, 6, 6]);
        let meta = RoiMetadata::new("Sparse350mm", [56, 189, 248, 255], RtRoiType::External);
        let big_id = session.rois.add_mesh(meta, big_mesh);

        let left_stats = |s: &mut WorkspaceSession| -> Result<(usize, [f64; 3])> {
            let geom = s.volume.geometry.clone();
            let mesh = s.rois.get_mut_or_err(big_id)?.ensure_mesh(&geom)?;
            let mut sum = [0.0_f64; 3];
            let mut count = 0usize;
            for p in &mesh.positions {
                if p[0] < -100.0 {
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
        let ob_frame = PlaneFrame::from_euler_deg(
            &session.volume.geometry,
            [162.0, 0.0, 0.0],
            25.0,
            -10.0,
            0.0,
        );
        session.dispatch(EditCommand::ObliqueContourBrush {
            roi_id: big_id,
            frame: ob_frame,
            center_lps: [162.0, -8.0, 0.0],
            prev_lps: None,
            radius_mm: 9.0,
            erase: false,
        })?;
        let (cnt_before, c_before) = left_stats(&mut session)?;

        let mut times = Vec::with_capacity(20);
        for step in 0..20 {
            let y = -8.0 + step as f64 * 0.8;
            let prev = (step > 0).then(|| [162.0, -8.0 + (step - 1) as f64 * 0.8, 0.0]);
            let t0 = Instant::now();
            session.dispatch(EditCommand::ObliqueContourBrush {
                roi_id: big_id,
                frame: ob_frame,
                center_lps: [162.0, y, 0.0],
                prev_lps: prev,
                radius_mm: 9.0,
                erase: false,
            })?;
            times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "sparse_large_350mm_brush_drag",
            times,
            8.0,
            16.0,
            timing_enforced,
        ));

        let stats = session
            .rois
            .get(big_id)
            .map(|r| r.perf_stats())
            .unwrap_or_default();
        let (cnt_after, c_after) = left_stats(&mut session)?;
        let drift_mm = ((c_after[0] - c_before[0]).powi(2)
            + (c_after[1] - c_before[1]).powi(2)
            + (c_after[2] - c_before[2]).powi(2))
        .sqrt();
        let dense_cube_bricks = 205_379_usize;
        let max_sparse_bricks = dense_cube_bricks * 15 / 100;
        let sparsity_ok = stats.sdf_active_bricks > 50
            && stats.sdf_active_bricks < max_sparse_bricks
            && cnt_before == cnt_after
            && drift_mm < 1e-4;
        invariants.push(PerfInvariant {
            name: "sparse_sdf_brick_sparsity_350mm".to_string(),
            passed: sparsity_ok,
            detail: format!(
                "active_bricks={} (<{}), solid_bricks={}, drift={drift_mm:.4}mm",
                stats.sdf_active_bricks, max_sparse_bricks, stats.sdf_solid_bricks
            ),
        });

        let geom = session.volume.geometry.clone();
        {
            let big_roi = session.rois.get_mut_or_err(big_id)?;
            let _ = big_roi.slice_mesh_on_plane_cached(&geom, SlicePlane::Axial, 30)?;
        }
        let mut bvh_times = Vec::with_capacity(20);
        for _ in 0..20 {
            let t0 = Instant::now();
            let big_roi = session.rois.get_mut_or_err(big_id)?;
            let _ = big_roi.slice_mesh_on_plane_cached(&geom, SlicePlane::Axial, 30)?;
            let _ = big_roi.slice_mesh_on_plane_cached(&geom, SlicePlane::Coronal, 62)?;
            let _ = big_roi.slice_mesh_on_plane_frame_cached(&geom, &ob_frame)?;
            bvh_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        benchmarks.push(summarize_samples(
            "bvh_culled_slice_large_350mm_3_planes",
            bvh_times,
            2.5,
            5.0,
            timing_enforced,
        ));
    }

    let all_passed = benchmarks.iter().all(|b| b.passed) && invariants.iter().all(|i| i.passed);
    let report = PerfReport {
        profile,
        timing_enforced,
        all_passed,
        benchmarks,
        invariants,
    };

    let json = serde_json::to_string_pretty(&report)
        .map_err(|e| MedError::Io(format!("failed serializing perf report: {e}")))?;
    std::fs::write(out_dir.join("perf_report.json"), json)
        .map_err(|e| MedError::Io(format!("failed writing perf_report.json: {e}")))?;

    let html = render_perf_html(&report);
    std::fs::write(out_dir.join("perf_report.html"), html)
        .map_err(|e| MedError::Io(format!("failed writing perf_report.html: {e}")))?;

    Ok(report)
}

fn render_perf_html(report: &PerfReport) -> String {
    let mut out = String::new();
    let status = if report.all_passed { "PASS" } else { "FAIL" };
    let _ = writeln!(
        out,
        "<!doctype html><html><head><meta charset='utf-8'><title>medcontour perf ({status})</title>"
    );
    let _ = writeln!(
        out,
        "<style>body{{font-family:system-ui,sans-serif;background:#0b0f14;color:#e2e8f0;padding:24px}}table{{border-collapse:collapse;width:100%;margin-bottom:24px}}th,td{{border:1px solid #1e293b;padding:8px 12px;text-align:left}}th{{background:#111827}}.ok{{color:#34d399;font-weight:700}}.fail{{color:#f87171;font-weight:700}}</style></head><body>"
    );
    let _ = writeln!(
        out,
        "<h1>medcontour Performance Report - {status} (profile: {}, timing_enforced: {})</h1>",
        report.profile, report.timing_enforced
    );
    let _ = writeln!(
        out,
        "<h2>Latency Benchmarks</h2><table><tr><th>Benchmark</th><th>Samples</th><th>Median (ms)</th><th>P95 (ms)</th><th>Max (ms)</th><th>Budget (med / p95)</th><th>Status</th></tr>"
    );
    for b in &report.benchmarks {
        let cls = if b.passed { "ok" } else { "fail" };
        let st = if b.passed { "PASS" } else { "FAIL" };
        let _ = writeln!(
            out,
            "<tr><td>{}</td><td>{}</td><td>{:.2}</td><td>{:.2}</td><td>{:.2}</td><td>{:.1} / {:.1}</td><td class='{cls}'>{st}</td></tr>",
            b.name, b.samples, b.median_ms, b.p95_ms, b.max_ms, b.budget_median_ms, b.budget_p95_ms
        );
    }
    let _ = writeln!(
        out,
        "</table><h2>Algorithmic Cache & Stability Invariants</h2><table><tr><th>Invariant</th><th>Status</th><th>Detail</th></tr>"
    );
    for inv in &report.invariants {
        let cls = if inv.passed { "ok" } else { "fail" };
        let st = if inv.passed { "PASS" } else { "FAIL" };
        let _ = writeln!(
            out,
            "<tr><td>{}</td><td class='{cls}'>{st}</td><td>{}</td></tr>",
            inv.name, inv.detail
        );
    }
    let _ = writeln!(out, "</table></body></html>");
    out
}
