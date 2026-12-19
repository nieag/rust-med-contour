use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use glam::Vec3;
use serde::{Deserialize, Serialize};

/// 3D triangle mesh representation in DICOM Patient LPS coordinates (mm).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TriangleMesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

impl TriangleMesh {
    pub fn new(positions: Vec<[f32; 3]>, indices: Vec<u32>) -> Self {
        let n = positions.len();
        let mut mesh = Self {
            positions,
            normals: vec![[0.0, 0.0, 1.0]; n],
            indices,
        };
        mesh.ensure_outward_winding();
        mesh.recompute_normals();
        mesh
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty() || self.indices.len() < 3
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Computes area-weighted smooth vertex normals.
    pub fn recompute_normals(&mut self) {
        self.normals.clear();
        self.normals.resize(self.positions.len(), [0.0, 0.0, 0.0]);

        for tri in self.indices.as_chunks::<3>().0 {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= self.positions.len()
                || i1 >= self.positions.len()
                || i2 >= self.positions.len()
            {
                continue;
            }
            let p0 = Vec3::from(self.positions[i0]);
            let p1 = Vec3::from(self.positions[i1]);
            let p2 = Vec3::from(self.positions[i2]);
            let face_n = (p1 - p0).cross(p2 - p0);
            for &idx in &[i0, i1, i2] {
                self.normals[idx][0] += face_n.x;
                self.normals[idx][1] += face_n.y;
                self.normals[idx][2] += face_n.z;
            }
        }

        for n in &mut self.normals {
            let v = Vec3::from(*n);
            let len = v.length();
            if len > 1e-12 {
                *n = (v / len).to_array();
            } else {
                *n = [0.0, 0.0, 1.0];
            }
        }
    }

    /// Signed enclosed volume in cubic centimeters (positive for outward-facing CCW triangles).
    pub fn signed_volume_cc(&self) -> f64 {
        let mut sum = 0.0_f64;
        for tri in self.indices.as_chunks::<3>().0 {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= self.positions.len()
                || i1 >= self.positions.len()
                || i2 >= self.positions.len()
            {
                continue;
            }
            let a = self.positions[i0];
            let b = self.positions[i1];
            let c = self.positions[i2];
            let cx = b[1] as f64 * c[2] as f64 - b[2] as f64 * c[1] as f64;
            let cy = b[2] as f64 * c[0] as f64 - b[0] as f64 * c[2] as f64;
            let cz = b[0] as f64 * c[1] as f64 - b[1] as f64 * c[0] as f64;
            sum += a[0] as f64 * cx + a[1] as f64 * cy + a[2] as f64 * cz;
        }
        (sum / 6.0) / 1000.0
    }

    /// Ensures positive signed volume (outward normals) by flipping winding if negative.
    pub fn ensure_outward_winding(&mut self) {
        if self.signed_volume_cc() < 0.0 {
            for tri in self.indices.as_chunks_mut::<3>().0 {
                tri.swap(1, 2);
            }
        }
    }

    /// Total triangle surface area in square centimeters.
    pub fn surface_area_cm2(&self) -> f64 {
        let mut area_mm2 = 0.0_f64;
        for tri in self.indices.as_chunks::<3>().0 {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= self.positions.len()
                || i1 >= self.positions.len()
                || i2 >= self.positions.len()
            {
                continue;
            }
            let p0 = Vec3::from(self.positions[i0]);
            let p1 = Vec3::from(self.positions[i1]);
            let p2 = Vec3::from(self.positions[i2]);
            area_mm2 += 0.5 * (p1 - p0).cross(p2 - p0).length() as f64;
        }
        area_mm2 / 100.0
    }

    /// Axis-aligned bounding box in LPS mm.
    pub fn bounding_box_lps(&self) -> Option<([f32; 3], [f32; 3])> {
        if self.positions.is_empty() {
            return None;
        }
        let mut bmin = [f32::INFINITY; 3];
        let mut bmax = [f32::NEG_INFINITY; 3];
        for &p in &self.positions {
            for axis in 0..3 {
                bmin[axis] = bmin[axis].min(p[axis]);
                bmax[axis] = bmax[axis].max(p[axis]);
            }
        }
        Some((bmin, bmax))
    }

    /// Shrink-free Taubin (`lambda`, `mu`) surface smoothing.
    pub fn taubin_smooth(&mut self, iterations: usize, lambda: f32, mu: f32) {
        if self.positions.is_empty() || iterations == 0 {
            return;
        }
        let n = self.positions.len();
        let mut neighbors: Vec<HashSet<usize>> = vec![HashSet::new(); n];
        for tri in self.indices.as_chunks::<3>().0 {
            let a = tri[0] as usize;
            let b = tri[1] as usize;
            let c = tri[2] as usize;
            if a < n && b < n && c < n {
                neighbors[a].insert(b);
                neighbors[a].insert(c);
                neighbors[b].insert(a);
                neighbors[b].insert(c);
                neighbors[c].insert(a);
                neighbors[c].insert(b);
            }
        }
        let adj: Vec<Vec<usize>> = neighbors
            .into_iter()
            .map(|s| s.into_iter().collect())
            .collect();

        let mut next = self.positions.clone();
        for _ in 0..iterations {
            laplacian_step(&self.positions, &mut next, &adj, lambda);
            self.positions.copy_from_slice(&next);
            laplacian_step(&self.positions, &mut next, &adj, mu);
            self.positions.copy_from_slice(&next);
        }
        self.recompute_normals();
    }

    /// Displaces vertices within `radius_mm` of `center_lps` along their vertex normal.
    pub fn sculpt_brush(&mut self, center_lps: [f32; 3], radius_mm: f32, displacement_mm: f32) {
        if radius_mm <= 0.0 || self.positions.is_empty() {
            return;
        }
        if self.normals.len() != self.positions.len() {
            self.recompute_normals();
        }
        let c = Vec3::from(center_lps);
        let r2 = radius_mm * radius_mm;
        for (pos, norm) in self.positions.iter_mut().zip(self.normals.iter()) {
            let p = Vec3::from(*pos);
            let d2 = p.distance_squared(c);
            if d2 < r2 {
                let t = 1.0 - d2 / r2;
                let w = t * t;
                let n = Vec3::from(*norm);
                *pos = (p + n * (displacement_mm * w)).to_array();
            }
        }
        self.recompute_normals();
    }

    /// Translates vertices within `radius_mm` of `center_lps` along `delta_lps` using C2 quartic
    /// falloff, and adaptively splits locally stretched edges to preserve smooth detail.
    pub fn deform_3d(&mut self, center_lps: [f32; 3], radius_mm: f32, delta_lps: [f32; 3]) {
        if radius_mm <= 0.1 || self.positions.is_empty() {
            return;
        }
        let delta = Vec3::from(delta_lps);
        if delta.length_squared() < 1e-10 {
            return;
        }
        let c = Vec3::from(center_lps);
        let r2 = radius_mm * radius_mm;
        for pos in &mut self.positions {
            let p = Vec3::from(*pos);
            let d2 = p.distance_squared(c);
            if d2 < r2 {
                let t = 1.0 - d2 / r2;
                let w = t * t;
                *pos = (p + delta * w).to_array();
            }
        }
        let focus = (c + delta).to_array();
        let search_r = radius_mm * 1.25;
        let max_edge = (radius_mm * 0.22).clamp(1.5, 3.0);
        self.subdivide_stretched_edges_near(focus, search_r, max_edge);
        self.ensure_outward_winding();
        self.recompute_normals();
    }

    fn subdivide_stretched_edges_near(
        &mut self,
        focus_lps: [f32; 3],
        search_radius_mm: f32,
        max_edge_mm: f32,
    ) {
        if self.triangle_count() >= 250_000 || self.indices.len() < 3 {
            return;
        }
        let n_orig = self.positions.len();
        let focus = Vec3::from(focus_lps);
        let sr2 = search_radius_mm * search_radius_mm;
        let max_len2 = max_edge_mm * max_edge_mm;

        let edge_key = |u: u32, v: u32| -> (u32, u32) { if u < v { (u, v) } else { (v, u) } };
        let mut edge_mid: HashMap<(u32, u32), u32> = HashMap::new();

        for tri in self.indices.as_chunks::<3>().0 {
            let edges = [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])];
            for (u, v) in edges {
                let ui = u as usize;
                let vi = v as usize;
                if ui >= n_orig || vi >= n_orig || u == v {
                    continue;
                }
                let pu = Vec3::from(self.positions[ui]);
                let pv = Vec3::from(self.positions[vi]);
                if pu.distance_squared(focus) > sr2 && pv.distance_squared(focus) > sr2 {
                    continue;
                }
                if pu.distance_squared(pv) <= max_len2 {
                    continue;
                }
                let key = edge_key(u, v);
                edge_mid.entry(key).or_insert_with(|| {
                    let mid = ((pu + pv) * 0.5).to_array();
                    let id = self.positions.len() as u32;
                    self.positions.push(mid);
                    id
                });
            }
        }

