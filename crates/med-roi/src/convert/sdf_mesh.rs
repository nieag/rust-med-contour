use glam::DVec3;
use med_core::{Result, VolumeGeometry};

use crate::contour::ContourSet;
use crate::convert::sparse_sdf::{
    compute_slice_sdf_2d_raw, project_to_trilinear_zero, rounded_cap_sdf,
};
use crate::mesh::TriangleMesh;

const INF_DIST_SQ: f32 = 1.0e20;
const BLOCK_SIZE: usize = 8;

const CUBE_EDGES: [(usize, usize); 12] = [
    (0, 1),
    (2, 3),
    (4, 5),
    (6, 7),
    (0, 2),
    (1, 3),
    (4, 6),
    (5, 7),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];

/// Extracts a watertight triangle mesh from a continuous 3D scalar field (`sdf < 0` inside)
/// at the `0.0` isosurface using 3D Surface Nets.
pub fn surface_nets_sdf(sdf: &[f32], geom: &VolumeGeometry) -> Result<TriangleMesh> {
    let [nx, ny, nz] = geom.dims;
    if nx < 2 || ny < 2 || nz < 2 || sdf.len() != nx * ny * nz {
        return Ok(TriangleMesh::default());
    }
    let cx_dim = nx - 1;
    let cy_dim = ny - 1;
    let cz_dim = nz - 1;
    let block_dims = [
        cx_dim.div_ceil(BLOCK_SIZE),
        cy_dim.div_ceil(BLOCK_SIZE),
        cz_dim.div_ceil(BLOCK_SIZE),
    ];
    let mut active_blocks = vec![0u8; block_dims[0] * block_dims[1] * block_dims[2]];
    recompute_active_blocks(
        sdf,
        geom.dims,
        block_dims,
        &mut active_blocks,
        [0, block_dims[0] - 1],
        [0, block_dims[1] - 1],
        [0, block_dims[2] - 1],
    );
    let mut cell_vertex_scratch = vec![u32::MAX; cx_dim * cy_dim * cz_dim];
    Ok(surface_nets_from_blocks(
        sdf,
        geom,
        block_dims,
        &active_blocks,
        &mut cell_vertex_scratch,
    ))
}

fn recompute_active_blocks(
    sdf: &[f32],
    dims: [usize; 3],
    block_dims: [usize; 3],
    active_blocks: &mut [u8],
    bx_range: [usize; 2],
    by_range: [usize; 2],
    bz_range: [usize; 2],
) {
    let [nx, ny, nz] = dims;
    let [bmx, bmy, bmz] = block_dims;
    let cx_dim = nx.saturating_sub(1);
    let cy_dim = ny.saturating_sub(1);
    let cz_dim = nz.saturating_sub(1);
    let xy = nx * ny;
    let bxy = bmx * bmy;

    for bz in bz_range[0]..=bz_range[1].min(bmz.saturating_sub(1)) {
        let vz0 = bz * BLOCK_SIZE;
        let vz1 = ((bz + 1) * BLOCK_SIZE).min(cz_dim);
        for by in by_range[0]..=by_range[1].min(bmy.saturating_sub(1)) {
            let vy0 = by * BLOCK_SIZE;
            let vy1 = ((by + 1) * BLOCK_SIZE).min(cy_dim);
            for bx in bx_range[0]..=bx_range[1].min(bmx.saturating_sub(1)) {
                let vx0 = bx * BLOCK_SIZE;
                let vx1 = ((bx + 1) * BLOCK_SIZE).min(cx_dim);
                let mut has_neg = false;
                let mut has_pos = false;
                'scan: for kz in vz0..=vz1 {
                    let z_base = kz * xy;
                    for jy in vy0..=vy1 {
                        let row_base = z_base + jy * nx;
                        for ix in vx0..=vx1 {
                            if sdf[row_base + ix] < 0.0 {
                                has_neg = true;
                            } else {
                                has_pos = true;
                            }
                            if has_neg && has_pos {
                                break 'scan;
                            }
                        }
                    }
                }
                active_blocks[bx + by * bmx + bz * bxy] = u8::from(has_neg && has_pos);
            }
        }
    }
}

