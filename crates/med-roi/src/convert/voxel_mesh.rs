use med_core::{Result, VolumeGeometry};

use crate::mesh::TriangleMesh;
use crate::voxel::VoxelMask;

/// Extracts a smooth, watertight 3D triangle mesh from a `VoxelMask` using 3D Surface Nets.
pub fn voxel_to_mesh(mask: &VoxelMask, geom: &VolumeGeometry) -> Result<TriangleMesh> {
    let Some((bmin, bmax)) = mask.bounding_box_ijk() else {
        return Ok(TriangleMesh::default());
    };

    let p0 = [
        bmin[0] as isize - 1,
        bmin[1] as isize - 1,
        bmin[2] as isize - 1,
    ];
    let p1 = [
        bmax[0] as isize + 1,
        bmax[1] as isize + 1,
        bmax[2] as isize + 1,
    ];
    let sx = (p1[0] - p0[0] + 1) as usize;
    let sy = (p1[1] - p0[1] + 1) as usize;
    let sz = (p1[2] - p0[2] + 1) as usize;

    let sample = |gx: usize, gy: usize, gz: usize| -> bool {
        let i = p0[0] + gx as isize;
        let j = p0[1] + gy as isize;
        let k = p0[2] + gz as isize;
        if i < 0 || j < 0 || k < 0 {
            return false;
        }
        mask.get(i as usize, j as usize, k as usize)
    };

    let cx_dim = sx - 1;
    let cy_dim = sy - 1;
    let cz_dim = sz - 1;
    let cell_idx =
        |cx: usize, cy: usize, cz: usize| -> usize { cx + cy * cx_dim + cz * cx_dim * cy_dim };

    let mut cell_vertex = vec![u32::MAX; cx_dim * cy_dim * cz_dim];
    let mut positions: Vec<[f32; 3]> = Vec::new();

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

    for cz in 0..cz_dim {
        for cy in 0..cy_dim {
            for cx in 0..cx_dim {
                let mut corners = [false; 8];
                let mut mask_bits = 0u8;
                for (c, corner) in corners.iter_mut().enumerate() {
                    let dx = c & 1;
                    let dy = (c >> 1) & 1;
                    let dz = (c >> 2) & 1;
                    let v = sample(cx + dx, cy + dy, cz + dz);
                    *corner = v;
                    if v {
                        mask_bits |= 1 << c;
                    }
                }
                if mask_bits == 0 || mask_bits == 255 {
                    continue;
                }

                let mut sum = [0.0_f64; 3];
                let mut crossings = 0usize;
                for &(a, b) in &CUBE_EDGES {
                    if corners[a] != corners[b] {
                        let ax = (a & 1) as f64;
                        let ay = ((a >> 1) & 1) as f64;
                        let az = ((a >> 2) & 1) as f64;
                        let bx = (b & 1) as f64;
                        let by = ((b >> 1) & 1) as f64;
                        let bz = ((b >> 2) & 1) as f64;
                        sum[0] += 0.5 * (ax + bx);
                        sum[1] += 0.5 * (ay + by);
                        sum[2] += 0.5 * (az + bz);
                        crossings += 1;
                    }
                }
                let inv = 1.0 / crossings as f64;
                let ijk = [
                    p0[0] as f64 + cx as f64 + sum[0] * inv,
                    p0[1] as f64 + cy as f64 + sum[1] * inv,
                    p0[2] as f64 + cz as f64 + sum[2] * inv,
                ];
                let lps = geom.ijk_to_lps(ijk);
                let v_id = positions.len() as u32;
                positions.push([lps[0] as f32, lps[1] as f32, lps[2] as f32]);
                cell_vertex[cell_idx(cx, cy, cz)] = v_id;
            }
        }
    }

    let mut indices: Vec<u32> = Vec::new();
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

    for cz in 1..cz_dim {
        for cy in 1..cy_dim {
            for cx in 0..cx_dim {
                let s0 = sample(cx, cy, cz);
                let s1 = sample(cx + 1, cy, cz);
                if s0 != s1 {
                    let a = cell_vertex[cell_idx(cx, cy - 1, cz - 1)];
                    let b = cell_vertex[cell_idx(cx, cy, cz - 1)];
                    let c = cell_vertex[cell_idx(cx, cy, cz)];
                    let d = cell_vertex[cell_idx(cx, cy - 1, cz)];
                    emit_quad(&mut indices, a, b, c, d, !s0);
                }
            }
        }
    }

    for cz in 1..cz_dim {
        for cy in 0..cy_dim {
            for cx in 1..cx_dim {
                let s0 = sample(cx, cy, cz);
                let s1 = sample(cx, cy + 1, cz);
                if s0 != s1 {
                    let a = cell_vertex[cell_idx(cx - 1, cy, cz - 1)];
                    let b = cell_vertex[cell_idx(cx - 1, cy, cz)];
                    let c = cell_vertex[cell_idx(cx, cy, cz)];
                    let d = cell_vertex[cell_idx(cx, cy, cz - 1)];
                    emit_quad(&mut indices, a, b, c, d, !s0);
                }
            }
        }
    }

    for cz in 0..cz_dim {
        for cy in 1..cy_dim {
            for cx in 1..cx_dim {
                let s0 = sample(cx, cy, cz);
                let s1 = sample(cx, cy, cz + 1);
                if s0 != s1 {
                    let a = cell_vertex[cell_idx(cx - 1, cy - 1, cz)];
                    let b = cell_vertex[cell_idx(cx, cy - 1, cz)];
                    let c = cell_vertex[cell_idx(cx, cy, cz)];
                    let d = cell_vertex[cell_idx(cx - 1, cy, cz)];
                    emit_quad(&mut indices, a, b, c, d, !s0);
                }
            }
        }
    }

    Ok(TriangleMesh::new(positions, indices))
}
