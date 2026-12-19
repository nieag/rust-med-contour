use glam::DVec3;
use med_core::{PlaneFrame, Result, SlicePlane, VolumeGeometry};

use crate::contour::{ContourPolygon, ContourSet};
use crate::convert::slice_2d::stitch_segments_2d;
use crate::mesh::TriangleMesh;
use crate::voxel::VoxelMask;

const BVH_LEAF_TRIS: usize = 24;

#[derive(Debug, Clone, Copy)]
struct BvhNode {
    min: [f32; 3],
    max: [f32; 3],
    left_or_start: u32,
    right_or_count: u32,
    is_leaf: bool,
}

/// Flat binary AABB BVH accelerating 2D orthogonal and oblique plane slicing of `TriangleMesh`.
#[derive(Debug, Clone, Default)]
pub struct MeshSliceBvh {
    nodes: Vec<BvhNode>,
    tri_indices: Vec<u32>,
}

impl MeshSliceBvh {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty() || self.tri_indices.is_empty()
    }
}

struct TriBound {
    min: [f32; 3],
    max: [f32; 3],
    centroid: [f32; 3],
}

/// Builds a flat binary AABB BVH over the triangles of `mesh` for fast plane slicing.
pub fn build_mesh_slice_bvh(mesh: &TriangleMesh) -> MeshSliceBvh {
    let tri_count = mesh.triangle_count();
    let n_verts = mesh.positions.len();
    if tri_count == 0 || n_verts == 0 {
        return MeshSliceBvh::default();
    }

    let mut bounds = Vec::with_capacity(tri_count);
    let mut tri_indices = Vec::with_capacity(tri_count);
    for (t_idx, tri) in mesh.indices.as_chunks::<3>().0.iter().enumerate() {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
            continue;
        }
        let p0 = mesh.positions[i0];
        let p1 = mesh.positions[i1];
        let p2 = mesh.positions[i2];
        let min = [
            p0[0].min(p1[0]).min(p2[0]),
            p0[1].min(p1[1]).min(p2[1]),
            p0[2].min(p1[2]).min(p2[2]),
        ];
        let max = [
            p0[0].max(p1[0]).max(p2[0]),
            p0[1].max(p1[1]).max(p2[1]),
            p0[2].max(p1[2]).max(p2[2]),
        ];
        let centroid = [
            (p0[0] + p1[0] + p2[0]) * (1.0 / 3.0),
            (p0[1] + p1[1] + p2[1]) * (1.0 / 3.0),
            (p0[2] + p1[2] + p2[2]) * (1.0 / 3.0),
        ];
        bounds.push(TriBound { min, max, centroid });
        tri_indices.push(t_idx as u32);
    }

    if tri_indices.is_empty() {
        return MeshSliceBvh::default();
    }

    let total = tri_indices.len();
    let mut nodes = Vec::with_capacity(total / 8 + 8);
    let mut order: Vec<u32> = (0..total as u32).collect();
    build_bvh_node(&bounds, &mut order, 0, total, &mut nodes);
    let reordered: Vec<u32> = order
        .into_iter()
        .map(|idx| tri_indices[idx as usize])
        .collect();

    MeshSliceBvh {
        nodes,
        tri_indices: reordered,
    }
}

