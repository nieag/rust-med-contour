use std::cmp::Ordering;

/// Resolved 2D planar spline edit operation to apply to an ROI on the active slice/plane.
#[derive(Debug, Clone)]
pub struct SplineEditOp {
    pub polygon_uv: Vec<[f64; 2]>,
    pub erase: bool,
}

#[inline]
fn dist_2d(a: [f64; 2], b: [f64; 2]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

fn eval_centripetal_catmull_rom(
    p0: [f64; 2],
    p1: [f64; 2],
    p2: [f64; 2],
    p3: [f64; 2],
    u01: f64,
) -> [f64; 2] {
    let dt = |a: [f64; 2], b: [f64; 2]| -> f64 { dist_2d(a, b).sqrt().max(1e-4) };
    let t0 = 0.0;
    let t1 = t0 + dt(p0, p1);
    let t2 = t1 + dt(p1, p2);
    let t3 = t2 + dt(p2, p3);
    let t = t1 + u01.clamp(0.0, 1.0) * (t2 - t1);

    let lerp_pt = |a: [f64; 2], b: [f64; 2], ta: f64, tb: f64| -> [f64; 2] {
        let denom = tb - ta;
        if denom.abs() < 1e-9 {
            return a;
        }
        let wa = (tb - t) / denom;
        let wb = (t - ta) / denom;
        [a[0] * wa + b[0] * wb, a[1] * wa + b[1] * wb]
    };

    let a1 = lerp_pt(p0, p1, t0, t1);
    let a2 = lerp_pt(p1, p2, t1, t2);
    let a3 = lerp_pt(p2, p3, t2, t3);
    let b1 = lerp_pt(a1, a2, t0, t2);
    let b2 = lerp_pt(a2, a3, t1, t3);
    lerp_pt(b1, b2, t1, t2)
}

/// Samples an open centripetal (`alpha = 0.5`) Catmull-Rom spline passing smoothly through `points`.
pub fn sample_open_catmull_rom_2d(points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    if points.is_empty() {
        return Vec::new();
    }
    if points.len() == 1 {
        return vec![points[0]];
    }
    if points.len() == 2 {
        let steps = ((dist_2d(points[0], points[1]) / 0.8).ceil() as usize).clamp(4, 24);
        let mut out = Vec::with_capacity(steps + 1);
        for s in 0..=steps {
            let t = s as f64 / steps as f64;
            out.push([
                points[0][0] + (points[1][0] - points[0][0]) * t,
                points[0][1] + (points[1][1] - points[0][1]) * t,
            ]);
        }
        return out;
    }

    let n = points.len();
    let phantom_start = [
        2.0 * points[0][0] - points[1][0],
        2.0 * points[0][1] - points[1][1],
    ];
    let phantom_end = [
        2.0 * points[n - 1][0] - points[n - 2][0],
        2.0 * points[n - 1][1] - points[n - 2][1],
    ];
    let mut out = Vec::with_capacity(n * 8);
    for i in 0..(n - 1) {
        let p0 = if i == 0 { phantom_start } else { points[i - 1] };
        let p1 = points[i];
        let p2 = points[i + 1];
        let p3 = if i + 2 >= n {
            phantom_end
        } else {
            points[i + 2]
        };
        let steps = ((dist_2d(p1, p2) / 0.8).ceil() as usize).clamp(4, 24);
        let end_step = if i + 2 == n { steps } else { steps - 1 };
        for s in 0..=end_step {
            let u = s as f64 / steps as f64;
            out.push(eval_centripetal_catmull_rom(p0, p1, p2, p3, u));
        }
    }
    out
}

/// Samples a closed centripetal (`alpha = 0.5`) Catmull-Rom spline loop through `points`.
pub fn sample_closed_catmull_rom_2d(points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let n = points.len();
    if n < 3 {
        return points.to_vec();
    }
    let mut out = Vec::with_capacity(n * 8);
    for i in 0..n {
        let p0 = points[(i + n - 1) % n];
        let p1 = points[i];
        let p2 = points[(i + 1) % n];
        let p3 = points[(i + 2) % n];
        let steps = ((dist_2d(p1, p2) / 0.8).ceil() as usize).clamp(4, 24);
        for s in 0..steps {
            let u = s as f64 / steps as f64;
            out.push(eval_centripetal_catmull_rom(p0, p1, p2, p3, u));
        }
    }
    out
}

fn polygon_area_2d(poly: &[[f64; 2]]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut area2 = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        area2 += a[0] * b[1] - b[0] * a[1];
    }
    (0.5 * area2).abs()
}