        if edge_mid.is_empty() {
            return;
        }

        let mut new_indices = Vec::with_capacity(self.indices.len() + edge_mid.len() * 6);
        let n_after = self.positions.len();
        for tri in self.indices.as_chunks::<3>().0 {
            let a = tri[0];
            let b = tri[1];
            let c = tri[2];
            if (a as usize) >= n_orig || (b as usize) >= n_orig || (c as usize) >= n_orig {
                continue;
            }
            let mab = edge_mid.get(&edge_key(a, b)).copied();
            let mbc = edge_mid.get(&edge_key(b, c)).copied();
            let mca = edge_mid.get(&edge_key(c, a)).copied();
            match (mab, mbc, mca) {
                (None, None, None) => new_indices.extend_from_slice(&[a, b, c]),
                (Some(m0), Some(m1), Some(m2)) => {
                    new_indices.extend_from_slice(&[a, m0, m2, m0, b, m1, m2, m1, c, m0, m1, m2]);
                }
                (Some(m), None, None) => {
                    new_indices.extend_from_slice(&[a, m, c, m, b, c]);
                }
                (None, Some(m), None) => {
                    new_indices.extend_from_slice(&[b, m, a, m, c, a]);
                }
                (None, None, Some(m)) => {
                    new_indices.extend_from_slice(&[c, m, b, m, a, b]);
                }
                (Some(m0), Some(m1), None) => {
                    emit_two_edge_split(&self.positions, &mut new_indices, [a, b, c], m0, m1);
                }
                (None, Some(m0), Some(m1)) => {
                    emit_two_edge_split(&self.positions, &mut new_indices, [b, c, a], m0, m1);
                }
                (Some(m1), None, Some(m0)) => {
                    emit_two_edge_split(&self.positions, &mut new_indices, [c, a, b], m0, m1);
                }
            }
        }
        self.indices = new_indices;