fn build_bvh_node(
    bounds: &[TriBound],
    order: &mut [u32],
    start: usize,
    end: usize,
    nodes: &mut Vec<BvhNode>,
) -> u32 {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let mut cmin = [f32::INFINITY; 3];
    let mut cmax = [f32::NEG_INFINITY; 3];
    for &idx in &order[start..end] {
        let tb = &bounds[idx as usize];
        for a in 0..3 {
            min[a] = min[a].min(tb.min[a]);
            max[a] = max[a].max(tb.max[a]);
            cmin[a] = cmin[a].min(tb.centroid[a]);
            cmax[a] = cmax[a].max(tb.centroid[a]);
        }
    }

    let node_idx = nodes.len() as u32;
    let count = end - start;
    let ext = [cmax[0] - cmin[0], cmax[1] - cmin[1], cmax[2] - cmin[2]];
    let axis = if ext[1] > ext[0] && ext[1] >= ext[2] {
        1
    } else if ext[2] > ext[0] && ext[2] >= ext[1] {
        2
    } else {
        0
    };

    if count <= BVH_LEAF_TRIS || ext[axis] <= 1e-5 {
        nodes.push(BvhNode {
            min,
            max,
            left_or_start: start as u32,
            right_or_count: count as u32,
            is_leaf: true,
        });
        return node_idx;
    }

    let mid = 0.5 * (cmin[axis] + cmax[axis]);
    let mut i = start;
    let mut j = end;
    while i < j {
        let c = bounds[order[i] as usize].centroid[axis];
        if c < mid {
            i += 1;
        } else {
            j -= 1;
            order.swap(i, j);
        }
    }
    let split = if i == start || i == end {
        start + count / 2
    } else {
        i
    };

    nodes.push(BvhNode {
        min,
        max,
        left_or_start: 0,
        right_or_count: 0,
        is_leaf: false,
    });
    let left = build_bvh_node(bounds, order, start, split, nodes);
    let right = build_bvh_node(bounds, order, split, end, nodes);
    nodes[node_idx as usize].left_or_start = left;
    nodes[node_idx as usize].right_or_count = right;
    node_idx
}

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
    let frame = PlaneFrame::from_orthogonal(geom, plane, slice_index);
    slice_mesh_on_plane_frame(mesh, &frame)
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

    for tri in indices.as_chunks::<3>().0 {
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

/// Slices a 3D `TriangleMesh` with an arbitrary oriented `PlaneFrame`, returning closed 3D LPS loops.
pub fn slice_mesh_on_plane_frame(mesh: &TriangleMesh, frame: &PlaneFrame) -> Vec<Vec<[f64; 3]>> {
    if mesh.is_empty() {
        return Vec::new();
    }
    let o = DVec3::from(frame.origin_lps);
    let u = DVec3::from(frame.u_axis);
    let v = DVec3::from(frame.v_axis);
    let n = DVec3::from(frame.normal);

    let mut min_d = f64::INFINITY;
    let mut max_d = f64::NEG_INFINITY;
    let mut vert_dists = Vec::with_capacity(mesh.positions.len());
    for p in &mesh.positions {
        let mut d = (DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64) - o).dot(n);
        if d.abs() < 1e-6 {
            d += 1e-5;
        }
        min_d = min_d.min(d);
        max_d = max_d.max(d);
        vert_dists.push(d);
    }
    if min_d > 0.0 || max_d < 0.0 {
        return Vec::new();
    }

    let n_verts = mesh.positions.len();
    let mut segments: Vec<([f64; 2], [f64; 2])> = Vec::new();
    for tri in mesh.indices.as_chunks::<3>().0 {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
            continue;
        }
        let d0 = vert_dists[i0];
        let d1 = vert_dists[i1];
        let d2 = vert_dists[i2];
        emit_tri_plane_segment(
            mesh,
            [i0, i1, i2],
            [d0, d1, d2],
            PlaneSliceBasis { o, u, v },
            &mut segments,
        );
    }

    stitch_plane_segments(&segments, o, u, v)
}

