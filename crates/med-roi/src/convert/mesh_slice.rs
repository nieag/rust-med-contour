use med_core::{Result, SlicePlane, VolumeGeometry};

use crate::contour::{ContourPolygon, ContourSet};
use crate::convert::contour_voxel::stitch_segments_2d;
use crate::mesh::TriangleMesh;
use crate::voxel::VoxelMask;

/// Slices a 3D `TriangleMesh` at each axial slice plane `k` into closed `ContourSet` loops.
pub fn mesh_to_contour(mesh: &TriangleMesh, geom: &VolumeGeometry) -> Result<ContourSet> {
    let mut contours = ContourSet::new();
    if mesh.is_empty() {
        return Ok(contours);
    }

    let verts_ijk: Vec<[f64; 3]> = mesh
        .positions
        .iter()
        .map(|&p| geom.lps_to_ijk([p[0] as f64, p[1] as f64, p[2] as f64]))
        .collect();

    let mut min_k = f64::INFINITY;
    let mut max_k = f64::NEG_INFINITY;
    for v in &verts_ijk {
        min_k = min_k.min(v[2]);
        max_k = max_k.max(v[2]);
    }
    let k_lo = (min_k.floor() as isize).max(0) as usize;
    let k_hi = (max_k.ceil() as isize)
        .min(geom.dims[2] as isize - 1)
        .max(0) as usize;

    for k in k_lo..=k_hi {
        let z_plane = k as f64;
        let loops = slice_verts_ijk_on_axis(&verts_ijk, &mesh.indices, 2, 0, 1, z_plane);
        for pts in loops {
            if pts.len() >= 3 {
                let lps_pts = pts
                    .into_iter()
                    .map(|[ix, iy]| geom.ijk_to_lps([ix, iy, z_plane]))
                    .collect();
                contours.add_polygon(k as i32, ContourPolygon::new(lps_pts));
            }
        }
    }

    Ok(contours)
}

/// Slices a 3D `TriangleMesh` on any orthogonal `SlicePlane` at `slice_index`, returning closed LPS loops.
pub fn slice_mesh_on_plane(
    mesh: &TriangleMesh,
    geom: &VolumeGeometry,
    plane: SlicePlane,
    slice_index: usize,
) -> Vec<Vec<[f64; 3]>> {
    if mesh.is_empty() || slice_index >= plane.slice_count(geom.dims) {
        return Vec::new();
    }
    let verts_ijk: Vec<[f64; 3]> = mesh
        .positions
        .iter()
        .map(|&p| geom.lps_to_ijk([p[0] as f64, p[1] as f64, p[2] as f64]))
        .collect();

    let (fixed_axis, u_axis, v_axis) = match plane {
        SlicePlane::Axial => (2, 0, 1),
        SlicePlane::Coronal => (1, 0, 2),
        SlicePlane::Sagittal => (0, 1, 2),
    };
    let plane_coord = slice_index as f64;
    let loops = slice_verts_ijk_on_axis(
        &verts_ijk,
        &mesh.indices,
        fixed_axis,
        u_axis,
        v_axis,
        plane_coord,
    );

    loops
        .into_iter()
        .filter(|pts| pts.len() >= 3)
        .map(|pts| {
            pts.into_iter()
                .map(|[u, v]| {
                    let mut ijk = [0.0; 3];
                    ijk[fixed_axis] = plane_coord;
                    ijk[u_axis] = u;
                    ijk[v_axis] = v;
                    geom.ijk_to_lps(ijk)
                })
                .collect()
        })
        .collect()
}

fn slice_verts_ijk_on_axis(
    verts_ijk: &[[f64; 3]],
    indices: &[u32],
    fixed_axis: usize,
    u_axis: usize,
    v_axis: usize,
    plane_coord: f64,
) -> Vec<Vec<[f64; 2]>> {
    let mut segments: Vec<([f64; 2], [f64; 2])> = Vec::new();

    for tri in indices.chunks_exact(3) {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= verts_ijk.len() || i1 >= verts_ijk.len() || i2 >= verts_ijk.len() {
            continue;
        }
        let mut v = [verts_ijk[i0], verts_ijk[i1], verts_ijk[i2]];
        for pt in &mut v {
            if (pt[fixed_axis] - plane_coord).abs() < 1e-6 {
                pt[fixed_axis] += 1e-5;
            }
        }
        let min_c = v[0][fixed_axis].min(v[1][fixed_axis]).min(v[2][fixed_axis]);
        let max_c = v[0][fixed_axis].max(v[1][fixed_axis]).max(v[2][fixed_axis]);
        if plane_coord < min_c || plane_coord > max_c {
            continue;
        }

        let mut hits = Vec::with_capacity(2);
        for edge in [(0usize, 1usize), (1, 2), (2, 0)] {
            let a = v[edge.0];
            let b = v[edge.1];
            let ac = a[fixed_axis];
            let bc = b[fixed_axis];
            if (ac < plane_coord && bc > plane_coord) || (bc < plane_coord && ac > plane_coord) {
                let t = (plane_coord - ac) / (bc - ac);
                hits.push([
                    a[u_axis] + t * (b[u_axis] - a[u_axis]),
                    a[v_axis] + t * (b[v_axis] - a[v_axis]),
                ]);
            }
        }
        if hits.len() != 2 {
            continue;
        }
        let p0 = hits[0];
        let p1 = hits[1];
        if (p0[0] - p1[0]).abs() < 1e-7 && (p0[1] - p1[1]).abs() < 1e-7 {
            continue;
        }

        let e1 = [v[1][0] - v[0][0], v[1][1] - v[0][1], v[1][2] - v[0][2]];
        let e2 = [v[2][0] - v[0][0], v[2][1] - v[0][1], v[2][2] - v[0][2]];
        let n = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        let dx = p1[0] - p0[0];
        let dy = p1[1] - p0[1];
        let dot = dy * n[u_axis] - dx * n[v_axis];
        if dot >= 0.0 {
            segments.push((p0, p1));
        } else {
            segments.push((p1, p0));
        }
    }

    stitch_segments_2d(&segments)
}