fn surface_nets_from_blocks(
    sdf: &[f32],
    geom: &VolumeGeometry,
    block_dims: [usize; 3],
    active_blocks: &[u8],
    cell_vertex_scratch: &mut [u32],
) -> TriangleMesh {
    let [nx, ny, nz] = geom.dims;
    if nx < 2 || ny < 2 || nz < 2 || sdf.len() != nx * ny * nz {
        return TriangleMesh::default();
    }
    let cx_dim = nx - 1;
    let cy_dim = ny - 1;
    let cz_dim = nz - 1;
    let xy = nx * ny;
    let cxy = cx_dim * cy_dim;
    let [bmx, bmy, bmz] = block_dims;
    let bxy = bmx * bmy;

    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut active_cells: Vec<(usize, usize, usize, usize)> = Vec::new();

    for bz in 0..bmz {
        let cz0 = bz * BLOCK_SIZE;
        let cz1 = ((bz + 1) * BLOCK_SIZE).min(cz_dim);
        for by in 0..bmy {
            let cy0 = by * BLOCK_SIZE;
            let cy1 = ((by + 1) * BLOCK_SIZE).min(cy_dim);
            for bx in 0..bmx {
                if active_blocks[bx + by * bmx + bz * bxy] == 0 {
                    continue;
                }
                let cx0 = bx * BLOCK_SIZE;
                let cx1 = ((bx + 1) * BLOCK_SIZE).min(cx_dim);

                for cz in cz0..cz1 {
                    let z0_base = cz * xy;
                    let z1_base = z0_base + xy;
                    let cz_cbase = cz * cxy;
                    for cy in cy0..cy1 {
                        let y00 = z0_base + cy * nx;
                        let y10 = y00 + nx;
                        let y01 = z1_base + cy * nx;
                        let y11 = y01 + nx;
                        let c_row = cz_cbase + cy * cx_dim;
                        for cx in cx0..cx1 {
                            let vals = [
                                sdf[y00 + cx],
                                sdf[y00 + cx + 1],
                                sdf[y10 + cx],
                                sdf[y10 + cx + 1],
                                sdf[y01 + cx],
                                sdf[y01 + cx + 1],
                                sdf[y11 + cx],
                                sdf[y11 + cx + 1],
                            ];
                            let mut mask_bits = 0u8;
                            for (c, &v) in vals.iter().enumerate() {
                                if v < 0.0 {
                                    mask_bits |= 1 << c;
                                }
                            }
                            if mask_bits == 0 || mask_bits == 255 {
                                continue;
                            }

                            let mut sum = [0.0_f64; 3];
                            let mut crossings = 0usize;
                            for &(a, b) in &CUBE_EDGES {
                                let ia = vals[a] < 0.0;
                                let ib = vals[b] < 0.0;
                                if ia != ib {
                                    let va = vals[a];
                                    let vb = vals[b];
                                    let denom = va - vb;
                                    let t = if denom.abs() > 1e-12 {
                                        (va / denom).clamp(0.0, 1.0) as f64
                                    } else {
                                        0.5
                                    };
                                    let ax = (a & 1) as f64;
                                    let ay = ((a >> 1) & 1) as f64;
                                    let az = ((a >> 2) & 1) as f64;
                                    let bx = (b & 1) as f64;
                                    let by = ((b >> 1) & 1) as f64;
                                    let bz = ((b >> 2) & 1) as f64;
                                    sum[0] += ax + t * (bx - ax);
                                    sum[1] += ay + t * (by - ay);
                                    sum[2] += az + t * (bz - az);
                                    crossings += 1;
                                }
                            }
                            if crossings == 0 {
                                continue;
                            }
                            let inv = 1.0 / crossings as f64;
                            let mut u = sum[0] * inv;
                            let mut v = sum[1] * inv;
                            let mut w = sum[2] * inv;
                            let _ = project_to_trilinear_zero(&vals, &mut u, &mut v, &mut w);
                            let ijk = [cx as f64 + u, cy as f64 + v, cz as f64 + w];
                            let lps = geom.ijk_to_lps(ijk);
                            let v_id = positions.len() as u32;
                            positions.push([lps[0] as f32, lps[1] as f32, lps[2] as f32]);
                            let cidx = c_row + cx;
                            cell_vertex_scratch[cidx] = v_id;
                            active_cells.push((cx, cy, cz, cidx));
                        }
                    }
                }
            }
        }
    }

    if active_cells.is_empty() {
        return TriangleMesh::default();
    }

    let mut indices: Vec<u32> = Vec::with_capacity(active_cells.len() * 6);
    let emit_quad = |indices: &mut Vec<u32>, a: u32, b: u32, c: u32, d: u32, flip: bool| {
        if a == u32::MAX || b == u32::MAX || c == u32::MAX || d == u32::MAX {
            return;
        }
        if !flip {
            indices.extend_from_slice(&[a, b, c, a, c, d]);
        } else {
            indices.extend_from_slice(&[a, c, b, a, d, c]);
        }
    };

    for &(cx, cy, cz, cidx) in &active_cells {
        let base = cx + cy * nx + cz * xy;
        let s0 = sdf[base] < 0.0;
        let v_c = cell_vertex_scratch[cidx];

        if cy >= 1 && cz >= 1 {
            let s1 = sdf[base + 1] < 0.0;
            if s0 != s1 {
                let a = cell_vertex_scratch[cidx - cx_dim - cxy];
                let b = cell_vertex_scratch[cidx - cxy];
                let d = cell_vertex_scratch[cidx - cx_dim];
                emit_quad(&mut indices, a, b, v_c, d, !s0);
            }
        }
        if cx >= 1 && cz >= 1 {
            let s1 = sdf[base + nx] < 0.0;
            if s0 != s1 {
                let a = cell_vertex_scratch[cidx - 1 - cxy];
                let b = cell_vertex_scratch[cidx - 1];
                let d = cell_vertex_scratch[cidx - cxy];
                emit_quad(&mut indices, a, b, v_c, d, !s0);
            }
        }
        if cx >= 1 && cy >= 1 {
            let s1 = sdf[base + xy] < 0.0;
            if s0 != s1 {
                let a = cell_vertex_scratch[cidx - 1 - cx_dim];
                let b = cell_vertex_scratch[cidx - cx_dim];
                let d = cell_vertex_scratch[cidx - 1];
                emit_quad(&mut indices, a, b, v_c, d, !s0);
            }
        }
    }

    for &(_, _, _, cidx) in &active_cells {
        cell_vertex_scratch[cidx] = u32::MAX;
    }

    TriangleMesh::new(positions, indices)
}