/// Slices a 3D `TriangleMesh` with an oriented `PlaneFrame`, pruning non-intersecting AABBs via `bvh`.
pub fn slice_mesh_on_plane_frame_with_bvh(
    mesh: &TriangleMesh,
    bvh: &MeshSliceBvh,
    frame: &PlaneFrame,
) -> Vec<Vec<[f64; 3]>> {
    if mesh.is_empty() || bvh.is_empty() {
        return Vec::new();
    }
    let o = DVec3::from(frame.origin_lps);
    let u = DVec3::from(frame.u_axis);
    let v = DVec3::from(frame.v_axis);
    let n = DVec3::from(frame.normal);
    let basis = PlaneSliceBasis { o, u, v };
    let n_verts = mesh.positions.len();

    let mut stack = Vec::with_capacity(64);
    stack.push(0u32);
    let mut segments: Vec<([f64; 2], [f64; 2])> = Vec::new();

    while let Some(node_idx) = stack.pop() {
        let Some(&node) = bvh.nodes.get(node_idx as usize) else {
            continue;
        };
        let p_vert = DVec3::new(
            if n.x >= 0.0 {
                node.max[0] as f64
            } else {
                node.min[0] as f64
            },
            if n.y >= 0.0 {
                node.max[1] as f64
            } else {
                node.min[1] as f64
            },
            if n.z >= 0.0 {
                node.max[2] as f64
            } else {
                node.min[2] as f64
            },
        );
        let n_vert = DVec3::new(
            if n.x >= 0.0 {
                node.min[0] as f64
            } else {
                node.max[0] as f64
            },
            if n.y >= 0.0 {
                node.min[1] as f64
            } else {
                node.max[1] as f64
            },
            if n.z >= 0.0 {
                node.min[2] as f64
            } else {
                node.max[2] as f64
            },
        );
        let max_d = (p_vert - o).dot(n);
        let min_d = (n_vert - o).dot(n);
        if max_d < -1e-4 || min_d > 1e-4 {
            continue;
        }
        if node.is_leaf {
            let start = node.left_or_start as usize;
            let end = start + node.right_or_count as usize;
            for &t_u32 in &bvh.tri_indices[start..end] {
                let base = t_u32 as usize * 3;
                let i0 = mesh.indices[base] as usize;
                let i1 = mesh.indices[base + 1] as usize;
                let i2 = mesh.indices[base + 2] as usize;
                if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
                    continue;
                }
                let d0 = vert_plane_dist(mesh.positions[i0], o, n);
                let d1 = vert_plane_dist(mesh.positions[i1], o, n);
                let d2 = vert_plane_dist(mesh.positions[i2], o, n);
                emit_tri_plane_segment(mesh, [i0, i1, i2], [d0, d1, d2], basis, &mut segments);
            }
        } else {
            stack.push(node.right_or_count);
            stack.push(node.left_or_start);
        }
    }

    stitch_plane_segments(&segments, o, u, v)
}

#[derive(Clone, Copy)]
struct PlaneSliceBasis {
    o: DVec3,
    u: DVec3,
    v: DVec3,
}

#[inline]
fn vert_plane_dist(p: [f32; 3], o: DVec3, n: DVec3) -> f64 {
    let mut d = (DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64) - o).dot(n);
    if d.abs() < 1e-6 {
        d += 1e-5;
    }
    d
}

