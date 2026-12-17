use std::collections::HashMap;

use med_core::{Result, VolumeGeometry};

use crate::contour::{ContourPolygon, ContourSet};
use crate::convert::mesh_slice::mesh_to_contour;
use crate::convert::voxel_mesh::voxel_to_mesh;
use crate::voxel::VoxelMask;

/// Rasterizes closed planar axial contours into a `VoxelMask` using scanline parity (even-odd) fill.
pub fn contour_to_voxel(contours: &ContourSet, geom: &VolumeGeometry) -> Result<VoxelMask> {
    let mut mask = VoxelMask::new_empty(geom.clone())?;
    let [nx, ny, nz] = geom.dims;

    for (&slice_k, polys) in &contours.slices {
        if slice_k < 0 || (slice_k as usize) >= nz || polys.is_empty() {
            continue;
        }
        let k = slice_k as usize;
        let polys_ij: Vec<Vec<[f64; 2]>> = polys
            .iter()
            .filter(|p| p.points_lps.len() >= 3)
            .map(|p| {
                p.points_lps
                    .iter()
                    .map(|&lps| {
                        let ijk = geom.lps_to_ijk(lps);
                        [ijk[0], ijk[1]]
                    })
                    .collect()
            })
            .collect();

        if polys_ij.is_empty() {
            continue;
        }

        let mut min_j = ny as f64;
        let mut max_j = 0.0_f64;
        for poly in &polys_ij {
            for pt in poly {
                min_j = min_j.min(pt[1]);
                max_j = max_j.max(pt[1]);
            }
        }
        let j_start = (min_j.floor() as isize).max(0) as usize;
        let j_end = (max_j.ceil() as isize).min(ny as isize - 1).max(0) as usize;

        let mut intersections = Vec::new();
        for j in j_start..=j_end {
            let y = j as f64 + 1e-4;
            intersections.clear();
            for poly in &polys_ij {
                let n = poly.len();
                for idx in 0..n {
                    let a = poly[idx];
                    let b = poly[(idx + 1) % n];
                    if (a[1] <= y && b[1] > y) || (b[1] <= y && a[1] > y) {
                        let t = (y - a[1]) / (b[1] - a[1]);
                        intersections.push(a[0] + t * (b[0] - a[0]));
                    }
                }
            }
            intersections.sort_by(f64::total_cmp);
            for span in intersections.chunks_exact(2) {
                let x0 = span[0].ceil().max(0.0) as isize;
                let x1 = span[1].floor().min((nx - 1) as f64) as isize;
                if x0 <= x1 {
                    for i in x0..=x1 {
                        mask.set(i as usize, j, k, true);
                    }
                }
            }
        }
    }

    Ok(mask)
}

/// Extracts axial closed planar contours from a `VoxelMask` on `geom`.
pub fn voxel_to_contour(mask: &VoxelMask, geom: &VolumeGeometry) -> Result<ContourSet> {
    if mask.geometry != *geom {
        let mesh = voxel_to_mesh(mask)?;
        return mesh_to_contour(&mesh, geom);
    }
    let [nx, ny, nz] = mask.dims();
    let pw = nx + 2;
    let ph = ny + 2;
    let mut field = vec![0.0_f64; pw * ph];
    let mut contours = ContourSet::new();

    for k in 0..nz {
        let mut any = false;
        field.fill(0.0);
        for j in 0..ny {
            for i in 0..nx {
                if mask.get(i, j, k) {
                    field[(j + 1) * pw + (i + 1)] = 1.0;
                    any = true;
                }
            }
        }
        if !any {
            continue;
        }
        let loops = extract_loops_2d(&field, pw, ph, 0.5);
        for pts in loops {
            let pruned = prune_collinear(&pts, 0.02);
            if pruned.len() >= 3 {
                let lps_pts = pruned
                    .into_iter()
                    .map(|[px, py]| geom.ijk_to_lps([px - 1.0, py - 1.0, k as f64]))
                    .collect();
                contours.add_polygon(k as i32, ContourPolygon::new(lps_pts));
            }
        }
    }

    Ok(contours)
}

/// Extracts closed 2D iso-contours from a row-major `w x h` scalar field at `iso`.
pub fn extract_loops_2d(field: &[f64], w: usize, h: usize, iso: f64) -> Vec<Vec<[f64; 2]>> {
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
        for x in 0..(w - 1) {
            let f00 = field[y * w + x];
            let f10 = field[y * w + x + 1];
            let f11 = field[(y + 1) * w + x + 1];
            let f01 = field[(y + 1) * w + x];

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

    let mut head: HashMap<(i64, i64), usize> = HashMap::with_capacity(segments.len());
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

fn prune_collinear(pts: &[[f64; 2]], tol: f64) -> Vec<[f64; 2]> {
    if pts.len() <= 4 {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity(pts.len());
    let n = pts.len();
    for i in 0..n {
        let prev = pts[(i + n - 1) % n];
        let cur = pts[i];
        let next = pts[(i + 1) % n];
        let dx = next[0] - prev[0];
        let dy = next[1] - prev[1];
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-9 {
            continue;
        }
        let dist = ((cur[0] - prev[0]) * dy - (cur[1] - prev[1]) * dx).abs() / len;
        if dist > tol || out.is_empty() {
            out.push(cur);
        }
    }
    if out.len() >= 3 { out } else { pts.to_vec() }
}