/// Exact linear-time O(N) anisotropic 3D squared Euclidean distance transform.
///
/// Seeds must be initialized to `0.0` and non-seeds to a large sentinel `>= 1.0e19`.
pub fn edt_3d_squared(field: &mut [f32], dims: [usize; 3], spacing_mm: [f64; 3]) {
    let [nx, ny, nz] = dims;
    if nx == 0 || ny == 0 || nz == 0 || field.len() != nx * ny * nz {
        return;
    }

    let max_dim = nx.max(ny).max(nz);
    let mut line_in = vec![0.0_f32; max_dim];
    let mut line_out = vec![0.0_f32; max_dim];
    let mut v = vec![0usize; max_dim];
    let mut z = vec![0.0_f32; max_dim + 1];

    let sx = spacing_mm[0] as f32;
    let sy = spacing_mm[1] as f32;
    let sz = spacing_mm[2] as f32;

    for kz in 0..nz {
        for jy in 0..ny {
            let base = jy * nx + kz * nx * ny;
            line_in[..nx].copy_from_slice(&field[base..(base + nx)]);
            edt_1d(&line_in[..nx], &mut line_out[..nx], sx, &mut v, &mut z);
            field[base..(base + nx)].copy_from_slice(&line_out[..nx]);
        }
    }

    for kz in 0..nz {
        for ix in 0..nx {
            let slice_base = ix + kz * nx * ny;
            for jy in 0..ny {
                line_in[jy] = field[slice_base + jy * nx];
            }
            edt_1d(&line_in[..ny], &mut line_out[..ny], sy, &mut v, &mut z);
            for jy in 0..ny {
                field[slice_base + jy * nx] = line_out[jy];
            }
        }
    }

    let xy = nx * ny;
    for jy in 0..ny {
        for ix in 0..nx {
            let col_base = ix + jy * nx;
            for kz in 0..nz {
                line_in[kz] = field[col_base + kz * xy];
            }
            edt_1d(&line_in[..nz], &mut line_out[..nz], sz, &mut v, &mut z);
            for kz in 0..nz {
                field[col_base + kz * xy] = line_out[kz];
            }
        }
    }
}