#[inline]
fn emit_tri_plane_segment(
    mesh: &TriangleMesh,
    tri: [usize; 3],
    dists: [f64; 3],
    basis: PlaneSliceBasis,
    segments: &mut Vec<([f64; 2], [f64; 2])>,
) {
    if (dists[0] > 0.0 && dists[1] > 0.0 && dists[2] > 0.0)
        || (dists[0] < 0.0 && dists[1] < 0.0 && dists[2] < 0.0)
    {
        return;
    }
    let pts = [
        DVec3::new(
            mesh.positions[tri[0]][0] as f64,
            mesh.positions[tri[0]][1] as f64,
            mesh.positions[tri[0]][2] as f64,
        ),
        DVec3::new(
            mesh.positions[tri[1]][0] as f64,
            mesh.positions[tri[1]][1] as f64,
            mesh.positions[tri[1]][2] as f64,
        ),
        DVec3::new(
            mesh.positions[tri[2]][0] as f64,
            mesh.positions[tri[2]][1] as f64,
            mesh.positions[tri[2]][2] as f64,
        ),
    ];
    let mut hits = [[0.0_f64; 2]; 2];
    let mut hit_count = 0usize;
    for (a_idx, b_idx) in [(0usize, 1usize), (1, 2), (2, 0)] {
        let da = dists[a_idx];
        let db = dists[b_idx];
        if (da < 0.0 && db > 0.0) || (db < 0.0 && da > 0.0) {
            let t = da / (da - db);
            let hit = pts[a_idx] + (pts[b_idx] - pts[a_idx]) * t;
            let rel = hit - basis.o;
            if hit_count < 2 {
                hits[hit_count] = [rel.dot(basis.u), rel.dot(basis.v)];
            }
            hit_count += 1;
        }
    }
    if hit_count != 2 {
        return;
    }
    let p0 = hits[0];
    let p1 = hits[1];
    if (p0[0] - p1[0]).abs() < 1e-7 && (p0[1] - p1[1]).abs() < 1e-7 {
        return;
    }
    let tri_n = (pts[1] - pts[0]).cross(pts[2] - pts[0]);
    let dx = p1[0] - p0[0];
    let dy = p1[1] - p0[1];
    let dot = dy * tri_n.dot(basis.u) - dx * tri_n.dot(basis.v);
    if dot >= 0.0 {
        segments.push((p0, p1));
    } else {
        segments.push((p1, p0));
    }
}

fn stitch_plane_segments(
    segments: &[([f64; 2], [f64; 2])],
    o: DVec3,
    u: DVec3,
    v: DVec3,
) -> Vec<Vec<[f64; 3]>> {
    stitch_segments_2d(segments)
        .into_iter()
        .filter(|pts| pts.len() >= 3)
        .map(|pts| {
            pts.into_iter()
                .map(|[pu, pv]| (o + u * pu + v * pv).to_array())
                .collect()
        })
        .collect()
}

