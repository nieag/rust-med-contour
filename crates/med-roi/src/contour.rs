use std::collections::BTreeMap;

use glam::DVec3;
use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::float::single::SingleFloatOverlay;
use serde::{Deserialize, Serialize};

use med_core::{PlaneFrame, SlicePlane, VolumeGeometry};

use crate::convert::extract_loops_2d;

/// Orientation and slice spacing of a parallel planar contour stack in LPS mm.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ContourPlaneBasis {
    pub origin_lps: [f64; 3],
    pub u_axis: [f64; 3],
    pub v_axis: [f64; 3],
    pub normal: [f64; 3],
    pub slice_step_mm: f64,
}

impl ContourPlaneBasis {
    /// Constructs a parallel stack basis matching `frame`.
    pub fn from_frame(frame: &PlaneFrame) -> Self {
        Self {
            origin_lps: frame.origin_lps,
            u_axis: frame.u_axis,
            v_axis: frame.v_axis,
            normal: frame.normal,
            slice_step_mm: frame.slice_step_mm.max(0.25),
        }
    }

    /// Standard axial stack basis matching a reference `VolumeGeometry`.
    pub fn axial_from_geom(geom: &VolumeGeometry) -> Self {
        Self {
            origin_lps: geom.origin_lps,
            u_axis: geom.direction[0],
            v_axis: geom.direction[1],
            normal: geom.direction[2],
            slice_step_mm: geom.spacing_mm[2].max(0.25),
        }
    }

    /// Returns `true` if `frame` shares the same slice normal axis (parallel or anti-parallel).
    #[inline]
    pub fn is_parallel_to(&self, frame: &PlaneFrame) -> bool {
        frame.is_parallel_to_normal(self.normal)
    }

    /// Signed perpendicular distance of `plane_origin_lps` along this stack's normal (mm).
    #[inline]
    pub fn plane_offset_mm(&self, plane_origin_lps: [f64; 3]) -> f64 {
        (DVec3::from(plane_origin_lps) - DVec3::from(self.origin_lps)).dot(DVec3::from(self.normal))
    }

    /// Nearest integer slice index `k` corresponding to `plane_origin_lps`.
    #[inline]
    pub fn slice_index_for(&self, plane_origin_lps: [f64; 3]) -> i32 {
        (self.plane_offset_mm(plane_origin_lps) / self.slice_step_mm).round() as i32
    }

    /// Projects a 3D LPS point onto in-plane `(u, v)` millimeter coordinates.
    #[inline]
    pub fn lps_to_uv(&self, lps: [f64; 3]) -> [f64; 2] {
        let rel = DVec3::from(lps) - DVec3::from(self.origin_lps);
        [
            rel.dot(DVec3::from(self.u_axis)),
            rel.dot(DVec3::from(self.v_axis)),
        ]
    }

    /// Maps `(u, v)` millimeters on slice `slice_k` back to 3D LPS coordinates.
    #[inline]
    pub fn uvk_to_lps(&self, u: f64, v: f64, slice_k: i32) -> [f64; 3] {
        let o = DVec3::from(self.origin_lps);
        let w = slice_k as f64 * self.slice_step_mm;
        (o + DVec3::from(self.u_axis) * u
            + DVec3::from(self.v_axis) * v
            + DVec3::from(self.normal) * w)
            .to_array()
    }
}

/// Parameters for a 2D contour-native brush/eraser stroke on an arbitrary `PlaneFrame`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObliqueBrushStroke {
    pub frame: PlaneFrame,
    pub center_lps: [f64; 3],
    pub prev_lps: Option<[f64; 3]>,
    pub radius_mm: f64,
    pub erase: bool,
}

/// Parameters for a 2D contour-native brush or eraser stroke.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContourBrushStroke {
    pub plane: SlicePlane,
    pub slice_index: usize,
    pub center_lps: [f64; 3],
    pub prev_lps: Option<[f64; 3]>,
    pub radius_mm: f64,
    pub erase: bool,
}

/// Closed planar polygon defined in DICOM Patient LPS coordinates (mm).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContourPolygon {
    pub points_lps: Vec<[f64; 3]>,
}

