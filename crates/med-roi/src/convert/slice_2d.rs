use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
struct PointKeyHasher(u64);

impl Hasher for PointKeyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<4>();
        for &c in chunks {
            let word = u32::from_ne_bytes(c) as u64;
            self.0 = (self.0 ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        for &b in rem {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.0 = (self.0 ^ (i as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

/// Extracts closed 2D iso-contours from a row-major `w x h` scalar field at `iso`.
pub fn extract_loops_2d(field: &[f64], w: usize, h: usize, iso: f64) -> Vec<Vec<[f64; 2]>> {
    extract_loops_2d_impl(field, None, None, w, h, iso)
}

/// Extracts closed 2D iso-contours only from active quads inside per-row `[col_min, col_max]` bounds.
pub fn extract_loops_2d_masked(
    field: &[f32],
    active: &[bool],
    row_bounds: &[(usize, usize)],
    w: usize,
    h: usize,
    iso: f32,
) -> Vec<Vec<[f64; 2]>> {
    extract_loops_2d_impl(field, Some(active), Some(row_bounds), w, h, iso as f64)
}

fn extract_loops_2d_impl<T: Copy + Into<f64>>(
    field: &[T],
    active: Option<&[bool]>,
    row_bounds: Option<&[(usize, usize)]>,
    w: usize,
    h: usize,
    iso: f64,
) -> Vec<Vec<[f64; 2]>> {
    if w < 2 || h < 2 {
        return Vec::new();
    }
    let mut segments: Vec<([f64; 2], [f64; 2])> = Vec::new();

    let interp = |a: [f64; 2], va: f64, b: [f64; 2], vb: f64| -> [f64; 2] {
        let denom = vb - va;
        let t = if denom.abs() > 1e-12 {
            ((iso - va) / denom).clamp(0.0, 1.0)
        } else {
            0.5
        };
        [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]
    };

    for y in 0..(h - 1) {
        let (x_start, x_end) = if let Some(bounds) = row_bounds {
            let (lo0, hi0) = bounds[y];
            let (lo1, hi1) = bounds[y + 1];
            if lo0 > hi0 || lo1 > hi1 {
                continue;
            }
            let xs = lo0.max(lo1);
            let xe = hi0.min(hi1).min(w - 2);
            if xs > xe {
                continue;
            }
            (xs, xe + 1)
        } else {
            (0, w - 1)
        };
        let r0 = y * w;
        let r1 = (y + 1) * w;
        for x in x_start..x_end {
            if let Some(mask) = active
                && !(mask[r0 + x] && mask[r0 + x + 1] && mask[r1 + x] && mask[r1 + x + 1])
            {
                continue;
            }
            let f00 = field[r0 + x].into();
            let f10 = field[r0 + x + 1].into();
            let f11 = field[r1 + x + 1].into();
            let f01 = field[r1 + x].into();

            let mut idx = 0u8;
            if f00 >= iso {
                idx |= 1;
            }
            if f10 >= iso {
                idx |= 2;
            }
            if f11 >= iso {
                idx |= 4;
            }
            if f01 >= iso {
                idx |= 8;
            }
            if idx == 0 || idx == 15 {
                continue;
            }

            let xf = x as f64;
            let yf = y as f64;
            let e0 = interp([xf, yf], f00, [xf + 1.0, yf], f10);
            let e1 = interp([xf + 1.0, yf], f10, [xf + 1.0, yf + 1.0], f11);
            let e2 = interp([xf, yf + 1.0], f01, [xf + 1.0, yf + 1.0], f11);
            let e3 = interp([xf, yf], f00, [xf, yf + 1.0], f01);

            match idx {
                1 => segments.push((e3, e0)),
                2 => segments.push((e0, e1)),
                3 => segments.push((e3, e1)),
                4 => segments.push((e1, e2)),
                5 => {
                    let center = 0.25 * (f00 + f10 + f11 + f01);
                    if center >= iso {
                        segments.push((e3, e2));
                        segments.push((e1, e0));
                    } else {
                        segments.push((e3, e0));
                        segments.push((e1, e2));
                    }
                }
                6 => segments.push((e0, e2)),
                7 => segments.push((e3, e2)),
                8 => segments.push((e2, e3)),
                9 => segments.push((e2, e0)),
                10 => {
                    let center = 0.25 * (f00 + f10 + f11 + f01);
                    if center >= iso {
                        segments.push((e0, e3));
                        segments.push((e2, e1));
                    } else {
                        segments.push((e0, e1));
                        segments.push((e2, e3));
                    }
                }
                11 => segments.push((e2, e1)),
                12 => segments.push((e1, e3)),
                13 => segments.push((e1, e0)),
                14 => segments.push((e0, e3)),
                _ => {}
            }
        }
    }

    stitch_segments_2d(&segments)
}

/// Stitches unordered directed 2D segments into closed polyline loops.
pub fn stitch_segments_2d(segments: &[([f64; 2], [f64; 2])]) -> Vec<Vec<[f64; 2]>> {
    if segments.is_empty() {
        return Vec::new();
    }
    let quantize = |p: [f64; 2]| -> (i64, i64) {
        (
            (p[0] * 10_000.0).round() as i64,
            (p[1] * 10_000.0).round() as i64,
        )
    };

    let mut head: HashMap<(i64, i64), usize, BuildHasherDefault<PointKeyHasher>> =
        HashMap::with_capacity_and_hasher(segments.len(), Default::default());
    let mut next = vec![usize::MAX; segments.len()];
    for (idx, (a, _)) in segments.iter().enumerate().rev() {
        let key = quantize(*a);
        if let Some(prev_head) = head.insert(key, idx) {
            next[idx] = prev_head;
        }
    }

    let mut used = vec![false; segments.len()];
    let mut loops = Vec::new();

    for start_idx in 0..segments.len() {
        if used[start_idx] {
            continue;
        }
        used[start_idx] = true;
        let start_pt = segments[start_idx].0;
        let start_key = quantize(start_pt);
        let mut pts = vec![start_pt];
        let mut cur_pt = segments[start_idx].1;

        for _ in 0..segments.len() {
            let cur_key = quantize(cur_pt);
            if cur_key == start_key {
                break;
            }
            pts.push(cur_pt);
            let mut next_seg = None;
            let mut cand_opt = head.get(&cur_key).copied();
            while let Some(cand) = cand_opt {
                if !used[cand] {
                    next_seg = Some(cand);
                    break;
                }
                let nx = next[cand];
                cand_opt = if nx == usize::MAX { None } else { Some(nx) };
            }
            let Some(seg_idx) = next_seg else {
                break;
            };
            used[seg_idx] = true;
            cur_pt = segments[seg_idx].1;
        }

        if pts.len() >= 3 {
            loops.push(pts);
        }
    }

    loops
}

/// Simplifies a closed 2D loop using closed-loop Douglas-Peucker while preserving curvature within `tol`.
pub fn prune_collinear(pts: &[[f64; 2]], tol: f64) -> Vec<[f64; 2]> {
    let mut dedup: Vec<[f64; 2]> = Vec::with_capacity(pts.len());
    for &p in pts {
        if let Some(&last) = dedup.last() {
            let dx = p[0] - last[0];
            let dy = p[1] - last[1];
            if dx * dx + dy * dy < 1e-18 {
                continue;
            }
        }
        dedup.push(p);
    }
    if dedup.len() > 2
        && let (Some(&first), Some(&last)) = (dedup.first(), dedup.last())
    {
        let dx = first[0] - last[0];
        let dy = first[1] - last[1];
        if dx * dx + dy * dy < 1e-18 {
            dedup.pop();
        }
    }
    if dedup.len() <= 4 || tol <= 0.0 {
        return dedup;
    }

    let mut split_idx = 1usize;
    let mut max_d2 = -1.0_f64;
    let p0 = dedup[0];
    for (i, &p) in dedup.iter().enumerate().skip(1) {
        let dx = p[0] - p0[0];
        let dy = p[1] - p0[1];
        let d2 = dx * dx + dy * dy;
        if d2 > max_d2 {
            max_d2 = d2;
            split_idx = i;
        }
    }

    let tol_sq = tol * tol;
    let mut out = Vec::with_capacity(dedup.len());
    out.push(dedup[0]);
    simplify_open_chain(&dedup[0..=split_idx], tol_sq, &mut out);
    out.push(dedup[split_idx]);
    let mut chain_b = Vec::with_capacity(dedup.len() - split_idx + 1);
    chain_b.extend_from_slice(&dedup[split_idx..]);
    chain_b.push(dedup[0]);
    simplify_open_chain(&chain_b, tol_sq, &mut out);

    if out.len() >= 3 { out } else { dedup }
}

fn point_to_segment_dist_sq(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let ab2 = abx * abx + aby * aby;
    if ab2 <= 1e-18 {
        let dx = p[0] - a[0];
        let dy = p[1] - a[1];
        return dx * dx + dy * dy;
    }
    let t = (((p[0] - a[0]) * abx + (p[1] - a[1]) * aby) / ab2).clamp(0.0, 1.0);
    let cx = a[0] + t * abx;
    let cy = a[1] + t * aby;
    let dx = p[0] - cx;
    let dy = p[1] - cy;
    dx * dx + dy * dy
}

fn simplify_open_chain(pts: &[[f64; 2]], tol_sq: f64, out: &mut Vec<[f64; 2]>) {
    if pts.len() <= 2 {
        return;
    }
    let first = pts[0];
    let last = pts[pts.len() - 1];
    let mut max_idx = 0usize;
    let mut max_d2 = -1.0_f64;
    for (i, &p) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let d2 = point_to_segment_dist_sq(p, first, last);
        if d2 > max_d2 {
            max_d2 = d2;
            max_idx = i;
        }
    }
    if max_d2 > tol_sq && max_idx > 0 {
        simplify_open_chain(&pts[0..=max_idx], tol_sq, out);
        out.push(pts[max_idx]);
        simplify_open_chain(&pts[max_idx..], tol_sq, out);
    }
}