/// Voxelizes a closed `TriangleMesh` using column-wise K-axis ray-triangle parity fill.
pub fn mesh_to_voxel(mesh: &TriangleMesh, geom: &VolumeGeometry) -> Result<VoxelMask> {
    let mut mask = VoxelMask::new_empty(geom.dims)?;
    if mesh.is_empty() {
        return Ok(mask);
    }

    let [nx, ny, nz] = geom.dims;
    let verts_ijk: Vec<[f64; 3]> = mesh
        .positions
        .iter()
        .map(|&p| geom.lps_to_ijk([p[0] as f64, p[1] as f64, p[2] as f64]))
        .collect();

    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); nx * ny];
    let tri_count = mesh.triangle_count();
    for t_idx in 0..tri_count {
        let i0 = mesh.indices[t_idx * 3] as usize;
        let i1 = mesh.indices[t_idx * 3 + 1] as usize;
        let i2 = mesh.indices[t_idx * 3 + 2] as usize;
        if i0 >= verts_ijk.len() || i1 >= verts_ijk.len() || i2 >= verts_ijk.len() {
            continue;
        }
        let a = verts_ijk[i0];
        let b = verts_ijk[i1];
        let c = verts_ijk[i2];

        let min_i = a[0].min(b[0]).min(c[0]).floor() as isize;
        let max_i = a[0].max(b[0]).max(c[0]).ceil() as isize;
        let min_j = a[1].min(b[1]).min(c[1]).floor() as isize;
        let max_j = a[1].max(b[1]).max(c[1]).ceil() as isize;

        let i_lo = min_i.max(0) as usize;
        let i_hi = max_i.min(nx as isize - 1);
        let j_lo = min_j.max(0) as usize;
        let j_hi = max_j.min(ny as isize - 1);
        if i_hi < i_lo as isize || j_hi < j_lo as isize {
            continue;
        }
        for j in j_lo..=(j_hi as usize) {
            for i in i_lo..=(i_hi as usize) {
                buckets[j * nx + i].push(t_idx);
            }
        }
    }

    let mut hits = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            let tris = &buckets[j * nx + i];
            if tris.is_empty() {
                continue;
            }
            let rx = i as f64 + 1.37e-4;
            let ry = j as f64 + 2.71e-4;
            hits.clear();

            for &t_idx in tris {
                let a = verts_ijk[mesh.indices[t_idx * 3] as usize];
                let b = verts_ijk[mesh.indices[t_idx * 3 + 1] as usize];
                let c = verts_ijk[mesh.indices[t_idx * 3 + 2] as usize];
                if let Some(k_hit) = ray_z_intersect_tri(rx, ry, a, b, c) {
                    hits.push(k_hit);
                }
            }
            if hits.len() < 2 {
                continue;
            }
            hits.sort_by(f64::total_cmp);
            for span in hits.chunks_exact(2) {
                let k_lo = span[0].ceil().max(0.0) as isize;
                let k_hi = span[1].floor().min((nz - 1) as f64) as isize;
                if k_lo <= k_hi {
                    for k in k_lo..=k_hi {
                        mask.set(i, j, k as usize, true);
                    }
                }
            }
        }
    }

    Ok(mask)
}

#[inline]
fn ray_z_intersect_tri(rx: f64, ry: f64, a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> Option<f64> {
    let v0x = c[0] - a[0];
    let v0y = c[1] - a[1];
    let v1x = b[0] - a[0];
    let v1y = b[1] - a[1];
    let v2x = rx - a[0];
    let v2y = ry - a[1];

    let denom = v0x * v1y - v1x * v0y;
    if denom.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / denom;
    let u = (v2x * v1y - v1x * v2y) * inv;
    let v = (v0x * v2y - v2x * v0y) * inv;
    if u >= 0.0 && v >= 0.0 && (u + v) <= 1.0 {
        let w = 1.0 - u - v;
        Some(w * a[2] + v * b[2] + u * c[2])
    } else {
        None
    }
}