impl ContourPolygon {
    pub fn new(points_lps: Vec<[f64; 3]>) -> Self {
        Self { points_lps }
    }

    /// Signed planar polygon area in square millimeters using XY projection (positive = CCW).
    pub fn signed_area_mm2_axial(&self) -> f64 {
        if self.points_lps.len() < 3 {
            return 0.0;
        }
        let mut sum = 0.0;
        let n = self.points_lps.len();
        for i in 0..n {
            let p0 = self.points_lps[i];
            let p1 = self.points_lps[(i + 1) % n];
            sum += p0[0] * p1[1] - p1[0] * p0[1];
        }
        sum * 0.5
    }

    /// Unsigned planar polygon area in square millimeters using XY projection (axial plane).
    pub fn area_mm2_axial(&self) -> f64 {
        self.signed_area_mm2_axial().abs()
    }

    /// Ensures counter-clockwise winding in the axial XY plane.
    pub fn ensure_ccw(&mut self) {
        if self.signed_area_mm2_axial() < 0.0 {
            self.points_lps.reverse();
        }
    }

    /// Signed planar polygon area in `(u, v)` coordinates projected onto `basis`.
    pub fn signed_area_mm2_on(&self, basis: &ContourPlaneBasis) -> f64 {
        if self.points_lps.len() < 3 {
            return 0.0;
        }
        let mut sum = 0.0;
        let n = self.points_lps.len();
        for i in 0..n {
            let p0 = basis.lps_to_uv(self.points_lps[i]);
            let p1 = basis.lps_to_uv(self.points_lps[(i + 1) % n]);
            sum += p0[0] * p1[1] - p1[0] * p0[1];
        }
        sum * 0.5
    }

    /// Ensures counter-clockwise winding in `basis`'s `(u, v)` plane.
    pub fn ensure_ccw_on(&mut self, basis: &ContourPlaneBasis) {
        if self.signed_area_mm2_on(basis) < 0.0 {
            self.points_lps.reverse();
        }
    }
}

/// Slice-indexed collection of parallel closed planar contour loops (`None` basis = Axial CT grid).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContourSet {
    pub slices: BTreeMap<i32, Vec<ContourPolygon>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<ContourPlaneBasis>,
}