fn edt_1d(input: &[f32], output: &mut [f32], spacing: f32, v: &mut [usize], z: &mut [f32]) {
    let n = input.len();
    if n == 0 {
        return;
    }
    let s2 = spacing * spacing;
    let mut k = 0usize;
    let mut seeded = false;

    for (q, &fq) in input.iter().enumerate() {
        if fq >= INF_DIST_SQ * 0.5 {
            continue;
        }
        if !seeded {
            v[0] = q;
            z[0] = f32::NEG_INFINITY;
            z[1] = f32::INFINITY;
            seeded = true;
            continue;
        }
        loop {
            let r = v[k];
            let fr = input[r];
            let qf = q as f32;
            let rf = r as f32;
            let num = (fq - fr) / s2 + qf * qf - rf * rf;
            let denom = 2.0 * (qf - rf);
            let s = num / denom;
            if s <= z[k] {
                if k == 0 {
                    v[0] = q;
                    z[0] = f32::NEG_INFINITY;
                    z[1] = f32::INFINITY;
                    break;
                }
                k -= 1;
            } else {
                k += 1;
                v[k] = q;
                z[k] = s;
                z[k + 1] = f32::INFINITY;
                break;
            }
        }
    }

    if !seeded {
        output.fill(INF_DIST_SQ);
        return;
    }

    let mut cur = 0usize;
    for (q, out) in output.iter_mut().enumerate() {
        let qf = q as f32;
        while z[cur + 1] < qf {
            cur += 1;
        }
        let r = v[cur];
        let d = qf - r as f32;
        *out = input[r] + s2 * d * d;
    }
}

/// Applies one separable 3-tap binomial smoothing pass (`[0.25, 0.5, 0.25]`) to interior samples.
pub fn smooth_sdf_3d(sdf: &mut [f32], dims: [usize; 3]) {
    let [nx, ny, nz] = dims;
    if nx < 3 || ny < 3 || nz < 3 || sdf.len() != nx * ny * nz {
        return;
    }
    let mut tmp = sdf.to_vec();

    for kz in 1..(nz - 1) {
        for jy in 1..(ny - 1) {
            let base = jy * nx + kz * nx * ny;
            for ix in 1..(nx - 1) {
                tmp[base + ix] =
                    0.25 * sdf[base + ix - 1] + 0.5 * sdf[base + ix] + 0.25 * sdf[base + ix + 1];
            }
        }
    }
    sdf.copy_from_slice(&tmp);

    for kz in 1..(nz - 1) {
        for jy in 1..(ny - 1) {
            let base = jy * nx + kz * nx * ny;
            for ix in 1..(nx - 1) {
                tmp[base + ix] =
                    0.25 * sdf[base + ix - nx] + 0.5 * sdf[base + ix] + 0.25 * sdf[base + ix + nx];
            }
        }
    }
    sdf.copy_from_slice(&tmp);

    let xy = nx * ny;
    for kz in 1..(nz - 1) {
        for jy in 1..(ny - 1) {
            let base = jy * nx + kz * xy;
            for ix in 1..(nx - 1) {
                tmp[base + ix] =
                    0.25 * sdf[base + ix - xy] + 0.5 * sdf[base + ix] + 0.25 * sdf[base + ix + xy];
            }
        }
    }
    sdf.copy_from_slice(&tmp);
}