fn point_in_polygon_2d(p: [f64; 2], poly: &[[f64; 2]]) -> bool {
    if poly.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let xi = poly[i][0];
        let yi = poly[i][1];
        let xj = poly[j][0];
        let yj = poly[j][1];
        let straddles = (yi > p[1]) != (yj > p[1]);
        if straddles {
            let x_int = (xj - xi) * (p[1] - yi) / (yj - yi) + xi;
            if p[0] < x_int {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn point_in_loops_2d(p: [f64; 2], loops: &[Vec<[f64; 2]>]) -> bool {
    let mut inside = false;
    for poly in loops {
        if point_in_polygon_2d(p, poly) {
            inside = !inside;
        }
    }
    inside
}

#[derive(Clone, Copy)]
struct SegCrossing {
    loop_idx: usize,
    s_param: f64,
    edge_idx: usize,
    u_edge: f64,
    pt: [f64; 2],
}

fn segment_intersect_2d(
    a: [f64; 2],
    b: [f64; 2],
    c: [f64; 2],
    d: [f64; 2],
) -> Option<(f64, f64, [f64; 2])> {
    let r = [b[0] - a[0], b[1] - a[1]];
    let s = [d[0] - c[0], d[1] - c[1]];
    let denom = r[0] * s[1] - r[1] * s[0];
    if denom.abs() < 1e-10 {
        return None;
    }
    let qmp = [c[0] - a[0], c[1] - a[1]];
    let t = (qmp[0] * s[1] - qmp[1] * s[0]) / denom;
    let u = (qmp[0] * r[1] - qmp[1] * r[0]) / denom;
    if (-1e-6..=1.0 + 1e-6).contains(&t) && (-1e-6..=1.0 + 1e-6).contains(&u) {
        let tc = t.clamp(0.0, 1.0);
        let uc = u.clamp(0.0, 1.0);
        let pt = [a[0] + r[0] * tc, a[1] + r[1] * tc];
        return Some((tc, uc, pt));
    }
    None
}

fn extract_spline_subcurve(
    open: &[[f64; 2]],
    s_start: f64,
    s_end: f64,
    p_start: [f64; 2],
    p_end: [f64; 2],
) -> Vec<[f64; 2]> {
    let mut pts = Vec::new();
    pts.push(p_start);
    let idx_a = (s_start.floor() as isize + 1).max(0) as usize;
    let idx_b = (s_end.ceil() as isize - 1).max(-1);
    if idx_b >= idx_a as isize {
        let end_u = (idx_b as usize).min(open.len().saturating_sub(1));
        for &p in &open[idx_a..=end_u] {
            if pts.last().is_none_or(|&prev| dist_2d(prev, p) > 1e-4) {
                pts.push(p);
            }
        }
    }
    if pts.last().is_none_or(|&prev| dist_2d(prev, p_end) > 1e-4) {
        pts.push(p_end);
    }
    pts
}

fn extract_loop_arc_forward(
    loop_pts: &[[f64; 2]],
    start_edge: usize,
    start_pt: [f64; 2],
    end_edge: usize,
    end_pt: [f64; 2],
) -> Vec<[f64; 2]> {
    let n = loop_pts.len();
    let mut out = Vec::new();
    let mut cur = (start_edge + 1) % n;
    let target = (end_edge + 1) % n;
    if start_edge == end_edge {
        let d_s = dist_2d(loop_pts[start_edge], start_pt);
        let d_e = dist_2d(loop_pts[start_edge], end_pt);
        if d_e >= d_s {
            return out;
        }
    }
    let mut guard = 0usize;
    while cur != target && guard < n {
        if dist_2d(loop_pts[cur], start_pt) > 1e-4 && dist_2d(loop_pts[cur], end_pt) > 1e-4 {
            out.push(loop_pts[cur]);
        }
        cur = (cur + 1) % n;
        guard += 1;
    }
    out
}

fn extract_loop_arc_backward(
    loop_pts: &[[f64; 2]],
    start_edge: usize,
    start_pt: [f64; 2],
    end_edge: usize,
    end_pt: [f64; 2],
) -> Vec<[f64; 2]> {
    let n = loop_pts.len();
    let mut out = Vec::new();
    let mut cur = start_edge;
    let stop = end_edge;
    if start_edge == end_edge {
        let d_s = dist_2d(loop_pts[start_edge], start_pt);
        let d_e = dist_2d(loop_pts[start_edge], end_pt);
        if d_e <= d_s {
            return out;
        }
    }
    let mut guard = 0usize;
    while cur != stop && guard < n {
        if dist_2d(loop_pts[cur], start_pt) > 1e-4 && dist_2d(loop_pts[cur], end_pt) > 1e-4 {
            out.push(loop_pts[cur]);
        }
        cur = (cur + n - 1) % n;
        guard += 1;
    }
    if start_edge == end_edge {
        out.push(loop_pts[start_edge]);
    } else if dist_2d(loop_pts[stop], end_pt) > 1e-4 && dist_2d(loop_pts[stop], start_pt) > 1e-4 {
        out.push(loop_pts[stop]);
    }
    out
}

fn offset_arc_vertices(
    arc: &[[f64; 2]],
    reference_loop: &[[f64; 2]],
    outward: bool,
    dist_mm: f64,
) -> Vec<[f64; 2]> {
    if arc.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(arc.len());
    for (idx, &p) in arc.iter().enumerate() {
        let prev = if idx == 0 { p } else { arc[idx - 1] };
        let next = if idx + 1 >= arc.len() {
            p
        } else {
            arc[idx + 1]
        };
        let tangent = [next[0] - prev[0], next[1] - prev[1]];
        let len = (tangent[0] * tangent[0] + tangent[1] * tangent[1]).sqrt();
        let n_cand = if len > 1e-6 {
            [-tangent[1] / len, tangent[0] / len]
        } else {
            [1.0, 0.0]
        };
        let test_plus = [p[0] + n_cand[0] * 0.2, p[1] + n_cand[1] * 0.2];
        let plus_inside = point_in_polygon_2d(test_plus, reference_loop);
        let sign = if (outward && !plus_inside) || (!outward && plus_inside) {
            1.0
        } else {
            -1.0
        };
        out.push([
            p[0] + n_cand[0] * sign * dist_mm,
            p[1] + n_cand[1] * sign * dist_mm,
        ]);
    }
    out
}

fn build_arc_clip_polygon(
    s_mid: &[[f64; 2]],
    loop_pts: &[[f64; 2]],
    first: &SegCrossing,
    last: &SegCrossing,
    outward_offset: bool,
    offset_mm: f64,
) -> Option<Vec<[f64; 2]>> {
    let arc_fwd =
        extract_loop_arc_forward(loop_pts, last.edge_idx, last.pt, first.edge_idx, first.pt);
    let arc_bwd =
        extract_loop_arc_backward(loop_pts, last.edge_idx, last.pt, first.edge_idx, first.pt);

    let mut poly_a = s_mid.to_vec();
    poly_a.extend_from_slice(&arc_fwd);
    let mut poly_b = s_mid.to_vec();
    poly_b.extend_from_slice(&arc_bwd);

    let area_a = polygon_area_2d(&poly_a);
    let area_b = polygon_area_2d(&poly_b);
    let (chosen_arc, chosen_area) = if area_a <= area_b {
        (arc_fwd, area_a)
    } else {
        (arc_bwd, area_b)
    };
    if chosen_area < 0.05 {
        return None;
    }

    let offset_arc = offset_arc_vertices(&chosen_arc, loop_pts, outward_offset, offset_mm);
    let mut out = Vec::with_capacity(s_mid.len() + offset_arc.len());
    out.extend_from_slice(s_mid);
    out.extend_from_slice(&offset_arc);
    (out.len() >= 3).then_some(out)
}

/// Resolves interactive spline control points against `existing_loops_uv` into a closed planar
/// boolean operation: create/add (`erase = false`) or slice-through/hole removal (`erase = true`).
pub fn resolve_spline_edit_2d(
    existing_loops_uv: &[Vec<[f64; 2]>],
    control_pts_uv: &[[f64; 2]],
) -> Option<SplineEditOp> {
    let mut ctrl: Vec<[f64; 2]> = Vec::with_capacity(control_pts_uv.len());
    for &p in control_pts_uv {
        if ctrl.last().is_none_or(|&prev| dist_2d(prev, p) >= 0.15) {
            ctrl.push(p);
        }
    }
    if ctrl.len() < 2 {
        return None;
    }

    if existing_loops_uv.is_empty() {
        return (ctrl.len() >= 3).then(|| SplineEditOp {
            polygon_uv: sample_closed_catmull_rom_2d(&ctrl),
            erase: false,
        });
    }

    let open = sample_open_catmull_rom_2d(&ctrl);
    let mut by_loop: Vec<Vec<SegCrossing>> = vec![Vec::new(); existing_loops_uv.len()];

    for seg_i in 0..(open.len().saturating_sub(1)) {
        let a = open[seg_i];
        let b = open[seg_i + 1];
        for (l_idx, loop_pts) in existing_loops_uv.iter().enumerate() {
            if loop_pts.len() < 3 {
                continue;
            }
            for e_idx in 0..loop_pts.len() {
                let c = loop_pts[e_idx];
                let d = loop_pts[(e_idx + 1) % loop_pts.len()];
                if let Some((t_seg, u_edge, pt)) = segment_intersect_2d(a, b, c, d) {
                    let s_param = seg_i as f64 + t_seg;
                    if by_loop[l_idx].iter().all(|prev| dist_2d(prev.pt, pt) > 0.1) {
                        by_loop[l_idx].push(SegCrossing {
                            loop_idx: l_idx,
                            s_param,
                            edge_idx: e_idx,
                            u_edge,
                            pt,
                        });
                    }
                }
            }
        }
    }

    let mut best_pair: Option<(usize, SegCrossing, SegCrossing, f64)> = None;
    for (l_idx, mut list) in by_loop.into_iter().enumerate() {
        if list.len() < 2 {
            continue;
        }
        list.sort_by(|x, y| x.s_param.partial_cmp(&y.s_param).unwrap_or(Ordering::Equal));
        let first = list[0];
        let last = list[list.len() - 1];
        let _ = (first.loop_idx, first.u_edge);
        let span = last.s_param - first.s_param;
        if span > 0.05
            && dist_2d(first.pt, last.pt) > 0.25
            && best_pair.as_ref().is_none_or(|b| span > b.3)
        {
            best_pair = Some((l_idx, first, last, span));
        }
    }

    let start_in = point_in_loops_2d(ctrl[0], existing_loops_uv);
    let end_in = point_in_loops_2d(ctrl[ctrl.len() - 1], existing_loops_uv);

    if let Some((l_idx, first, last, _)) = best_pair {
        let loop_pts = &existing_loops_uv[l_idx];
        let s_mid = extract_spline_subcurve(&open, first.s_param, last.s_param, first.pt, last.pt);
        let mid_pt = s_mid[s_mid.len() / 2];

        if !start_in
            && !end_in
            && point_in_polygon_2d(mid_pt, loop_pts)
            && let Some(polygon_uv) =
                build_arc_clip_polygon(&s_mid, loop_pts, &first, &last, true, 2.0)
        {
            return Some(SplineEditOp {
                polygon_uv,
                erase: true,
            });
        } else if start_in
            && end_in
            && !point_in_polygon_2d(mid_pt, loop_pts)
            && let Some(polygon_uv) =
                build_arc_clip_polygon(&s_mid, loop_pts, &first, &last, false, 1.0)
        {
            return Some(SplineEditOp {
                polygon_uv,
                erase: false,
            });
        }
    }

    if ctrl.len() >= 3 {
        let all_in = ctrl
            .iter()
            .all(|&p| point_in_loops_2d(p, existing_loops_uv));
        return Some(SplineEditOp {
            polygon_uv: sample_closed_catmull_rom_2d(&ctrl),
            erase: all_in,
        });
    }

    None
}