impl ContourSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a closed polygon to axial slice `slice_k` (requires at least 3 vertices).
    pub fn add_polygon(&mut self, slice_k: i32, mut polygon: ContourPolygon) {
        if polygon.points_lps.len() >= 3 {
            polygon.ensure_ccw();
            self.slices.entry(slice_k).or_default().push(polygon);
        }
    }

    /// Number of populated slices.
    pub fn slice_count(&self) -> usize {
        self.slices.values().filter(|v| !v.is_empty()).count()
    }

    /// Total vertices across all slices and polygons.
    pub fn total_vertices(&self) -> usize {
        self.slices
            .values()
            .flat_map(|v| v.iter())
            .map(|p| p.points_lps.len())
            .sum()
    }

    /// Effective plane basis (explicit oblique basis or standard axial geometry).
    pub fn effective_basis(&self, geom: &VolumeGeometry) -> ContourPlaneBasis {
        self.basis
            .unwrap_or_else(|| ContourPlaneBasis::axial_from_geom(geom))
    }

    /// Adds a closed polygon on `frame` if stack is empty or parallel; returns `false` if re-aligned.
    pub fn add_polygon_on_plane_frame(
        &mut self,
        geom: &VolumeGeometry,
        frame: &PlaneFrame,
        points_lps: Vec<[f64; 3]>,
    ) -> bool {
        if points_lps.len() < 3 {
            return true;
        }
        if self.slices.is_empty() {
            self.basis = if frame.is_axis_aligned_axial() {
                None
            } else {
                Some(ContourPlaneBasis::from_frame(frame))
            };
        }
        let basis = self.effective_basis(geom);
        if !basis.is_parallel_to(frame) {
            return false;
        }
        let slice_k = basis.slice_index_for(frame.origin_lps);
        let projected: Vec<[f64; 3]> = points_lps
            .into_iter()
            .map(|p| {
                let [u, v] = basis.lps_to_uv(p);
                basis.uvk_to_lps(u, v, slice_k)
            })
            .collect();
        let mut poly = ContourPolygon::new(projected);
        poly.ensure_ccw_on(&basis);
        self.slices.entry(slice_k).or_default().push(poly);
        true
    }

    /// Applies a 2D contour brush/eraser stroke on `frame` if empty or parallel; returns `false`
    /// when `frame` is tilted to a non-parallel axis (triggering mesh-bridge promotion).
    pub fn brush_on_plane_frame(
        &mut self,
        geom: &VolumeGeometry,
        stroke: ObliqueBrushStroke,
    ) -> bool {
        if stroke.radius_mm <= 0.1 {
            return true;
        }
        if self.slices.is_empty() {
            if stroke.erase {
                return true;
            }
            self.basis = if stroke.frame.is_axis_aligned_axial() {
                None
            } else {
                Some(ContourPlaneBasis::from_frame(&stroke.frame))
            };
        }
        let basis = self.effective_basis(geom);
        if !basis.is_parallel_to(&stroke.frame) {
            return false;
        }
        let slice_k = basis.slice_index_for(stroke.frame.origin_lps);
        let c_uv = basis.lps_to_uv(stroke.center_lps);
        let clip_uv = match stroke.prev_lps {
            Some(prev) => build_capsule_xy(basis.lps_to_uv(prev), c_uv, stroke.radius_mm),
            None => build_circle_xy(c_uv, stroke.radius_mm),
        };
        self.apply_boolean_on_slice_basis(&basis, slice_k, &clip_uv, stroke.erase);
        true
    }

    /// Applies a closed polygon in `frame`'s local `(u, v)` coordinates as a boolean union
    /// (`erase = false`) or difference (`erase = true`) if `self` is parallel to `frame`.
    pub fn apply_polygon_boolean_on_plane_frame(
        &mut self,
        geom: &VolumeGeometry,
        frame: &PlaneFrame,
        poly_uv: &[[f64; 2]],
        erase: bool,
    ) -> bool {
        if poly_uv.len() < 3 {
            return true;
        }
        if self.slices.is_empty() {
            if erase {
                return true;
            }
            self.basis = if frame.is_axis_aligned_axial() {
                None
            } else {
                Some(ContourPlaneBasis::from_frame(frame))
            };
        }
        let basis = self.effective_basis(geom);
        if !basis.is_parallel_to(frame) {
            return false;
        }
        let slice_k = basis.slice_index_for(frame.origin_lps);
        let clip_uv: Vec<[f64; 2]> = poly_uv
            .iter()
            .map(|&[u, v]| {
                let lps = [
                    frame.origin_lps[0] + frame.u_axis[0] * u + frame.v_axis[0] * v,
                    frame.origin_lps[1] + frame.u_axis[1] * u + frame.v_axis[1] * v,
                    frame.origin_lps[2] + frame.u_axis[2] * u + frame.v_axis[2] * v,
                ];
                basis.lps_to_uv(lps)
            })
            .collect();
        self.apply_boolean_on_slice_basis(&basis, slice_k, &clip_uv, erase);
        true
    }

    /// Hole-aware contour volume in cubic centimeters (`sum(slice_area_mm2) * slice_step_mm / 1000`).
    pub fn volume_cc(&self, geom: &VolumeGeometry) -> f64 {
        let basis = self.effective_basis(geom);
        let total_area: f64 = self
            .slices
            .values()
            .map(|polys| slice_area_mm2_on(polys, &basis))
            .sum();
        total_area * basis.slice_step_mm / 1000.0
    }

    /// Applies a 2D circular or capsule brush/eraser stroke directly to planar contours.
    pub fn brush_2d(&mut self, geom: &VolumeGeometry, stroke: ContourBrushStroke) {
        if stroke.radius_mm <= 0.1 {
            return;
        }
        match stroke.plane {
            SlicePlane::Axial => {
                if stroke.slice_index >= geom.dims[2] {
                    return;
                }
                let slice_k = stroke.slice_index as i32;
                let z_lps = geom.ijk_to_lps([0.0, 0.0, stroke.slice_index as f64])[2];
                let clip_xy = match stroke.prev_lps {
                    Some(prev) => build_capsule_xy(
                        [prev[0], prev[1]],
                        [stroke.center_lps[0], stroke.center_lps[1]],
                        stroke.radius_mm,
                    ),
                    None => build_circle_xy(
                        [stroke.center_lps[0], stroke.center_lps[1]],
                        stroke.radius_mm,
                    ),
                };
                self.apply_boolean_on_slice(slice_k, z_lps, &clip_xy, stroke.erase);
            }
            SlicePlane::Coronal | SlicePlane::Sagittal => {
                let nz = geom.dims[2];
                let r2 = stroke.radius_mm * stroke.radius_mm;
                for k in 0..nz {
                    let z_lps = geom.ijk_to_lps([0.0, 0.0, k as f64])[2];
                    let dz = z_lps - stroke.center_lps[2];
                    let rem2 = r2 - dz * dz;
                    if rem2 <= 0.16 {
                        continue;
                    }
                    let rk = rem2.sqrt();
                    let clip_xy = build_circle_xy([stroke.center_lps[0], stroke.center_lps[1]], rk);
                    self.apply_boolean_on_slice(k as i32, z_lps, &clip_xy, stroke.erase);
                }
            }
        }
    }

    fn apply_boolean_on_slice_basis(
        &mut self,
        basis: &ContourPlaneBasis,
        slice_k: i32,
        clip_uv: &[[f64; 2]],
        erase: bool,
    ) {
        if clip_uv.len() < 3 {
            return;
        }
        let existing = self.slices.get(&slice_k);
        let subj: Vec<Vec<[f64; 2]>> = existing
            .map(|polys| {
                polys
                    .iter()
                    .filter(|p| p.points_lps.len() >= 3)
                    .map(|p| p.points_lps.iter().map(|&pt| basis.lps_to_uv(pt)).collect())
                    .collect()
            })
            .unwrap_or_default();

        if subj.is_empty() {
            if !erase {
                let pts = clip_uv
                    .iter()
                    .map(|&[u, v]| basis.uvk_to_lps(u, v, slice_k))
                    .collect();
                let mut poly = ContourPolygon::new(pts);
                poly.ensure_ccw_on(basis);
                self.slices.entry(slice_k).or_default().push(poly);
            }
            return;
        }

        let rule = if erase {
            OverlayRule::Difference
        } else {
            OverlayRule::Union
        };
        let clip_vec = clip_uv.to_vec();
        let shapes = subj.overlay(&clip_vec, rule, FillRule::EvenOdd);
        let mut out_polys = Vec::new();
        for shape in shapes {
            for (ring_idx, ring) in shape.into_iter().enumerate() {
                if ring.len() < 3 {
                    continue;
                }
                let mut pts: Vec<[f64; 3]> = ring
                    .into_iter()
                    .map(|[u, v]| basis.uvk_to_lps(u, v, slice_k))
                    .collect();
                let mut poly = ContourPolygon::new(pts.clone());
                let area = poly.signed_area_mm2_on(basis);
                if area.abs() < 0.05 {
                    continue;
                }
                if (ring_idx == 0 && area < 0.0) || (ring_idx > 0 && area > 0.0) {
                    pts.reverse();
                    poly = ContourPolygon::new(pts);
                }
                out_polys.push(poly);
            }
        }

        if out_polys.is_empty() {
            self.slices.remove(&slice_k);
        } else {
            self.slices.insert(slice_k, out_polys);
        }
    }

    fn apply_boolean_on_slice(
        &mut self,
        slice_k: i32,
        z_lps: f64,
        clip_xy: &[[f64; 2]],
        erase: bool,
    ) {
        if clip_xy.len() < 3 {
            return;
        }
        let existing = self.slices.get(&slice_k);
        let subj: Vec<Vec<[f64; 2]>> = existing
            .map(|polys| {
                polys
                    .iter()
                    .filter(|p| p.points_lps.len() >= 3)
                    .map(|p| p.points_lps.iter().map(|pt| [pt[0], pt[1]]).collect())
                    .collect()
            })
            .unwrap_or_default();

        if subj.is_empty() {
            if !erase {
                let pts = clip_xy.iter().map(|&[x, y]| [x, y, z_lps]).collect();
                self.add_polygon(slice_k, ContourPolygon::new(pts));
            }
            return;
        }

        let rule = if erase {
            OverlayRule::Difference
        } else {
            OverlayRule::Union
        };
        let clip_vec = clip_xy.to_vec();
        let shapes = subj.overlay(&clip_vec, rule, FillRule::EvenOdd);
        let mut out_polys = Vec::new();
        for shape in shapes {
            for (ring_idx, ring) in shape.into_iter().enumerate() {
                if ring.len() < 3 {
                    continue;
                }
                let mut pts: Vec<[f64; 3]> = ring.into_iter().map(|[x, y]| [x, y, z_lps]).collect();
                let mut poly = ContourPolygon::new(pts.clone());
                let area = poly.signed_area_mm2_axial();
                if area.abs() < 0.05 {
                    continue;
                }
                if (ring_idx == 0 && area < 0.0) || (ring_idx > 0 && area > 0.0) {
                    pts.reverse();
                    poly = ContourPolygon::new(pts);
                }
                out_polys.push(poly);
            }
        }

        if out_polys.is_empty() {
            self.slices.remove(&slice_k);
        } else {
            self.slices.insert(slice_k, out_polys);
        }
    }

    /// Nudges contour vertices on `slice_k` within `radius_mm` of `center_lps` by `delta_lps`
    /// with smooth radial falloff, resampling overly long edges afterward.
    pub fn nudge(
        &mut self,
        geom: &VolumeGeometry,
        slice_k: i32,
        center_lps: [f64; 3],
        radius_mm: f64,
        delta_lps: [f64; 3],
    ) {
        if radius_mm <= 0.0 {
            return;
        }
        let Some(polys) = self.slices.get_mut(&slice_k) else {
            return;
        };
        let r2 = radius_mm * radius_mm;
        let max_edge = geom.spacing_mm[0].min(geom.spacing_mm[1]) * 1.25;

        for poly in polys.iter_mut() {
            let mut moved = false;
            for pt in &mut poly.points_lps {
                let dx = pt[0] - center_lps[0];
                let dy = pt[1] - center_lps[1];
                let d2 = dx * dx + dy * dy;
                if d2 < r2 {
                    let t = 1.0 - (d2 / r2);
                    let w = t * t;
                    pt[0] += delta_lps[0] * w;
                    pt[1] += delta_lps[1] * w;
                    moved = true;
                }
            }
            if moved {
                resample_polygon(&mut poly.points_lps, max_edge);
            }
        }
    }

    /// Performs 2D shape-based SDF interpolation across gaps between populated axial slices.
    pub fn interpolate_slices(&mut self, geom: &VolumeGeometry) {
        let keys: Vec<i32> = self
            .slices
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(&k, _)| k)
            .collect();
        if keys.len() < 2 {
            return;
        }

        let mut new_slices: Vec<(i32, Vec<ContourPolygon>)> = Vec::new();
        for pair in keys.windows(2) {
            let k1 = pair[0];
            let k2 = pair[1];
            if k2 - k1 <= 1 {
                continue;
            }
            let Some(polys1) = self.slices.get(&k1) else {
                continue;
            };
            let Some(polys2) = self.slices.get(&k2) else {
                continue;
            };
            if let Some(interp) = interpolate_pair(geom, k1, polys1, k2, polys2) {
                new_slices.extend(interp);
            }
        }
        for (k, polys) in new_slices {
            if !polys.is_empty() {
                self.slices.insert(k, polys);
            }
        }
    }
}