        let new_count = n_after - n_orig;
        let mut new_nbrs: Vec<Vec<usize>> = vec![Vec::new(); new_count];
        for tri in self.indices.as_chunks::<3>().0 {
            for idx in 0..3 {
                let v = tri[idx] as usize;
                if v >= n_orig && v < n_after {
                    let slot = &mut new_nbrs[v - n_orig];
                    for &other in tri {
                        let oi = other as usize;
                        if oi != v && oi < n_after && !slot.contains(&oi) {
                            slot.push(oi);
                        }
                    }
                }
            }
        }

        let snapshot = self.positions.clone();
        for (offset, nbrs) in new_nbrs.iter().enumerate() {
            if nbrs.is_empty() {
                continue;
            }
            let v = n_orig + offset;
            let mut avg = [0.0_f32; 3];
            for &j in nbrs {
                avg[0] += snapshot[j][0];
                avg[1] += snapshot[j][1];
                avg[2] += snapshot[j][2];
            }
            let inv = 1.0 / nbrs.len() as f32;
            let w = 0.15_f32;
            self.positions[v] = [
                snapshot[v][0] + w * (avg[0] * inv - snapshot[v][0]),
                snapshot[v][1] + w * (avg[1] * inv - snapshot[v][1]),
                snapshot[v][2] + w * (avg[2] * inv - snapshot[v][2]),
            ];
        }
    }

    /// Exports mesh in Wavefront `.obj` ASCII format.
    pub fn to_obj_string(&self) -> String {
        let mut out = String::new();
        for p in &self.positions {
            let _ = writeln!(out, "v {:.4} {:.4} {:.4}", p[0], p[1], p[2]);
        }
        for n in &self.normals {
            let _ = writeln!(out, "vn {:.4} {:.4} {:.4}", n[0], n[1], n[2]);
        }
        for tri in self.indices.as_chunks::<3>().0 {
            let _ = writeln!(
                out,
                "f {}//{} {}//{} {}//{}",
                tri[0] + 1,
                tri[0] + 1,
                tri[1] + 1,
                tri[1] + 1,
                tri[2] + 1,
                tri[2] + 1
            );
        }
        out
    }
}

#[inline]
fn emit_two_edge_split(
    positions: &[[f32; 3]],
    out: &mut Vec<u32>,
    tri: [u32; 3],
    m_ab: u32,
    m_bc: u32,
) {
    let [a, b, c] = tri;
    out.extend_from_slice(&[m_ab, b, m_bc]);
    let pa = Vec3::from(positions[a as usize]);
    let pc = Vec3::from(positions[c as usize]);
    let pm0 = Vec3::from(positions[m_ab as usize]);
    let pm1 = Vec3::from(positions[m_bc as usize]);
    if pa.distance_squared(pm1) <= pc.distance_squared(pm0) {
        out.extend_from_slice(&[a, m_ab, m_bc, a, m_bc, c]);
    } else {
        out.extend_from_slice(&[a, m_ab, c, m_ab, m_bc, c]);
    }
}

fn laplacian_step(src: &[[f32; 3]], dst: &mut [[f32; 3]], adj: &[Vec<usize>], factor: f32) {
    for (i, nbrs) in adj.iter().enumerate() {
        if nbrs.is_empty() {
            dst[i] = src[i];
            continue;
        }
        let mut avg = [0.0_f32; 3];
        for &j in nbrs {
            avg[0] += src[j][0];
            avg[1] += src[j][1];
            avg[2] += src[j][2];
        }
        let inv = 1.0 / nbrs.len() as f32;
        avg[0] *= inv;
        avg[1] *= inv;
        avg[2] *= inv;
        dst[i] = [
            src[i][0] + factor * (avg[0] - src[i][0]),
            src[i][1] + factor * (avg[1] - src[i][1]),
            src[i][2] + factor * (avg[2] - src[i][2]),
        ];
    }
}