/// Converts planar `ContourSet` (axial or arbitrary oblique basis) directly to a smooth
/// `TriangleMesh` on an ROI-local isotropic SDF grid, independent of CT voxel spacing.
pub fn contour_to_mesh_sdf(contours: &ContourSet, geom: &VolumeGeometry) -> Result<TriangleMesh> {
    let basis = contours.effective_basis(geom);
    let sz = basis.slice_step_mm;

    type SlicePolyEntry = (i32, f64, Vec<Vec<[f64; 2]>>);
    let mut slice_entries: Vec<SlicePolyEntry> = Vec::new();
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;

    for (&slice_k, polys) in &contours.slices {
        let mut slice_polys_uv: Vec<Vec<[f64; 2]>> = Vec::new();
        for poly in polys {
            if poly.points_lps.len() < 3 {
                continue;
            }
            let pts_uv: Vec<[f64; 2]> = poly
                .points_lps
                .iter()
                .map(|&lps| {
                    let [u, v] = basis.lps_to_uv(lps);
                    u_min = u_min.min(u);
                    u_max = u_max.max(u);
                    v_min = v_min.min(v);
                    v_max = v_max.max(v);
                    [u, v]
                })
                .collect();
            slice_polys_uv.push(pts_uv);
        }
        if !slice_polys_uv.is_empty() {
            slice_entries.push((slice_k, slice_k as f64 * sz, slice_polys_uv));
        }
    }

    if slice_entries.is_empty() {
        return Ok(TriangleMesh::default());
    }

    let first_w = slice_entries[0].1;
    let last_w = slice_entries[slice_entries.len() - 1].1;
    let ext_u = (u_max - u_min) + 4.0;
    let ext_v = (v_max - v_min) + 4.0;
    let ext_w = (last_w - first_w) + 2.0 * sz;
    let max_ext = ext_u.max(ext_v).max(ext_w).max(1.0);
    let min_xy = geom.spacing_mm[0].min(geom.spacing_mm[1]).min(sz);
    let desired_h = (min_xy * 0.5).clamp(0.5, 0.85);
    let h = desired_h.max(max_ext / 160.0);

    let pad_xy = (2.0 * h).max(2.0);
    let pad_z = sz.max(2.0 * h);
    let u0 = u_min - pad_xy;
    let v0 = v_min - pad_xy;
    let w0 = first_w - pad_z;

    let lx = ((((u_max + pad_xy) - u0) / h).ceil() as usize + 1).max(3);
    let ly = ((((v_max + pad_xy) - v0) / h).ceil() as usize + 1).max(3);
    let lz = ((((last_w + pad_z) - w0) / h).ceil() as usize + 1).max(3);

    let local_origin = (DVec3::from(basis.origin_lps)
        + DVec3::from(basis.u_axis) * u0
        + DVec3::from(basis.v_axis) * v0
        + DVec3::from(basis.normal) * w0)
        .to_array();
    let local_geom = VolumeGeometry::with_direction(
        [lx, ly, lz],
        local_origin,
        [h, h, h],
        [basis.u_axis, basis.v_axis, basis.normal],
    )?;

    let mut slice_sdfs: Vec<Vec<f32>> = Vec::with_capacity(slice_entries.len());
    for (_, _, polys_uv) in &slice_entries {
        slice_sdfs.push(compute_slice_sdf_2d_raw(polys_uv, u0, v0, h, lx, ly));
    }

    let xy_count = lx * ly;
    let half_dz = (0.5 * sz) as f32;
    let mut local_sdf = vec![0.0_f32; xy_count * lz];

    for iz in 0..lz {
        let w = w0 + iz as f64 * h;
        let out_slice = &mut local_sdf[(iz * xy_count)..((iz + 1) * xy_count)];

        if w <= first_w {
            let dz_dist = (first_w - w) as f32;
            let src = &slice_sdfs[0];
            for idx in 0..xy_count {
                out_slice[idx] = rounded_cap_sdf(src[idx], dz_dist, half_dz);
            }
        } else if w >= last_w {
            let dz_dist = (w - last_w) as f32;
            let src = &slice_sdfs[slice_sdfs.len() - 1];
            for idx in 0..xy_count {
                out_slice[idx] = rounded_cap_sdf(src[idx], dz_dist, half_dz);
            }
        } else {
            let mut b = 1usize;
            while b + 1 < slice_entries.len() && slice_entries[b].1 < w {
                b += 1;
            }
            let a = b - 1;
            let ka = slice_entries[a].0;
            let kb = slice_entries[b].0;
            let wa = slice_entries[a].1;
            let wb = slice_entries[b].1;
            let sa = &slice_sdfs[a];
            let sb = &slice_sdfs[b];

            if kb == ka + 1 && (wb - wa).abs() > 1e-9 {
                let t = ((w - wa) / (wb - wa)).clamp(0.0, 1.0) as f32;
                let omt = 1.0 - t;
                for idx in 0..xy_count {
                    out_slice[idx] = omt * sa[idx] + t * sb[idx];
                }
            } else {
                let da = (w - wa) as f32;
                let db = (wb - w) as f32;
                for idx in 0..xy_count {
                    let va = rounded_cap_sdf(sa[idx], da, half_dz);
                    let vb = rounded_cap_sdf(sb[idx], db, half_dz);
                    out_slice[idx] = va.min(vb);
                }
            }
        }
    }

    surface_nets_sdf(&local_sdf, &local_geom)
}