fn resample_polygon(pts: &mut Vec<[f64; 3]>, max_edge_mm: f64) {
    if pts.len() < 3 || max_edge_mm <= 0.1 {
        return;
    }
    let mut out = Vec::with_capacity(pts.len() * 2);
    let n = pts.len();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        out.push(a);
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let dz = b[2] - a[2];
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        if dist > max_edge_mm {
            let steps = (dist / max_edge_mm).ceil() as usize;
            for s in 1..steps {
                let t = s as f64 / steps as f64;
                out.push([a[0] + dx * t, a[1] + dy * t, a[2] + dz * t]);
            }
        }
    }
    *pts = out;
}

fn interpolate_pair(
    geom: &VolumeGeometry,
    k1: i32,
    polys1: &[ContourPolygon],
    k2: i32,
    polys2: &[ContourPolygon],
) -> Option<Vec<(i32, Vec<ContourPolygon>)>> {
    let mut min_i = f64::INFINITY;
    let mut min_j = f64::INFINITY;
    let mut max_i = f64::NEG_INFINITY;
    let mut max_j = f64::NEG_INFINITY;

    let mut polys1_ij = Vec::with_capacity(polys1.len());
    for p in polys1 {
        let pts: Vec<[f64; 2]> = p
            .points_lps
            .iter()
            .map(|&lps| {
                let ijk = geom.lps_to_ijk(lps);
                min_i = min_i.min(ijk[0]);
                min_j = min_j.min(ijk[1]);
                max_i = max_i.max(ijk[0]);
                max_j = max_j.max(ijk[1]);
                [ijk[0], ijk[1]]
            })
            .collect();
        polys1_ij.push(pts);
    }
    let mut polys2_ij = Vec::with_capacity(polys2.len());
    for p in polys2 {
        let pts: Vec<[f64; 2]> = p
            .points_lps
            .iter()
            .map(|&lps| {
                let ijk = geom.lps_to_ijk(lps);
                min_i = min_i.min(ijk[0]);
                min_j = min_j.min(ijk[1]);
                max_i = max_i.max(ijk[0]);
                max_j = max_j.max(ijk[1]);
                [ijk[0], ijk[1]]
            })
            .collect();
        polys2_ij.push(pts);
    }

    if !min_i.is_finite() {
        return None;
    }

    let pad = 4.0;
    let i0 = (min_i - pad).floor() as isize;
    let j0 = (min_j - pad).floor() as isize;
    let i1 = (max_i + pad).ceil() as isize;
    let j1 = (max_j + pad).ceil() as isize;
    let w = (i1 - i0 + 1).max(4) as usize;
    let h = (j1 - j0 + 1).max(4) as usize;

    let sdf1 = signed_distance_2d(&polys1_ij, i0 as f64, j0 as f64, w, h);
    let sdf2 = signed_distance_2d(&polys2_ij, i0 as f64, j0 as f64, w, h);

    let mut result = Vec::new();
    let span = (k2 - k1) as f64;
    for k in (k1 + 1)..k2 {
        let t = (k - k1) as f64 / span;
        let blended: Vec<f64> = sdf1
            .iter()
            .zip(sdf2.iter())
            .map(|(&a, &b)| a * (1.0 - t) + b * t)
            .collect();
        let neg_sdf: Vec<f64> = blended.iter().map(|&v| -v).collect();
        let loops = extract_loops_2d(&neg_sdf, w, h, 0.0);
        let polys: Vec<ContourPolygon> = loops
            .into_iter()
            .filter(|pts| pts.len() >= 3)
            .map(|pts| {
                let lps_pts = pts
                    .into_iter()
                    .map(|[lx, ly]| geom.ijk_to_lps([lx + i0 as f64, ly + j0 as f64, k as f64]))
                    .collect();
                ContourPolygon::new(lps_pts)
            })
            .collect();
        result.push((k, polys));
    }

    Some(result)
}

