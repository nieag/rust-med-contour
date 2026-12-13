use std::cmp::Ordering;

use glam::{DVec3, Vec3};
use med_core::{PlaneFrame, Result, VolumeGeometry};

use crate::contour::ContourSet;
use crate::convert::mesh_slice::mesh_to_voxel;
use crate::mesh::TriangleMesh;

const INF_DIST_SQ: f32 = 1.0e20;
const BLOCK_SIZE: usize = 8;

/// 2D footprint of an oblique or orthogonal planar edit slab.
#[derive(Debug, Clone, Copy)]
pub enum SlabShape2D<'a> {
    Capsule {
        a_uv: [f64; 2],
        b_uv: [f64; 2],
        radius_mm: f64,
    },
    Polygon(&'a [[f64; 2]]),
}

/// Inputs for extruding a 2D capsule or polygon on `frame` into a 3D slab and booleaning it with a mesh.
#[derive(Debug, Clone, Copy)]
pub struct ObliqueSlabCsgInput<'a> {
    pub frame: &'a PlaneFrame,
    pub shape: SlabShape2D<'a>,
    pub half_thickness_mm: f64,
    pub erase: bool,
}

/// Persistent ROI-local SDF grid with 8x8x8 active-block tracking for fast incremental Surface Nets.
#[derive(Debug, Clone)]
pub struct SdfGridCache {
    pub geom: VolumeGeometry,
    pub sdf: Vec<f32>,
    pub band_limit: f32,
    block_dims: [usize; 3],
    active_blocks: Vec<u8>,
    cell_vertex_scratch: Vec<u32>,
    untouched_positions: Vec<[f32; 3]>,
    untouched_indices: Vec<u32>,
    untouched_bbox: Option<([f64; 3], [f64; 3])>,
}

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
                            project_to_trilinear_zero(&vals, &mut u, &mut v, &mut w);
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

#[inline]
fn project_to_trilinear_zero(vals: &[f32; 8], u: &mut f64, v: &mut f64, w: &mut f64) {
    let c000 = vals[0] as f64;
    let c100 = vals[1] as f64;
    let c010 = vals[2] as f64;
    let c110 = vals[3] as f64;
    let c001 = vals[4] as f64;
    let c101 = vals[5] as f64;
    let c011 = vals[6] as f64;
    let c111 = vals[7] as f64;

    for _ in 0..2 {
        let om_u = 1.0 - *u;
        let om_v = 1.0 - *v;
        let om_w = 1.0 - *w;

        let c00 = c000 + (c100 - c000) * *u;
        let c10 = c010 + (c110 - c010) * *u;
        let c01 = c001 + (c101 - c001) * *u;
        let c11 = c011 + (c111 - c011) * *u;

        let c0 = c00 + (c10 - c00) * *v;
        let c1 = c01 + (c11 - c01) * *v;
        let f = c0 + (c1 - c0) * *w;

        let gx = ((c100 - c000) * om_v + (c110 - c010) * *v) * om_w
            + ((c101 - c001) * om_v + (c111 - c011) * *v) * *w;
        let gy = (c10 - c00) * om_w + (c11 - c01) * *w;
        let gz = c1 - c0;

        let g2 = gx * gx + gy * gy + gz * gz;
        if g2 < 1e-10 {
            let _ = om_u;
            break;
        }
        let g_len = g2.sqrt();
        let shift = (-f / g_len).clamp(-0.35, 0.35);
        *u = (*u + shift * (gx / g_len)).clamp(0.01, 0.99);
        *v = (*v + shift * (gy / g_len)).clamp(0.01, 0.99);
        *w = (*w + shift * (gz / g_len)).clamp(0.01, 0.99);
    }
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

#[derive(Clone, Copy)]
struct Seg2D {
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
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
    let h = desired_h.max(max_ext / 96.0);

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
        slice_sdfs.push(compute_slice_sdf_2d(polys_uv, u0, v0, h, lx, ly));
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

#[inline]
fn rounded_cap_sdf(s2: f32, d_z: f32, half_dz: f32) -> f32 {
    if s2 < -half_dz && d_z < half_dz {
        (d_z - half_dz).max(s2)
    } else {
        let a = (s2 + half_dz).max(0.0);
        (a * a + d_z * d_z).sqrt() - half_dz
    }
}

fn compute_slice_sdf_2d(
    polys: &[Vec<[f64; 2]>],
    u0: f64,
    v0: f64,
    h: f64,
    lx: usize,
    ly: usize,
) -> Vec<f32> {
    let mut segs: Vec<Seg2D> = Vec::new();
    for poly in polys {
        let n = poly.len();
        for idx in 0..n {
            let a = poly[idx];
            let b = poly[(idx + 1) % n];
            segs.push(Seg2D {
                ax: a[0],
                ay: a[1],
                bx: b[0],
                by: b[1],
                min_x: a[0].min(b[0]),
                max_x: a[0].max(b[0]),
                min_y: a[1].min(b[1]),
                max_y: a[1].max(b[1]),
            });
        }
    }

    let mut out = vec![0.0_f32; lx * ly];
    let mut crossings = Vec::new();
    for iy in 0..ly {
        let py = v0 + iy as f64 * h;
        let scan_y = py + 1e-6;
        crossings.clear();
        for seg in &segs {
            if (seg.ay <= scan_y && seg.by > scan_y) || (seg.by <= scan_y && seg.ay > scan_y) {
                let t = (scan_y - seg.ay) / (seg.by - seg.ay);
                crossings.push(seg.ax + t * (seg.bx - seg.ax));
            }
        }
        crossings.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));

        let row_base = iy * lx;
        let mut cross_cursor = 0usize;
        let mut inside = false;
        for ix in 0..lx {
            let px = u0 + ix as f64 * h;
            while cross_cursor < crossings.len() && crossings[cross_cursor] <= px {
                inside = !inside;
                cross_cursor += 1;
            }
            let dist = min_dist_to_segments_2d(px, py, &segs);
            out[row_base + ix] = if inside { -dist as f32 } else { dist as f32 };
        }
    }
    out
}