/// Voxelizes a closed `TriangleMesh` using column-wise K-axis signed-winding ray fill.
pub fn mesh_to_voxel(mesh: &TriangleMesh, geom: &VolumeGeometry) -> Result<VoxelMask> {
    let mut mask = VoxelMask::new_empty(geom.clone())?;
    if mesh.is_empty() {
        return Ok(mask);
    }

    let [nx, ny, nz] = geom.dims;
    let det_sign: i8 = if geom.ijk_to_lps_matrix().determinant() >= 0.0 {
        1
    } else {
        -1
    };
    let verts_ijk: Vec<[f64; 3]> = mesh
        .positions
        .iter()
        .map(|&p| geom.lps_to_ijk([p[0] as f64, p[1] as f64, p[2] as f64]))
        .collect();

    let cell_count = nx * ny;
    let mut counts = vec![0u32; cell_count];
    let tri_count = mesh.triangle_count();
    let n_verts = verts_ijk.len();

    for t_idx in 0..tri_count {
        let i0 = mesh.indices[t_idx * 3] as usize;
        let i1 = mesh.indices[t_idx * 3 + 1] as usize;
        let i2 = mesh.indices[t_idx * 3 + 2] as usize;
        if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
            continue;
        }
        let a = verts_ijk[i0];
        let b = verts_ijk[i1];
        let c = verts_ijk[i2];

        let min_i = a[0].min(b[0]).min(c[0]).floor() as isize;
        let max_i = a[0].max(b[0]).max(c[0]).ceil() as isize;
        let min_j = a[1].min(b[1]).min(c[1]).floor() as isize;
        let max_j = a[1].max(b[1]).max(c[1]).ceil() as isize;

        let i_lo = min_i.max(0);
        let i_hi = max_i.min(nx as isize - 1);
        let j_lo = min_j.max(0);
        let j_hi = max_j.min(ny as isize - 1);
        if i_hi < i_lo || j_hi < j_lo {
            continue;
        }
        for j in (j_lo as usize)..=(j_hi as usize) {
            let row = j * nx;
            for i in (i_lo as usize)..=(i_hi as usize) {
                counts[row + i] += 1;
            }
        }
    }

    let mut offsets = Vec::with_capacity(cell_count + 1);
    offsets.push(0usize);
    let mut total_refs = 0usize;
    for &c in &counts {
        total_refs += c as usize;
        offsets.push(total_refs);
    }

    let mut cursors = offsets[..cell_count].to_vec();
    let mut tri_ids = vec![0u32; total_refs];
    for t_idx in 0..tri_count {
        let i0 = mesh.indices[t_idx * 3] as usize;
        let i1 = mesh.indices[t_idx * 3 + 1] as usize;
        let i2 = mesh.indices[t_idx * 3 + 2] as usize;
        if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
            continue;
        }
        let a = verts_ijk[i0];
        let b = verts_ijk[i1];
        let c = verts_ijk[i2];

        let min_i = a[0].min(b[0]).min(c[0]).floor() as isize;
        let max_i = a[0].max(b[0]).max(c[0]).ceil() as isize;
        let min_j = a[1].min(b[1]).min(c[1]).floor() as isize;
        let max_j = a[1].max(b[1]).max(c[1]).ceil() as isize;

        let i_lo = min_i.max(0);
        let i_hi = max_i.min(nx as isize - 1);
        let j_lo = min_j.max(0);
        let j_hi = max_j.min(ny as isize - 1);
        if i_hi < i_lo || j_hi < j_lo {
            continue;
        }
        let t_u32 = t_idx as u32;
        for j in (j_lo as usize)..=(j_hi as usize) {
            let row = j * nx;
            for i in (i_lo as usize)..=(i_hi as usize) {
                let cell = row + i;
                tri_ids[cursors[cell]] = t_u32;
                cursors[cell] += 1;
            }
        }
    }

    let mut raw_hits: Vec<(f64, i8)> = Vec::new();
    let mut hits: Vec<(f64, i8)> = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            let cell = j * nx + i;
            let start = offsets[cell];
            let end = offsets[cell + 1];
            if start == end {
                continue;
            }
            let tris = &tri_ids[start..end];
            let rx = i as f64 + 1.37e-4;
            let ry = j as f64 + 2.71e-4;
            raw_hits.clear();

            for &t_u32 in tris {
                let t_idx = t_u32 as usize;
                let a = verts_ijk[mesh.indices[t_idx * 3] as usize];
                let b = verts_ijk[mesh.indices[t_idx * 3 + 1] as usize];
                let c = verts_ijk[mesh.indices[t_idx * 3 + 2] as usize];
                if let Some(hit) = ray_z_intersect_tri(rx, ry, a, b, c) {
                    raw_hits.push((hit.0, hit.1 * det_sign));
                }
            }
            if raw_hits.len() < 2 {
                continue;
            }
            raw_hits.sort_by(|a, b| a.0.total_cmp(&b.0));

            hits.clear();
            for &h in &raw_hits {
                if let Some(&prev) = hits.last()
                    && (h.0 - prev.0).abs() < 1e-5
                    && h.1 == prev.1
                {
                    continue;
                }
                hits.push(h);
            }
            if hits.len() < 2 {
                continue;
            }

            let mut depth = 0_i32;
            for idx in 0..(hits.len() - 1) {
                depth += hits[idx].1 as i32;
                if depth > 0 {
                    let k_lo = hits[idx].0.ceil().max(0.0) as isize;
                    let k_hi = hits[idx + 1].0.floor().min((nz - 1) as f64) as isize;
                    if k_lo <= k_hi {
                        for k in k_lo..=k_hi {
                            mask.set(i, j, k as usize, true);
                        }
                    }
                }
            }
        }
    }

    Ok(mask)
}

#[inline]
fn ray_z_intersect_tri(
    rx: f64,
    ry: f64,
    a: [f64; 3],
    b: [f64; 3],
    c: [f64; 3],
) -> Option<(f64, i8)> {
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
        let dir = if denom > 0.0 { 1 } else { -1 };
        Some((w * a[2] + v * b[2] + u * c[2], dir))
    } else {
        None
    }
}