fn point_in_polys_even_odd(x: f64, y: f64, polys: &[Vec<[f64; 2]>]) -> bool {
    let mut inside = false;
    for poly in polys {
        let n = poly.len();
        if n < 3 {
            continue;
        }
        let mut j = n - 1;
        for i in 0..n {
            let yi = poly[i][1];
            let yj = poly[j][1];
            let xi = poly[i][0];
            let xj = poly[j][0];
            if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi + 1e-18) + xi) {
                inside = !inside;
            }
            j = i;
        }
    }
    inside
}

fn dist_to_segment_sq(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let abx = bx - ax;
    let aby = by - ay;
    let apx = px - ax;
    let apy = py - ay;
    let len_sq = abx * abx + aby * aby;
    let t = if len_sq > 1e-15 {
        ((apx * abx + apy * aby) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = ax + t * abx - px;
    let cy = ay + t * aby - py;
    cx * cx + cy * cy
}

/// Exact 2D signed distance field (negative inside, positive outside) in grid units.
fn signed_distance_2d(
    polys: &[Vec<[f64; 2]>],
    origin_i: f64,
    origin_j: f64,
    w: usize,
    h: usize,
) -> Vec<f64> {
    let mut sdf = vec![0.0; w * h];
    for row in 0..h {
        let y = origin_j + row as f64;
        for col in 0..w {
            let x = origin_i + col as f64;
            let mut min_d2 = f64::INFINITY;
            for poly in polys {
                let n = poly.len();
                for i in 0..n {
                    let a = poly[i];
                    let b = poly[(i + 1) % n];
                    min_d2 = min_d2.min(dist_to_segment_sq(x, y, a[0], a[1], b[0], b[1]));
                }
            }
            let d = min_d2.sqrt();
            sdf[row * w + col] = if point_in_polys_even_odd(x, y, polys) {
                -d
            } else {
                d
            };
        }
    }
    sdf
}

fn polygon_area_abs_2d(pts: &[[f64; 2]]) -> f64 {
    if pts.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    let n = pts.len();
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        sum += a[0] * b[1] - b[0] * a[1];
    }
    (sum * 0.5).abs()
}

fn slice_area_mm2_on(polys: &[ContourPolygon], basis: &ContourPlaneBasis) -> f64 {
    if polys.is_empty() {
        return 0.0;
    }
    if polys.len() == 1 {
        return polys[0].signed_area_mm2_on(basis).abs();
    }
    let subj: Vec<Vec<[f64; 2]>> = polys
        .iter()
        .filter(|p| p.points_lps.len() >= 3)
        .map(|p| p.points_lps.iter().map(|&pt| basis.lps_to_uv(pt)).collect())
        .collect();
    if subj.is_empty() {
        return 0.0;
    }
    let empty: Vec<Vec<[f64; 2]>> = Vec::new();
    let shapes = subj.overlay(&empty, OverlayRule::Union, FillRule::EvenOdd);
    shapes
        .iter()
        .map(|shape| {
            let outer = shape.first().map_or(0.0, |r| polygon_area_abs_2d(r));
            let holes: f64 = shape.iter().skip(1).map(|r| polygon_area_abs_2d(r)).sum();
            (outer - holes).max(0.0)
        })
        .sum()
}

pub fn build_circle_xy(center: [f64; 2], radius: f64) -> Vec<[f64; 2]> {
    const N: usize = 32;
    (0..N)
        .map(|i| {
            let a = (i as f64 / N as f64) * std::f64::consts::TAU;
            [center[0] + radius * a.cos(), center[1] + radius * a.sin()]
        })
        .collect()
}

pub fn build_capsule_xy(a: [f64; 2], b: [f64; 2], radius: f64) -> Vec<[f64; 2]> {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let dist = (dx * dx + dy * dy).sqrt();
    if !(0.5..=150.0).contains(&dist) {
        return build_circle_xy(b, radius);
    }
    let theta0 = dy.atan2(dx);
    const HALF_N: usize = 16;
    let mut pts = Vec::with_capacity((HALF_N + 1) * 2);
    for i in 0..=HALF_N {
        let t = i as f64 / HALF_N as f64;
        let ang = theta0 - std::f64::consts::FRAC_PI_2 + t * std::f64::consts::PI;
        pts.push([b[0] + radius * ang.cos(), b[1] + radius * ang.sin()]);
    }
    for i in 0..=HALF_N {
        let t = i as f64 / HALF_N as f64;
        let ang = theta0 + std::f64::consts::FRAC_PI_2 + t * std::f64::consts::PI;
        pts.push([a[0] + radius * ang.cos(), a[1] + radius * ang.sin()]);
    }
    pts
}