fn min_dist_to_segments_2d(px: f64, py: f64, segs: &[Seg2D]) -> f64 {
    let mut best_d2 = f64::INFINITY;
    for seg in segs {
        let dx_box = if px < seg.min_x {
            seg.min_x - px
        } else if px > seg.max_x {
            px - seg.max_x
        } else {
            0.0
        };
        let dy_box = if py < seg.min_y {
            seg.min_y - py
        } else if py > seg.max_y {
            py - seg.max_y
        } else {
            0.0
        };
        if dx_box * dx_box + dy_box * dy_box >= best_d2 {
            continue;
        }
        let abx = seg.bx - seg.ax;
        let aby = seg.by - seg.ay;
        let ab2 = abx * abx + aby * aby;
        let t = if ab2 > 1e-18 {
            (((px - seg.ax) * abx + (py - seg.ay) * aby) / ab2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let cx = seg.ax + t * abx;
        let cy = seg.ay + t * aby;
        let dx = px - cx;
        let dy = py - cy;
        let d2 = dx * dx + dy * dy;
        if d2 < best_d2 {
            best_d2 = d2;
        }
    }
    best_d2.sqrt()
}

/// Applies an oblique 2D brush/polygon slab CSG union or subtraction onto a 3D `TriangleMesh`
/// via component-culled exact narrow-band triangle SDF on a world-LPS snapped isotropic grid.
pub fn apply_oblique_slab_csg(
    mesh: &TriangleMesh,
    input: &ObliqueSlabCsgInput<'_>,
) -> Result<TriangleMesh> {
    let mut scratch = None;
    let (edited, _) = apply_oblique_slab_csg_cached(&mut scratch, mesh, input)?;
    Ok(edited)
}

#[derive(Clone, Copy)]
struct SlabBoundsUv {
    cu_min: f64,
    cu_max: f64,
    cv_min: f64,
    cv_max: f64,
    half_t: f64,
}

struct UntouchedPart {
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
    bbox: Option<([f64; 3], [f64; 3])>,
}

/// Incremental version of [`apply_oblique_slab_csg`] that reuses and updates `cache` across strokes,
/// returning `(edited_mesh, cache_hit)`.
pub fn apply_oblique_slab_csg_cached(
    cache: &mut Option<SdfGridCache>,
    mesh: &TriangleMesh,
    input: &ObliqueSlabCsgInput<'_>,
) -> Result<(TriangleMesh, bool)> {
    let (cu_min, cu_max, cv_min, cv_max) = match input.shape {
        SlabShape2D::Capsule {
            a_uv,
            b_uv,
            radius_mm,
        } => {
            if radius_mm <= 0.1 {
                return Ok((mesh.clone(), cache.is_some()));
            }
            (
                a_uv[0].min(b_uv[0]) - radius_mm,
                a_uv[0].max(b_uv[0]) + radius_mm,
                a_uv[1].min(b_uv[1]) - radius_mm,
                a_uv[1].max(b_uv[1]) + radius_mm,
            )
        }
        SlabShape2D::Polygon(pts) => {
            if pts.len() < 3 {
                return Ok((mesh.clone(), cache.is_some()));
            }
            let mut u0 = f64::INFINITY;
            let mut u1 = f64::NEG_INFINITY;
            let mut v0 = f64::INFINITY;
            let mut v1 = f64::NEG_INFINITY;
            for &[u, v] in pts {
                u0 = u0.min(u);
                u1 = u1.max(u);
                v0 = v0.min(v);
                v1 = v1.max(v);
            }
            (u0, u1, v0, v1)
        }
    };

    if mesh.is_empty() && input.erase {
        return Ok((TriangleMesh::default(), cache.is_some()));
    }

    let frame = input.frame;
    let half_t = input.half_thickness_mm.max(0.5);
    let bounds = SlabBoundsUv {
        cu_min,
        cu_max,
        cv_min,
        cv_max,
        half_t,
    };
    let cull_pad = half_t + 3.0;
    let (cull_min, cull_max) = slab_lps_aabb(frame, cu_min, cu_max, cv_min, cv_max, cull_pad);

    if let Some(c) = cache.as_ref()
        && let Some((ub_min, ub_max)) = c.untouched_bbox
    {
        let overlaps =
            (0..3).all(|axis| ub_min[axis] <= cull_max[axis] && ub_max[axis] >= cull_min[axis]);
        if overlaps {
            *cache = None;
        }
    }

    if let Some(c) = cache.as_mut() {
        let h = c.geom.spacing_mm[0];
        let slab_pad = half_t + 2.5 * h;
        let (slab_min, slab_max) = slab_lps_aabb(frame, cu_min, cu_max, cv_min, cv_max, slab_pad);
        let fits = c.contains_aabb_with_margin(slab_min, slab_max, h);
        if !fits && !c.expand_to_fit(slab_min, slab_max, (half_t + 5.0 * h).max(6.0))? {
            *cache = None;
        }
    }

    if let Some(c) = cache.as_mut() {
        apply_slab_to_cache(c, input, bounds);
        let edited = extract_mesh_from_cache(c);
        return Ok((edited, true));
    }

    let (active_mesh, out_positions, out_indices) =
        split_components_by_aabb(mesh, cull_min, cull_max);

    if active_mesh.is_empty() && input.erase {
        return Ok((mesh.clone(), false));
    }

    let untouched_bbox = compute_bbox_f64(&out_positions);
    let untouched = UntouchedPart {
        positions: out_positions,
        indices: out_indices,
        bbox: untouched_bbox,
    };
    let mut new_cache = build_sdf_cache_from_mesh(&active_mesh, frame, bounds, untouched)?;
    apply_slab_to_cache(&mut new_cache, input, bounds);
    let edited = extract_mesh_from_cache(&mut new_cache);
    *cache = Some(new_cache);
    Ok((edited, false))
}

fn slab_lps_aabb(
    frame: &PlaneFrame,
    cu_min: f64,
    cu_max: f64,
    cv_min: f64,
    cv_max: f64,
    pad: f64,
) -> ([f64; 3], [f64; 3]) {
    let frame_o = DVec3::from(frame.origin_lps);
    let frame_u = DVec3::from(frame.u_axis);
    let frame_v = DVec3::from(frame.v_axis);
    let frame_n = DVec3::from(frame.normal);
    let mut out_min = [f64::INFINITY; 3];
    let mut out_max = [f64::NEG_INFINITY; 3];
    for &u in &[cu_min - pad, cu_max + pad] {
        for &v in &[cv_min - pad, cv_max + pad] {
            for &w in &[-pad, pad] {
                let pt = (frame_o + frame_u * u + frame_v * v + frame_n * w).to_array();
                for axis in 0..3 {
                    out_min[axis] = out_min[axis].min(pt[axis]);
                    out_max[axis] = out_max[axis].max(pt[axis]);
                }
            }
        }
    }
    (out_min, out_max)
}

fn compute_bbox_f64(positions: &[[f32; 3]]) -> Option<([f64; 3], [f64; 3])> {
    if positions.is_empty() {
        return None;
    }
    let mut bmin = [f64::INFINITY; 3];
    let mut bmax = [f64::NEG_INFINITY; 3];
    for &p in positions {
        for axis in 0..3 {
            let v = p[axis] as f64;
            bmin[axis] = bmin[axis].min(v);
            bmax[axis] = bmax[axis].max(v);
        }
    }
    Some((bmin, bmax))
}

impl SdfGridCache {
    fn contains_aabb_with_margin(&self, bmin: [f64; 3], bmax: [f64; 3], margin: f64) -> bool {
        let h = self.geom.spacing_mm[0];
        let o = self.geom.origin_lps;
        let [lx, ly, lz] = self.geom.dims;
        let gmax = [
            o[0] + (lx.saturating_sub(1)) as f64 * h,
            o[1] + (ly.saturating_sub(1)) as f64 * h,
            o[2] + (lz.saturating_sub(1)) as f64 * h,
        ];
        (0..3).all(|axis| bmin[axis] >= o[axis] + margin && bmax[axis] <= gmax[axis] - margin)
    }

    fn expand_to_fit(&mut self, slab_min: [f64; 3], slab_max: [f64; 3], pad: f64) -> Result<bool> {
        let h = self.geom.spacing_mm[0];
        let old_o = self.geom.origin_lps;
        let [ox, oy, oz] = self.geom.dims;
        let old_max = [
            old_o[0] + (ox.saturating_sub(1)) as f64 * h,
            old_o[1] + (oy.saturating_sub(1)) as f64 * h,
            old_o[2] + (oz.saturating_sub(1)) as f64 * h,
        ];
        let mut new_o = [0.0_f64; 3];
        let mut new_dims = [0usize; 3];
        for axis in 0..3 {
            let lo = old_o[axis].min(slab_min[axis] - pad);
            let hi = old_max[axis].max(slab_max[axis] + pad);
            new_o[axis] = (lo / h).floor() * h;
            let snapped_hi = (hi / h).ceil() * h;
            new_dims[axis] = (((snapped_hi - new_o[axis]) / h).round() as usize + 1).max(3);
            if new_dims[axis] > 128 {
                return Ok(false);
            }
        }
        let [nx, ny, nz] = new_dims;
        let shift_x = ((old_o[0] - new_o[0]) / h).round().max(0.0) as usize;
        let shift_y = ((old_o[1] - new_o[1]) / h).round().max(0.0) as usize;
        let shift_z = ((old_o[2] - new_o[2]) / h).round().max(0.0) as usize;
        if shift_x + ox > nx || shift_y + oy > ny || shift_z + oz > nz {
            return Ok(false);
        }

        let mut new_sdf = vec![self.band_limit; nx * ny * nz];
        let old_xy = ox * oy;
        let new_xy = nx * ny;
        for kz in 0..oz {
            let src_z = kz * old_xy;
            let dst_z = (kz + shift_z) * new_xy;
            for jy in 0..oy {
                let src_start = src_z + jy * ox;
                let dst_start = dst_z + (jy + shift_y) * nx + shift_x;
                new_sdf[dst_start..(dst_start + ox)]
                    .copy_from_slice(&self.sdf[src_start..(src_start + ox)]);
            }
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
            &new_sdf,
            new_dims,
            block_dims,
            &mut active_blocks,
            [0, block_dims[0] - 1],
            [0, block_dims[1] - 1],
            [0, block_dims[2] - 1],
        );
        self.geom = VolumeGeometry::axis_aligned(new_dims, new_o, [h, h, h])?;
        self.sdf = new_sdf;
        self.block_dims = block_dims;
        self.active_blocks = active_blocks;
        self.cell_vertex_scratch
            .resize(cx_dim * cy_dim * cz_dim, u32::MAX);
        self.cell_vertex_scratch.fill(u32::MAX);
        Ok(true)
    }
}

fn extract_mesh_from_cache(cache: &mut SdfGridCache) -> TriangleMesh {
    let edited = surface_nets_from_blocks(
        &cache.sdf,
        &cache.geom,
        cache.block_dims,
        &cache.active_blocks,
        &mut cache.cell_vertex_scratch,
    );
    if cache.untouched_positions.is_empty() || cache.untouched_indices.is_empty() {
        return edited;
    }
    if edited.is_empty() {
        return TriangleMesh::new(
            cache.untouched_positions.clone(),
            cache.untouched_indices.clone(),
        );
    }
    let mut positions =
        Vec::with_capacity(cache.untouched_positions.len() + edited.positions.len());
    positions.extend_from_slice(&cache.untouched_positions);
    positions.extend_from_slice(&edited.positions);
    let base_v = cache.untouched_positions.len() as u32;
    let mut indices = Vec::with_capacity(cache.untouched_indices.len() + edited.indices.len());
    indices.extend_from_slice(&cache.untouched_indices);
    indices.extend(edited.indices.iter().map(|&idx| idx + base_v));
    TriangleMesh::new(positions, indices)
}

fn split_components_by_aabb(
    mesh: &TriangleMesh,
    box_min: [f64; 3],
    box_max: [f64; 3],
) -> (TriangleMesh, Vec<[f32; 3]>, Vec<u32>) {
    let n_verts = mesh.positions.len();
    if n_verts == 0 || mesh.indices.len() < 3 {
        return (TriangleMesh::default(), Vec::new(), Vec::new());
    }

    let mut parent: Vec<usize> = (0..n_verts).collect();
    let find = |parent: &mut Vec<usize>, mut x: usize| -> usize {
        while parent[x] != x {
            let grand = parent[parent[x]];
            parent[x] = grand;
            x = grand;
        }
        x
    };

    for tri in mesh.indices.chunks_exact(3) {
        let a = tri[0] as usize;
        let b = tri[1] as usize;
        let c = tri[2] as usize;
        if a >= n_verts || b >= n_verts || c >= n_verts {
            continue;
        }
        let ra = find(&mut parent, a);
        let rb = find(&mut parent, b);
        if ra != rb {
            parent[rb] = ra;
        }
        let rc = find(&mut parent, c);
        if ra != rc {
            parent[rc] = ra;
        }
    }

    let mut comp_min = vec![[f64::INFINITY; 3]; n_verts];
    let mut comp_max = vec![[f64::NEG_INFINITY; 3]; n_verts];
    for i in 0..n_verts {
        let r = find(&mut parent, i);
        let p = mesh.positions[i];
        for axis in 0..3 {
            comp_min[r][axis] = comp_min[r][axis].min(p[axis] as f64);
            comp_max[r][axis] = comp_max[r][axis].max(p[axis] as f64);
        }
    }

    let mut comp_active = vec![false; n_verts];
    for r in 0..n_verts {
        if parent[r] == r && comp_min[r][0].is_finite() {
            comp_active[r] = (0..3).all(|axis| {
                comp_min[r][axis] <= box_max[axis] && comp_max[r][axis] >= box_min[axis]
            });
        }
    }

    let mut active_remap = vec![u32::MAX; n_verts];
    let mut keep_remap = vec![u32::MAX; n_verts];
    let mut active_pos = Vec::new();
    let mut active_idx = Vec::new();
    let mut keep_pos = Vec::new();
    let mut keep_idx = Vec::new();

    for tri in mesh.indices.chunks_exact(3) {
        let a = tri[0] as usize;
        let b = tri[1] as usize;
        let c = tri[2] as usize;
        if a >= n_verts || b >= n_verts || c >= n_verts {
            continue;
        }
        let r = find(&mut parent, a);
        if comp_active[r] {
            for &v in &[a, b, c] {
                if active_remap[v] == u32::MAX {
                    active_remap[v] = active_pos.len() as u32;
                    active_pos.push(mesh.positions[v]);
                }
                active_idx.push(active_remap[v]);
            }
        } else {
            for &v in &[a, b, c] {
                if keep_remap[v] == u32::MAX {
                    keep_remap[v] = keep_pos.len() as u32;
                    keep_pos.push(mesh.positions[v]);
                }
                keep_idx.push(keep_remap[v]);
            }
        }
    }

    let active_mesh = if active_pos.is_empty() || active_idx.len() < 3 {
        TriangleMesh::default()
    } else {
        TriangleMesh::new(active_pos, active_idx)
    };
    (active_mesh, keep_pos, keep_idx)
}

fn build_sdf_cache_from_mesh(
    mesh: &TriangleMesh,
    frame: &PlaneFrame,
    bounds: SlabBoundsUv,
    untouched: UntouchedPart,
) -> Result<SdfGridCache> {
    let mut min_lps = [f64::INFINITY; 3];
    let mut max_lps = [f64::NEG_INFINITY; 3];
    for &p in &mesh.positions {
        for axis in 0..3 {
            let v = p[axis] as f64;
            min_lps[axis] = min_lps[axis].min(v);
            max_lps[axis] = max_lps[axis].max(v);
        }
    }

    let (slab_min, slab_max) = slab_lps_aabb(
        frame,
        bounds.cu_min,
        bounds.cu_max,
        bounds.cv_min,
        bounds.cv_max,
        bounds.half_t,
    );
    for axis in 0..3 {
        min_lps[axis] = min_lps[axis].min(slab_min[axis]);
        max_lps[axis] = max_lps[axis].max(slab_max[axis]);
    }

    let max_ext = (max_lps[0] - min_lps[0])
        .max(max_lps[1] - min_lps[1])
        .max(max_lps[2] - min_lps[2])
        .max(1.0);
    let raw_h = 0.75_f64.max(max_ext / 96.0);
    let h = snap_grid_step(raw_h);

    let pad = (bounds.half_t + 5.0 * h).max(6.0);
    let mut origin = [0.0_f64; 3];
    let mut dims = [0usize; 3];
    for axis in 0..3 {
        origin[axis] = ((min_lps[axis] - pad) / h).floor() * h;
        let max_g = ((max_lps[axis] + pad) / h).ceil() * h;
        dims[axis] = (((max_g - origin[axis]) / h).round() as usize + 1).max(3);
    }
    let local_geom = VolumeGeometry::axis_aligned(dims, origin, [h, h, h])?;
    let [lx, ly, lz] = dims;
    let total = lx * ly * lz;
    let xy_count = lx * ly;

    let band_limit = (bounds.half_t + 4.0 * h) as f32;
    let init_dist_sq = (2.5 * h as f32).powi(2);

    let mesh_sdf = if mesh.is_empty() {
        vec![band_limit; total]
    } else {
        let mask = mesh_to_voxel(mesh, &local_geom)?;
        let mut dist_sq = vec![init_dist_sq; total];
        let inv_h = 1.0 / h;
        let band_cells = 2_isize;
        let ox32 = origin[0] as f32;
        let oy32 = origin[1] as f32;
        let oz32 = origin[2] as f32;
        let h32 = h as f32;
        let n_verts = mesh.positions.len();

        for tri in mesh.indices.chunks_exact(3) {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
                continue;
            }
            let a = Vec3::from(mesh.positions[i0]);
            let b = Vec3::from(mesh.positions[i1]);
            let c = Vec3::from(mesh.positions[i2]);

            let cross = (b - a).cross(c - a);
            let cross_len = cross.length();
            let has_normal = cross_len > 1e-6;
            let unit_n = if has_normal {
                cross / cross_len
            } else {
                Vec3::ZERO
            };

            let t_min = [
                a.x.min(b.x).min(c.x) as f64,
                a.y.min(b.y).min(c.y) as f64,
                a.z.min(b.z).min(c.z) as f64,
            ];
            let t_max = [
                a.x.max(b.x).max(c.x) as f64,
                a.y.max(b.y).max(c.y) as f64,
                a.z.max(b.z).max(c.z) as f64,
            ];

            let ix_lo =
                (((t_min[0] - origin[0]) * inv_h).floor() as isize - band_cells).max(0) as usize;
            let ix_hi = (((t_max[0] - origin[0]) * inv_h).ceil() as isize + band_cells)
                .min(lx as isize - 1)
                .max(0) as usize;
            let iy_lo =
                (((t_min[1] - origin[1]) * inv_h).floor() as isize - band_cells).max(0) as usize;
            let iy_hi = (((t_max[1] - origin[1]) * inv_h).ceil() as isize + band_cells)
                .min(ly as isize - 1)
                .max(0) as usize;
            let iz_lo =
                (((t_min[2] - origin[2]) * inv_h).floor() as isize - band_cells).max(0) as usize;
            let iz_hi = (((t_max[2] - origin[2]) * inv_h).ceil() as isize + band_cells)
                .min(lz as isize - 1)
                .max(0) as usize;

            for iz in iz_lo..=iz_hi {
                let pz = oz32 + iz as f32 * h32;
                let z_base = iz * xy_count;
                for iy in iy_lo..=iy_hi {
                    let py = oy32 + iy as f32 * h32;
                    let row_base = z_base + iy * lx;
                    for ix in ix_lo..=ix_hi {
                        let idx = row_base + ix;
                        let best = dist_sq[idx];
                        let px = ox32 + ix as f32 * h32;
                        let p = Vec3::new(px, py, pz);
                        if has_normal {
                            let dp = (p - a).dot(unit_n);
                            if dp * dp >= best {
                                continue;
                            }
                        }
                        let d2 = point_to_triangle_dist_sq_f32(p, a, b, c);
                        if d2 < best {
                            dist_sq[idx] = d2;
                        }
                    }
                }
            }
        }

        let mut sdf = vec![0.0_f32; total];
        for (idx, d2) in dist_sq.iter().enumerate() {
            let d = if *d2 < init_dist_sq {
                d2.sqrt()
            } else {
                band_limit
            };
            let k = idx / xy_count;
            let rem = idx - k * xy_count;
            let j = rem / lx;
            let i = rem - j * lx;
            sdf[idx] = if mask.get(i, j, k) { -d } else { d };
        }
        sdf
    };

    let cx_dim = lx - 1;
    let cy_dim = ly - 1;
    let cz_dim = lz - 1;
    let block_dims = [
        cx_dim.div_ceil(BLOCK_SIZE),
        cy_dim.div_ceil(BLOCK_SIZE),
        cz_dim.div_ceil(BLOCK_SIZE),
    ];
    let mut active_blocks = vec![0u8; block_dims[0] * block_dims[1] * block_dims[2]];
    recompute_active_blocks(
        &mesh_sdf,
        dims,
        block_dims,
        &mut active_blocks,
        [0, block_dims[0] - 1],
        [0, block_dims[1] - 1],
        [0, block_dims[2] - 1],
    );
    let cell_vertex_scratch = vec![u32::MAX; cx_dim * cy_dim * cz_dim];

    Ok(SdfGridCache {
        geom: local_geom,
        sdf: mesh_sdf,
        band_limit,
        block_dims,
        active_blocks,
        cell_vertex_scratch,
        untouched_positions: untouched.positions,
        untouched_indices: untouched.indices,
        untouched_bbox: untouched.bbox,
    })
}

fn apply_slab_to_cache(
    cache: &mut SdfGridCache,
    input: &ObliqueSlabCsgInput<'_>,
    bounds: SlabBoundsUv,
) {
    let frame = input.frame;
    let h = cache.geom.spacing_mm[0];
    let origin = cache.geom.origin_lps;
    let [lx, ly, lz] = cache.geom.dims;
    let xy_count = lx * ly;
    let slab_pad = bounds.half_t + 2.5 * h;
    let (slab_min_lps, slab_max_lps) = slab_lps_aabb(
        frame,
        bounds.cu_min,
        bounds.cu_max,
        bounds.cv_min,
        bounds.cv_max,
        slab_pad,
    );

    let inv_h = 1.0 / h;
    let bi_lo = (((slab_min_lps[0] - origin[0]) * inv_h).floor() as isize).max(0) as usize;
    let bi_hi = (((slab_max_lps[0] - origin[0]) * inv_h).ceil() as isize)
        .min(lx as isize - 1)
        .max(0) as usize;
    let bj_lo = (((slab_min_lps[1] - origin[1]) * inv_h).floor() as isize).max(0) as usize;
    let bj_hi = (((slab_max_lps[1] - origin[1]) * inv_h).ceil() as isize)
        .min(ly as isize - 1)
        .max(0) as usize;
    let bk_lo = (((slab_min_lps[2] - origin[2]) * inv_h).floor() as isize).max(0) as usize;
    let bk_hi = (((slab_max_lps[2] - origin[2]) * inv_h).ceil() as isize)
        .min(lz as isize - 1)
        .max(0) as usize;

    let poly_segs = match input.shape {
        SlabShape2D::Polygon(pts) => Some(build_polygon_segs(pts)),
        SlabShape2D::Capsule { .. } => None,
    };
    let half_t32 = bounds.half_t as f32;
    let u_lo = bounds.cu_min - slab_pad;
    let u_hi = bounds.cu_max + slab_pad;
    let v_lo = bounds.cv_min - slab_pad;
    let v_hi = bounds.cv_max + slab_pad;

    let frame_o = DVec3::from(frame.origin_lps);
    let frame_u = DVec3::from(frame.u_axis);
    let frame_v = DVec3::from(frame.v_axis);
    let frame_n = DVec3::from(frame.normal);

    for iz in bk_lo..=bk_hi {
        let pz = origin[2] + iz as f64 * h;
        let z_base = iz * xy_count;
        for iy in bj_lo..=bj_hi {
            let py = origin[1] + iy as f64 * h;
            let row_base = z_base + iy * lx;
            for ix in bi_lo..=bi_hi {
                let px = origin[0] + ix as f64 * h;
                let rel = DVec3::new(px, py, pz) - frame_o;
                let d_z = rel.dot(frame_n).abs();
                if d_z > slab_pad {
                    continue;
                }
                let u = rel.dot(frame_u);
                if u < u_lo || u > u_hi {
                    continue;
                }
                let v = rel.dot(frame_v);
                if v < v_lo || v > v_hi {
                    continue;
                }
                let s2 = match (&input.shape, poly_segs.as_ref()) {
                    (
                        SlabShape2D::Capsule {
                            a_uv,
                            b_uv,
                            radius_mm,
                        },
                        _,
                    ) => (dist_point_to_segment_2d(u, v, *a_uv, *b_uv) - *radius_mm) as f32,
                    (_, Some(segs)) => point_to_polygon_sdf_2d(u, v, segs) as f32,
                    _ => continue,
                };
                let slab = rounded_cap_sdf(s2, d_z as f32, half_t32);
                let idx = row_base + ix;
                cache.sdf[idx] = if input.erase {
                    cache.sdf[idx].max(-slab)
                } else {
                    cache.sdf[idx].min(slab)
                };
            }
        }
    }

    let cx_dim = lx - 1;
    let cy_dim = ly - 1;
    let cz_dim = lz - 1;
    let bx_lo = bi_lo.saturating_sub(1) / BLOCK_SIZE;
    let bx_hi = (bi_hi.min(cx_dim.saturating_sub(1))) / BLOCK_SIZE;
    let by_lo = bj_lo.saturating_sub(1) / BLOCK_SIZE;
    let by_hi = (bj_hi.min(cy_dim.saturating_sub(1))) / BLOCK_SIZE;
    let bz_lo = bk_lo.saturating_sub(1) / BLOCK_SIZE;
    let bz_hi = (bk_hi.min(cz_dim.saturating_sub(1))) / BLOCK_SIZE;

    recompute_active_blocks(
        &cache.sdf,
        cache.geom.dims,
        cache.block_dims,
        &mut cache.active_blocks,
        [bx_lo, bx_hi],
        [by_lo, by_hi],
        [bz_lo, bz_hi],
    );
}

#[inline]
fn dist_point_to_segment_2d(px: f64, py: f64, a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let ab2 = abx * abx + aby * aby;
    let t = if ab2 > 1e-18 {
        (((px - a[0]) * abx + (py - a[1]) * aby) / ab2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = px - (a[0] + t * abx);
    let dy = py - (a[1] + t * aby);
    (dx * dx + dy * dy).sqrt()
}

fn snap_grid_step(raw_h: f64) -> f64 {
    if raw_h <= 0.75 {
        0.75
    } else if raw_h <= 1.0 {
        1.0
    } else if raw_h <= 1.25 {
        1.25
    } else if raw_h <= 1.5 {
        1.5
    } else if raw_h <= 2.0 {
        2.0
    } else {
        (raw_h * 2.0).ceil() * 0.5
    }
}

fn build_polygon_segs(poly: &[[f64; 2]]) -> Vec<Seg2D> {
    let n = poly.len();
    let mut segs = Vec::with_capacity(n);
    for idx in 0..n {
        let a = poly[idx];
        let b = poly[(idx + 1) % n];
        segs.push(Seg2D {
            ax: a[0],
            ay: a[1],
            bx: b[0],
            by: b[1],
            min_x: a[0].min(b[0]),
            max_x: a[0].max(b[0]),
            min_y: a[1].min(b[1]),
            max_y: a[1].max(b[1]),
        });
    }
    segs
}

fn point_to_polygon_sdf_2d(px: f64, py: f64, segs: &[Seg2D]) -> f64 {
    let scan_y = py + 1e-6;
    let mut inside = false;
    for seg in segs {
        if (seg.ay <= scan_y && seg.by > scan_y) || (seg.by <= scan_y && seg.ay > scan_y) {
            let t = (scan_y - seg.ay) / (seg.by - seg.ay);
            let x_cross = seg.ax + t * (seg.bx - seg.ax);
            if x_cross <= px {
                inside = !inside;
            }
        }
    }
    let dist = min_dist_to_segments_2d(px, py, segs);
    if inside { -dist } else { dist }
}

#[inline]
fn point_to_triangle_dist_sq_f32(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> f32 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return ap.length_squared();
    }

    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return bp.length_squared();
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return (a + ab * v - p).length_squared();
    }

    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return cp.length_squared();
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return (a + ac * w - p).length_squared();
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (b + (c - b) * w - p).length_squared();
    }

    let sum = va + vb + vc;
    if sum.abs() < 1e-12 {
        return ap
            .length_squared()
            .min(bp.length_squared())
            .min(cp.length_squared());
    }
    let denom = 1.0 / sum;
    let v = vb * denom;
    let w = vc * denom;
    (a + ab * v + ac * w - p).length_squared()
}
